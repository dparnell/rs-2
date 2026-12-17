use super::*;
use std::io::{Read, Seek, SeekFrom};

struct FileSrc(std::fs::File);
impl Source for FileSrc {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        self.0.seek(SeekFrom::Start(off)).is_ok() && self.0.read_exact(buf).is_ok()
    }
}

/// CAB_TEST=cabinet[:expected file] decompresses a real cabinet and
/// compares the first file with the expected bytes (macOS tar's output).
#[test]
fn real_cabinet() {
    let Ok(spec) = std::env::var("CAB_TEST") else { return };
    let (cab, want) = match spec.split_once(':') {
        Some((c, w)) => (c.to_string(), Some(w.to_string())),
        None => (spec.clone(), None),
    };
    let mut src = FileSrc(std::fs::File::open(&cab).unwrap());
    let c = Cabinet::open::<()>(&mut src).unwrap();
    eprintln!("{} folders {:?}, {} files", c.folders.len(), c.folders, c.files.len());
    let mut want = want.map(|w| std::fs::File::open(w).unwrap());
    let mut total = 0u64;
    let mut buf = Vec::new();
    c.extract::<String>(&mut src, &mut |i, d| {
        if i == 0 {
            if let Some(w) = want.as_mut() {
                buf.resize(d.len(), 0);
                w.read_exact(&mut buf).map_err(|e| e.to_string())?;
                if buf != d {
                    let at = buf.iter().zip(d).position(|(a, b)| a != b).unwrap();
                    return Err(format!("differs at {}", total + at as u64));
                }
            }
            total += d.len() as u64;
        }
        Ok(())
    })
    .unwrap();
    assert_eq!(total, c.files[0].size as u64);
}

#[test]
fn stored_and_mszip() {
    // A cabinet made by hand: one folder of each kind.
    fn cab(kind: u16, blocks: &[(&[u8], u16)], name: &str, size: u32) -> Vec<u8> {
        let mut v = Vec::new();
        let files_off = 36 + 8;
        let data_off = files_off + 16 + name.len() + 1;
        v.extend_from_slice(b"MSCF");
        v.extend_from_slice(&[0; 4]);
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&[0; 4]);
        v.extend_from_slice(&(files_off as u32).to_le_bytes());
        v.extend_from_slice(&[0; 4]);
        v.extend_from_slice(&[3, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        v.extend_from_slice(&(data_off as u32).to_le_bytes());
        v.extend_from_slice(&(blocks.len() as u16).to_le_bytes());
        v.extend_from_slice(&kind.to_le_bytes());
        v.extend_from_slice(&size.to_le_bytes());
        v.extend_from_slice(&0u32.to_le_bytes());
        v.extend_from_slice(&[0; 8]);
        v.extend_from_slice(name.as_bytes());
        v.push(0);
        for (d, u) in blocks {
            v.extend_from_slice(&[0; 4]);
            v.extend_from_slice(&(d.len() as u16).to_le_bytes());
            v.extend_from_slice(&u.to_le_bytes());
            v.extend_from_slice(d);
        }
        v
    }
    let c = cab(0, &[(b"hello ", 6), (b"world", 5)], "a.txt", 11);
    let mut s: &[u8] = &c;
    let cb = Cabinet::open::<()>(&mut s).unwrap();
    assert_eq!(cb.files[0].name(), "a.txt");
    assert_eq!(cb.read_file::<()>(&mut s, 0).unwrap(), b"hello world");
    // MSZIP: "CK" + a stored deflate block, then one using the first as
    // its dictionary (fixed codes: a match of 5 at distance 6).
    let b1: &[u8] = &[b'C', b'K', 1, 6, 0, 0xf9, 0xff, b'h', b'e', b'l', b'l', b'o', b' '];
    // Fixed-Huffman block: final, type 1; length 5 (code 259), distance 6
    // (code 4, 1 extra bit = 1), end of block.
    let b2 = fixed_block();
    let c = cab(1, &[(b1, 6), (&b2, 5)], "b.txt", 11);
    let mut s: &[u8] = &c;
    let cb = Cabinet::open::<()>(&mut s).unwrap();
    assert_eq!(cb.read_file::<()>(&mut s, 0).unwrap(), b"hello hello");
}

fn fixed_block() -> Vec<u8> {
    // Bits LSB first; Huffman codes MSB first.
    let mut bits: Vec<u8> = Vec::new();
    let mut put = |v: u32, n: u32, msb: bool| {
        for i in 0..n {
            let b = if msb { (v >> (n - 1 - i)) & 1 } else { (v >> i) & 1 };
            bits.push(b as u8);
        }
    };
    put(1, 1, false); // final
    put(1, 2, false); // fixed
    put(259 - 256, 7, true); // length 5
    put(4, 5, true); // distance code 4: 5..6
    put(1, 1, false); // extra bit: 6
    put(0, 7, true); // end of block
    let mut v = vec![b'C', b'K'];
    for ch in bits.chunks(8) {
        v.push(ch.iter().enumerate().fold(0u8, |a, (i, &b)| a | (b << i)));
    }
    v
}

/// Files that share their data, as Microsoft's cabinets keep equal ones.
#[test]
fn shared_data() {
    let data = b"0123456789abcdef";
    let files: [(&str, u32, u32); 5] = [("a", 0, 10), ("b", 0, 10), ("c", 4, 12), ("d", 10, 0), ("e", 12, 4)];
    let at = 36 + 8 + files.len() * 18;
    let mut v = b"MSCF".to_vec();
    v.extend([0; 12]);
    v.extend(44u32.to_le_bytes());
    v.extend([0; 4]);
    v.extend([3, 1, 1, 0, files.len() as u8, 0, 0, 0, 0, 0, 0, 0]);
    v.extend((at as u32).to_le_bytes());
    v.extend([4, 0, 0, 0]); // four blocks, stored
    for (n, off, size) in files {
        v.extend(size.to_le_bytes());
        v.extend(off.to_le_bytes());
        v.extend([0; 8]);
        v.extend(n.as_bytes());
        v.push(0);
    }
    for b in data.chunks(4) {
        v.extend([0, 0, 0, 0, 4, 0, 4, 0]);
        v.extend(b);
    }
    let mut s: &[u8] = &v;
    let c = Cabinet::open::<()>(&mut s).unwrap();
    let mut out: Vec<(usize, Vec<u8>)> = vec![];
    c.extract::<()>(&mut s, &mut |i, d| {
        if out.last().is_none_or(|o| o.0 != i) {
            out.push((i, vec![]));
        }
        out.last_mut().unwrap().1.extend_from_slice(d);
        Ok(())
    })
    .unwrap();
    // Each file once, whole.
    assert_eq!(out.len(), files.len());
    for (i, d) in out {
        let (_, off, size) = files[i];
        assert_eq!(d, &data[off as usize..(off + size) as usize], "file {i}");
    }
}
