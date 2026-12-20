//! The client against real Samba servers: tools/samba/matrix.sh starts
//! them, SAMBA=1 runs these tests (they are skipped without it).

use std::net::TcpStream;
use std::time::{Duration, Instant};

use smb::status as st;
use smb::{connect, Credentials, Disposition, Ea, Error, OpenArgs, Options, Session, SetBasic};

mod common;
use common::{HostEnv, Tcp};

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

fn login(port: u16, password: &str, o: impl FnOnce(&mut Options)) -> smb::Result<Box<dyn Session>> {
    let mut opt = Options {
        server: "SAMBA".into(),
        calling: "RS2".into(),
        cred: Credentials { user: "rs2".into(), password: password.into(), domain: "WORKGROUP".into(), workstation: "RS2".into() },
        client_guid: [port as u8 | 1; 16],
        ..Default::default()
    };
    o(&mut opt);
    let t = TcpStream::connect(("127.0.0.1", port)).expect("no Samba: tools/samba/matrix.sh up");
    t.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    t.set_nodelay(true).unwrap();
    connect(Box::new(Tcp(t)), Box::new(HostEnv), &opt)
}

fn rw(d: Disposition) -> OpenArgs {
    OpenArgs { write: true, disposition: d, directory: Some(false), ..OpenArgs::read() }
}

