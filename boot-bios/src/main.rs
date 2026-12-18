//! rs2 BIOS loader: the UEFI loader's (`boot/`) work on a machine without
//! UEFI (or with UEFI's legacy BIOS mode, CSM).
//!
//! `stub.S` gets it loaded (from an El Torito entry of the live disc, or
//! from a disk's MBR code), switches to long mode with the first 4 GB
//! identity mapped and calls [`rust_main`], which uses the BIOS through
//! `bios_call` (back to real mode for one interrupt) to:
//! - find the boot partition, the FAT partition holding `\RS2\KERNEL`
//!   (GPT first, then MBR; the live disc's hybrid GPT is read through its
//!   2048-byte sectors the same way),
//! - load the kernel, `\RS2\CMDLINE`, `\RS2\MODULES\*` and the modules
//!   `\RS2\MODULES.LOC` places on the disc beside the boot volume,
//! - take the memory map from INT 15h E820, a VBE linear framebuffer and
//!   the ACPI RSDP from the BIOS areas,
//! and hands the kernel the same `BootInfo` the UEFI loader does.
//!
//! Started from a Boot Manager partition's boot sector it is rs2's Boot
//! Manager first (`bootmgr.rs`): the menu, then rs2 from the partition
//! chosen, or another system's boot sector.

#![no_std]
#![no_main]

extern crate alloc;

mod bootmgr;
mod fat;

use core::fmt::{self, Write};
use core::ptr;

use bootinfo::{BootDevice, BootInfo, Framebuffer, MemoryKind, MemoryRegion, Module, KERNEL_BASE, PHYS_MAP_BASE};

core::arch::global_asm!(include_str!("stub.S"), options(att_syntax));

// ---- BIOS calls ----

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Regs {
    pub eax: u32,
    pub ebx: u32,
    pub ecx: u32,
    pub edx: u32,
    pub esi: u32,
    pub edi: u32,
    pub ebp: u32,
    pub ds: u16,
    pub es: u16,
    pub flags: u16,
    _pad: u16,
}

unsafe extern "C" {
    static mut REGS: Regs;
    fn bios_call(n: u32);
    /// Back to real mode for good: the boot sector at 0x7C00 with DL =
    /// `drive` and DS:SI = the partition table entry at 0x7BE.
    fn chain_boot(drive: u32) -> !;
    /// The loader's first sector on the disk (stage 1, byte 8).
    static self_lba: u64;
}

/// INT `n` in real mode with `r`; the registers after it.
pub fn int(n: u8, r: Regs) -> Regs {
    unsafe {
        ptr::write_volatile(ptr::addr_of_mut!(REGS), r);
        bios_call(n as u32);
        ptr::read_volatile(ptr::addr_of!(REGS))
    }
}

const CARRY: u16 = 1;
const ZERO: u16 = 0x40;

/// Low-memory buffers for BIOS calls (real-mode addresses).
const DAP: usize = 0x540;
const E820_BUF: usize = 0x560;
const VBE_INFO: usize = 0x600;
const MODE_INFO: usize = 0x800;
const EDID: usize = 0x900;
const BOUNCE: usize = 0x60000;
const BOUNCE_LEN: usize = 0x10000;

// ---- Console: COM1 and the VGA text screen ----

fn outb(port: u16, v: u8) {
    unsafe { core::arch::asm!("out dx, al", in("dx") port, in("al") v, options(nomem, nostack)) };
}

fn inb(port: u16) -> u8 {
    let v: u8;
    unsafe { core::arch::asm!("in al, dx", out("al") v, in("dx") port, options(nomem, nostack)) };
    v
}

static mut VGA_ON: bool = true;
static mut ROW: usize = 0;
static mut COL: usize = 0;

fn serial(b: u8) {
    for _ in 0..100_000 {
        if inb(0x3fd) & 0x20 != 0 {
            break;
        }
    }
    outb(0x3f8, b);
}

fn vga(b: u8) {
    unsafe {
        if !VGA_ON {
            return;
        }
        let screen = 0xb8000 as *mut u16;
        if b == b'\n' {
            COL = 0;
            ROW += 1;
        } else {
            screen.add(ROW * 80 + COL).write_volatile(0x0700 | b as u16);
            COL += 1;
            if COL == 80 {
                COL = 0;
                ROW += 1;
            }
        }
        if ROW == 25 {
            ptr::copy(screen.add(80), screen, 80 * 24);
            for i in 0..80 {
                screen.add(24 * 80 + i).write_volatile(0x0720);
            }
            ROW = 24;
        }
    }
}

struct Console;

impl Write for Console {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for b in s.bytes() {
            if b == b'\n' {
                serial(b'\r');
            }
            serial(b);
            vga(b);
        }
        Ok(())
    }
}

macro_rules! println {
    ($($arg:tt)*) => {{
        let _ = writeln!(Console, $($arg)*);
    }};
}

