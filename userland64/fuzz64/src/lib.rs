//! FUZZ64.EXE SEED: kernel calls with wrong arguments from 64-bit code,
//! the child of `STRESS fuzz64` (userland/stress/src/fuzz.rs says what is
//! expected of the kernel). Here arguments are 64 bits wide: besides
//! small numbers, handles and noise there are addresses above 4 GB,
//! addresses no processor accepts, and the kernel's own.

#![no_std]

use core::arch::asm;
use core::ptr::null_mut;

use os2::*;

os2::entry!(main);

/// Where the gate is (kernel/src/vm.rs), gate slots per module and bytes
/// per slot (kernel/src/loader/gate.rs).
const GATE_BASE: u64 = 0x1ffe_0000;
const ORDINALS: u32 = 2048;
const SLOT: u32 = 4;

/// As in STRESS: calls that end the machine or the test, or act on other
/// processes. 803 and 805 load modules and change the start-up file.
const NOT: &[(u32, u32)] = &[
    (0, 212), (0, 234), (0, 235), (0, 236), (0, 292), (0, 415), (0, 379), (0, 380), (8, 803), (8, 805),
];

/// (module, first, last, weight).
const RANGES: &[(u32, u32, u32, u32)] = &[
    (0, 200, 470, 60),
    (0, 570, 670, 10),
    (0, 870, 990, 5),
    (0, 2040, 2040, 1),
    (8, 200, 217, 8),
    (8, 300, 308, 6),
    (8, 421, 421, 1),
    (8, 710, 715, 6),
    (8, 720, 726, 14),
    (8, 804, 842, 8),
];

struct Rng(u32);

impl Rng {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12345);
        self.0 >> 8
    }
    fn below(&mut self, n: u32) -> u32 {
        if n == 0 { 0 } else { self.next() % n }
    }
    fn wide(&mut self) -> u64 {
        (self.next() as u64) << 40 ^ (self.next() as u64) << 20 ^ self.next() as u64
    }
}

fn pick(r: &mut Rng) -> (u32, u32) {
    let all: u32 = RANGES.iter().map(|x| x.3).sum();
    loop {
        let mut n = r.below(all);
        for &(m, lo, hi, w) in RANGES {
            if n < w {
                let o = lo + r.below(hi - lo + 1);
                if NOT.contains(&(m, o)) {
                    break;
                }
                return (m, o);
            }
            n -= w;
        }
    }
}

const STRINGS: &[&core::ffi::CStr] = &[
    c"C:\\FUZZ64.TMP", c"\\SEM32\\FUZZ", c"\\SHAREMEM\\FUZZ", c"\\PIPE\\FUZZ", c"\\QUEUES\\FUZZ", c"C:\\*.*", c"NUL", c"CON", c"DOSCALLS", c"",
    c"PATH", c"C:\\RS2",
];

/// One argument: `low` and `high` are 64 KB each of the program's own,
/// followed by memory that is not there.
fn arg(r: &mut Rng, low: u64, high: u64) -> u64 {
    match r.below(26) {
        0..=5 => r.below(8) as u64,
        6 => r.below(300) as u64,
        7 | 8 => low + (r.below(0x1_0000) & !7) as u64,
        9 | 10 => high + (r.below(0x1_0000) & !7) as u64,
        11 => low + 0x1_0000 - r.below(24) as u64,
        12 => high + 0x1_0000 - r.below(24) as u64,
        13 | 14 => STRINGS[r.below(STRINGS.len() as u32) as usize].as_ptr() as u64,
        15 => [u64::MAX, u64::MAX - 1, u64::MAX - 15, 0xffff_ffff, 0xffff_fff0, 0xffff_f000][r.below(6) as usize],
        16 => 1 << r.below(64),
        17 => (1u64 << r.below(64)).wrapping_sub(1),
        // The kernel, its direct map, and what no address can be.
        18 => [0xffff_ffff_8010_0000, 0xffff_8000_0000_0000, 0xffff_e000_0000_0000, 0x8000_0000_0000, 0x7fff_ffff_f000, 0x80_0000_0000][r.below(6) as usize],
        19 => 0x1_0000_0000 + r.below(0x1000) as u64 * 0x1000,
        20 => 0x1000 * r.below(0x100) as u64,
        21 => 0x8000_0000 + r.below(16) as u64,
        22 => 0x8001_0000 + r.below(16) as u64,
        23 => arg as *const () as u64,
        24 => high.wrapping_sub(r.below(0x2_0000) as u64),
        _ => r.wide(),
    }
}

/// Calls the gate slot at `f` with ten arguments (System V).
unsafe fn call(f: u64, a: &[u64; 10]) {
    unsafe {
        asm!(
            "push r15",
            "mov r15, rsp",
            "and rsp, -16",
            "push [r11 + 72]",
            "push [r11 + 64]",
            "push [r11 + 56]",
            "push [r11 + 48]",
            "mov r9, [r11 + 40]",
            "mov r8, [r11 + 32]",
            "mov rcx, [r11 + 24]",
            "mov rdx, [r11 + 16]",
            "mov rsi, [r11 + 8]",
            "mov rdi, [r11]",
            "call r10",
            "mov rsp, r15",
            "pop r15",
            in("r10") f,
            in("r11") a.as_ptr(),
            clobber_abi("sysv64"),
        );
    }
}

fn main(s: &Startup) -> u32 {
    let mut seed = 0u32;
    for &b in s.args().iter().filter(|b| b.is_ascii_digit()) {
        seed = seed.wrapping_mul(10).wrapping_add((b - b'0') as u32);
    }
    // (No seed: `STRESS bench` measures the start of a program.)
    if seed == 0 {
        return 0;
    }
    let mut r = Rng(seed.wrapping_mul(0x9e37_79b9) ^ 0x5bd1_e995);
    let (mut low, mut high) = (null_mut(), null_mut());
    unsafe {
        // No pop-up when a call's damage ends the program; its writes to
        // the screen are noise.
        DosError(2);
        let (mut nul, mut action) = (0, 0);
        DosOpen(c"NUL".as_ptr().cast(), &mut nul, &mut action, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READWRITE | OPEN_SHARE_DENYNONE, null_mut());
        for h in [0u32, 1, 2] {
            let mut h = h;
            DosDupHandle(nul, &mut h);
        }
        DosAllocMem(&mut low, 0x1_0000, PAG_READ | PAG_WRITE | PAG_COMMIT);
        DosAllocMem(&mut high, 0x1_0000, PAG_READ | PAG_WRITE | PAG_COMMIT | OBJ_ANY);
    }
    let (low, high) = (low as u64, high as u64);
    if low == 0 || high < 1 << 32 {
        return 1;
    }
    for i in 0..0x2000usize {
        // What a structure read from here is made of.
        let (v, w) = (arg(&mut r, low, high), arg(&mut r, low, high));
        unsafe {
            (low as *mut u64).add(i).write_volatile(v);
            (high as *mut u64).add(i).write_volatile(w);
        }
    }
    for _ in 0..400 {
        let (m, o) = pick(&mut r);
        let mut a = [0u64; 10];
        a.iter_mut().for_each(|x| *x = arg(&mut r, low, high));
        unsafe { call(GATE_BASE + ((m * ORDINALS + o) * SLOT) as u64, &a) };
    }
    0
}
