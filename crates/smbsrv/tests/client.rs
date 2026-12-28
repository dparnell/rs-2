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
    assert!(o.leased);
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

#[test]
fn leases() {
    let wait = |s: &mut dyn smb::Session, want: &[[u8; 16]]| {
        // Long enough for a break that should not come, too.
        let (t, mut got) = (std::time::Instant::now(), Vec::new());
        while t.elapsed().as_millis() < if want.is_empty() { 60 } else { 2000 } && (got.len() < want.len() || want.is_empty()) {
            got.extend(s.broken_leases().unwrap());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        got.sort();
        assert_eq!(got, want);
    };
    for (max, encrypt) in [(0x0202, false), (0x0210, false), (0x0300, true), (0x0311, false), (0x0311, true)] {
        let p = server(&format!("lease{max}{encrypt}"), Options { max_dialect: max, ..Default::default() });
        let mut a = login(p, "secret", |o| (o.client_guid, o.encrypt) = ([1; 16], encrypt)).unwrap();
        let mut b = login(p, "secret", |o| (o.client_guid, o.encrypt) = ([2; 16], encrypt)).unwrap();
        let (ta, tb) = (a.tree_connect("DATA").unwrap().id, b.tree_connect("DATA").unwrap().id);
        let with = |k: u8| OpenArgs { lease: Some([k; 16]), ..rw(Disposition::OpenIf) };
        let o = a.open(ta, "f.dat", &with(1)).unwrap();
        // SMB 2.0.2 has none.
        assert_eq!(o.leased, max >= 0x0210);
        if !o.leased {
            continue;
        }
        let f = o.file;
        // Not its own writes, by whichever of its handles.
        let f2 = a.open(ta, "F.DAT", &with(1)).unwrap();
        assert!(f2.leased);
        a.write(ta, f, 0, &[1; 1000]).unwrap();
        a.set_size(ta, f2.file, 2000).unwrap();
        a.lock(ta, f, 0, 10, false).unwrap();
        a.unlock(ta, f, 0, 10).unwrap();
        wait(&mut *a, &[]);
        // A key is one file's.
        assert!(!a.open(ta, "other.dat", &with(1)).unwrap().leased);
        // Another client may read; what it writes ends the lease, once.
        let o = b.open(tb, "f.dat", &with(2)).unwrap();
        assert!(o.leased && o.attrs.size == 2000);
        b.read(tb, o.file, 0, 10).unwrap();
        wait(&mut *a, &[]);
        b.write(tb, o.file, 5, b"x").unwrap();
        b.write(tb, o.file, 6, b"y").unwrap();
        wait(&mut *a, &[[1; 16]]);
        wait(&mut *b, &[]);
        // Opened again: a new one. The other's goes when this one writes.
        let f3 = a.open(ta, "f.dat", &with(1)).unwrap();
        assert!(f3.leased);
        a.write(ta, f3.file, 0, b"z").unwrap();
        wait(&mut *b, &[[2; 16]]);
        // A lock and a new size end it, and none is given beside a lock.
        b.lock(tb, o.file, 0, 1, false).unwrap();
        wait(&mut *a, &[[1; 16]]);
        assert!(!a.open(ta, "f.dat", &with(1)).unwrap().leased);
        b.unlock(tb, o.file, 0, 1).unwrap();
        assert!(a.open(ta, "f.dat", &with(1)).unwrap().leased);
        b.set_size(tb, o.file, 3).unwrap();
        wait(&mut *a, &[[1; 16]]);
        // Another handle of the same client without the key counts as
        // another's.
        assert!(a.open(ta, "f.dat", &with(1)).unwrap().leased);
        let plain = a.open(ta, "f.dat", &rw(Disposition::Open)).unwrap().file;
        a.write(ta, plain, 0, b"w").unwrap();
        wait(&mut *a, &[[1; 16]]);
        // Closed: nobody is told any more.
        let g = a.open(ta, "g.dat", &with(3)).unwrap();
        assert!(g.leased);
        a.close(ta, g.file).unwrap();
        let h = b.open(tb, "g.dat", &rw(Disposition::Open)).unwrap().file;
        b.write(tb, h, 0, b"1").unwrap();
        wait(&mut *a, &[]);
        a.echo().unwrap();
        // A lease given again is every open's of that key: the file open
        // before keeps it when the later one is closed.
        let old = a.open(ta, "h.dat", &with(4)).unwrap();
        let h = b.open(tb, "h.dat", &rw(Disposition::Open)).unwrap().file;
        b.write(tb, h, 0, b"1").unwrap();
        wait(&mut *a, &[[4; 16]]);
        let new = a.open(ta, "h.dat", &with(4)).unwrap();
        assert!(old.leased && new.leased);
        a.write(ta, old.file, 0, b"2").unwrap();
        wait(&mut *a, &[]);
        a.close(ta, new.file).unwrap();
        b.write(tb, h, 0, b"3").unwrap();
        wait(&mut *a, &[[4; 16]]);
        // So is one that could not be given at first.
        b.lock(tb, h, 0, 1, false).unwrap();
        let old = a.open(ta, "i.dat", &with(5)).unwrap();
        let i = b.open(tb, "i.dat", &rw(Disposition::Open)).unwrap().file;
        b.lock(tb, i, 0, 1, false).unwrap();
        wait(&mut *a, &[[5; 16]]);
        a.close(ta, old.file).unwrap();
        let old = a.open(ta, "i.dat", &with(5)).unwrap();
        b.unlock(tb, i, 0, 1).unwrap();
        let new = a.open(ta, "i.dat", &with(5)).unwrap();
        assert!(!old.leased && new.leased);
        a.close(ta, new.file).unwrap();
        b.write(tb, i, 0, b"4").unwrap();
        wait(&mut *a, &[[5; 16]]);
    }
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
