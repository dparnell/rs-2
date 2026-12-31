//! REGISTRY.DLL's calls.
//!
//! REGISTRY exports them cdecl (IBM's REGISTRY is _System, the caller
//! pops), Windows calls them stdcall: each of reg.rs's exports calls it.
//!
//! REGISTRY is 32-bit, also for 64-bit programs: what their pointers above
//! 4 GB point to is copied to memory it can reach, and back (`Low`).

#[cfg(target_arch = "x86_64")]
use Arg::*;

/// What a pointer argument points to.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy)]
enum Arg {
    /// Strings of 8 and 16 bit characters, only read.
    Str,
    Wide,
    /// So many bytes.
    Fixed(usize),
    /// A buffer: where its length is, and in what units.
    Buf(usize, usize),
}

#[cfg(target_arch = "x86_64")]
impl Arg {
    unsafe fn len(self, p: usize) -> usize {
        match self {
            _ if p == 0 => 0,
            Str => unsafe { crate::cstr(p as *const u8) }.len() + 1,
            Wide => (0..).find(|&i| unsafe { (p as *const u16).add(i).read_unaligned() } == 0).unwrap_or(0) * 2 + 2,
            Fixed(n) => n,
            Buf(0, _) => 0,
            Buf(n, unit) => unit * unsafe { (n as *const u32).read_unaligned() as usize },
        }
    }
}

/// The arguments' memory below 4 GB for one call.
#[cfg(target_arch = "x86_64")]
struct Low {
    mem: *mut u8,
    used: usize,
    back: [(usize, usize, usize); 12],
    n: usize,
}

#[cfg(target_arch = "x86_64")]
impl Low {
    /// None: there is no memory.
    fn new(size: usize) -> Option<Low> {
        let mut mem = core::ptr::null_mut();
        // Shared memory is always below 4 GB (PAG_READ | PAG_WRITE |
        // PAG_COMMIT | OBJ_GETTABLE).
        let rc = unsafe { os2::DosAllocSharedMem(&mut mem, core::ptr::null(), u32::try_from(size.max(1)).ok()?, 0x53) };
        (rc == 0).then_some(Low { mem, used: 0, back: [(0, 0, 0); 12], n: 0 })
    }

    unsafe fn put(&mut self, p: usize, len: usize, back: bool) -> usize {
        if p == 0 {
            return 0;
        }
        let at = unsafe { self.mem.add(self.used) };
        unsafe { core::ptr::copy_nonoverlapping(p as *const u8, at, len) };
        self.used += len.next_multiple_of(8);
        if back {
            self.back[self.n] = (p, at as usize, len);
            self.n += 1;
        }
        at as usize
    }

    unsafe fn copy_back(&self) {
        for &(p, at, len) in &self.back[..self.n] {
            unsafe { core::ptr::copy_nonoverlapping(at as *const u8, p as *mut u8, len) };
        }
    }
}

#[cfg(target_arch = "x86_64")]
impl Drop for Low {
    fn drop(&mut self) {
        unsafe { os2::DosFreeMem(self.mem) };
    }
}

macro_rules! calls {
    ($(#[link_name = $name:literal] $f:ident($($a:ident: $t:ty),*) [$($p:ident $kind:expr),*];)*) => {$(
        pub unsafe fn $f($($a: $t),*) -> u32 {
            unsafe extern "C" {
                #[link_name = $name]
                fn raw($($a: u32),*) -> u32;
            }
            #[cfg(target_arch = "x86_64")]
            if ($($p as u64 |)* 0) > u32::MAX as u64 {
                // (The lengths first: they are arguments too.)
                let lens: &[(usize, usize, bool)] = &[$(($p, unsafe { $kind.len($p) }, !matches!($kind, Str | Wide))),*];
                let Some(mut low) = Low::new(lens.iter().map(|l| l.1.next_multiple_of(8)).sum()) else { return crate::err::NOT_ENOUGH_MEMORY };
                let mut at = lens.iter();
                $(let $p = at.next().map_or($p, |&(p, len, back)| unsafe { low.put(p, len, back) });)*
                let _ = (&at, $(&$p),*);
                let r = unsafe { raw($($a as u32),*) };
                unsafe { low.copy_back() };
                return r;
            }
            unsafe { raw($($a as u32),*) }
        }
    )*};
}

