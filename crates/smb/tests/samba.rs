//! The client against real Samba servers: tools/samba/matrix.sh starts
//! them, SAMBA=1 runs these tests (they are skipped without it).

use std::time::{Duration, Instant};

use smb::status as st;
use smb::{Disposition, Error};

mod common;
mod exercise;
use exercise::{clean, exercise, login, rw};

const ANY: u16 = 4455;
const ENCRYPTED: u16 = 4456;
const SMB30: u16 = 4457;
const SMB21: u16 = 4458;

fn enabled() -> bool {
    let on = std::env::var("SAMBA").is_ok_and(|v| v == "1");
    if !on {
        eprintln!("skipped: SAMBA=1 not set");
    }
    on
}

#[test]
fn smb311() {
    if !enabled() {
        return;
    }
    let mut s = login(ANY, "secret", |_| {}).unwrap();
    assert_eq!(s.dialect(), "SMB 3.1.1");
    assert!(!s.encrypted());
    exercise(&mut *s, "DATA", "t311");
}

#[test]
fn smb311_encrypted_share() {
    if !enabled() {
        return;
    }
    let mut s = login(ANY, "secret", |_| {}).unwrap();
    exercise(&mut *s, "CRYPT", "tshare");
}

#[test]
fn smb311_encrypted_session() {
    if !enabled() {
        return;
    }
    let mut s = login(ENCRYPTED, "secret", |_| {}).unwrap();
    assert!(s.encrypted());
    exercise(&mut *s, "DATA", "tenc");
    // Our own choice, over the SMB2-only negotiation.
    let mut s = login(ANY, "secret", |o| (o.encrypt, o.smb2_only) = (true, true)).unwrap();
    assert!(s.encrypted());
    exercise(&mut *s, "DATA", "tenc");
}

#[test]
fn smb30_signed_and_ccm() {
    if !enabled() {
        return;
    }
    let mut s = login(SMB30, "secret", |_| {}).unwrap();
    assert_eq!(s.dialect(), "SMB 3.0");
    exercise(&mut *s, "DATA", "t30");
    let mut s = login(SMB30, "secret", |_| {}).unwrap();
    exercise(&mut *s, "CRYPT", "t30c");
}

#[test]
fn smb2_signed() {
    if !enabled() {
        return;
    }
    let mut s = login(SMB21, "secret", |_| {}).unwrap();
    assert_eq!(s.dialect(), "SMB 2.1");
    exercise(&mut *s, "DATA", "t21");
    let mut s = login(SMB21, "secret", |o| o.max_dialect = 0x0202).unwrap();
    assert_eq!(s.dialect(), "SMB 2.0.2");
    exercise(&mut *s, "DATA", "t202");
}

#[test]
fn refusals() {
    if !enabled() {
        return;
    }
    assert_eq!(login(ANY, "wrong", |_| {}).err().unwrap().os2(), st::ERROR_INVALID_PASSWORD);
    assert!(login(SMB21, "secret", |o| o.encrypt = true).is_err());
    let mut s = login(ANY, "secret", |_| {}).unwrap();
    let t = s.tree_connect("RO").unwrap().id;
    assert_eq!(s.open(t, "new.txt", &rw(Disposition::Create)).unwrap_err().os2(), st::ERROR_ACCESS_DENIED);
}

#[test]
fn leases_locks_and_sharing() {
    if !enabled() {
        return;
    }
    for (port, share) in [(ANY, "DATA"), (ENCRYPTED, "DATA"), (SMB21, "DATA")] {
        let mut a = login(port, "secret", |o| o.client_guid = [1; 16]).unwrap();
        let mut b = login(port, "secret", |o| o.client_guid = [2; 16]).unwrap();
        let (ta, tb) = (a.tree_connect(share).unwrap().id, b.tree_connect(share).unwrap().id);
        let name = "lease.dat";
        let f = a.open(ta, name, &rw(Disposition::OverwriteIf)).unwrap().file;
        a.write(ta, f, 0, b"first").unwrap();
        a.close(ta, f).unwrap();

        // A read lease, broken by the other's write.
        let key = [9; 16];
        let mut args = rw(Disposition::Open);
        args.lease = Some(key);
        let o = a.open(ta, name, &args).unwrap();
        assert!(o.leased);
        assert_eq!(a.read(ta, o.file, 0, 10).unwrap(), b"first");
        let g = b.open(tb, name, &rw(Disposition::Open)).unwrap().file;
        assert!(a.broken_leases().unwrap().is_empty());
        b.write(tb, g, 0, b"other").unwrap();
        let t = Instant::now();
        let mut broken = Vec::new();
        while broken.is_empty() && t.elapsed() < Duration::from_secs(3) {
            broken = a.broken_leases().unwrap();
        }
        assert_eq!(broken, [key]);
        assert_eq!(a.read(ta, o.file, 0, 10).unwrap(), b"other");

        // Locks.
        a.lock(ta, o.file, 0, 3, false).unwrap();
        assert_eq!(b.lock(tb, g, 2, 4, true).unwrap_err().os2(), st::ERROR_LOCK_VIOLATION);
        assert_eq!(b.read(tb, g, 0, 5).unwrap_err().os2(), st::ERROR_LOCK_VIOLATION);
        b.lock(tb, g, 3, 1 << 40, false).unwrap();
        a.unlock(ta, o.file, 0, 3).unwrap();
        assert!(matches!(a.unlock(ta, o.file, 0, 3), Err(Error::Status(_))));
        b.lock(tb, g, 0, 1, true).unwrap();
        a.lock(ta, o.file, 0, 1, true).unwrap();
        b.close(tb, g).unwrap();
        a.lock(ta, o.file, 3, 1, false).unwrap();
        a.close(ta, o.file).unwrap();

        // Sharing modes.
        let mut deny = rw(Disposition::Open);
        deny.share_write = false;
        let f = a.open(ta, name, &deny).unwrap().file;
        assert_eq!(b.open(tb, name, &rw(Disposition::Open)).unwrap_err().os2(), st::ERROR_SHARING_VIOLATION);
        a.close(ta, f).unwrap();
        a.delete(ta, name).unwrap();
    }
}

#[test]
fn many_files() {
    if !enabled() {
        return;
    }
    let mut s = login(ANY, "secret", |_| {}).unwrap();
    let t = s.tree_connect("DATA").unwrap().id;
    clean(&mut *s, t, "many");
    s.mkdir(t, "many").unwrap();
    for i in 0..1200 {
        let f = s.open(t, &format!("many\\a rather long file name, number {i}"), &rw(Disposition::Create)).unwrap().file;
        s.close(t, f).unwrap();
    }
    assert_eq!(s.list(t, "many", "*").unwrap().len(), 1200);
    clean(&mut *s, t, "many");
}
