//! rs2's client against rs2's server.

#[path = "../../smb/tests/common/mod.rs"]
mod common;
#[path = "../../smb/tests/exercise/mod.rs"]
mod exercise;
mod host;

use exercise::{exercise, login, rw};
use smb::status as st;
use smb::{Disposition, Error, OpenArgs};
use smbsrv::Options;

fn server(name: &str, o: Options) -> u16 {
    let dir = std::env::temp_dir().join(format!("smbsrv-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    host::start(dir, "127.0.0.1:0", o)
}

#[test]
fn every_dialect() {
    for (max, name) in [(0x0202, "SMB 2.0.2"), (0x0210, "SMB 2.1"), (0x0300, "SMB 3.0"), (0x0302, "SMB 3.0.2"), (0x0311, "SMB 3.1.1")] {
        for signed in [false, true] {
            let p = server(name, Options { max_dialect: max, require_signing: signed, ..Default::default() });
            let mut s = login(p, "secret", |_| {}).unwrap();
            assert_eq!(s.dialect(), name);
            exercise(&mut *s, "DATA", "t");
        }
    }
}

#[test]
fn encrypted() {
    for max in [0x0300, 0x0311] {
        let p = server("enc", Options { require_encryption: true, max_dialect: max, ..Default::default() });
        let mut s = login(p, "secret", |_| {}).unwrap();
        assert!(s.encrypted());
        exercise(&mut *s, "DATA", "t");
        // A client that cannot is refused.
        assert!(login(p, "secret", |o| o.max_dialect = 0x0210).is_err());
    }
    // The client's wish.
    let p = server("enc2", Options::default());
    let mut s = login(p, "secret", |o| o.encrypt = true).unwrap();
    assert!(s.encrypted());
    exercise(&mut *s, "DATA", "t");
}

#[test]
fn refusals() {
    let p = server("ref", Options::default());
    assert_eq!(login(p, "wrong", |_| {}).err().unwrap().os2(), st::ERROR_INVALID_PASSWORD);
    assert!(login(p, "secret", |o| o.cred.user = "nobody".into()).is_err());
    assert!(login(p, "", |o| o.cred = Default::default()).is_err());
    let mut s = login(p, "secret", |_| {}).unwrap();
    assert!(!s.shares().unwrap().iter().any(|x| x.name == "HIDDEN"));
    assert_eq!(s.tree_connect("HIDDEN").unwrap_err(), Error::Status(st::ACCESS_DENIED));
    // Nothing leads out of the share.
    let d = s.tree_connect("DATA").unwrap().id;
    for n in ["..\\outside.txt", "x\\..\\..\\outside.txt", "../outside.txt", ".. \\outside.txt", "C:\\x", "hello.txt:stream", ".", "a\\\\b"] {
        assert_eq!(s.open(d, n, &OpenArgs::read()).map(|_| ()), Err(Error::Status(st::OBJECT_NAME_INVALID)), "{n}");
        assert!(s.rename(d, "hello.txt", n).is_err(), "{n}");
    }
    // A share to read from.
    let t = s.tree_connect("RO").unwrap().id;
    let f = s.open(t, "readme.txt", &OpenArgs::read()).unwrap().file;
    assert_eq!(s.read(t, f, 0, 100).unwrap(), b"read only\n");
    assert!(s.write(t, f, 0, b"x").is_err() && s.set_size(t, f, 0).is_err());
    for a in [rw(Disposition::Create), rw(Disposition::Open), rw(Disposition::OverwriteIf)] {
        assert_eq!(s.open(t, "readme.txt", &a).map(|_| ()), Err(Error::Status(st::ACCESS_DENIED)));
    }
    assert!(s.delete(t, "readme.txt").is_err() && s.mkdir(t, "d").is_err() && s.rename(t, "readme.txt", "x").is_err());
    // Guests, where they may.
    let p = server("guest", Options { guest: true, ..Default::default() });
    assert!(login(p, "wrong", |_| {}).is_err());
    let mut s = login(p, "", |o| o.cred = Default::default()).unwrap();
    s.tree_connect("DATA").unwrap();
    login(p, "x", |o| o.cred.user = "nobody".into()).unwrap();
}

#[test]
fn locks_and_sharing() {
    let p = server("locks", Options::default());
    let mut a = login(p, "secret", |o| o.client_guid = [1; 16]).unwrap();
    let mut b = login(p, "secret", |o| o.client_guid = [2; 16]).unwrap();
    let (ta, tb) = (a.tree_connect("DATA").unwrap().id, b.tree_connect("DATA").unwrap().id);
    let mut args = rw(Disposition::OverwriteIf);
    args.lease = Some([9; 16]);
    let o = a.open(ta, "l.dat", &args).unwrap();
    assert!(!o.leased);
    a.write(ta, o.file, 0, b"0123456789").unwrap();
    let g = b.open(tb, "l.dat", &rw(Disposition::Open)).unwrap().file;
    a.lock(ta, o.file, 0, 3, false).unwrap();
    assert_eq!(b.lock(tb, g, 2, 4, true).unwrap_err().os2(), st::ERROR_LOCK_VIOLATION);
    assert_eq!(b.read(tb, g, 0, 5).unwrap_err().os2(), st::ERROR_LOCK_VIOLATION);
    b.lock(tb, g, 3, 1 << 40, false).unwrap();
    a.unlock(ta, o.file, 0, 3).unwrap();
    assert!(a.unlock(ta, o.file, 0, 3).is_err());
    b.close(tb, g).unwrap();
    a.lock(ta, o.file, 3, 1, false).unwrap();
    a.close(ta, o.file).unwrap();
    let mut deny = rw(Disposition::Open);
    deny.share_write = false;
    let f = a.open(ta, "l.dat", &deny).unwrap().file;
    assert_eq!(b.open(tb, "l.dat", &rw(Disposition::Open)).unwrap_err().os2(), st::ERROR_SHARING_VIOLATION);
    // A connection that goes takes its files along.
    drop(a);
    let t = std::time::Instant::now();
    while b.open(tb, "l.dat", &rw(Disposition::Open)).is_err() {
        assert!(t.elapsed().as_secs() < 3);
    }
    let _ = f;
}

/// Broken messages: anything but a crash or an answer that matters.
#[test]
fn nonsense() {
    use std::io::{Read, Write};
    let p = server("fuzz", Options::default());
    let hello = {
        let mut m = b"\xfeSMB".to_vec();
        m.resize(64, 0);
        m[4] = 64;
        let mut b = vec![36u8, 0, 1, 0, 1, 0, 0, 0];
        b.resize(36, 0);
        b.extend_from_slice(&[0x10, 2]);
        m.extend_from_slice(&b);
        m
    };
    for i in 0..hello.len() {
        for x in [0xff, 1, 0x80] {
            let mut m = hello.clone();
            m[i] ^= x;
            let mut t = std::net::TcpStream::connect(("127.0.0.1", p)).unwrap();
            t.set_read_timeout(Some(std::time::Duration::from_millis(20))).unwrap();
            let _ = t.write_all(&smbsrv::frame(&m));
            let _ = t.write_all(&smbsrv::frame(&m));
            let _ = t.read(&mut [0; 1000]);
        }
    }
    // It still serves.
    login(p, "secret", |_| {}).unwrap().echo().unwrap();
}
