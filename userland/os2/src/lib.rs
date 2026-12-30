//! OS/2 API bindings and a minimal runtime for programs written in Rust.
//!
//! Imports are declared with `#[link_name = "MODULE.ordinal"]`; `elf2lx`
//! turns the resulting undefined symbols into LX import fixups. All 32-bit
//! OS/2 APIs use the `_System` convention, which is cdecl (`extern "C"`).

#![no_std]

extern crate alloc;

pub mod configsys;
pub mod dos;
pub mod fmt;
pub mod heap;
pub mod image;
pub mod msg;
pub mod net;
pub mod path;
pub mod power;
pub mod vio;
pub mod zone;

/// Programs using `alloc` get the OS/2 heap.
#[cfg(feature = "heap")]
#[global_allocator]
static HEAP: heap::Os2Heap = heap::Os2Heap;

pub use dos::*;
pub use msg::*;

/// Write bytes to standard output.
pub fn write(b: &[u8]) {
    let mut n = 0;
    unsafe { DosWrite(1, b.as_ptr(), b.len() as u32, &mut n) };
}

/// The code page bytes of text held in a `str` one character per byte
/// (as programs here build it from OS/2 data with `b as char`).
pub fn text_bytes(s: &str) -> alloc::borrow::Cow<'_, [u8]> {
    if s.is_ascii() {
        return alloc::borrow::Cow::Borrowed(s.as_bytes());
    }
    alloc::borrow::Cow::Owned(s.chars().map(|c| if (c as u32) < 0x100 { c as u8 } else { b'?' }).collect())
}

/// Write text (see [`text_bytes`]) to a handle.
pub fn write_text(hf: u32, s: &str) {
    let b = text_bytes(s);
    let mut n = 0;
    unsafe { DosWrite(hf, b.as_ptr(), b.len() as u32, &mut n) };
}

pub fn print(s: &str) {
    write_text(1, s);
}

#[macro_export]
macro_rules! println {
    () => { $crate::print("\r\n") };
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let mut w = $crate::fmt::Stdout;
        let _ = write!(w, $($arg)*);
        $crate::print("\r\n");
    }};
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {{
        use core::fmt::Write as _;
        let mut w = $crate::fmt::Stdout;
        let _ = write!(w, $($arg)*);
    }};
}

/// Arguments the loader passes to a 32-bit program's entry point.
pub struct Startup {
    pub hmod: u32,
    pub env: *const u8,
    pub cmdline: *const u8,
}

impl Startup {
    /// The command line arguments (after the program name).
    pub fn args(&self) -> &'static [u8] {
        unsafe {
            let mut p = self.cmdline;
            while *p != 0 {
                p = p.add(1);
            }
            p = p.add(1);
            let start = p;
            while *p != 0 {
                p = p.add(1);
            }
            core::slice::from_raw_parts(start, p.offset_from(start) as usize)
        }
    }
}

/// Define the program entry point: `os2::entry!(main)` where
/// `fn main(s: &os2::Startup) -> u32`.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[unsafe(no_mangle)]
        #[unsafe(link_section = ".text.start")]
        pub extern "C" fn _start(hmod: u32, _reserved: u32, env: *const u8, cmdline: *const u8) -> u32 {
            let s = $crate::Startup { hmod, env, cmdline };
            $main(&s)
        }
    };
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    println!("panic: {}", info);
    // The kernel's log too: a PM program's standard output goes nowhere.
    struct Buf([u8; 256], usize);
    impl core::fmt::Write for Buf {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            for &b in s.as_bytes() {
                if self.1 < self.0.len() - 2 {
                    self.0[self.1] = if b == b'\n' { b' ' } else { b };
                    self.1 += 1;
                }
            }
            Ok(())
        }
    }
    unsafe extern "system" {
        #[link_name = "RS2API.4"]
        fn Rs2DebugTrace(psz: *const u8) -> u32;
    }
    let mut b = Buf([0; 256], 0);
    let _ = core::fmt::Write::write_fmt(&mut b, format_args!("panic: {}\n", info));
    unsafe { Rs2DebugTrace(b.0.as_ptr()) };
    unsafe { DosExit(1, 255) };
    loop {}
}

// ---- Support routines the compiler expects ----
//
// Volatile accesses keep LLVM from turning these loops back into calls to
// themselves. They go by machine words, at any address (x86 allows it),
// and the rest by bytes: every copy and comparison of the DLLs is here.

/// A machine word at any address.
#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Word(usize);

