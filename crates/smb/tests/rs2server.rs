//! The client against rs2's own server in a virtual machine:
//! tools/scripts/lanserver.sh starts one and sets RS2SRV to its port.

use smb::status as st;

mod common;
mod exercise;
use exercise::{exercise, login};

fn port() -> Option<u16> {
    let p = std::env::var("RS2SRV").ok().and_then(|p| p.parse().ok());
    if p.is_none() {
        eprintln!("skipped: RS2SRV not set");
    }
    p
}

#[test]
fn plain() {
    let Some(p) = port() else { return };
    let mut s = login(p, "secret", |_| {}).unwrap();
    assert_eq!(s.dialect(), "SMB 3.1.1");
    exercise(&mut *s, "DATA", "tplain");
}

#[test]
fn encrypted() {
    let Some(p) = port() else { return };
    let mut s = login(p, "secret", |o| o.encrypt = true).unwrap();
    assert!(s.encrypted());
    exercise(&mut *s, "DATA", "tenc");
}

#[test]
fn refusals() {
    let Some(p) = port() else { return };
    assert!(login(p, "wrong", |_| {}).is_err());
    let mut s = login(p, "secret", |_| {}).unwrap();
    // Nobody but administrators: rs2 is none.
    assert_eq!(s.tree_connect("ADMINS").unwrap_err().os2(), st::ERROR_ACCESS_DENIED);
    // Read only.
    let t = s.tree_connect("RO").unwrap().id;
    assert!(s.mkdir(t, "NEWDIR").is_err());
    // The whole of C:, but not the accounts.
    let t = s.tree_connect("WHOLE").unwrap().id;
    let f = s.open(t, "CONFIG.SYS", &smb::OpenArgs::read()).unwrap().file;
    assert!(!s.read(t, f, 0, 100).unwrap().is_empty());
    s.close(t, f).unwrap();
    for p in ["IBMLAN\\ACCOUNTS\\ACCOUNTS.INI", "IBMLAN\\ACCOUNTS", "ibmlan\\accounts.\\accounts.ini", "IBMLAN\\ACCOUNTS \\ACCOUNTS.INI"] {
        assert!(s.open(t, p, &smb::OpenArgs::read()).is_err(), "{p}");
    }
    assert!(s.rename(t, "IBMLAN", "OTHER").is_err());
}