macro_rules! print {
    ($($arg:tt)*) => {{
        let _ = write!(Console, $($arg)*);
    }};
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("rs2 loader panic: {info}");
    loop {
        unsafe { core::arch::asm!("cli; hlt") };
    }
}

// ---- Memory ----

#[derive(Clone, Copy, Default)]
struct E820 {
    start: u64,
    len: u64,
    ty: u32,
}

static mut MAP: [E820; 128] = [E820 { start: 0, len: 0, ty: 0 }; 128];
static mut MAP_N: usize = 0;

fn map() -> &'static [E820] {
    unsafe { &(&*ptr::addr_of!(MAP))[..MAP_N] }
}

/// The BIOS memory map (INT 15h E820), sorted.
fn read_e820() {
    let mut cont = 0;
    let mut n = 0;
    loop {
        let buf = E820_BUF as *mut u8;
        unsafe {
            ptr::write_bytes(buf, 0, 24);
            // ACPI 3 attributes: "valid" unless the BIOS says otherwise.
            (buf.add(20) as *mut u32).write_volatile(1);
        }
        let r = int(0x15, Regs { eax: 0xe820, ebx: cont, ecx: 24, edx: 0x534d_4150, edi: E820_BUF as u32, ..Default::default() });
        if r.flags & CARRY != 0 || r.eax != 0x534d_4150 {
            break;
        }
        let (start, len, ty, attr) = unsafe {
            (
                (buf as *const u64).read_volatile(),
                (buf.add(8) as *const u64).read_volatile(),
                (buf.add(16) as *const u32).read_volatile(),
                (buf.add(20) as *const u32).read_volatile(),
            )
        };
        if len > 0 && !(r.ecx >= 24 && attr & 1 == 0) && n < 128 {
            unsafe { (*ptr::addr_of_mut!(MAP))[n] = E820 { start, len, ty } };
            n += 1;
        }
        cont = r.ebx;
        if cont == 0 {
            break;
        }
    }
    if n == 0 {
        panic!("the BIOS gave no memory map (INT 15h E820)");
    }
    let m = unsafe { &mut (&mut *ptr::addr_of_mut!(MAP))[..n] };
    for i in 1..n {
        let mut j = i;
        while j > 0 && m[j - 1].start > m[j].start {
            m.swap(j - 1, j);
            j -= 1;
        }
    }
    unsafe { MAP_N = n };
}

/// Free RAM between 1 MB and 4 GB (what the loader's page tables map),
/// taken from the bottom.
static mut FREE: [(u64, u64); 128] = [(0, 0); 128];
static mut FREE_N: usize = 0;

fn init_free() {
    let mut n = 0;
    for e in map() {
        if e.ty != 1 {
            continue;
        }
        let start = e.start.max(0x10_0000).next_multiple_of(4096);
        let end = (e.start + e.len).min(1 << 32) & !0xfff;
        if start < end {
            unsafe { (*ptr::addr_of_mut!(FREE))[n] = (start, end) };
            n += 1;
        }
    }
    unsafe { FREE_N = n };
}

/// Pages the kernel keeps, as in the UEFI loader.
static mut KEPT: [(u64, u64); 256] = [(0, 0); 256];
static mut KEPT_N: usize = 0;

fn kept() -> &'static mut [(u64, u64)] {
    unsafe { &mut (&mut *ptr::addr_of_mut!(KEPT))[..KEPT_N] }
}

fn keep(start: u64, len: u64) {
    for r in kept().iter_mut() {
        if r.0 + r.1 == start {
            r.1 += len;
            return;
        }
    }
    unsafe {
        if KEPT_N == (*ptr::addr_of!(KEPT)).len() {
            panic!("too many separate allocations");
        }
        (*ptr::addr_of_mut!(KEPT))[KEPT_N] = (start, len);
        KEPT_N += 1;
    }
}

/// Pages from `alloc_pages` the kernel need not keep (their memory is free
/// for it; the loader does not reuse it).
fn free_pages(start: u64, count: usize) {
    let (a, b) = (start, start + count as u64 * 4096);
    if let Some(i) = kept().iter().position(|r| r.0 <= a && b <= r.0 + r.1) {
        let r = kept()[i];
        kept()[i] = (r.0, a - r.0);
        if r.0 + r.1 > b {
            keep(b, r.0 + r.1 - b);
        }
    }
}

/// Zeroed pages the kernel keeps.
fn alloc_pages(count: usize) -> u64 {
    let need = count as u64 * 4096;
    let free = unsafe { &mut (&mut *ptr::addr_of_mut!(FREE))[..FREE_N] };
    let Some(r) = free.iter_mut().find(|r| r.1 - r.0 >= need) else {
        panic!("out of memory below 4 GB ({count} pages wanted)");
    };
    let addr = r.0;
    r.0 += need;
    unsafe { ptr::write_bytes(addr as *mut u8, 0, need as usize) };
    keep(addr, need);
    addr
}