fn exercise(sess: &mut dyn Session, share: &str, dir: &str) {
    let shares = sess.shares().unwrap();
    assert!(shares.iter().any(|x| x.name == "DATA" && x.typ == 0 && x.remark == "Test data"), "{shares:?}");
    assert!(shares.iter().any(|x| x.name == "LASER" && x.typ == 1), "{shares:?}");
    assert_eq!(sess.tree_connect("NOSUCH").unwrap_err().os2(), st::ERROR_BAD_NET_NAME);
    let tid = sess.tree_connect(share).unwrap().id;
    let p = |n: &str| format!("{dir}\\{n}");
    clean(sess, tid, dir);
    sess.mkdir(tid, dir).unwrap();
    assert!(sess.mkdir(tid, dir).is_err());

    // Data of every awkward size, and past the pipeline's window.
    let big: Vec<u8> = (0..5_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
    let t = Instant::now();
    let f = sess.open(tid, &p("big.bin"), &rw(Disposition::OverwriteIf)).unwrap().file;
    let mut off = 0;
    for n in [1, 65535, 65536, 65537, 262_144, 262_145].into_iter().chain(std::iter::repeat(1 << 20)) {
        if off >= big.len() {
            break;
        }
        let end = (off + n).min(big.len());
        assert_eq!(sess.write(tid, f, off as u64, &big[off..end]).unwrap() as usize, end - off);
        off = end;
    }
    sess.flush(tid, f).unwrap();
    assert_eq!(sess.stat(tid, f).unwrap().size, big.len() as u64);
    let written = t.elapsed();
    let mut back = Vec::new();
    loop {
        let d = sess.read(tid, f, back.len() as u64, 1 << 20).unwrap();
        if d.is_empty() {
            break;
        }
        back.extend_from_slice(&d);
    }
    assert!(back == big);
    eprintln!("{} encrypted={}: 5 MB written in {written:?}, read in {:?}", sess.dialect(), sess.encrypted(), t.elapsed() - written);
    assert_eq!(sess.read(tid, f, 4_999_990, 100).unwrap(), &big[4_999_990..]);
    sess.set_size(tid, f, 1000).unwrap();
    assert_eq!(sess.read(tid, f, 0, 70000).unwrap(), &big[..1000]);
    sess.close(tid, f).unwrap();
    assert!(sess.open(tid, &p("big.bin"), &rw(Disposition::Create)).is_err());

    // Names: wildcards, code page characters, errors.
    let f = sess.open(tid, &p("Gr\u{81}\u{e1}e.txt"), &rw(Disposition::Create)).unwrap().file;
    sess.write(tid, f, 0, b"x").unwrap();
    sess.close(tid, f).unwrap();
    let v = sess.list(tid, dir, "*.TXT").unwrap();
    assert_eq!(v.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["Gr\u{81}\u{e1}e.txt"]);
    assert!(sess.list(tid, dir, "*.none").unwrap().is_empty());
    assert_eq!(sess.stat_path(tid, &p("none")).unwrap_err().os2(), st::ERROR_FILE_NOT_FOUND);
    assert_eq!(sess.stat_path(tid, "nodir\\x").unwrap_err().os2(), st::ERROR_PATH_NOT_FOUND);

    // Rename, delete, directories.
    sess.mkdir(tid, &p("sub")).unwrap();
    sess.rename(tid, &p("big.bin"), &p("sub\\moved.bin")).unwrap();
    assert_eq!(sess.rmdir(tid, &p("sub")).unwrap_err().os2(), st::ERROR_DIR_NOT_EMPTY);
    sess.delete(tid, &p("sub\\moved.bin")).unwrap();
    assert_eq!(sess.delete(tid, &p("sub\\moved.bin")).unwrap_err().os2(), st::ERROR_FILE_NOT_FOUND);
    sess.rmdir(tid, &p("sub")).unwrap();

    // Attributes, times, extended attributes.
    let name = p("Gr\u{81}\u{e1}e.txt");
    let then = smb::FILETIME_1970 + 10_000_000 * 86400 * 365 * 20;
    sess.set_basic_path(tid, &name, &SetBasic { attr: Some(smb::attr::READONLY | smb::attr::HIDDEN), written: then, ..Default::default() }).unwrap();
    let a = sess.stat_path(tid, &name).unwrap();
    assert_eq!((a.attr & 3, a.written), (3, then));
    assert!(sess.delete(tid, &name).is_err());
    sess.set_basic_path(tid, &name, &SetBasic { attr: Some(0), ..Default::default() }).unwrap();
    let ea = Ea { flags: 0, name: b".LONGNAME".to_vec(), value: b"\xfd\xff\x05\x00hello".to_vec() };
    sess.set_eas(tid, &name, &[ea.clone()]).unwrap();
    let eas = sess.eas(tid, &name).unwrap();
    assert!(eas.iter().any(|e| e.name.eq_ignore_ascii_case(&ea.name) && e.value == ea.value), "{eas:?}");
    assert!(sess.stat_path(tid, &name).unwrap().ea_size > 0);
    sess.set_eas(tid, &name, &[Ea { value: Vec::new(), ..ea }]).unwrap();
    assert!(sess.eas(tid, &name).unwrap().is_empty());

    let fs = sess.fs_size(tid).unwrap();
    assert!(fs.total_units > 0 && fs.bytes_per_sector > 0);
    sess.echo().unwrap();
    clean(sess, tid, dir);
    sess.tree_disconnect(tid).unwrap();
    sess.logoff().unwrap();
}

/// Remove a directory of files and one level of subdirectories.
fn clean(sess: &mut dyn Session, tid: u32, dir: &str) {
    for e in sess.list(tid, dir, "*").unwrap_or_default() {
        let n = format!("{dir}\\{}", e.name);
        let _ = sess.set_basic_path(tid, &n, &SetBasic { attr: Some(0), ..Default::default() });
        if e.attrs.is_dir() {
            clean(sess, tid, &n);
        } else {
            sess.delete(tid, &n).unwrap();
        }
    }
    let _ = sess.rmdir(tid, dir);
}

#[test]
fn smb311() {
    if !enabled() {
        return;
    }
    let mut s = login(ANY, "Secret1", |_| {}).unwrap();
    assert_eq!(s.dialect(), "SMB 3.1.1");
    assert!(!s.encrypted());
    exercise(&mut *s, "DATA", "t311");
}

#[test]
fn smb311_encrypted_share() {
    if !enabled() {
        return;
    }
    let mut s = login(ANY, "Secret1", |_| {}).unwrap();
    exercise(&mut *s, "CRYPT", "tshare");
}

#[test]
fn smb311_encrypted_session() {
    if !enabled() {
        return;
    }
    let mut s = login(ENCRYPTED, "Secret1", |_| {}).unwrap();
    assert!(s.encrypted());
    exercise(&mut *s, "DATA", "tenc");
    // Our own choice, over the SMB2-only negotiation.
    let mut s = login(ANY, "Secret1", |o| (o.encrypt, o.smb2_only) = (true, true)).unwrap();
    assert!(s.encrypted());
    exercise(&mut *s, "DATA", "tenc");
}

#[test]
fn smb30_signed_and_ccm() {
    if !enabled() {
        return;
    }
    let mut s = login(SMB30, "Secret1", |_| {}).unwrap();
    assert_eq!(s.dialect(), "SMB 3.0");
    exercise(&mut *s, "DATA", "t30");
    let mut s = login(SMB30, "Secret1", |_| {}).unwrap();
    exercise(&mut *s, "CRYPT", "t30c");
}

#[test]
fn smb2_signed() {
    if !enabled() {
        return;
    }
    let mut s = login(SMB21, "Secret1", |_| {}).unwrap();
    assert_eq!(s.dialect(), "SMB 2.1");
    exercise(&mut *s, "DATA", "t21");
    let mut s = login(SMB21, "Secret1", |o| o.max_dialect = 0x0202).unwrap();
    assert_eq!(s.dialect(), "SMB 2.0.2");
    exercise(&mut *s, "DATA", "t202");
}

#[test]
fn refusals() {
    if !enabled() {
        return;
    }
    assert_eq!(login(ANY, "wrong", |_| {}).err().unwrap().os2(), st::ERROR_INVALID_PASSWORD);
    assert!(login(SMB21, "Secret1", |o| o.encrypt = true).is_err());
    let mut s = login(ANY, "Secret1", |_| {}).unwrap();
    let t = s.tree_connect("RO").unwrap().id;
    assert_eq!(s.open(t, "new.txt", &rw(Disposition::Create)).unwrap_err().os2(), st::ERROR_ACCESS_DENIED);
}

#[test]
fn leases_locks_and_sharing() {
    if !enabled() {
        return;
    }
    for (port, share) in [(ANY, "DATA"), (ENCRYPTED, "DATA"), (SMB21, "DATA")] {
        let mut a = login(port, "Secret1", |o| o.client_guid = [1; 16]).unwrap();
        let mut b = login(port, "Secret1", |o| o.client_guid = [2; 16]).unwrap();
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
    let mut s = login(ANY, "Secret1", |_| {}).unwrap();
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
