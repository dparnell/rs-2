//! A whole session with a server, whichever it is: Samba (samba.rs) or
//! rs2's own (crates/smbsrv/tests/client.rs).

use std::net::TcpStream;
use std::time::{Duration, Instant};

use smb::status as st;
use smb::{connect, Credentials, Disposition, Ea, OpenArgs, Options, Session, SetBasic};

use crate::common::{HostEnv, Tcp};

pub fn login(port: u16, password: &str, o: impl FnOnce(&mut Options)) -> smb::Result<Box<dyn Session>> {
    let mut opt = Options {
        server: "SAMBA".into(),
        calling: "RS2".into(),
        cred: Credentials { user: "rs2".into(), password: password.into(), domain: "WORKGROUP".into(), workstation: "RS2".into() },
        client_guid: [port as u8 | 1; 16],
        ..Default::default()
    };
    o(&mut opt);
    let t = TcpStream::connect(("127.0.0.1", port)).expect("no server (Samba: tools/samba/matrix.sh up)");
    t.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    t.set_nodelay(true).unwrap();
    connect(Box::new(Tcp(t)), Box::new(HostEnv), &opt)
}

pub fn rw(d: Disposition) -> OpenArgs {
    OpenArgs { write: true, disposition: d, directory: Some(false), ..OpenArgs::read() }
}

pub fn exercise(sess: &mut dyn Session, share: &str, dir: &str) {
    let shares = sess.shares().unwrap();
    assert!(shares.iter().any(|x| x.name == "DATA" && x.typ == 0 && x.remark == "Test data"), "{shares:?}");
    assert!(shares.iter().any(|x| x.name == "LPT" && x.typ == 1), "{shares:?}");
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
pub fn clean(sess: &mut dyn Session, tid: u32, dir: &str) {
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
