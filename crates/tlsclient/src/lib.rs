//! TLS 1.2 and 1.3 for clients, for programs without std: rustls speaks
//! the protocol, the cryptography is rs2's own (`provider`). Made for
//! SChannel's way of working: who uses it brings the records and takes
//! away what is to be sent.
//!
//! Whether a server's certificate is to be trusted its user says
//! ([`Trust`]); that the server has the certificate's key is always
//! checked here.

#![no_std]

extern crate alloc;

mod provider;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use authenticode::{Cert, Hash};
pub use provider::Random;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{ClientConfig, UnbufferedClientConnection};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::unbuffered::{ConnectionState, EncodeError, EncryptError, UnbufferedStatus};
pub use rustls::{AlertDescription, CipherSuite, NamedGroup, ProtocolVersion};
use rustls::{CertificateError, DigitallySignedStruct, PeerMisbehaved, SignatureScheme};

/// The longest data of a record, and its head (type, version, length).
pub const MOST: usize = 1 << 14;
pub const HEAD: usize = 5;

/// Why a certificate is refused: what the server is told, and a number
/// that `Client` gives back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Refusal {
    Expired(u32),
    Revoked(u32),
    Unknown(u32),
    WrongName(u32),
    Other(u32),
}

/// Are these a server's certificates (its own first; DER) to be trusted?
/// The other argument is what it sent about their state (OCSP), or empty.
pub type Trust = Box<dyn Fn(&[Vec<u8>], &[u8]) -> Result<(), Refusal> + Send + Sync>;

pub struct Settings {
    /// Who is to be spoken to, sent to the server if it is a name.
    pub host: Option<String>,
    /// Protocols to choose from (ALPN).
    pub protocols: Vec<Vec<u8>>,
    pub tls12: bool,
    pub tls13: bool,
    pub random: Random,
    pub trust: Trust,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    /// The certificate was refused, with the number of the `Refusal`.
    Refused(u32),
    /// The certificate cannot be read, or the server does not have its key.
    Certificate,
    /// The server gave up.
    Alert(AlertDescription),
    /// Something was changed on the way.
    Decrypt,
    /// The server and this have nothing in common.
    Incompatible,
    Random,
    /// The server does not follow the protocol.
    Protocol,
    /// Not possible now.
    State,
}

fn error(e: rustls::Error, refused: u32) -> Error {
    use rustls::Error as E;
    match e {
        E::InvalidCertificate(_) if refused != 0 => Error::Refused(refused),
        E::InvalidCertificate(_) | E::NoCertificatesPresented => Error::Certificate,
        E::AlertReceived(a) => Error::Alert(a),
        E::DecryptError => Error::Decrypt,
        E::PeerIncompatible(_) => Error::Incompatible,
        E::FailedToGetRandomBytes => Error::Random,
        _ => Error::Protocol,
    }
}

struct Verifier {
    trust: Trust,
    refused: AtomicU32,
}

impl core::fmt::Debug for Verifier {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Verifier")
    }
}

fn signed(data: &[u8], cert: &CertificateDer<'_>, s: &DigitallySignedStruct, tls13: bool) -> Result<HandshakeSignatureValid, rustls::Error> {
    use SignatureScheme as S;
    let c = Cert::parse(cert).ok_or(CertificateError::BadEncoding)?;
    let good = match s.scheme {
        S::ECDSA_NISTP256_SHA256 => (!tls13 || c.curve() == Some(32)) && c.signed_data(Hash::Sha256, data, s.signature()),
        S::ECDSA_NISTP384_SHA384 => (!tls13 || c.curve() == Some(48)) && c.signed_data(Hash::Sha384, data, s.signature()),
        S::RSA_PSS_SHA256 => c.signed_pss(Hash::Sha256, data, s.signature()),
        S::RSA_PSS_SHA384 => c.signed_pss(Hash::Sha384, data, s.signature()),
        S::RSA_PSS_SHA512 => c.signed_pss(Hash::Sha512, data, s.signature()),
        // (Only for certificates in TLS 1.3.)
        S::RSA_PKCS1_SHA256 if !tls13 => c.curve().is_none() && c.signed_data(Hash::Sha256, data, s.signature()),
        S::RSA_PKCS1_SHA384 if !tls13 => c.curve().is_none() && c.signed_data(Hash::Sha384, data, s.signature()),
        S::RSA_PKCS1_SHA512 if !tls13 => c.curve().is_none() && c.signed_data(Hash::Sha512, data, s.signature()),
        _ => return Err(PeerMisbehaved::SignedHandshakeWithUnadvertisedSigScheme.into()),
    };
    if good { Ok(HandshakeSignatureValid::assertion()) } else { Err(CertificateError::BadSignature.into()) }
}

