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
