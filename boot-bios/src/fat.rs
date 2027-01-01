//! Read-only FAT12/16/32, 8.3 names only: what the loader needs from the
//! boot partition (`\RS2\KERNEL`, `\RS2\CMDLINE`, `\RS2\MODULES\*`).

use crate::Disk;

#[derive(Clone, Copy)]
pub struct Entry {
    pub name: [u8; 11],
    pub attr: u8,
    pub cluster: u32,
    pub size: u32,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.attr & 0x10 != 0
    }

    /// "NAME.EXT".
    pub fn display(&self, out: &mut [u8; 32]) -> usize {
        let mut n = 0;
        for &c in self.name[..8].iter().take_while(|&&c| c != b' ') {
            out[n] = c;
            n += 1;
        }
        if self.name[8] != b' ' {
            out[n] = b'.';
            n += 1;
            for &c in self.name[8..].iter().take_while(|&&c| c != b' ') {
                out[n] = c;
                n += 1;
            }
        }
        n
    }
}

pub struct Fat<'a> {
    disk: &'a Disk,
    /// Byte offsets on the disk.
    fat_off: u64,
    root_off: u64,
    data_off: u64,
    root_entries: u32,
    root_cluster: u32,
    cluster_bytes: u64,
    bits: u8,
}

fn le16(b: &[u8], o: usize) -> u32 {
    u16::from_le_bytes([b[o], b[o + 1]]) as u32
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// One cached sector of the FAT.
static mut FAT_CACHE: (u64, [u8; 512]) = (u64::MAX, [0; 512]);

/// `path` component as an 8.3 directory name.
fn name83(s: &str) -> Option<[u8; 11]> {
    let mut n = [b' '; 11];
    let (base, ext) = match s.rfind('.') {
        Some(i) => (&s[..i], &s[i + 1..]),
        None => (s, ""),
    };
    if base.is_empty() || base.len() > 8 || ext.len() > 3 {
        return None;
    }
    for (i, c) in base.bytes().enumerate() {
        n[i] = c.to_ascii_uppercase();
    }
    for (i, c) in ext.bytes().enumerate() {
        n[8 + i] = c.to_ascii_uppercase();
    }
    Some(n)
}

impl<'a> Fat<'a> {
    /// The FAT file system of the partition at byte `base`, if it is one.
    pub fn open(disk: &'a Disk, base: u64) -> Option<Self> {
        let mut b = [0u8; 512];
        disk.read(base, b.as_mut_ptr(), 512);
        if b[510] != 0x55 || b[511] != 0xaa {
            return None;
        }
        let bps = le16(&b, 11);
        let spc = b[13] as u32;
        if !matches!(bps, 512 | 1024 | 2048 | 4096) || spc == 0 || !spc.is_power_of_two() {
            return None;
        }
        let reserved = le16(&b, 14);
        let nfats = b[16] as u32;
        let root_entries = le16(&b, 17);
        let total = if le16(&b, 19) != 0 { le16(&b, 19) } else { le32(&b, 32) };
        let fat_size = if le16(&b, 22) != 0 { le16(&b, 22) } else { le32(&b, 36) };
        if nfats == 0 || fat_size == 0 || reserved == 0 {
            return None;
        }
        let root_secs = (root_entries * 32).div_ceil(bps);
        let data_sec = reserved + nfats * fat_size + root_secs;
        if total <= data_sec {
            return None;
        }
        let clusters = (total - data_sec) / spc;
        let bits = if clusters < 4085 {
            12
        } else if clusters < 65525 {
            16
        } else {
            32
        };
        let bps = bps as u64;
        Some(Fat {
            disk,
            fat_off: base + reserved as u64 * bps,
            root_off: base + (reserved + nfats * fat_size) as u64 * bps,
            data_off: base + data_sec as u64 * bps,
            root_entries,
            root_cluster: if bits == 32 { le32(&b, 44) } else { 0 },
            cluster_bytes: spc as u64 * bps,
            bits,
        })
    }

    fn fat_byte(&self, off: u64) -> u8 {
        let at = self.fat_off + off;
        let sector = at / 512;
        unsafe {
            let c = &mut *core::ptr::addr_of_mut!(FAT_CACHE);
            if c.0 != sector {
                self.disk.read(sector * 512, c.1.as_mut_ptr(), 512);
                c.0 = sector;
            }
            c.1[(at % 512) as usize]
        }
    }

    /// The cluster after `c`, None at the end of the chain.
    fn next(&self, c: u32) -> Option<u32> {
        let n = match self.bits {
            12 => {
                let off = c as u64 + c as u64 / 2;
                let v = self.fat_byte(off) as u32 | (self.fat_byte(off + 1) as u32) << 8;
                let v = if c & 1 != 0 { v >> 4 } else { v & 0xfff };
                if v >= 0xff7 { return None }
                v
            }
            16 => {
                let off = c as u64 * 2;
                let v = self.fat_byte(off) as u32 | (self.fat_byte(off + 1) as u32) << 8;
                if v >= 0xfff7 { return None }
                v
            }
            _ => {
                let off = c as u64 * 4;
                let v = (0..4).fold(0u32, |v, i| v | (self.fat_byte(off + i) as u32) << (8 * i)) & 0x0fff_ffff;
                if v >= 0x0fff_fff7 { return None }
                v
            }
        };
        (n >= 2).then_some(n)
    }

    fn cluster_off(&self, c: u32) -> u64 {
        self.data_off + (c as u64 - 2) * self.cluster_bytes
    }

    /// Call `f` for each entry of the directory starting at `cluster` (0:
    /// the root); stop when it returns true.
    fn each(&self, cluster: u32, mut f: impl FnMut(&Entry) -> bool) {
        let mut sector = [0u8; 512];
        let mut visit = |off: u64, len: u64, f: &mut dyn FnMut(&Entry) -> bool| -> bool {
            let mut at = 0;
            while at < len {
                self.disk.read(off + at, sector.as_mut_ptr(), 512);
                for e in sector.chunks(32) {
                    if e[0] == 0 {
                        return true;
                    }
                    if e[0] == 0xe5 || e[11] == 0x0f || e[11] & 0x08 != 0 {
                        continue;
                    }
                    let mut name = [0u8; 11];
                    name.copy_from_slice(&e[..11]);
                    let ent = Entry { name, attr: e[11], cluster: le16(e, 26) | le16(e, 20) << 16, size: le32(e, 28) };
                    if f(&ent) {
                        return true;
                    }
                }
                at += 512;
            }
            false
        };
        let mut c = if cluster == 0 { self.root_cluster } else { cluster };
        if c == 0 {
            visit(self.root_off, self.root_entries as u64 * 32, &mut f);
            return;
        }
        loop {
            if visit(self.cluster_off(c), self.cluster_bytes, &mut f) {
                return;
            }
            match self.next(c) {
                Some(n) => c = n,
                None => return,
            }
        }
    }

    /// Call `f` for each file (not directory) of the directory `dir`.
    pub fn list(&self, dir: &Entry, mut f: impl FnMut(&Entry)) {
        self.each(dir.cluster, |e| {
            if !e.is_dir() {
                f(e);
            }
            false
        });
    }

    /// Look up `path` ("RS2\\KERNEL"), case-insensitively.
    pub fn find(&self, path: &str) -> Option<Entry> {
        let mut cur = Entry { name: [b' '; 11], attr: 0x10, cluster: 0, size: 0 };
        for part in path.split(['\\', '/']).filter(|p| !p.is_empty()) {
            if !cur.is_dir() {
                return None;
            }
            let want = name83(part)?;
            let mut found = None;
            self.each(cur.cluster, |e| {
                if e.name == want {
                    found = Some(*e);
                    true
                } else {
                    false
                }
            });
            cur = found?;
        }
        Some(cur)
    }

    /// The kernel, under any of its names.
    pub fn kernel(&self) -> Option<Entry> {
        bootinfo::KERNEL_NAMES.iter().find_map(|n| self.find(n))
    }

    /// Read the whole file into `dst` (room for `e.size` bytes).
    pub fn read(&self, e: &Entry, dst: *mut u8) {
        let mut left = e.size as u64;
        let mut c = e.cluster;
        let mut at = 0u64;
        while left > 0 && c >= 2 {
            // A run of consecutive clusters in one read.
            let start = c;
            let mut n = 1u64;
            let mut next = self.next(c);
            while n * self.cluster_bytes < left && next == Some(c + 1) {
                c += 1;
                n += 1;
                next = self.next(c);
            }
            let len = (n * self.cluster_bytes).min(left);
            self.disk.read(self.cluster_off(start), unsafe { dst.add(at as usize) }, len as usize);
            at += len;
            left -= len;
            match next {
                Some(x) => c = x,
                None => break,
            }
        }
    }
}