/// The heap (the Boot Manager's partition tables and names): pages from
/// `alloc_pages`, never given back.
struct Heap;

static mut HEAP: (u64, u64) = (0, 0);

unsafe impl core::alloc::GlobalAlloc for Heap {
    unsafe fn alloc(&self, l: core::alloc::Layout) -> *mut u8 {
        unsafe {
            let (mut at, mut end) = HEAP;
            at = at.next_multiple_of(l.align() as u64);
            if at + l.size() as u64 > end {
                let pages = (l.size() + l.align()).div_ceil(4096).max(16);
                at = alloc_pages(pages);
                end = at + pages as u64 * 4096;
                at = at.next_multiple_of(l.align() as u64);
            }
            HEAP = (at + l.size() as u64, end);
            at as *mut u8
        }
    }
    unsafe fn dealloc(&self, _: *mut u8, _: core::alloc::Layout) {}
}

#[global_allocator]
static ALLOC: Heap = Heap;

// ---- Disk ----

pub struct Disk {
    drive: u8,
    /// Bytes per sector: 512, or 2048 for a CD.
    ss: u64,
}

impl Disk {
    /// `count` sectors from `lba` into the bounce buffer.
    fn read_sectors(&self, lba: u64, count: u64) {
        for _ in 0..4 {
            unsafe {
                let d = DAP as *mut u8;
                d.write_volatile(16);
                d.add(1).write_volatile(0);
                (d.add(2) as *mut u16).write_volatile(count as u16);
                (d.add(4) as *mut u16).write_volatile((BOUNCE & 0xf) as u16);
                (d.add(6) as *mut u16).write_volatile((BOUNCE >> 4) as u16);
                (d.add(8) as *mut u64).write_volatile(lba);
            }
            let r = int(0x13, Regs { eax: 0x4200, edx: self.drive as u32, esi: DAP as u32, ..Default::default() });
            if r.flags & CARRY == 0 {
                return;
            }
            int(0x13, Regs { eax: 0, edx: self.drive as u32, ..Default::default() });
        }
        panic!("disk {:#x}: cannot read sector {lba}", self.drive);
    }

    /// 512-byte sectors from `lba` into `buf`; false on errors.
    pub fn try_read(&self, lba: u64, buf: &mut [u8]) -> bool {
        let n = (buf.len() / 512).min(BOUNCE_LEN / 512);
        if n == 0 || !self.transfer(lba, n as u64, 0x4200) {
            return false;
        }
        unsafe { ptr::copy_nonoverlapping(BOUNCE as *const u8, buf.as_mut_ptr(), n * 512) };
        n * 512 == buf.len() || self.try_read(lba + n as u64, &mut buf[n * 512..])
    }

    /// 512-byte sectors from `buf` to `lba`; false on errors.
    pub fn write(&self, lba: u64, buf: &[u8]) -> bool {
        let n = (buf.len() / 512).min(BOUNCE_LEN / 512);
        unsafe { ptr::copy_nonoverlapping(buf.as_ptr(), BOUNCE as *mut u8, n * 512) };
        if n == 0 || !self.transfer(lba, n as u64, 0x4300) {
            return false;
        }
        n * 512 == buf.len() || self.write(lba + n as u64, &buf[n * 512..])
    }

    /// INT 13h function `ax` (42h read, 43h write) on the bounce buffer.
    fn transfer(&self, lba: u64, count: u64, ax: u32) -> bool {
        for _ in 0..3 {
            unsafe {
                let d = DAP as *mut u8;
                d.write_volatile(16);
                d.add(1).write_volatile(0);
                (d.add(2) as *mut u16).write_volatile(count as u16);
                (d.add(4) as *mut u16).write_volatile((BOUNCE & 0xf) as u16);
                (d.add(6) as *mut u16).write_volatile((BOUNCE >> 4) as u16);
                (d.add(8) as *mut u64).write_volatile(lba);
            }
            let r = int(0x13, Regs { eax: ax, edx: self.drive as u32, esi: DAP as u32, ..Default::default() });
            if r.flags & CARRY == 0 {
                return true;
            }
            int(0x13, Regs { eax: 0, edx: self.drive as u32, ..Default::default() });
        }
        false
    }

    /// The disk's size in 512-byte sectors (EDD), None if there is no
    /// such disk.
    pub fn sectors(&self) -> Option<u64> {
        let buf = 0x500 as *mut u8;
        unsafe {
            ptr::write_bytes(buf, 0, 0x1e);
            (buf as *mut u16).write_volatile(0x1e);
        }
        let r = int(0x13, Regs { eax: 0x4800, edx: self.drive as u32, esi: 0x500, ..Default::default() });
        if r.flags & CARRY != 0 {
            return None;
        }
        let (n, ss) = unsafe { ((buf.add(0x10) as *const u64).read_unaligned(), (buf.add(0x18) as *const u16).read_unaligned()) };
        (ss == 512 && n > 0).then_some(n)
    }