impl ServerCertVerifier for Verifier {
    fn verify_server_cert(&self, own: &CertificateDer<'_>, more: &[CertificateDer<'_>], _: &ServerName<'_>, state: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        let all: Vec<Vec<u8>> = core::iter::once(own).chain(more).map(|c| c.to_vec()).collect();
        let Err(r) = (self.trust)(&all, state) else { return Ok(ServerCertVerified::assertion()) };
        let (why, n) = match r {
            Refusal::Expired(n) => (CertificateError::Expired, n),
            Refusal::Revoked(n) => (CertificateError::Revoked, n),
            Refusal::Unknown(n) => (CertificateError::UnknownIssuer, n),
            Refusal::WrongName(n) => (CertificateError::NotValidForName, n),
            Refusal::Other(n) => (CertificateError::ApplicationVerificationFailure, n),
        };
        self.refused.store(n, Ordering::Relaxed);
        Err(why.into())
    }
    fn verify_tls12_signature(&self, data: &[u8], cert: &CertificateDer<'_>, s: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        signed(data, cert, s, false)
    }
    fn verify_tls13_signature(&self, data: &[u8], cert: &CertificateDer<'_>, s: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        signed(data, cert, s, true)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        provider::schemes()
    }
}

/// Nothing here asks for the time: `Trust` has its own clock.
#[derive(Debug)]
struct NoClock;

impl rustls::time_provider::TimeProvider for NoClock {
    fn current_time(&self) -> Option<UnixTime> {
        Some(UnixTime::since_unix_epoch(core::time::Duration::ZERO))
    }
}

/// How long the record at the start of `d` is with its head, if that much
/// of it is there.
pub fn record(d: &[u8]) -> Option<usize> {
    d.get(3..5).map(|l| HEAD + u16::from_be_bytes([l[0], l[1]]) as usize)
}

/// A connection, from this end.
pub struct Client {
    conn: UnbufferedClientConnection,
    verifier: Arc<Verifier>,
    incoming: Vec<u8>,
    /// What is to be sent, and what came.
    pub output: Vec<u8>,
    pub data: Vec<u8>,
    /// The server said that it is done.
    pub closed: bool,
    failed: Option<Error>,
}

impl Client {
    /// A new connection; its `output` is the first that is to be sent.
    pub fn new(s: Settings) -> Result<Client, Error> {
        let mut versions = Vec::new();
        if s.tls13 {
            versions.push(&rustls::version::TLS13);
        }
        if s.tls12 {
            versions.push(&rustls::version::TLS12);
        }
        let verifier = Arc::new(Verifier { trust: s.trust, refused: AtomicU32::new(0) });
        let mut c = ClientConfig::builder_with_details(Arc::new(provider::provider(s.random)), Arc::new(NoClock))
            .with_protocol_versions(&versions)
            .map_err(|_| Error::Incompatible)?
            .dangerous()
            .with_custom_certificate_verifier(verifier.clone())
            .with_no_client_auth();
        c.alpn_protocols = s.protocols;
        // (Without a name: an address, which is not sent.)
        let name = s.host.and_then(|h| ServerName::try_from(h).ok());
        let name = name.unwrap_or(ServerName::IpAddress(rustls::pki_types::IpAddr::V4([0; 4].into())));
        let conn = UnbufferedClientConnection::new(Arc::new(c), name).map_err(|e| error(e, 0))?;
        let mut c = Client { conn, verifier, incoming: Vec::new(), output: Vec::new(), data: Vec::new(), closed: false, failed: None };
        c.turn()?;
        Ok(c)
    }

