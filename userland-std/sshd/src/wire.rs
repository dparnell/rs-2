//! SSH's data types (RFC 4251, section 5), and base64 for key files.

/// What a message holds, read from the front. `None`: it ends too early.
pub struct Rd<'a>(pub &'a [u8]);

impl<'a> Rd<'a> {
    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    pub fn bool(&mut self) -> Option<bool> {
        self.u8().map(|b| b != 0)
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_be_bytes(b.try_into().unwrap()))
    }
    pub fn u64(&mut self) -> Option<u64> {
        self.take(8).map(|b| u64::from_be_bytes(b.try_into().unwrap()))
    }
    pub fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    pub fn text(&mut self) -> Option<String> {
        self.bytes().map(|b| String::from_utf8_lossy(b).into_owned())
    }
}

/// A message being put together.
#[derive(Default, Clone)]
pub struct Wr(pub Vec<u8>);

impl Wr {
    pub fn new(kind: u8) -> Wr {
        Wr(vec![kind])
    }
    pub fn u8(mut self, v: u8) -> Wr {
        self.0.push(v);
        self
    }
    pub fn bool(self, v: bool) -> Wr {
        self.u8(v as u8)
    }
    pub fn u32(mut self, v: u32) -> Wr {
        self.0.extend(v.to_be_bytes());
        self
    }
    pub fn u64(mut self, v: u64) -> Wr {
        self.0.extend(v.to_be_bytes());
        self
    }
    pub fn raw(mut self, b: &[u8]) -> Wr {
        self.0.extend(b);
        self
    }
    pub fn bytes(self, b: &[u8]) -> Wr {
        self.u32(b.len() as u32).raw(b)
    }
    pub fn text(self, s: &str) -> Wr {
        self.bytes(s.as_bytes())
    }
    /// A positive number of any length, most significant byte first.
    pub fn mpint(self, b: &[u8]) -> Wr {
        let b = &b[b.iter().position(|&x| x != 0).unwrap_or(b.len())..];
        if b.first().is_some_and(|x| x & 0x80 != 0) {
            self.u32(b.len() as u32 + 1).u8(0).raw(b)
        } else {
            self.bytes(b)
        }
    }
}

pub fn base64(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in s.trim_end_matches('=').bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}