    /// `len` bytes from byte `off` of the disk to `dst`.
    pub fn read(&self, mut off: u64, mut dst: *mut u8, mut len: usize) {
        let max = (BOUNCE_LEN as u64 / self.ss).min(127);
        while len > 0 {
            let lba = off / self.ss;
            let skip = (off % self.ss) as usize;
            let n = ((skip + len) as u64).div_ceil(self.ss).min(max);
            self.read_sectors(lba, n);
            let got = (n as usize * self.ss as usize - skip).min(len);
            unsafe {
                ptr::copy_nonoverlapping((BOUNCE + skip) as *const u8, dst, got);
                dst = dst.add(got);
            }
            off += got as u64;
            len -= got;
        }
    }
}

/// A partition that may hold the boot files.
#[derive(Clone, Copy, Default)]
struct Part {
    /// 512-byte sectors.
    start: u64,
    count: u64,
    index: u32,
    sig: [u8; 16],
    sig_type: u8,
}

const GPT_ESP: [u8; 16] = [0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b];
const GPT_BASIC_DATA: [u8; 16] = [0xa2, 0xa0, 0xd0, 0xeb, 0xe5, 0xb9, 0x33, 0x44, 0x87, 0xc0, 0x68, 0xb6, 0xb7, 0x26, 0x99, 0xc7];

/// The disk's partitions that can be FAT, EFI system partitions first.
fn partitions(disk: &Disk, out: &mut [Part; 16]) -> usize {
    let mut s = [0u8; 1024];
    disk.read(0, s.as_mut_ptr(), 1024);
    let mut n = 0;
    if &s[512..520] == b"EFI PART" {
        let h = &s[512..];
        let lba = u64::from_le_bytes(h[72..80].try_into().unwrap());
        let count = u32::from_le_bytes(h[80..84].try_into().unwrap()).min(128) as usize;
        let size = u32::from_le_bytes(h[84..88].try_into().unwrap()) as usize;
        if (128..=512).contains(&size) {
            let mut e = [0u8; 512];
            for pass in 0..2 {
                for i in 0..count {
                    let off = lba * 512 + (i * size) as u64;
                    disk.read(off, e.as_mut_ptr(), size);
                    let ty: [u8; 16] = e[..16].try_into().unwrap();
                    let wanted = if pass == 0 { ty == GPT_ESP } else { ty == GPT_BASIC_DATA };
                    if !wanted || n == out.len() {
                        continue;
                    }
                    let start = u64::from_le_bytes(e[32..40].try_into().unwrap());
                    let end = u64::from_le_bytes(e[40..48].try_into().unwrap());
                    out[n] = Part { start, count: end + 1 - start, index: i as u32 + 1, sig: e[16..32].try_into().unwrap(), sig_type: 2 };
                    n += 1;
                }
            }
            if n > 0 {
                return n;
            }
        }
    }
    if s[510] == 0x55 && s[511] == 0xaa {
        for pass in 0..2 {
            for i in 0..4 {
                let e = &s[446 + 16 * i..462 + 16 * i];
                let fat = matches!(e[4], 0x01 | 0x04 | 0x06 | 0x0b | 0x0c | 0x0e);
                if !(if pass == 0 { e[4] == 0xef } else { fat }) {
                    continue;
                }
                let mut sig = [0u8; 16];
                sig[..4].copy_from_slice(&s[440..444]);
                out[n] = Part {
                    start: u32::from_le_bytes(e[8..12].try_into().unwrap()) as u64,
                    count: u32::from_le_bytes(e[12..16].try_into().unwrap()) as u64,
                    index: i as u32 + 1,
                    sig,
                    sig_type: 1,
                };
                n += 1;
            }
        }
    }
    n
}

// ---- ELF ----

struct Kernel {
    entry: u64,
    phys: u64,
    vbase: u64,
    len: u64,
}

fn load_elf(image: &[u8]) -> Kernel {
    let rd16 = |o: usize| u16::from_le_bytes([image[o], image[o + 1]]);
    let rd32 = |o: usize| u32::from_le_bytes(image[o..o + 4].try_into().unwrap());
    let rd64 = |o: usize| u64::from_le_bytes(image[o..o + 8].try_into().unwrap());
    assert!(&image[..4] == b"\x7fELF" && image[4] == 2, "kernel is not ELF64");
    let entry = rd64(0x18);
    let phoff = rd64(0x20) as usize;
    let phentsize = rd16(0x36) as usize;
    let phnum = rd16(0x38) as usize;
    let (mut lo, mut hi) = (u64::MAX, 0u64);
    for i in 0..phnum {
        let ph = phoff + i * phentsize;
        if rd32(ph) != 1 {
            continue;
        }
        let va = rd64(ph + 0x10);
        let memsz = rd64(ph + 0x28);
        lo = lo.min(va & !0xfff);
        hi = hi.max((va + memsz + 0xfff) & !0xfff);
    }
    assert!(lo >= KERNEL_BASE && hi > lo, "kernel has bad load addresses");
    let len = hi - lo;
    let phys = alloc_pages((len / 4096) as usize);
    for i in 0..phnum {
        let ph = phoff + i * phentsize;
        if rd32(ph) != 1 {
            continue;
        }
        let off = rd64(ph + 0x08) as usize;
        let va = rd64(ph + 0x10);
        let filesz = rd64(ph + 0x20) as usize;
        unsafe { ptr::copy_nonoverlapping(image.as_ptr().add(off), (phys + (va - lo)) as *mut u8, filesz) };
    }
    Kernel { entry, phys, vbase: lo, len }
}

