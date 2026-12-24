//! DosFSCtl and DosFSAttach: requests routed to a file system driver by
//! file handle, path or FSD name.
//!
//! rs2's file systems are built into the kernel: the generic functions
//! (FSCTL_ERROR_INFO, FSCTL_MAX_EASIZE, FSCTL_GET_NEXT_ROUTE_NAME) are
//! answered here, and so are the HPFS cache controls of CACHE.EXE, which
//! act on the block cache of all volumes (fs/cache.rs). There is no JFS:
//! routing to it fails with ERROR_INVALID_FSD_NAME, so CACHEJFS,
//! DEFRAGFS, EXTENDFS and CLRBBLKS report that no JFS drive is mounted.
//! Other FSD-private functions (0x8000 and up) get ERROR_INVALID_FUNCTION,
//! what an FSD without the function returns.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::{err, Ctx};
use crate::fs::{FileSystem, Handle};

const ERROR_INVALID_FSD_NAME: u32 = 252;
const ERROR_ALREADY_ASSIGNED: u32 = 85;

const FSCTL_HANDLE: u32 = 1;
const FSCTL_PATHNAME: u32 = 2;
const FSCTL_FSDNAME: u32 = 3;

const FSCTL_ERROR_INFO: u32 = 1;
const FSCTL_MAX_EASIZE: u32 = 2;
const FSCTL_GET_NEXT_ROUTE_NAME: u32 = 3;
const FSCTL_DAEMON_QUERY: u32 = 4;

/// HPFS cache controls (CACHE.EXE): stop lazy writing, set and get the
/// cache parameters (a 26-byte block).
const HPFS_LAZY_STOP: u32 = 0x9001;
const HPFS_CACHE_SET: u32 = 0x9002;
const HPFS_CACHE_GET: u32 = 0x9003;

/// rs2's own: `CACHE -STATS:RESET` and `-STATS:SHOW` (fs/iostat.rs).
const RS2_IOSTAT_RESET: u32 = 0x9f00;
const RS2_IOSTAT_SHOW: u32 = 0x9f01;
/// rs2's own, routed by path: the image file a drive is (fs/image.rs), as
/// a NUL-terminated path; ERROR_INVALID_DRIVE for other drives.
const RS2_IMAGE_PATH: u32 = 0x9f02;

/// The file system names a request can be routed to (FSCTL_FSDNAME),
/// as DosQueryFSAttach reports them.
const FSD_NAMES: &[&str] = &["FAT", "HPFS", "CDFS"];

fn fs_name(fs: &Arc<dyn FileSystem>) -> String {
    String::from(fs.name()).to_ascii_uppercase()
}

/// Find the file system a request goes to.
fn route(c: &Ctx, method: u32, proute: u32, hfile: u32) -> Result<String, u32> {
    match method {
        FSCTL_HANDLE => match super::file::get(c, hfile) {
            Some(Handle::File(f)) => crate::fs::fs_of(&f.path).map(|fs| fs_name(&fs)),
            Some(Handle::Drive(_)) => Ok(String::from("FAT")),
            Some(_) => Err(err::INVALID_FUNCTION), // devices and pipes have no FSD
            None => Err(err::INVALID_HANDLE),
        },
        FSCTL_PATHNAME => {
            let path = c.read_str(proute, 260).ok_or(err::INVALID_ADDRESS)?;
            let p = super::file::resolve(c, &path)?;
            crate::fs::fs_of(&p).map(|fs| fs_name(&fs))
        }
        FSCTL_FSDNAME => {
            let name = c.read_str(proute, 64).ok_or(err::INVALID_ADDRESS)?.to_ascii_uppercase();
            if FSD_NAMES.contains(&name.as_str()) {
                Ok(name)
            } else {
                Err(ERROR_INVALID_FSD_NAME)
            }
        }
        _ => Err(err::INVALID_LEVEL),
    }
}

/// The caller's buffers: data, its size, where its length goes; same for
/// the parameters. 16-bit callers have USHORT lengths.
struct Io {
    data: u32,
    cb_data: u32,
    pcb_data: u32,
    parm: u32,
    cb_parm: u32,
    pcb_parm: u32,
    short: bool,
}

