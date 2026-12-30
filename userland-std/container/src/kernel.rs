//! Rs2Linux (RS2API 740, kernel/src/linux/ctl.rs).

unsafe extern "C" {
    #[link_name = "RS2API.740"]
    fn Rs2Linux(op: u32, pin: *const u8, cin: u32, pout: *mut u8, cout: u32, actual: *mut u32) -> u32;
}

/// A Linux error number, or (negative) an OS/2 one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Errno(pub i32);

impl std::fmt::Display for Errno {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let s = match self.0 {
            1 => "operation not permitted",
            2 => "no such file or directory",
            3 => "no such container, or it does not run",
            4 => "interrupted",
            8 => "not an x86-64 Linux program",
            12 => "out of memory",
            13 => "permission denied",
            16 => "in use",
            17 => "the name is in use",
            20 => "not a directory",
            21 => "is a directory",
            22 => "invalid argument",
            28 => "no room left on the drive",
            30 => "read-only file system",
            95 => "not for a container with --rm",
            71 => "damaged layer",
            116 => "its image or its files are not there any more, or damaged",
            n if n < 0 => return write!(f, "OS/2 error {}", -n),
            n => return write!(f, "Linux error {n}"),
        };
        f.write_str(s)
    }
}

pub fn call(op: u32, input: &[u8], room: usize) -> Result<Vec<u8>, Errno> {
    let mut out = vec![0u8; room];
    let mut n = 0u32;
    let r = unsafe { Rs2Linux(op, input.as_ptr(), input.len() as u32, out.as_mut_ptr(), room as u32, &mut n) };
    match r {
        0 => {
            out.truncate(n as usize);
            Ok(out)
        }
        0x4c00..=0x4fff => Err(Errno((r - 0x4c00) as i32)),
        r => Err(Errno(-(r as i32))),
    }
}

/// Words, then bytes.
pub fn words(w: &[u32], rest: &[u8]) -> Vec<u8> {
    let mut b: Vec<u8> = w.iter().flat_map(|v| v.to_le_bytes()).collect();
    b.extend_from_slice(rest);
    b
}

pub fn word(r: Result<Vec<u8>, Errno>) -> Result<u32, Errno> {
    r.map(|b| b.get(..4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap())))
}

pub fn text(op: u32, input: &[u8]) -> Result<String, Errno> {
    call(op, input, 1 << 20).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// A row of records (kind, length, bytes).
#[derive(Default)]
pub struct Records(pub Vec<u8>);

impl Records {
    pub fn add(&mut self, kind: u8, d: &[u8]) {
        self.0.push(kind);
        self.0.extend_from_slice(&(d.len() as u32).to_le_bytes());
        self.0.extend_from_slice(d);
    }
}
