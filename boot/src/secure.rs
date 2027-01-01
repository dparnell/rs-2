//! Secure Boot (docs/SECURE-BOOT.md). The firmware starts Ubuntu's shim,
//! which Microsoft signed, and shim starts this loader, signed with the
//! user's own key. From there on it is up to the loader: with Secure Boot
//! on it runs nothing but what `\RS2\SECURE.LST` lists, a list signed with
//! the key of rs2's kernel modules (`RS2_MODULE_KEY`, built in here).
//!
//! The list: 64 bytes of Ed25519 signature, then the signed text, `HEADER`
//! and a line "SHA-256 NAME" for each file. With Secure Boot off nothing is
//! checked, and no list is needed.

use core::alloc::{GlobalAlloc, Layout};
use core::ffi::c_void;
use core::ptr;

use crate::efi::*;
use crate::{Dir, bs, read_file, st};

/// Names what is signed, so that no other signature of the key fits.
const HEADER: &[u8] = b"rs2 secure boot 1\n";
const LIST: &str = "\\RS2\\SECURE.LST";
/// Where shim found this loader.
const SELF: &str = "\\EFI\\BOOT\\GRUBX64.EFI";

/// What shim asks of a program it starts: whose it is and its generation
/// (<https://github.com/rhboot/shim/blob/main/SBAT.md>).
#[used]
#[unsafe(link_section = ".sbat")]
static SBAT: [u8; 168] = *b"sbat,1,SBAT Version,sbat,1,https://github.com/rhboot/shim/blob/main/SBAT.md\n\
rs2,1,rs2,rs2-boot,0.1.0,https://github.com/rhboot/shim/blob/main/SBAT.md#self-built-binary\n";

/// rs2crypto wants an allocator: the firmware's pool.
struct Pool;

unsafe impl GlobalAlloc for Pool {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let mut p = ptr::null_mut();
        // (The pool aligns to 8.)
        if l.align() > 8 || (bs().allocate_pool)(memtype::LOADER_DATA, l.size(), &mut p) != SUCCESS {
            return ptr::null_mut();
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, _: Layout) {
        (bs().free_pool)(p);
    }
}

#[global_allocator]
static POOL: Pool = Pool;

/// Whether the firmware enforces Secure Boot.
fn enforced() -> bool {
    const GLOBAL: Guid = Guid(0x8be4_df61, 0x93ca, 0x11d2, [0xaa, 0x0d, 0x00, 0xe0, 0x98, 0x03, 0x2b, 0x8c]);
    let mut name = [0u16; 11];
    for (d, s) in name.iter_mut().zip("SecureBoot".bytes()) {
        *d = s.into();
    }
    let (mut value, mut size, mut attributes) = (0u8, 1usize, 0u32);
    let get = unsafe { (*st().runtime_services).get_variable };
    match get(name.as_ptr(), &GLOBAL, &mut attributes, &mut size, &mut value) {
        SUCCESS => value != 0,
        // A PC from before Secure Boot.
        NOT_FOUND => false,
        s => panic!("Secure Boot: on or off? status {s:#x}"),
    }
}

fn hex<const N: usize>(h: &[u8]) -> Option<[u8; N]> {
    let nib = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut k = [0u8; N];
    if h.len() != 2 * N {
        return None;
    }
    for (b, h) in k.iter_mut().zip(h.chunks(2)) {
        *b = nib(h[0])? << 4 | nib(h[1])?;
    }
    Some(k)
}

/// Shim halts the PC at ExitBootServices unless the program it started has
/// asked it to check something, which it takes as the sign of a loader that
/// passes Secure Boot on. This loader does, by its own list, which shim
/// could not check; so shim is asked about this loader's own file.
fn tell_shim(root: &Dir) {
    /// SHIM_LOCK. Shim is built with the System V calling convention.
    #[repr(C)]
    struct ShimLock {
        verify: unsafe extern "sysv64" fn(*const u8, u32) -> Status,
    }
    const SHIM_LOCK: Guid = Guid(0x605d_ab50, 0xe046, 0x4300, [0xab, 0xb6, 0x3d, 0xd8, 0x10, 0xdd, 0x8b, 0x23]);
    let mut lock: *mut c_void = ptr::null_mut();
    if (bs().locate_protocol)(&SHIM_LOCK, ptr::null_mut(), &mut lock) != SUCCESS {
        // Started by the firmware itself, with a key of its own.
        return;
    }
    let me = root.open(SELF).expect("Secure Boot: this loader's own file is missing");
    let (base, len) = read_file(me);
    let status = unsafe { ((*(lock as *const ShimLock)).verify)(base as *const u8, len as u32) };
    crate::free_pages(base, (len as usize).div_ceil(4096).max(1));
    if status != SUCCESS {
        panic!("Secure Boot: shim does not accept {SELF}: status {status:#x}");
    }
}

/// The signed list, or that there is nothing to check.
pub struct Checks {
    list: Option<&'static [u8]>,
    /// The lines that were asked for.
    seen: u64,
}

impl Checks {
    pub fn start(root: &Dir) -> Checks {
        if !enforced() {
            return Checks { list: None, seen: 0 };
        }
        tell_shim(root);
        let key: [u8; 32] = option_env!("RS2_MODULE_KEY").and_then(|k| hex(k.as_bytes())).expect("Secure Boot: this loader was built without a key");
        let f = root.open(LIST).expect("Secure Boot is on, and \\RS2\\SECURE.LST is missing");
        // Stays in memory until the kernel takes over.
        let (base, len) = read_file(f);
        let all = unsafe { core::slice::from_raw_parts(base as *const u8, len as usize) };
        let (sig, text) = all.split_first_chunk::<64>().expect("Secure Boot: SECURE.LST is too short");
        if !rs2crypto::ed25519::verify(&key, text, sig) {
            panic!("Secure Boot: the signature of SECURE.LST is wrong");
        }
        let list = text.strip_prefix(HEADER).expect("Secure Boot: SECURE.LST is of another version");
        println!("  Secure Boot is on: checking every file");
        Checks { list: Some(list), seen: 0 }
    }

    /// Stop unless the file `name` is on the list with these contents.
    pub fn check(&mut self, name: &str, base: u64, len: u64) {
        let Some(list) = self.list else { return };
        let data = unsafe { core::slice::from_raw_parts(base as *const u8, len as usize) };
        let mut h = rs2crypto::sha256::Sha256::new();
        h.add(data);
        let sum = h.end();
        for (i, line) in lines(list).enumerate() {
            if line.get(65..).is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes())) {
                if hex(&line[..64]) != Some(sum) {
                    panic!("Secure Boot: {name} is not the file that was signed");
                }
                self.seen |= 1 << i;
                return;
            }
        }
        panic!("Secure Boot: {name} is not on the list of signed files");
    }

    /// Stop if a file of the list was not there.
    pub fn finish(self) {
        let Some(list) = self.list else { return };
        for (i, line) in lines(list).enumerate() {
            if self.seen & 1 << i == 0 {
                panic!("Secure Boot: {} is missing", line.get(65..).and_then(|n| core::str::from_utf8(n).ok()).unwrap_or("a file"));
            }
        }
        println!("  Secure Boot: {} files are as they were signed", self.seen.count_ones());
    }
}

/// (At most 64: `seen` has a bit for each.)
fn lines(list: &[u8]) -> impl Iterator<Item = &[u8]> {
    list.split(|&b| b == b'\n').filter(|l| !l.is_empty()).inspect({
        let mut n = 0;
        move |_| {
            n += 1;
            assert!(n <= 64, "Secure Boot: SECURE.LST is too long");
        }
    })
}