impl Io {
    fn set_len(&self, c: &Ctx, at: u32, n: u32) {
        if at != 0 {
            if self.short { c.write_u16(at, n as u16) } else { c.write_u32(at, n) };
        }
    }

    fn reply(&self, c: &Ctx, data: &[u8]) -> u32 {
        self.set_len(c, self.pcb_data, data.len() as u32);
        if (data.len() as u32) > self.cb_data {
            return err::BUFFER_OVERFLOW;
        }
        if !data.is_empty() && !c.write(self.data, data) {
            return err::INVALID_ADDRESS;
        }
        0
    }
}

fn fsctl(c: &Ctx, io: &Io, func: u32, method: u32, proute: u32, hfile: u32) -> u32 {
    if func == FSCTL_GET_NEXT_ROUTE_NAME {
        // ROUTENAMEBUF in the data buffer: handle in, next handle and name out.
        let h = c.read_u32(io.data).unwrap_or(0) as usize;
        let Some(name) = FSD_NAMES.get(h) else { return err::NO_MORE_ITEMS };
        let mut b = Vec::new();
        b.extend_from_slice(&(h as u32 + 1).to_le_bytes());
        b.extend_from_slice(name.as_bytes());
        b.push(0);
        return io.reply(c, &b);
    }
    let fsd = match route(c, method, proute, hfile) {
        Ok(n) => n,
        Err(e) => return e,
    };
    match func {
        FSCTL_ERROR_INFO => {
            // The FSD's text for an error code in the parameters: rs2's
            // file systems use only the system's messages.
            let _ = (io.parm, io.cb_parm);
            io.set_len(c, io.pcb_parm, 0);
            io.reply(c, &[0])
        }
        FSCTL_MAX_EASIZE => {
            // EASIZEBUF { USHORT cbMaxEASize; ULONG cbMaxEAListSize }.
            let (one, list): (u16, u32) = match fsd.as_str() {
                "CDFS" => (0, 0),
                _ => (65535, 65536),
            };
            let mut b = Vec::new();
            b.extend_from_slice(&one.to_le_bytes());
            b.extend_from_slice(&list.to_le_bytes());
            io.reply(c, &b)
        }
        FSCTL_DAEMON_QUERY => {
            // No FSD daemon threads to start.
            io.reply(c, &[0, 0, 0, 0])
        }
        RS2_IOSTAT_RESET => {
            crate::fs::iostat::reset();
            0
        }
        RS2_IMAGE_PATH if method == FSCTL_PATHNAME => {
            let drive = c.read_str(proute, 260).and_then(|p| super::file::resolve(c, &p).ok()).map(|p| p.drive);
            match drive.and_then(crate::fs::image::path_of) {
                Some(p) => io.reply(c, &super::os2_bytes(&p).into_iter().chain([0]).collect::<Vec<u8>>()),
                None => err::INVALID_DRIVE,
            }
        }
        RS2_IOSTAT_SHOW => {
            crate::fs::iostat::show();
            0
        }
        HPFS_LAZY_STOP if fsd == "HPFS" => {
            crate::fs::cache::set_lazy(false);
            0
        }
        HPFS_CACHE_SET if fsd == "HPFS" => {
            let Some(b) = c.read_vec(io.parm, io.cb_parm.min(26)) else { return err::INVALID_ADDRESS };
            if b.len() < 12 {
                return err::INVALID_PARAMETER;
            }
            let g = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
            crate::fs::cache::set_times((g(0), g(4), g(8)));
            // IBM's HPFS has CACHE.EXE's threads as its lazy writers; here
            // the count in the block turns the kernel's on again.
            if b.len() >= 22 && u16::from_le_bytes([b[20], b[21]]) != 0 {
                crate::fs::cache::set_lazy(true);
            }
            0
        }
        HPFS_CACHE_GET if fsd == "HPFS" => {
            // DiskIdle, MaxAge, BufferIdle (ms), WriteCache (the size of
            // write that goes past the cache, bytes), DirtyMax, cache
            // buffers (2 KB), lazy writers, read-ahead workers, daemons.
            let (idle, age, bidle) = crate::fs::cache::times();
            let (dirty_max, buffers) = crate::fs::cache::sizes();
            let lazy = crate::fs::cache::lazy_on() as u16;
            let mut b = Vec::new();
            for v in [idle, age, bidle, 65536] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            for v in [dirty_max, buffers, lazy, 1, lazy] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            io.reply(c, &b)
        }
        _ => {
            log_once(c, &fsd, func, io);
            err::INVALID_FUNCTION
        }
    }
}