// ---- Paging (as the UEFI loader) ----

const PRESENT: u64 = 1;
const WRITABLE: u64 = 2;
const HUGE: u64 = 1 << 7;

unsafe fn table(entry: *mut u64) -> *mut u64 {
    unsafe {
        if *entry & PRESENT == 0 {
            *entry = alloc_pages(1) | PRESENT | WRITABLE;
        }
        (*entry & 0x000f_ffff_ffff_f000) as *mut u64
    }
}

fn build_page_tables(kernel: &Kernel, phys_top: u64) -> u64 {
    let pml4 = alloc_pages(1) as *mut u64;
    unsafe {
        let gigs = phys_top.div_ceil(1 << 30);
        for g in 0..gigs {
            let pml4_i = (g / 512) as usize;
            let high = table(pml4.add(256 + pml4_i));
            *pml4.add(pml4_i) = *pml4.add(256 + pml4_i);
            let pd = table(high.add((g % 512) as usize));
            for m in 0..512u64 {
                *pd.add(m as usize) = ((g << 30) | (m << 21)) | PRESENT | WRITABLE | HUGE;
            }
        }
        for off in (0..kernel.len).step_by(4096) {
            let va = kernel.vbase + off;
            let pdpt = table(pml4.add(((va >> 39) & 511) as usize));
            let pd = table(pdpt.add(((va >> 30) & 511) as usize));
            let pt = table(pd.add(((va >> 21) & 511) as usize));
            *pt.add(((va >> 12) & 511) as usize) = (kernel.phys + off) | PRESENT | WRITABLE;
        }
    }
    pml4 as u64
}

// ---- Firmware tables and video ----

/// The ACPI RSDP: in the first KB of the EBDA or in E0000-FFFFF.
fn find_rsdp() -> u64 {
    let check = |a: usize| unsafe {
        let p = a as *const u8;
        core::slice::from_raw_parts(p, 8) == b"RSD PTR " && (0..20).fold(0u8, |s, i| s.wrapping_add(*p.add(i))) == 0
    };
    let ebda = unsafe { ((0x40e as *const u16).read_volatile() as usize) << 4 };
    if (0x80000..0xa0000).contains(&ebda) {
        if let Some(a) = (ebda..ebda + 1024).step_by(16).find(|&a| check(a)) {
            return a as u64;
        }
    }
    (0xe0000..0x100000).step_by(16).find(|&a| check(a)).map_or(0, |a| a as u64)
}

fn hypervisor() -> bool {
    core::arch::x86_64::__cpuid(1).ecx & (1 << 31) != 0
}

fn rd16(a: usize) -> u32 {
    unsafe { (a as *const u16).read_unaligned() as u32 }
}

/// The monitor's own resolution from its EDID (VBE/DDC), if the BIOS
/// can read it.
fn edid_size() -> Option<(u32, u32)> {
    let r = int(0x10, Regs { eax: 0x4f15, ebx: 1, edi: EDID as u32, ..Default::default() });
    if r.eax & 0xffff != 0x004f {
        return None;
    }
    let b = unsafe { core::slice::from_raw_parts(EDID as *const u8, 128) };
    if b[..8] != [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0] {
        return None;
    }
    let d = &b[54..72];
    let w = d[2] as u32 | ((d[4] as u32 & 0xf0) << 4);
    let h = d[5] as u32 | ((d[7] as u32 & 0xf0) << 4);
    (w > 0 && h > 0).then_some((w, h))
}

