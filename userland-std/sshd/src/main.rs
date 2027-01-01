//! SSHD.EXE: an SSH server (docs/SSH.md). Who logs in with a key of the list
//! has the whole machine, as rs2 has no users; there are no passwords.
//!
//! SSHD [port] [directory]: port 22 and \RS2\SSH of the boot drive if not
//! given. The directory holds AUTH.KEY, the keys let in (ssh-ed25519, as in
//! an .pub file, one a line), and HOST.KEY, the server's own: 32 secret
//! bytes, made at the first start. Without AUTH.KEY it does not start.

mod sftp;
mod ssh;
mod wire;

#[cfg(target_os = "linux")]
extern crate rs2libc;

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

unsafe extern "C" {
    fn getentropy(buf: *mut u8, len: usize) -> i32;
}

pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    assert!(unsafe { getentropy(b.as_mut_ptr(), N) } == 0, "no random numbers");
    b
}

/// Connections at a time.
const MOST: usize = 16;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port = args.first().and_then(|a| a.parse().ok()).unwrap_or(22u16);
    let dir = PathBuf::from(args.get(1).map_or("\\RS2\\SSH", |s| s.as_str()));
    let list = match std::fs::read_to_string(dir.join("AUTH.KEY")) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("SSHD: no keys to let in: {}: {e}", dir.join("AUTH.KEY").display());
            std::process::exit(1);
        }
    };
    let keys: Vec<[u8; 32]> = list.lines().filter_map(ssh::public_key_line).collect();
    if keys.is_empty() {
        eprintln!("SSHD: AUTH.KEY has no ssh-ed25519 key");
        std::process::exit(1);
    }
    let path = dir.join("HOST.KEY");
    let seed: [u8; 32] = match std::fs::read(&path).ok().and_then(|b| b.try_into().ok()) {
        Some(s) => s,
        None => {
            let s = random();
            if let Err(e) = std::fs::write(&path, s) {
                eprintln!("SSHD: {}: {e}; this key lasts until SSHD ends", path.display());
            }
            s
        }
    };
    let server = Arc::new(ssh::Server { seed, keys, dir });
    let listener = match TcpListener::bind(("0.0.0.0", port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("SSHD: port {port}: {e}");
            std::process::exit(1);
        }
    };
    println!("SSHD: port {port}, {} key(s)", server.keys.len());
    let open = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        };
        if open.load(Ordering::SeqCst) >= MOST {
            continue;
        }
        open.fetch_add(1, Ordering::SeqCst);
        let (server, open) = (server.clone(), open.clone());
        std::thread::spawn(move || {
            let from = stream.peer_addr().map(|a| a.to_string()).unwrap_or_default();
            if let Err(e) = ssh::serve(&server, stream) {
                println!("SSHD: {from}: {e}");
            }
            open.fetch_sub(1, Ordering::SeqCst);
        });
    }
}
