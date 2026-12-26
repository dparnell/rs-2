//! The access point's side of the WPA2 handshakes, as far as testing the
//! supplicant and a simulated chip (DDKTEST.KMD) takes: one station, no
//! timeouts, CCMP pairwise.

use alloc::vec::Vec;

use crate::crypto::aes_key_wrap;
use crate::wpa::*;

pub struct Authenticator {
    pub pmk: [u8; 32],
    aa: [u8; 6],
    spa: [u8; 6],
    pub anonce: [u8; 32],
    replay: u64,
    pub ptk: Option<Ptk>,
    pub gtk: Vec<u8>,
    pub gtk_index: u8,
    /// Its RSN element (id, length, body).
    pub rsn_ie: Vec<u8>,
}

/// The receive sequence counters message 3 and the group message give.
pub const RSC: u64 = 0x1234;
pub const RSC_REKEY: u64 = 0x99;

impl Authenticator {
    /// Access point `aa`, station `spa`.
    pub fn new(pmk: [u8; 32], aa: [u8; 6], spa: [u8; 6], rsn_ie: Vec<u8>) -> Authenticator {
        Authenticator {
            pmk,
            aa,
            spa,
            anonce: core::array::from_fn(|i| 0xa0 ^ i as u8),
            replay: 1,
            ptk: None,
            gtk: (0x40..0x50).collect(),
            gtk_index: 1,
            rsn_ie,
        }
    }

    pub fn msg1(&mut self) -> Vec<u8> {
        self.replay += 1;
        build_key_frame(2, KI_VERSION_AES | KI_PAIRWISE | KI_ACK, 16, self.replay, &self.anonce, 0, &[], None)
    }

    /// Message 2, from a station that offers `rsn_ie`: gives the PTK. False:
    /// it is not right.
    pub fn rx_msg2(&mut self, p: &[u8], rsn_ie: &[u8]) -> bool {
        let Some(k) = KeyFrame::parse(p) else { return false };
        if k.info != KI_VERSION_AES | KI_PAIRWISE | KI_MIC || k.replay != self.replay || k.version != 2 || k.data != rsn_ie {
            return false;
        }
        let ptk = Ptk::derive(&self.pmk, &self.aa, &self.spa, &self.anonce, &k.nonce);
        let good = key_mic(&ptk.kck, k.raw) == k.mic;
        if good {
            self.ptk = Some(ptk);
        }
        good
    }

    fn wrapped(&self, ptk: &Ptk, ies: &[u8]) -> Vec<u8> {
        let mut d = ies.to_vec();
        d.extend_from_slice(&[0xdd, 6 + self.gtk.len() as u8, 0x00, 0x0f, 0xac, 1, self.gtk_index, 0]);
        d.extend_from_slice(&self.gtk);
        // Padding (12.7.2): 0xdd then zeros up to a multiple of 8, at least
        // 16 bytes.
        if d.len() % 8 != 0 || d.len() < 16 {
            d.push(0xdd);
            while d.len() % 8 != 0 || d.len() < 16 {
                d.push(0);
            }
        }
        aes_key_wrap(&ptk.kek, &d)
    }

    /// (After [`Authenticator::rx_msg2`]; else nothing.)
    pub fn msg3(&mut self) -> Vec<u8> {
        let Some(ptk) = self.ptk else { return Vec::new() };
        self.replay += 1;
        let data = self.wrapped(&ptk, &self.rsn_ie);
        let info = KI_VERSION_AES | KI_PAIRWISE | KI_INSTALL | KI_ACK | KI_MIC | KI_SECURE | KI_ENC_KEY_DATA;
        build_key_frame(2, info, 16, self.replay, &self.anonce, RSC, &data, Some(&ptk.kck))
    }

    /// Message 4.
    pub fn rx_msg4(&self, p: &[u8]) -> bool {
        self.rx_last(p, KI_VERSION_AES | KI_PAIRWISE | KI_MIC | KI_SECURE)
    }

    /// The answer to [`Authenticator::group1`].
    pub fn rx_group2(&self, p: &[u8]) -> bool {
        self.rx_last(p, KI_VERSION_AES | KI_MIC | KI_SECURE)
    }

    fn rx_last(&self, p: &[u8], info: u16) -> bool {
        let (Some(k), Some(ptk)) = (KeyFrame::parse(p), self.ptk) else { return false };
        k.info == info && k.replay == self.replay && k.data.is_empty() && key_mic(&ptk.kck, k.raw) == k.mic
    }

    /// A new group key ([`Authenticator::gtk`]).
    pub fn group1(&mut self) -> Vec<u8> {
        let Some(ptk) = self.ptk else { return Vec::new() };
        self.replay += 1;
        let data = self.wrapped(&ptk, &[]);
        let info = KI_VERSION_AES | KI_ACK | KI_MIC | KI_SECURE | KI_ENC_KEY_DATA;
        build_key_frame(2, info, 0, self.replay, &[0; 32], RSC_REKEY, &data, Some(&ptk.kck))
    }
}