/// A VBE linear-framebuffer mode with 32-bit pixels: `want` (`video=`),
/// else 1024x768 in a virtual machine and the monitor's own resolution
/// (EDID) on real hardware, else 1024x768, else the largest.
fn setup_framebuffer(want: Option<(u32, u32)>, diag: bool) -> Framebuffer {
    let none = Framebuffer { base: 0, size: 0, width: 0, height: 0, stride: 0, format: 0 };
    unsafe { ptr::copy_nonoverlapping(b"VBE2".as_ptr(), VBE_INFO as *mut u8, 4) };
    let r = int(0x10, Regs { eax: 0x4f00, edi: VBE_INFO as u32, ..Default::default() });
    if r.eax & 0xffff != 0x004f || unsafe { core::slice::from_raw_parts(VBE_INFO as *const u8, 4) } != b"VESA" {
        println!("  no VESA BIOS extensions: no graphics");
        return none;
    }
    let version = rd16(VBE_INFO + 4);
    let list = (rd16(VBE_INFO + 16) << 4) as usize + rd16(VBE_INFO + 14) as usize;
    let mut modes = [0u16; 256];
    let mut n = 0;
    while n < modes.len() {
        let m = rd16(list + 2 * n) as u16;
        if m == 0xffff {
            break;
        }
        modes[n] = m;
        n += 1;
    }
    #[derive(Clone, Copy)]
    struct M {
        mode: u16,
        w: u32,
        h: u32,
        pitch: u32,
        base: u32,
        format: u32,
    }
    let mut good = [M { mode: 0, w: 0, h: 0, pitch: 0, base: 0, format: 0 }; 256];
    let mut g = 0;
    for &mode in &modes[..n] {
        let r = int(0x10, Regs { eax: 0x4f01, ecx: mode as u32, edi: MODE_INFO as u32, ..Default::default() });
        if r.eax & 0xffff != 0x004f {
            continue;
        }
        let b = unsafe { core::slice::from_raw_parts(MODE_INFO as *const u8, 256) };
        let attr = rd16(MODE_INFO);
        let (w, h, bpp, model) = (rd16(MODE_INFO + 0x12), rd16(MODE_INFO + 0x14), b[0x19], b[0x1b]);
        let (red, blue) = (b[0x20], b[0x24]);
        let base = u32::from_le_bytes(b[0x28..0x2c].try_into().unwrap());
        let pitch = if version >= 0x300 { rd16(MODE_INFO + 0x32) } else { rd16(MODE_INFO + 0x10) };
        if diag {
            println!("    mode {mode:#x}: {w}x{h}x{bpp} attr {attr:#x} model {model} red@{red} blue@{blue} at {base:#x}");
        }
        if attr & 0x91 != 0x91 || bpp != 32 || model != 6 || base == 0 || pitch < w * 4 {
            continue;
        }
        let format = match (red, blue) {
            (16, 0) => 1,
            (0, 16) => 0,
            _ => continue,
        };
        good[g] = M { mode, w, h, pitch, base, format };
        g += 1;
    }
    let good = &good[..g];
    let find = |(w, h): (u32, u32)| good.iter().find(|m| m.w == w && m.h == h).copied();
    let native = if hypervisor() { None } else { edid_size() };
    let Some(m) = want
        .and_then(find)
        .or_else(|| native.and_then(find))
        .or_else(|| find((1024, 768)))
        .or_else(|| good.iter().max_by_key(|m| m.w as u64 * m.h as u64).copied())
    else {
        println!("  no VBE mode with a linear 32-bit framebuffer: no graphics");
        return none;
    };
    println!("  video mode {:#x}: {}x{} at {:#x}", m.mode, m.w, m.h, m.base);
    let r = int(0x10, Regs { eax: 0x4f02, ebx: m.mode as u32 | 0x4000, ..Default::default() });
    if r.eax & 0xffff != 0x004f {
        println!("  setting the video mode failed");
        return none;
    }
    unsafe { VGA_ON = false };
    Framebuffer { base: m.base as u64, size: m.pitch as u64 * m.h as u64, width: m.w, height: m.h, stride: m.pitch / 4, format: m.format }
}

/// T (text-mode boot) or R / F1 (Recovery Choices), as the UEFI loader.
fn boot_key(info: &mut BootInfo) {
    let cmd = info.cmdline();
    let ms = cmd.split_whitespace().find_map(|w| w.strip_prefix("bootwait=")).and_then(|v| v.parse::<u32>().ok()).unwrap_or(1000);
    if ms == 0 || cmd.split_whitespace().any(|w| w == "textmode") {
        return;
    }
    println!("Press T for a text-mode boot (a command prompt instead of the desktop), R for Recovery Choices.");
    // The BIOS's tick count (18.2 a second), which goes on while the
    // loader is in real mode with interrupts on, as it is for every call.
    let ticks = || unsafe { (0x46c as *const u32).read_volatile() };
    let start = ticks();
    let wait = (ms * 182).div_ceil(10_000);
    let mut add: Option<&[u8]> = None;
    while add.is_none() && ticks().wrapping_sub(start) < wait {
        let r = int(0x16, Regs { eax: 0x0100, ..Default::default() });
        if r.flags & ZERO != 0 {
            continue;
        }
        let k = int(0x16, Regs::default());
        add = match (k.eax & 0xff, (k.eax >> 8) & 0xff) {
            (0x74 | 0x54, _) => Some(b"textmode"),
            (0x72 | 0x52, _) | (0, 0x3b) => Some(b"recovery"),
            _ => None,
        };
    }
    if let Some(word) = add {
        println!("  {}", if word == b"textmode" { "text-mode boot" } else { "Recovery Choices" });
        let n = info.cmdline.iter().position(|&b| b == 0).unwrap_or(info.cmdline.len());
        let sep: &[u8] = if n == 0 { b"" } else { b" " };
        if n + sep.len() + word.len() < info.cmdline.len() {
            info.cmdline[n..n + sep.len()].copy_from_slice(sep);
            info.cmdline[n + sep.len()..n + sep.len() + word.len()].copy_from_slice(word);
        }
    }
}

