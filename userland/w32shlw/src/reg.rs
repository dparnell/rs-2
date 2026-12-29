//! SHLWAPI's registry helpers (SHDeleteKey, SHGetValue, ...) over
//! ADVAPI32's calls (W32ADV), A and W.

use crate::Ch;

const ERROR_SUCCESS: u32 = 0;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const KEY_ALL_ACCESS: u32 = 0xf003f;
const KEY_READ: u32 = 0x20019;
const KEY_SET_VALUE: u32 = 0x0002;

unsafe extern "stdcall" {
    #[link_name = "W32ADV.RegOpenKeyExA"]
    fn RegOpenKeyExA(k: u32, sub: *const u8, opt: u32, sam: u32, out: *mut u32) -> u32;
    #[link_name = "W32ADV.RegOpenKeyExW"]
    fn RegOpenKeyExW(k: u32, sub: *const u16, opt: u32, sam: u32, out: *mut u32) -> u32;
    #[link_name = "W32ADV.RegCreateKeyExA"]
    fn RegCreateKeyExA(k: u32, sub: *const u8, r: u32, class: usize, opt: u32, sam: u32, sa: usize, out: *mut u32, disp: usize) -> u32;
    #[link_name = "W32ADV.RegCreateKeyExW"]
    fn RegCreateKeyExW(k: u32, sub: *const u16, r: u32, class: usize, opt: u32, sam: u32, sa: usize, out: *mut u32, disp: usize) -> u32;
    #[link_name = "W32ADV.RegEnumKeyExA"]
    fn RegEnumKeyExA(k: u32, i: u32, name: *mut u8, n: *mut u32, r: usize, class: usize, cn: usize, t: usize) -> u32;
    #[link_name = "W32ADV.RegEnumKeyExW"]
    fn RegEnumKeyExW(k: u32, i: u32, name: *mut u16, n: *mut u32, r: usize, class: usize, cn: usize, t: usize) -> u32;
    #[link_name = "W32ADV.RegDeleteKeyA"]
    fn RegDeleteKeyA(k: u32, sub: *const u8) -> u32;
    #[link_name = "W32ADV.RegDeleteKeyW"]
    fn RegDeleteKeyW(k: u32, sub: *const u16) -> u32;
    #[link_name = "W32ADV.RegDeleteValueA"]
    fn RegDeleteValueA(k: u32, name: *const u8) -> u32;
    #[link_name = "W32ADV.RegDeleteValueW"]
    fn RegDeleteValueW(k: u32, name: *const u16) -> u32;
    #[link_name = "W32ADV.RegQueryValueExA"]
    fn RegQueryValueExA(k: u32, name: *const u8, r: usize, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32;
    #[link_name = "W32ADV.RegQueryValueExW"]
    fn RegQueryValueExW(k: u32, name: *const u16, r: usize, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32;
    #[link_name = "W32ADV.RegSetValueExA"]
    fn RegSetValueExA(k: u32, name: *const u8, r: u32, ty: u32, data: *const u8, n: u32) -> u32;
    #[link_name = "W32ADV.RegSetValueExW"]
    fn RegSetValueExW(k: u32, name: *const u16, r: u32, ty: u32, data: *const u8, n: u32) -> u32;
    #[link_name = "W32ADV.RegQueryInfoKeyA"]
    fn RegQueryInfoKeyA(k: u32, c: usize, cn: usize, r: usize, subkeys: *mut u32, a: usize, b: usize, values: *mut u32, d: usize, e: usize, f: usize, g: usize) -> u32;
    #[link_name = "W32ADV.RegCloseKey"]
    fn RegCloseKey(k: u32) -> u32;
}

/// ADVAPI32's A or W calls for a string type.
trait Reg: Ch {
    unsafe fn open(k: u32, sub: *const Self, sam: u32, out: *mut u32) -> u32;
    unsafe fn create(k: u32, sub: *const Self, out: *mut u32) -> u32;
    unsafe fn enum_key(k: u32, i: u32, name: *mut Self, n: *mut u32) -> u32;
    unsafe fn delete_key(k: u32, sub: *const Self) -> u32;
    unsafe fn delete_value(k: u32, name: *const Self) -> u32;
    unsafe fn query(k: u32, name: *const Self, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32;
    unsafe fn set(k: u32, name: *const Self, ty: u32, data: *const u8, n: u32) -> u32;
}

impl Reg for u8 {
    unsafe fn open(k: u32, sub: *const u8, sam: u32, out: *mut u32) -> u32 {
        unsafe { RegOpenKeyExA(k, sub, 0, sam, out) }
    }
    unsafe fn create(k: u32, sub: *const u8, out: *mut u32) -> u32 {
        unsafe { RegCreateKeyExA(k, sub, 0, 0, 0, KEY_SET_VALUE, 0, out, 0) }
    }
    unsafe fn enum_key(k: u32, i: u32, name: *mut u8, n: *mut u32) -> u32 {
        unsafe { RegEnumKeyExA(k, i, name, n, 0, 0, 0, 0) }
    }
    unsafe fn delete_key(k: u32, sub: *const u8) -> u32 {
        unsafe { RegDeleteKeyA(k, sub) }
    }
    unsafe fn delete_value(k: u32, name: *const u8) -> u32 {
        unsafe { RegDeleteValueA(k, name) }
    }
    unsafe fn query(k: u32, name: *const u8, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32 {
        unsafe { RegQueryValueExA(k, name, 0, ty, data, n) }
    }
    unsafe fn set(k: u32, name: *const u8, ty: u32, data: *const u8, n: u32) -> u32 {
        unsafe { RegSetValueExA(k, name, 0, ty, data, n) }
    }
}

impl Reg for u16 {
    unsafe fn open(k: u32, sub: *const u16, sam: u32, out: *mut u32) -> u32 {
        unsafe { RegOpenKeyExW(k, sub, 0, sam, out) }
    }
    unsafe fn create(k: u32, sub: *const u16, out: *mut u32) -> u32 {
        unsafe { RegCreateKeyExW(k, sub, 0, 0, 0, KEY_SET_VALUE, 0, out, 0) }
    }
    unsafe fn enum_key(k: u32, i: u32, name: *mut u16, n: *mut u32) -> u32 {
        unsafe { RegEnumKeyExW(k, i, name, n, 0, 0, 0, 0) }
    }
    unsafe fn delete_key(k: u32, sub: *const u16) -> u32 {
        unsafe { RegDeleteKeyW(k, sub) }
    }
    unsafe fn delete_value(k: u32, name: *const u16) -> u32 {
        unsafe { RegDeleteValueW(k, name) }
    }
    unsafe fn query(k: u32, name: *const u16, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32 {
        unsafe { RegQueryValueExW(k, name, 0, ty, data, n) }
    }
    unsafe fn set(k: u32, name: *const u16, ty: u32, data: *const u8, n: u32) -> u32 {
        unsafe { RegSetValueExW(k, name, 0, ty, data, n) }
    }
}

/// A key and everything under it.
unsafe fn delete_tree<T: Reg>(k: u32, sub: *const T) -> u32 {
    let mut h = 0u32;
    let r = unsafe { T::open(k, sub, KEY_ALL_ACCESS, &mut h) };
    if r != ERROR_SUCCESS {
        return r;
    }
    let mut name = [T::NUL; 256];
    loop {
        let mut n = 256u32;
        // Always the first: each one found is gone after.
        match unsafe { T::enum_key(h, 0, name.as_mut_ptr(), &mut n) } {
            ERROR_SUCCESS => {
                let r = unsafe { delete_tree(h, name.as_ptr()) };
                if r != ERROR_SUCCESS {
                    unsafe { RegCloseKey(h) };
                    return r;
                }
            }
            ERROR_NO_MORE_ITEMS => break,
            e => {
                unsafe { RegCloseKey(h) };
                return e;
            }
        }
    }
    unsafe { RegCloseKey(h) };
    unsafe { T::delete_key(k, sub) }
}

macro_rules! both {
    ($a:ident, $w:ident, fn($($arg:ident: $ty:ident),*) = $f:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $a($($arg: both!(@ty u8, $ty)),*) -> u32 {
            unsafe { $f::<u8>($($arg),*) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $w($($arg: both!(@ty u16, $ty)),*) -> u32 {
            unsafe { $f::<u16>($($arg),*) }
        }
    };
    (@ty $t:ty, In) => { *const $t };
    (@ty $t:ty, U32) => { u32 };
    (@ty $t:ty, PU32) => { *mut u32 };
    (@ty $t:ty, Data) => { *mut u8 };
    (@ty $t:ty, CData) => { *const u8 };
}

unsafe fn sh_delete_key<T: Reg>(k: u32, sub: *const T) -> u32 {
    unsafe { delete_tree(k, sub) }
}
both!(SHDeleteKeyA, SHDeleteKeyW, fn(k: U32, sub: In) = sh_delete_key);

/// A key with no subkeys and no values.
unsafe fn sh_delete_empty_key<T: Reg>(k: u32, sub: *const T) -> u32 {
    let mut h = 0u32;
    let r = unsafe { T::open(k, sub, KEY_READ, &mut h) };
    if r != ERROR_SUCCESS {
        return r;
    }
    let (mut keys, mut values) = (0u32, 0u32);
    let r = unsafe { RegQueryInfoKeyA(h, 0, 0, 0, &mut keys, 0, 0, &mut values, 0, 0, 0, 0) };
    unsafe { RegCloseKey(h) };
    if r != ERROR_SUCCESS {
        return r;
    }
    if keys != 0 || values != 0 {
        return 5; // ERROR_ACCESS_DENIED, as Windows
    }
    unsafe { T::delete_key(k, sub) }
}
both!(SHDeleteEmptyKeyA, SHDeleteEmptyKeyW, fn(k: U32, sub: In) = sh_delete_empty_key);

unsafe fn sh_delete_value<T: Reg>(k: u32, sub: *const T, name: *const T) -> u32 {
    let mut h = 0u32;
    let r = unsafe { T::open(k, sub, KEY_SET_VALUE, &mut h) };
    if r != ERROR_SUCCESS {
        return r;
    }
    let r = unsafe { T::delete_value(h, name) };
    unsafe { RegCloseKey(h) };
    r
}
both!(SHDeleteValueA, SHDeleteValueW, fn(k: U32, sub: In, name: In) = sh_delete_value);

unsafe fn sh_get_value<T: Reg>(k: u32, sub: *const T, name: *const T, ty: *mut u32, data: *mut u8, n: *mut u32) -> u32 {
    let mut h = 0u32;
    let r = unsafe { T::open(k, sub, KEY_READ, &mut h) };
    if r != ERROR_SUCCESS {
        return r;
    }
    let r = unsafe { T::query(h, name, ty, data, n) };
    unsafe { RegCloseKey(h) };
    r
}
both!(SHGetValueA, SHGetValueW, fn(k: U32, sub: In, name: In, ty: PU32, data: Data, n: PU32) = sh_get_value);
both!(SHRegGetValueA, SHRegGetValueW, fn(k: U32, sub: In, name: In, ty: PU32, data: Data, n: PU32) = sh_get_value);

unsafe fn sh_set_value<T: Reg>(k: u32, sub: *const T, name: *const T, ty: u32, data: *const u8, n: u32) -> u32 {
    let mut h = 0u32;
    let r = unsafe { T::create(k, sub, &mut h) };
    if r != ERROR_SUCCESS {
        return r;
    }
    let r = unsafe { T::set(h, name, ty, data, n) };
    unsafe { RegCloseKey(h) };
    r
}
both!(SHSetValueA, SHSetValueW, fn(k: U32, sub: In, name: In, ty: U32, data: CData, n: U32) = sh_set_value);
