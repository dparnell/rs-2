//! The client's transport and environment on the host.

use std::io::{Read, Write};
use std::net::TcpStream;

use smb::{Env, Transport};

pub struct Tcp(pub TcpStream);

impl Transport for Tcp {
    fn send(&mut self, d: &[u8]) -> smb::Result<()> {
        self.0.write_all(d).map_err(|_| smb::Error::Io(32))
    }
    fn recv(&mut self, b: &mut [u8]) -> smb::Result<usize> {
        self.0.read(b).map_err(|_| smb::Error::Io(54))
    }
    fn pending(&mut self) -> bool {
        let _ = self.0.set_nonblocking(true);
        let r = matches!(self.0.peek(&mut [0]), Ok(n) if n > 0);
        let _ = self.0.set_nonblocking(false);
        r
    }
}

pub struct HostEnv;

impl Env for HostEnv {
    fn now(&self) -> u64 {
        let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap();
        smb::FILETIME_1970 + d.as_nanos() as u64 / 100
    }
    fn random(&self, b: &mut [u8]) {
        std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(b)).unwrap();
    }
}

/// Both ends of a session in another process, without the process: what
/// `connect` gives works through `smb::remote`'s requests and answers.
struct Pair {
    host: smb::remote::Host,
    t: Option<TcpStream>,
    look: Tcp,
}

impl smb::remote::Link for Pair {
    fn ask(&mut self, op: u32, input: Vec<u8>, most: usize) -> smb::Result<Vec<u8>> {
        let t = &mut self.t;
        let mut a = Vec::new();
        self.host.answer(op, &input, || (Box::new(Tcp(t.take().unwrap())), Box::new(HostEnv)), &mut a);
        assert!(a.len() <= most, "{} bytes for request {op}", a.len());
        Ok(a)
    }
    fn pending(&mut self) -> bool {
        self.look.pending()
    }
}

/// `smb::connect`, in the `remote_*` tests through `smb::remote`.
pub fn connect(t: Tcp, o: &smb::Options) -> smb::Result<Box<dyn smb::Session>> {
    if env!("CARGO_CRATE_NAME").starts_with("remote") {
        let look = Tcp(t.0.try_clone().unwrap());
        return smb::remote::connect(Box::new(Pair { host: Default::default(), t: Some(t.0), look }), o);
    }
    smb::connect(Box::new(t), Box::new(HostEnv), o)
}