    /// One whole record from the server. After an error `output` may have
    /// what the server is to be told, and nothing more goes.
    pub fn feed(&mut self, record: &[u8]) -> Result<(), Error> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        self.incoming.extend_from_slice(record);
        self.turn()
    }

    fn turn(&mut self) -> Result<(), Error> {
        loop {
            let UnbufferedStatus { discard, state } = self.conn.process_tls_records(&mut self.incoming);
            // After an error once more, for the alert, which comes before all
            // else; rustls is not to look at the same record again.
            let mut more = self.failed.is_none();
            match state {
                Ok(ConnectionState::EncodeTlsData(mut e)) => {
                    let at = self.output.len();
                    let n = match e.encode(&mut []) {
                        Err(EncodeError::InsufficientSize(n)) => n.required_size,
                        _ => 0,
                    };
                    self.output.resize(at + n, 0);
                    let n = e.encode(&mut self.output[at..]).unwrap_or(0);
                    self.output.truncate(at + n);
                }
                Ok(ConnectionState::TransmitTlsData(t)) => t.done(),
                Ok(ConnectionState::ReadTraffic(mut r)) => {
                    while let Some(Ok(r)) = r.next_record() {
                        self.data.extend_from_slice(r.payload);
                    }
                }
                Ok(ConnectionState::PeerClosed) => self.closed = true,
                Ok(_) => more = false,
                Err(e) => {
                    more = more && !matches!(e, rustls::Error::AlertReceived(_));
                    self.failed.get_or_insert(error(e, self.verifier.refused.load(Ordering::Relaxed)));
                    if more {
                        continue;
                    }
                }
            }
            if self.failed.is_none() {
                self.incoming.drain(..discard.min(self.incoming.len()));
            }
            if !more {
                return self.failed.map_or(Ok(()), Err);
            }
        }
    }

    pub fn handshaking(&self) -> bool {
        self.conn.is_handshaking()
    }

    /// Data as records, added to `output`.
    pub fn send(&mut self, d: &[u8]) -> Result<(), Error> {
        self.write(d.len() + (d.len() / MOST + 2) * 64, |w, out| w.encrypt(d, out))
    }

    /// Says to the server that nothing more comes.
    pub fn close(&mut self) -> Result<(), Error> {
        self.write(128, |w, out| w.queue_close_notify(out))
    }

    fn write(&mut self, most: usize, f: impl FnOnce(&mut rustls::unbuffered::WriteTraffic<'_, rustls::client::ClientConnectionData>, &mut [u8]) -> Result<usize, EncryptError>) -> Result<(), Error> {
        if let Some(e) = self.failed {
            return Err(e);
        }
        self.turn()?;
        let UnbufferedStatus { state, .. } = self.conn.process_tls_records(&mut self.incoming);
        let Ok(ConnectionState::WriteTraffic(mut w)) = state else { return Err(Error::State) };
        let at = self.output.len();
        self.output.resize(at + most, 0);
        let r = f(&mut w, &mut self.output[at..]);
        self.output.truncate(at + *r.as_ref().unwrap_or(&0));
        r.map(drop).map_err(|_| Error::State)
    }

    // ---- What was agreed on ----

    pub fn version(&self) -> Option<ProtocolVersion> {
        self.conn.protocol_version()
    }
    pub fn suite(&self) -> Option<CipherSuite> {
        self.conn.negotiated_cipher_suite().map(|s| s.suite())
    }
    pub fn group(&self) -> Option<NamedGroup> {
        self.conn.negotiated_key_exchange_group().map(|g| g.name())
    }
    pub fn protocol(&self) -> Option<&[u8]> {
        self.conn.alpn_protocol()
    }
    /// The server's certificates, its own first.
    pub fn certificates(&self) -> Vec<Vec<u8>> {
        self.conn.peer_certificates().unwrap_or(&[]).iter().map(|c| c.to_vec()).collect()
    }
}