static SEEN: crate::sync::SpinLock<Vec<(String, u32)>> = crate::sync::SpinLock::new(Vec::new());

fn log_once(c: &Ctx, fsd: &str, func: u32, io: &Io) {
    let new = {
        let mut s = SEEN.lock();
        let new = !s.iter().any(|(n, f)| n == fsd && *f == func);
        if new {
            s.push((String::from(fsd), func));
        }
        new
    };
    if new {
        let parm = c.read_vec(io.parm, io.cb_parm.min(16)).unwrap_or_default();
        crate::println!(
            "[DosFSCtl {:#x} for {} from {} (data {} bytes, parameters {:02x?}): not supported]",
            func, fsd, c.process.exe().name, io.cb_data, parm
        );
    }
}

/// DosFSCtl(pData, cbData, pcbData, pParms, cbParms, pcbParms, function,
/// pszRoute, hFile, method)
pub fn dos_fsctl(c: &mut Ctx) -> u32 {
    let io = Io {
        data: c.arg(0),
        cb_data: c.arg(1),
        pcb_data: c.arg(2),
        parm: c.arg(3),
        cb_parm: c.arg(4),
        pcb_parm: c.arg(5),
        short: false,
    };
    fsctl(c, &io, c.arg(6), c.arg(9), c.arg(7), c.arg(8))
}

/// 16-bit DosFSCtl(pData, cbData, pcbData, pParms, cbParms, pcbParms,
/// function, pszRoute, hFile, method, reserved)
pub fn dos16_fsctl(c: &mut Ctx) -> u32 {
    let io = Io {
        data: c.ptr(0),
        cb_data: c.arg(1),
        pcb_data: c.ptr(2),
        parm: c.ptr(3),
        cb_parm: c.arg(4),
        pcb_parm: c.ptr(5),
        short: true,
    };
    let (func, proute, hfile, method) = (c.arg(6), c.ptr(7), c.arg(8), c.arg(9));
    fsctl(c, &io, func, method, proute, hfile)
}

/// DosFSAttach(pszDevice, pszFilesystem, pData, cbData, flag). What can be
/// attached is a CD or DVD image: a free drive letter, the file system
/// CDFS and the image file's path as the data (fs/image.rs). Other
/// installable file systems and remote drives need an FSD, which rs2 does
/// not load. Detaching works for images only, not for built-in drives.
pub fn dos_fs_attach(c: &mut Ctx) -> u32 {
    let (pdev, pfs, pdata, cb, flag) =
        if c.is16 { (c.ptr(0), c.ptr(1), c.ptr(2), c.arg(3), c.arg(4)) } else { (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4)) };
    let Some(dev) = c.read_str(pdev, 260) else { return err::INVALID_ADDRESS };
    let fsd = c.read_str(pfs, 64).unwrap_or_default().to_ascii_uppercase();
    let letter = match dev.as_bytes() {
        [d, b':'] if d.is_ascii_alphabetic() => Some(d.to_ascii_uppercase() - b'A'),
        _ => None,
    };
    match flag {
        0 => {
            // FS_ATTACH
            if letter.is_some_and(|d| crate::fs::drive_map() & 1 << d != 0) {
                return ERROR_ALREADY_ASSIGNED;
            }
            if !FSD_NAMES.contains(&fsd.as_str()) {
                return ERROR_INVALID_FSD_NAME;
            }
            let Some(d) = letter.filter(|_| fsd == "CDFS" && pdata != 0 && cb != 0) else { return err::NOT_SUPPORTED };
            let Some(path) = c.read_str(pdata, cb.min(260) as usize) else { return err::INVALID_ADDRESS };
            super::file::resolve(c, &path).and_then(|p| crate::fs::image::attach(d, p)).err().unwrap_or(0)
        }
        // FS_DETACH
        1 => letter.ok_or(err::INVALID_DRIVE).and_then(crate::fs::image::detach).err().unwrap_or(0),
        2 | 3 => err::NOT_SUPPORTED, // spooler devices
        _ => err::INVALID_LEVEL,
    }
}