// (Each name on a line as the build scripts look for them.)
calls! {
    #[link_name = "REGISTRY.RegOpenKeyExA"]
    r_RegOpenKeyExA(k: u32, sub: usize, o: u32, sam: u32, out: usize) [sub Str, out Fixed(4)];
    #[link_name = "REGISTRY.RegOpenKeyA"]
    r_RegOpenKeyA(k: u32, sub: usize, out: usize) [sub Str, out Fixed(4)];
    #[link_name = "REGISTRY.RegCreateKeyExA"]
    r_RegCreateKeyExA(k: u32, sub: usize, r: u32, class: usize, o: u32, sam: u32, sa: usize, out: usize, disp: usize) [sub Str, class Str, sa Fixed(12), out Fixed(4), disp Fixed(4)];
    #[link_name = "REGISTRY.RegCreateKeyA"]
    r_RegCreateKeyA(k: u32, sub: usize, out: usize) [sub Str, out Fixed(4)];
    #[link_name = "REGISTRY.RegDeleteKeyA"]
    r_RegDeleteKeyA(k: u32, sub: usize) [sub Str];
    #[link_name = "REGISTRY.RegDeleteKeyExA"]
    r_RegDeleteKeyExA(k: u32, sub: usize, sam: u32, r: u32) [sub Str];
    #[link_name = "REGISTRY.RegDeleteKeyExW"]
    r_RegDeleteKeyExW(k: u32, sub: usize, sam: u32, r: u32) [sub Wide];
    #[link_name = "REGISTRY.RegDeleteValueA"]
    r_RegDeleteValueA(k: u32, name: usize) [name Str];
    #[link_name = "REGISTRY.RegEnumKeyExA"]
    r_RegEnumKeyExA(k: u32, i: u32, name: usize, n: usize, r: usize, class: usize, nc: usize, time: usize) [name Buf(n, 1), n Fixed(4), r Fixed(4), class Buf(nc, 1), nc Fixed(4), time Fixed(8)];
    #[link_name = "REGISTRY.RegEnumKeyA"]
    r_RegEnumKeyA(k: u32, i: u32, name: usize, n: u32) [name Fixed(n as usize * 1)];
    #[link_name = "REGISTRY.RegEnumValueA"]
    r_RegEnumValueA(k: u32, i: u32, name: usize, n: usize, r: usize, ty: usize, data: usize, cb: usize) [name Buf(n, 1), n Fixed(4), r Fixed(4), ty Fixed(4), data Buf(cb, 1), cb Fixed(4)];
    #[link_name = "REGISTRY.RegQueryValueExA"]
    r_RegQueryValueExA(k: u32, name: usize, r: usize, ty: usize, data: usize, cb: usize) [name Str, r Fixed(4), ty Fixed(4), data Buf(cb, 1), cb Fixed(4)];
    #[link_name = "REGISTRY.RegQueryValueA"]
    r_RegQueryValueA(k: u32, sub: usize, data: usize, cb: usize) [sub Str, data Buf(cb, 1), cb Fixed(4)];
    #[link_name = "REGISTRY.RegSetValueExA"]
    r_RegSetValueExA(k: u32, name: usize, r: u32, ty: u32, data: usize, cb: u32) [name Str, data Fixed(cb as usize)];
    #[link_name = "REGISTRY.RegSetValueA"]
    r_RegSetValueA(k: u32, sub: usize, ty: u32, data: usize, cb: u32) [sub Str, data Str];
    #[link_name = "REGISTRY.RegQueryInfoKeyA"]
    r_RegQueryInfoKeyA(k: u32, class: usize, n: usize, r: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize, a9: usize, a10: usize, time: usize) [class Buf(n, 1), n Fixed(4), r Fixed(4), a4 Fixed(4), a5 Fixed(4), a6 Fixed(4), a7 Fixed(4), a8 Fixed(4), a9 Fixed(4), a10 Fixed(4), time Fixed(8)];
    #[link_name = "REGISTRY.RegOpenKeyExW"]
    r_RegOpenKeyExW(k: u32, sub: usize, o: u32, sam: u32, out: usize) [sub Wide, out Fixed(4)];
    #[link_name = "REGISTRY.RegOpenKeyW"]
    r_RegOpenKeyW(k: u32, sub: usize, out: usize) [sub Wide, out Fixed(4)];
    #[link_name = "REGISTRY.RegCreateKeyExW"]
    r_RegCreateKeyExW(k: u32, sub: usize, r: u32, class: usize, o: u32, sam: u32, sa: usize, out: usize, disp: usize) [sub Wide, class Wide, sa Fixed(12), out Fixed(4), disp Fixed(4)];
    #[link_name = "REGISTRY.RegCreateKeyW"]
    r_RegCreateKeyW(k: u32, sub: usize, out: usize) [sub Wide, out Fixed(4)];
    #[link_name = "REGISTRY.RegDeleteKeyW"]
    r_RegDeleteKeyW(k: u32, sub: usize) [sub Wide];
    #[link_name = "REGISTRY.RegDeleteValueW"]
    r_RegDeleteValueW(k: u32, name: usize) [name Wide];
    #[link_name = "REGISTRY.RegEnumKeyExW"]
    r_RegEnumKeyExW(k: u32, i: u32, name: usize, n: usize, r: usize, class: usize, nc: usize, time: usize) [name Buf(n, 2), n Fixed(4), r Fixed(4), class Buf(nc, 2), nc Fixed(4), time Fixed(8)];
    #[link_name = "REGISTRY.RegEnumKeyW"]
    r_RegEnumKeyW(k: u32, i: u32, name: usize, n: u32) [name Fixed(n as usize * 2)];
    #[link_name = "REGISTRY.RegEnumValueW"]
    r_RegEnumValueW(k: u32, i: u32, name: usize, n: usize, r: usize, ty: usize, data: usize, cb: usize) [name Buf(n, 2), n Fixed(4), r Fixed(4), ty Fixed(4), data Buf(cb, 1), cb Fixed(4)];
    #[link_name = "REGISTRY.RegQueryValueExW"]
    r_RegQueryValueExW(k: u32, name: usize, r: usize, ty: usize, data: usize, cb: usize) [name Wide, r Fixed(4), ty Fixed(4), data Buf(cb, 1), cb Fixed(4)];
    #[link_name = "REGISTRY.RegQueryValueW"]
    r_RegQueryValueW(k: u32, sub: usize, data: usize, cb: usize) [sub Wide, data Buf(cb, 1), cb Fixed(4)];
    #[link_name = "REGISTRY.RegSetValueExW"]
    r_RegSetValueExW(k: u32, name: usize, r: u32, ty: u32, data: usize, cb: u32) [name Wide, data Fixed(cb as usize)];
    #[link_name = "REGISTRY.RegSetValueW"]
    r_RegSetValueW(k: u32, sub: usize, ty: u32, data: usize, cb: u32) [sub Wide, data Wide];
    #[link_name = "REGISTRY.RegQueryInfoKeyW"]
    r_RegQueryInfoKeyW(k: u32, class: usize, n: usize, r: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize, a9: usize, a10: usize, time: usize) [class Buf(n, 2), n Fixed(4), r Fixed(4), a4 Fixed(4), a5 Fixed(4), a6 Fixed(4), a7 Fixed(4), a8 Fixed(4), a9 Fixed(4), a10 Fixed(4), time Fixed(8)];
    #[link_name = "REGISTRY.RegCloseKey"]
    r_RegCloseKey(k: u32) [];
    #[link_name = "REGISTRY.Rs2RegBatch"]
    r_Rs2RegBatch(on: u32) [];
    #[link_name = "REGISTRY.RegFlushKey"]
    r_RegFlushKey(k: u32) [];
}
