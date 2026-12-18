//! The install media: rs2's CD or USB stick, whose system volume is a FAT
//! image (`\C.IMG` on the CD, `\RS2\MODULES\C.IMG` on a stick or the EFI
//! partition), read here through the fat crate; or a directory holding
//! the system's files as they are on a boot drive (another rs2 system, a
//! copy on a network drive).

use alloc::string::String;
use alloc::vec::Vec;

use crate::comp::file_size;

/// The image file as a block device.
pub struct ImageFile {
    h: u32,
    sectors: u64,
    /// Where the volume starts (a partitioned image), in sectors.
    start: u64,
}

impl fat::BlockDevice for ImageFile {
    fn sector_size(&self) -> usize {
        512
    }
    fn sector_count(&self) -> u64 {
        self.sectors - self.start
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> fat::Result<()> {
        let off = (self.start + lba) * 512;
        if off > i32::MAX as u64 {
            return Err(fat::Error::Io);
        }
        let mut at = 0u32;
        if unsafe { os2::DosSetFilePtr(self.h, off as i32, 0, &mut at) } != 0 {
            return Err(fat::Error::Io);
        }
        let mut done = 0usize;
        while done < buf.len() {
            let mut n = 0u32;
            if unsafe { os2::DosRead(self.h, buf[done..].as_mut_ptr(), (buf.len() - done) as u32, &mut n) } != 0 || n == 0 {
                return Err(fat::Error::Io);
            }
            done += n as usize;
        }
        Ok(())
    }
    fn write(&self, _lba: u64, _buf: &[u8]) -> fat::Result<()> {
        Err(fat::Error::Io)
    }
}

impl Drop for ImageFile {
    fn drop(&mut self) {
        unsafe { os2::DosClose(self.h) };
    }
}

pub enum Source {
    Tree(String),
    Image(fat::Volume<ImageFile>),
}

fn z(s: &str) -> Vec<u8> {
    let mut v = s.as_bytes().to_vec();
    v.push(0);
    v
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('\\') { alloc::format!("{dir}{name}") } else { alloc::format!("{dir}\\{name}") }
}

/// The system volume image in `dir`, if it has one.
pub fn image_in(dir: &str) -> Option<String> {
    ["C.IMG", "RS2\\MODULES\\C.IMG"].into_iter().map(|n| join(dir, n)).find(|p| file_size(p).is_some())
}

fn open_image(path: &str) -> Option<fat::Volume<ImageFile>> {
    let size = file_size(path)? as u64;
    let open = |start: u64| -> Option<fat::Volume<ImageFile>> {
        let (mut h, mut act) = (0u32, 0u32);
        // Read-only, deny write.
        if unsafe { os2::DosOpen(z(path).as_ptr(), &mut h, &mut act, 0, 0, 1, 0x20, core::ptr::null_mut()) } != 0 {
            return None;
        }
        fat::Volume::mount(ImageFile { h, sectors: size / 512, start }).ok()
    };
    if let Some(v) = open(0) {
        return Some(v);
    }
    // A partitioned image: the first MBR entry's start.
    let head = first_sector(path)?;
    if head[510] == 0x55 && head[511] == 0xaa {
        let s = u32::from_le_bytes([head[454], head[455], head[456], head[457]]) as u64;
        if s != 0 {
            return open(s);
        }
    }
    None
}

fn first_sector(path: &str) -> Option<Vec<u8>> {
    let (mut h, mut act) = (0u32, 0u32);
    if unsafe { os2::DosOpen(z(path).as_ptr(), &mut h, &mut act, 0, 0, 1, 0x40, core::ptr::null_mut()) } != 0 {
        return None;
    }
    let mut b = alloc::vec![0u8; 512];
    let mut n = 0u32;
    let rc = unsafe { os2::DosRead(h, b.as_mut_ptr(), 512, &mut n) };
    unsafe { os2::DosClose(h) };
    (rc == 0 && n == 512).then_some(b)
}

impl Source {
    /// The media at `dir`: its system volume image if it has one, else
    /// the directory itself. None when neither has rs2's files.
    pub fn open(dir: &str) -> Option<Source> {
        if let Some(img) = image_in(dir) {
            return open_image(&img).map(Source::Image);
        }
        // A tree: it has the system's own files.
        file_size(&join(dir, "OS2\\DLL\\PMWP.DLL")).map(|_| Source::Tree(String::from(dir)))
    }

    /// A file by its path on a boot drive.
    pub fn read(&mut self, path: &str) -> Option<Vec<u8>> {
        match self {
            Source::Tree(dir) => crate::comp::read_file(&join(dir, path)),
            Source::Image(v) => {
                let e = v.lookup(path).ok()?;
                let mut buf = alloc::vec![0u8; e.size as usize];
                let n = v.read(&e, 0, &mut buf).ok()?;
                buf.truncate(n);
                Some(buf)
            }
        }
    }
}

/// Where rs2's install media seems to be: a drive with C.IMG, else one
/// with the system's files that is not the boot drive.
pub fn find() -> Option<String> {
    let (mut cur, mut map) = (0u32, 0u32);
    unsafe { os2::DosQueryCurrentDisk(&mut cur, &mut map) };
    let boot = crate::comp::boot_drive();
    let drives: Vec<u8> = (b'C'..=b'Z').filter(|&d| map & (1 << (d - b'A')) != 0 && d != boot).collect();
    for &d in &drives {
        let root = alloc::format!("{}:\\", d as char);
        if image_in(&root).is_some() {
            return Some(root);
        }
    }
    for &d in &drives {
        let root = alloc::format!("{}:\\", d as char);
        if file_size(&join(&root, "OS2\\DLL\\PMWP.DLL")).is_some() {
            return Some(root);
        }
    }
    None
}