const WORD: usize = size_of::<usize>();

#[inline(always)]
unsafe fn word(p: *const u8) -> Word {
    unsafe { (p as *const Word).read_volatile() }
}

#[inline(always)]
unsafe fn put_word(p: *mut u8, w: Word) {
    unsafe { (p as *mut Word).write_volatile(w) }
}

/// From the lowest address up: also right for an overlapping destination
/// below the source, as every word is read before it is written over.
#[inline(always)]
unsafe fn copy_up(d: *mut u8, s: *const u8, n: usize) {
    let mut i = 0;
    unsafe {
        while n - i >= 4 * WORD {
            put_word(d.add(i), word(s.add(i)));
            put_word(d.add(i + WORD), word(s.add(i + WORD)));
            put_word(d.add(i + 2 * WORD), word(s.add(i + 2 * WORD)));
            put_word(d.add(i + 3 * WORD), word(s.add(i + 3 * WORD)));
            i += 4 * WORD;
        }
        while n - i >= WORD {
            put_word(d.add(i), word(s.add(i)));
            i += WORD;
        }
        while i < n {
            d.add(i).write_volatile(s.add(i).read_volatile());
            i += 1;
        }
    }
}

#[unsafe(no_mangle)]
#[allow(suspicious_runtime_symbol_definitions)]
pub unsafe extern "C" fn memset(d: *mut u8, c: i32, n: usize) -> *mut u8 {
    let w = Word(usize::from_ne_bytes([c as u8; WORD]));
    let mut i = 0;
    unsafe {
        while n - i >= 4 * WORD {
            put_word(d.add(i), w);
            put_word(d.add(i + WORD), w);
            put_word(d.add(i + 2 * WORD), w);
            put_word(d.add(i + 3 * WORD), w);
            i += 4 * WORD;
        }
        while n - i >= WORD {
            put_word(d.add(i), w);
            i += WORD;
        }
        while i < n {
            d.add(i).write_volatile(c as u8);
            i += 1;
        }
    }
    d
}

#[unsafe(no_mangle)]
#[allow(suspicious_runtime_symbol_definitions)]
pub unsafe extern "C" fn memcpy(d: *mut u8, s: *const u8, n: usize) -> *mut u8 {
    unsafe { copy_up(d, s, n) };
    d
}

#[unsafe(no_mangle)]
#[allow(suspicious_runtime_symbol_definitions)]
pub unsafe extern "C" fn memmove(d: *mut u8, s: *const u8, n: usize) -> *mut u8 {
    if (d as usize) <= (s as usize) || d as usize >= s as usize + n {
        unsafe { copy_up(d, s, n) };
        return d;
    }
    let mut i = n;
    unsafe {
        while i >= 4 * WORD {
            put_word(d.add(i - WORD), word(s.add(i - WORD)));
            put_word(d.add(i - 2 * WORD), word(s.add(i - 2 * WORD)));
            put_word(d.add(i - 3 * WORD), word(s.add(i - 3 * WORD)));
            put_word(d.add(i - 4 * WORD), word(s.add(i - 4 * WORD)));
            i -= 4 * WORD;
        }
        while i >= WORD {
            i -= WORD;
            put_word(d.add(i), word(s.add(i)));
        }
        while i > 0 {
            i -= 1;
            d.add(i).write_volatile(s.add(i).read_volatile());
        }
    }
    d
}

#[unsafe(no_mangle)]
#[allow(suspicious_runtime_symbol_definitions)]
pub unsafe extern "C" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    let mut i = 0;
    unsafe {
        while n - i >= WORD && { word(a.add(i)).0 } == { word(b.add(i)).0 } {
            i += WORD;
        }
        // (The first difference is in this word, or in the rest.)
        while i < n {
            let (x, y) = (a.add(i).read_volatile(), b.add(i).read_volatile());
            if x != y {
                return x as i32 - y as i32;
            }
            i += 1;
        }
    }
    0
}

#[unsafe(no_mangle)]
#[allow(suspicious_runtime_symbol_definitions)]
pub unsafe extern "C" fn bcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    unsafe { memcmp(a, b, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn strlen(s: *const core::ffi::c_char) -> usize {
    let mut n = 0;
    while unsafe { s.add(n).read_volatile() } != 0 {
        n += 1;
    }
    n
}

/// Referenced by the precompiled `core`; never called with panic=abort.
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() {}

#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_Resume() -> ! {
    loop {}
}