/// A file into fresh pages: (phys, len).
fn read_file(fs: &fat::Fat, e: &fat::Entry) -> (u64, u64) {
    let base = alloc_pages((e.size as usize).div_ceil(4096).max(1));
    fs.read(e, base as *mut u8);
    (base, e.size as u64)
}

fn add_module(info: &mut BootInfo, name: &[u8], base: u64, len: u64, how: &str) {
    let mut mname = [0u8; 32];
    for (i, &b) in name.iter().take(31).enumerate() {
        mname[i] = b;
    }
    let idx = info.module_count as usize;
    if idx < info.modules.len() {
        info.modules[idx] = Module { name: mname, base, len };
        info.module_count += 1;
        println!("  module {} {:#x} bytes{how}", info.modules[idx].name(), len);
    }
}

/// `\RS2\MODULES.LOC`: modules on the disc beside the boot volume ("NAME
/// OFFSET LENGTH" a line, bytes from the start of the disc).
fn load_far_modules(fs: &fat::Fat, disk: &Disk, info: &mut BootInfo) {
    let Some(e) = fs.find("RS2\\MODULES.LOC") else { return };
    let (lbase, llen) = read_file(fs, &e);
    let list = unsafe { core::slice::from_raw_parts(lbase as *const u8, llen as usize) };
    for line in list.split(|&b| b == b'\n') {
        let mut words = line.split(|&b| b == b' ' || b == b'\r' || b == b'\t').filter(|w| !w.is_empty());
        let (Some(name), Some(off), Some(len)) = (words.next(), words.next(), words.next()) else { continue };
        let num = |w: &[u8]| w.iter().try_fold(0u64, |v, &d| d.is_ascii_digit().then(|| v * 10 + (d - b'0') as u64));
        let (Some(off), Some(len)) = (num(off), num(len)) else { continue };
        if len == 0 {
            continue;
        }
        let base = alloc_pages((len as usize).div_ceil(4096));
        // In pieces, with a dot for each 8 MB read.
        let mut done = 0u64;
        while done < len {
            let n = (len - done).min(8 << 20);
            disk.read(off + done, (base + done) as *mut u8, n as usize);
            done += n;
            print!(".");
        }
        println!();
        add_module(info, name, base, len, " (from the disc)");
    }
    free_pages(lbase, (llen as usize).div_ceil(4096).max(1));
}

