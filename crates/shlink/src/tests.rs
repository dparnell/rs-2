use super::*;
use alloc::vec;

#[test]
fn round_trip() {
    let l = Link {
        path: b"C:\\Program Files\\Borland\\Delphi7\\Bin\\delphi32.exe".to_vec(),
        args: b"-np".to_vec(),
        dir: b"C:\\Program Files\\Borland\\Delphi7\\Bin".to_vec(),
        desc: b"Delphi 7 \x80".to_vec(),
        icon: b"C:\\x.ico".to_vec(),
        icon_index: 2,
        show: 3,
        hotkey: 0x0641,
    };
    let b = build(&l);
    assert_eq!(&b[..4], &[0x4c, 0, 0, 0]);
    assert_eq!(parse(&b), Some(l));
    assert_eq!(parse(b"not a shortcut at all, though long enough to look at it"), None);
}

#[test]
fn windows_style() {
    // An ID list, a LinkInfo with the Unicode offsets, a relative path,
    // and an environment block, as Windows writes them.
    let mut v = vec![0x4c, 0, 0, 0];
    v.extend_from_slice(&CLSID_SHELLLINK);
    v.extend_from_slice(&(HAS_ID_LIST | HAS_LINK_INFO | HAS_RELATIVE_PATH | IS_UNICODE).to_le_bytes());
    v.extend_from_slice(&[0; 0x4c - 24]);
    v.extend_from_slice(&[4, 0, 2, 0, 0, 0]); // ID list: 4 bytes, an empty list (2 bytes of 0) + pad
    let wpath: Vec<u8> = "D:\\Tools\\é.exe\0".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let head = 0x24usize;
    let base_off = head;
    let ubase = base_off + 4;
    let usuffix = ubase + wpath.len();
    let size = usuffix + 2;
    for x in [size, head, 1, 0, base_off, 0, base_off + 3, ubase, usuffix] {
        v.extend_from_slice(&(x as u32).to_le_bytes());
    }
    v.extend_from_slice(b"D:\\\0");
    v.extend_from_slice(&wpath);
    v.extend_from_slice(&[0, 0]);
    let rel: Vec<u16> = "..\\x.exe".encode_utf16().collect();
    v.extend_from_slice(&(rel.len() as u16).to_le_bytes());
    for c in rel {
        v.extend_from_slice(&c.to_le_bytes());
    }
    v.extend_from_slice(&0u32.to_le_bytes());
    let l = parse(&v).unwrap();
    assert_eq!(l.path, b"D:\\Tools\\\xe9.exe");
}

#[test]
fn environment_names() {
    let e = |n: &[u8]| (n.eq_ignore_ascii_case(b"windir")).then(|| b"D:\\WINDOWS".to_vec());
    assert_eq!(expand(b"%windir%\\notepad.exe", e), b"D:\\WINDOWS\\notepad.exe");
    assert_eq!(expand(b"%none%\\a 100%", e), b"%none%\\a 100%");
}

#[test]
fn windows_directory() {
    assert_eq!(expand_env(b"%SystemRoot%\\x", |_| None, b'C'), b"C:\\WIN32\\x");
    assert_eq!(expand_env(b"%systemroot%\\x", |n| (n == b"WINDIR").then(|| b"D:\\W".to_vec()), b'C'), b"D:\\W\\x");
}