#[unsafe(no_mangle)]
pub extern "C" fn rust_main(drive: u32, sector_size: u32, from_cd: u32, from_bm: u32) -> ! {
    println!("rs2 loader (BIOS), drive {drive:#x}, {sector_size}-byte sectors{}", if from_cd != 0 { ", CD" } else { "" });
    read_e820();
    init_free();
    // The Boot Manager: the menu, then rs2 from the partition chosen (it
    // starts other systems itself).
    let chosen = (from_bm != 0).then(|| bootmgr::run(drive as u8, unsafe { self_lba } - lvm::bootmgr::LOADER_SECTOR));
    let drive = chosen.map_or(drive, |c| c.0 as u32);
    let disk = Disk { drive: drive as u8, ss: if chosen.is_some() { 512 } else { sector_size as u64 } };

    let mut parts = [Part::default(); 16];
    let n = match chosen {
        Some((_, p)) => {
            parts[0] = p;
            1
        }
        None => partitions(&disk, &mut parts),
    };
    let Some((part, fs)) = parts[..n].iter().find_map(|p| {
        let fs = fat::Fat::open(&disk, p.start * 512)?;
        fs.find("RS2\\KERNEL").map(|_| (*p, fs))
    }) else {
        panic!("no partition with \\RS2\\KERNEL on drive {drive:#x}");
    };
    let mut boot_dev = BootDevice::default();
    if from_cd != 0 && sector_size == 2048 {
        boot_dev.kind = 2;
    } else {
        boot_dev = BootDevice { kind: 1, partition: part.index, start: part.start, size: part.count, signature: part.sig, sig_type: part.sig_type, _pad: [0; 7] };
    }

    let info_pages = core::mem::size_of::<BootInfo>().div_ceil(4096);
    let info_phys = alloc_pages(info_pages);
    let info = unsafe { &mut *(info_phys as *mut BootInfo) };
    info.magic = bootinfo::MAGIC;

    let ke = fs.find("RS2\\KERNEL").unwrap();
    let (kimg, klen) = read_file(&fs, &ke);
    let kernel = load_elf(unsafe { core::slice::from_raw_parts(kimg as *const u8, klen as usize) });
    free_pages(kimg, (klen as usize).div_ceil(4096));
    info.kernel_phys = kernel.phys;
    info.kernel_len = kernel.len;
    println!("  kernel {:#x} bytes at {:#x}, entry {:#x}", kernel.len, kernel.phys, kernel.entry);

    if let Some(e) = fs.find("RS2\\CMDLINE") {
        let (base, len) = read_file(&fs, &e);
        let n = (len as usize).min(bootinfo::CMDLINE_MAX - 1);
        let src = unsafe { core::slice::from_raw_parts(base as *const u8, n) };
        for (d, &s) in info.cmdline.iter_mut().zip(src) {
            *d = if s == b'\r' || s == b'\n' { b' ' } else { s };
        }
        free_pages(base, (len as usize).div_ceil(4096).max(1));
    }
    boot_key(info);
    if let Some(dir) = fs.find("RS2\\MODULES").filter(|d| d.is_dir()) {
        let mut found = [None; bootinfo::MAX_MODULES];
        let mut k = 0;
        fs.list(&dir, |e| {
            if k < found.len() {
                found[k] = Some(*e);
                k += 1;
            }
        });
        for e in found.iter().flatten() {
            let (base, len) = read_file(&fs, e);
            let mut name = [0u8; 32];
            let l = e.display(&mut name);
            add_module(info, &name[..l], base, len, "");
        }
    }
    load_far_modules(&fs, &disk, info);
    info.rsdp = find_rsdp();
    info.boot_device = boot_dev;
    println!("  boot device kind {} partition {} start {}, ACPI at {:#x}", boot_dev.kind, boot_dev.partition, boot_dev.start, info.rsdp);
    let diag = bootinfo::diag_on(info.cmdline());
    info.framebuffer = setup_framebuffer(bootinfo::video_mode(info.cmdline()), diag);

    const STACK_PAGES: usize = 64;
    let stack = alloc_pages(STACK_PAGES);
    let stack_top = PHYS_MAP_BASE + stack + (STACK_PAGES * 4096) as u64;

    let mut phys_top = 4u64 << 30;
    for e in map() {
        if matches!(e.ty, 1 | 3 | 4) {
            phys_top = phys_top.max(e.start + e.len);
        }
    }
    phys_top = phys_top.max(info.framebuffer.base + info.framebuffer.size);
    let pml4 = build_page_tables(&kernel, phys_top);

    // The memory map, last: the BIOS's, with the loader's pieces kept.
    let mut count = 0;
    let mut push = |start: u64, len: u64, kind: MemoryKind| {
        if len == 0 {
            return;
        }
        if count > 0 {
            let prev: &mut MemoryRegion = &mut info.memory[count - 1];
            if prev.kind == kind && prev.start + prev.len == start {
                prev.len += len;
                return;
            }
        }
        if count < info.memory.len() {
            info.memory[count] = MemoryRegion { start, len, kind, _pad: 0 };
            count += 1;
        }
    };
    for e in map() {
        let (mut start, end) = (e.start, e.start + e.len);
        let kind = match e.ty {
            1 => MemoryKind::Usable,
            3 => MemoryKind::AcpiReclaim,
            _ => MemoryKind::Reserved,
        };
        if kind != MemoryKind::Usable {
            push(start, end - start, kind);
            continue;
        }
        // The real-mode interrupt table and BIOS data area stay.
        if start < 0x1000 {
            push(start, end.min(0x1000) - start, MemoryKind::Reserved);
            start = 0x1000;
        }
        let mut at = start;
        while at < end {
            let next = kept().iter().filter(|r| r.1 > 0 && r.0 + r.1 > at && r.0 < end).min_by_key(|r| r.0).copied();
            match next {
                Some((ks, kl)) if ks <= at => {
                    let e = (ks + kl).min(end);
                    push(at, e - at, MemoryKind::Loader);
                    at = e;
                }
                Some((ks, _)) => {
                    push(at, ks - at, MemoryKind::Usable);
                    at = ks;
                }
                None => {
                    push(at, end - at, MemoryKind::Usable);
                    at = end;
                }
            }
        }
    }
    info.memory_count = count as u64;
    if diag {
        bootinfo::diag_square(&info.framebuffer, 0, 2, 0x0060ff);
    }

    unsafe {
        core::arch::asm!(
            "cli",
            "mov cr3, {pml4}",
            "mov rsp, {stack}",
            "xor ebp, ebp",
            "jmp {entry}",
            pml4 = in(reg) pml4,
            stack = in(reg) stack_top,
            entry = in(reg) kernel.entry,
            in("rdi") PHYS_MAP_BASE + info_phys,
            options(noreturn)
        );
    }
}
