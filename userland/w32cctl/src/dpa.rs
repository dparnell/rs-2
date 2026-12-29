//! COMCTL32's dynamic arrays and memory helpers (exported by number, as
//! COMCTL32's are: IE 5's IERNONCE and GRPCONV import them so): DPA, a
//! growing array of pointers; DSA, one of fixed-size items; Alloc,
//! ReAlloc, Free and GetSize on the process heap; Str_GetPtr and
//! Str_SetPtr for strings kept in that heap.
//!
//! The arrays' headers are laid out as Windows' are, the count first and
//! then the items, because programs read them directly (commctrl.h's
//! DPA_GetPtrCount, DPA_FastGetPtr and DSA_GetItemCount macros).

use core::ptr::null_mut;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetProcessHeap"]
    fn GetProcessHeap() -> u32;
    #[link_name = "W32KERN.HeapAlloc"]
    fn HeapAlloc(heap: u32, flags: u32, n: usize) -> *mut u8;
    #[link_name = "W32KERN.HeapReAlloc"]
    fn HeapReAlloc(heap: u32, flags: u32, p: *mut u8, n: usize) -> *mut u8;
    #[link_name = "W32KERN.HeapFree"]
    fn HeapFree(heap: u32, flags: u32, p: *mut u8) -> i32;
    #[link_name = "W32KERN.HeapSize"]
    fn HeapSize(heap: u32, flags: u32, p: *const u8) -> usize;
}

const HEAP_ZERO_MEMORY: u32 = 8;
const DPAS_SORTED: u32 = 1;
const DPAS_INSERTBEFORE: u32 = 2;
const DPAS_INSERTAFTER: u32 = 4;

fn heap_or_default(h: u32) -> u32 {
    if h != 0 { h } else { unsafe { GetProcessHeap() } }
}

/// Alloc (ordinal 71): zeroed memory from the process heap.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Alloc(n: u32) -> *mut u8 {
    unsafe { HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, n as usize) }
}

/// ReAlloc (ordinal 72): grown memory, the new part zeroed; Alloc for none.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ReAlloc(p: *mut u8, n: u32) -> *mut u8 {
    if p.is_null() {
        return Alloc(n);
    }
    unsafe { HeapReAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, p, n as usize) }
}

/// Free (ordinal 73).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Free(p: *mut u8) -> i32 {
    if p.is_null() {
        return 1;
    }
    unsafe { HeapFree(GetProcessHeap(), 0, p) }
}

/// GetSize (ordinal 74).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSize(p: *mut u8) -> u32 {
    unsafe { (HeapSize(GetProcessHeap(), 0, p)) as u32 }
}

unsafe fn len<T: Copy + PartialEq + Default>(s: *const T) -> usize {
    let mut n = 0;
    while unsafe { *s.add(n) } != T::default() {
        n += 1;
    }
    n
}

/// Str_GetPtr: the string (or "") into `buf` of `cap` characters; with no
/// buffer, the length a copy needs, its terminator included.
unsafe fn str_get<T: Copy + PartialEq + Default>(s: *const T, buf: *mut T, cap: i32) -> i32 {
    let n = if s.is_null() { 0 } else { unsafe { len(s) } };
    if buf.is_null() {
        return n as i32 + 1;
    }
    if cap <= 0 {
        return 0;
    }
    let k = n.min(cap as usize - 1);
    unsafe {
        if k > 0 {
            core::ptr::copy_nonoverlapping(s, buf, k);
        }
        *buf.add(k) = T::default();
    }
    k as i32
}

/// Str_SetPtr: *`slot` made a heap copy of `s` (freed for none).
unsafe fn str_set<T: Copy + PartialEq + Default>(slot: *mut *mut T, s: *const T) -> i32 {
    if slot.is_null() {
        return 0;
    }
    if s.is_null() {
        Free(unsafe { *slot } as *mut u8);
        unsafe { *slot = null_mut() };
        return 1;
    }
    let n = unsafe { len(s) } + 1;
    let p = ReAlloc(unsafe { *slot } as *mut u8, (n * core::mem::size_of::<T>()) as u32) as *mut T;
    if p.is_null() {
        return 0;
    }
    unsafe {
        core::ptr::copy(s, p, n);
        *slot = p;
    }
    1
}

/// Str_GetPtrA (ordinal 233).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Str_GetPtrA(s: *const u8, buf: *mut u8, cap: i32) -> i32 {
    unsafe { str_get(s, buf, cap) }
}

/// Str_SetPtrA (ordinal 234).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Str_SetPtrA(slot: *mut *mut u8, s: *const u8) -> i32 {
    unsafe { str_set(slot, s) }
}

/// Str_GetPtrW (ordinal 235).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Str_GetPtrW(s: *const u16, buf: *mut u16, cap: i32) -> i32 {
    unsafe { str_get(s, buf, cap) }
}

/// Str_SetPtrW (ordinal 236).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Str_SetPtrW(slot: *mut *mut u16, s: *const u16) -> i32 {
    unsafe { str_set(slot, s) }
}

// ---- DPA: pointers ----

#[repr(C)]
pub struct Dpa {
    count: i32,
    ptrs: *mut usize,
    heap: u32,
    grow: i32,
    max: i32,
}

type Compare = unsafe extern "stdcall" fn(usize, usize, usize) -> i32;
type EnumProc = unsafe extern "stdcall" fn(usize, usize) -> i32;

fn dpa<'a>(h: *mut Dpa) -> Option<&'a mut Dpa> {
    unsafe { h.as_mut() }
}

impl Dpa {
    fn items(&self) -> &mut [usize] {
        if self.ptrs.is_null() {
            return &mut [];
        }
        unsafe { core::slice::from_raw_parts_mut(self.ptrs, self.count as usize) }
    }

    /// Room for `n` pointers at least, in steps of the array's growth.
    fn reserve(&mut self, n: i32) -> bool {
        if n <= self.max {
            return true;
        }
        let max = (n + self.grow - 1) / self.grow * self.grow;
        let bytes = max as usize * size_of::<usize>();
        let p = unsafe {
            if self.ptrs.is_null() {
                HeapAlloc(self.heap, HEAP_ZERO_MEMORY, bytes)
            } else {
                HeapReAlloc(self.heap, HEAP_ZERO_MEMORY, self.ptrs as *mut u8, bytes)
            }
        };
        if p.is_null() {
            return false;
        }
        self.ptrs = p as *mut usize;
        self.max = max;
        true
    }
}

/// DPA_CreateEx (ordinal 340): an empty array growing by `grow` (at
/// least 8) on `heap` (the process heap for none).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_CreateEx(grow: i32, heap: u32) -> *mut Dpa {
    let heap = heap_or_default(heap);
    let d = unsafe { HeapAlloc(heap, HEAP_ZERO_MEMORY, core::mem::size_of::<Dpa>()) } as *mut Dpa;
    if let Some(d) = dpa(d) {
        d.heap = heap;
        d.grow = grow.max(8);
    }
    d
}

/// DPA_Create (ordinal 328).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_Create(grow: i32) -> *mut Dpa {
    DPA_CreateEx(grow, 0)
}

/// DPA_Destroy (ordinal 329).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_Destroy(h: *mut Dpa) -> i32 {
    let Some(d) = dpa(h) else { return 0 };
    let heap = d.heap;
    unsafe {
        if !d.ptrs.is_null() {
            HeapFree(heap, 0, d.ptrs as *mut u8);
        }
        HeapFree(heap, 0, h as *mut u8)
    }
}

/// DPA_Grow (ordinal 330): the growth step (at least 8).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_Grow(h: *mut Dpa, grow: i32) -> i32 {
    let Some(d) = dpa(h) else { return 0 };
    d.grow = grow.max(8);
    1
}

/// DPA_Clone (ordinal 331): `to` (a new array for none) made a copy of
/// `from`.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_Clone(from: *mut Dpa, to: *mut Dpa) -> *mut Dpa {
    let Some(f) = dpa(from) else { return null_mut() };
    let t = if to.is_null() { DPA_CreateEx(f.grow, f.heap) } else { to };
    let Some(d) = dpa(t) else { return null_mut() };
    if !d.reserve(f.count) {
        return null_mut();
    }
    d.count = f.count;
    d.items().copy_from_slice(f.items());
    t
}

/// DPA_GetPtr (ordinal 332): the pointer at `i`, or none.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_GetPtr(h: *mut Dpa, i: isize) -> usize {
    dpa(h).and_then(|d| usize::try_from(i).ok().and_then(|i| d.items().get(i).copied())).unwrap_or(0)
}

/// DPA_GetPtrIndex (ordinal 333): where `p` is, or -1.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_GetPtrIndex(h: *mut Dpa, p: usize) -> i32 {
    dpa(h).and_then(|d| d.items().iter().position(|&x| x == p)).map_or(-1, |i| i as i32)
}

/// DPA_InsertPtr (ordinal 334): `p` put at `i` (at the end past it); its
/// index, or -1.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_InsertPtr(h: *mut Dpa, i: i32, p: usize) -> i32 {
    let Some(d) = dpa(h) else { return -1 };
    if i < 0 {
        return -1;
    }
    let i = i.min(d.count);
    if !d.reserve(d.count + 1) {
        return -1;
    }
    d.count += 1;
    let items = d.items();
    items.copy_within(i as usize..items.len() - 1, i as usize + 1);
    items[i as usize] = p;
    i
}

/// DPA_SetPtr (ordinal 335): the pointer at `i` replaced, the array
/// lengthened (with nulls) to reach it.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_SetPtr(h: *mut Dpa, i: i32, p: usize) -> i32 {
    let Some(d) = dpa(h) else { return 0 };
    if i < 0 {
        return 0;
    }
    if i >= d.count {
        if !d.reserve(i + 1) {
            return 0;
        }
        d.count = i + 1;
    }
    d.items()[i as usize] = p;
    1
}

/// DPA_DeletePtr (ordinal 336): the pointer at `i` taken out and given.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_DeletePtr(h: *mut Dpa, i: i32) -> usize {
    let Some(d) = dpa(h) else { return 0 };
    if i < 0 || i >= d.count {
        return 0;
    }
    let items = d.items();
    let p = items[i as usize];
    items.copy_within(i as usize + 1.., i as usize);
    d.count -= 1;
    p
}

/// DPA_DeleteAllPtrs (ordinal 337).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_DeleteAllPtrs(h: *mut Dpa) -> i32 {
    let Some(d) = dpa(h) else { return 0 };
    d.count = 0;
    1
}

/// DPA_Sort (ordinal 338): sorted by `cmp(a, b, lp)` (stable).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_Sort(h: *mut Dpa, cmp: usize, lp: usize) -> i32 {
    let Some(d) = dpa(h) else { return 0 };
    if cmp == 0 {
        return 0;
    }
    let f: Compare = unsafe { core::mem::transmute(cmp) };
    // Insertion sort: stable, no allocation, and these arrays are short.
    let items = d.items();
    for i in 1..items.len() {
        let x = items[i];
        let mut j = i;
        while j > 0 && unsafe { f(items[j - 1], x, lp) } > 0 {
            items[j] = items[j - 1];
            j -= 1;
        }
        items[j] = x;
    }
    1
}

/// DPA_Search (ordinal 339): the index of an item equal to `find` by
/// `cmp`, from `start`; in a sorted array (DPAS_SORTED) by halving, and
/// with DPAS_INSERTBEFORE or DPAS_INSERTAFTER where it would go when
/// absent. -1 when not found.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_Search(h: *mut Dpa, find: usize, start: i32, cmp: usize, lp: usize, opts: u32) -> i32 {
    let Some(d) = dpa(h) else { return -1 };
    if cmp == 0 {
        return -1;
    }
    let f: Compare = unsafe { core::mem::transmute(cmp) };
    let items = d.items();
    if opts & DPAS_SORTED != 0 {
        let (mut lo, mut hi) = (0i32, items.len() as i32 - 1);
        while lo <= hi {
            let mid = (lo + hi) / 2;
            let c = unsafe { f(find, items[mid as usize], lp) };
            if c == 0 {
                return mid;
            }
            if c < 0 { hi = mid - 1 } else { lo = mid + 1 }
        }
        return if opts & (DPAS_INSERTBEFORE | DPAS_INSERTAFTER) != 0 { lo } else { -1 };
    }
    let from = start.max(0) as usize;
    items.iter().skip(from).position(|&x| unsafe { f(find, x, lp) } == 0).map_or(-1, |i| (i + from) as i32)
}

/// DPA_EnumCallback (ordinal 385): `f(p, lp)` for each pointer until it
/// gives 0.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_EnumCallback(h: *mut Dpa, f: usize, lp: usize) {
    let Some(d) = dpa(h) else { return };
    if f == 0 {
        return;
    }
    let f: EnumProc = unsafe { core::mem::transmute(f) };
    let mut i = 0;
    while i < d.count {
        if unsafe { f(*d.ptrs.add(i as usize), lp) } == 0 {
            break;
        }
        i += 1;
    }
}

/// DPA_DestroyCallback (ordinal 386): DPA_EnumCallback, then DPA_Destroy.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DPA_DestroyCallback(h: *mut Dpa, f: usize, lp: usize) {
    DPA_EnumCallback(h, f, lp);
    DPA_Destroy(h);
}

// ---- DSA: items of one size ----

#[repr(C)]
pub struct Dsa {
    count: i32,
    data: *mut u8,
    max: i32,
    size: i32,
    grow: i32,
}

fn dsa<'a>(h: *mut Dsa) -> Option<&'a mut Dsa> {
    unsafe { h.as_mut() }
}

impl Dsa {
    fn at(&self, i: i32) -> *mut u8 {
        unsafe { self.data.add((i * self.size) as usize) }
    }

    fn reserve(&mut self, n: i32) -> bool {
        if n <= self.max {
            return true;
        }
        let max = (n + self.grow - 1) / self.grow * self.grow;
        let p = ReAlloc(self.data, (max * self.size) as u32);
        if p.is_null() {
            return false;
        }
        self.data = p;
        self.max = max;
        true
    }
}

/// DSA_Create (ordinal 320): an empty array of `size`-byte items.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DSA_Create(size: i32, grow: i32) -> *mut Dsa {
    if size <= 0 {
        return null_mut();
    }
    let d = Alloc(core::mem::size_of::<Dsa>() as u32) as *mut Dsa;
    if let Some(d) = dsa(d) {
        d.size = size;
        d.grow = grow.max(1);
    }
    d
}

/// DSA_Destroy (ordinal 321).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DSA_Destroy(h: *mut Dsa) -> i32 {
    let Some(d) = dsa(h) else { return 0 };
    Free(d.data);
    Free(h as *mut u8)
}

/// DSA_GetItem (ordinal 322): item `i` copied to `out`.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DSA_GetItem(h: *mut Dsa, i: i32, out: *mut u8) -> i32 {
    let Some(d) = dsa(h) else { return 0 };
    if i < 0 || i >= d.count || out.is_null() {
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(d.at(i), out, d.size as usize) };
    1
}

/// DSA_GetItemPtr (ordinal 323): where item `i` is kept, or none.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DSA_GetItemPtr(h: *mut Dsa, i: i32) -> *mut u8 {
    match dsa(h) {
        Some(d) if i >= 0 && i < d.count => d.at(i),
        _ => null_mut(),
    }
}

/// DSA_InsertItem (ordinal 324): a copy of `item` put at `i` (at the end
/// past it); its index, or -1.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DSA_InsertItem(h: *mut Dsa, i: i32, item: *const u8) -> i32 {
    let Some(d) = dsa(h) else { return -1 };
    if i < 0 || item.is_null() {
        return -1;
    }
    let i = i.min(d.count);
    if !d.reserve(d.count + 1) {
        return -1;
    }
    unsafe {
        core::ptr::copy(d.at(i), d.at(i + 1), ((d.count - i) * d.size) as usize);
        core::ptr::copy_nonoverlapping(item, d.at(i), d.size as usize);
    }
    d.count += 1;
    i
}

/// DSA_SetItem (ordinal 325): item `i` replaced, the array lengthened
/// (with zeros) to reach it.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DSA_SetItem(h: *mut Dsa, i: i32, item: *const u8) -> i32 {
    let Some(d) = dsa(h) else { return 0 };
    if i < 0 || item.is_null() {
        return 0;
    }
    if i >= d.count {
        if !d.reserve(i + 1) {
            return 0;
        }
        d.count = i + 1;
    }
    unsafe { core::ptr::copy_nonoverlapping(item, d.at(i), d.size as usize) };
    1
}

/// DSA_DeleteItem (ordinal 326).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DSA_DeleteItem(h: *mut Dsa, i: i32) -> i32 {
    let Some(d) = dsa(h) else { return 0 };
    if i < 0 || i >= d.count {
        return 0;
    }
    unsafe { core::ptr::copy(d.at(i + 1), d.at(i), ((d.count - i - 1) * d.size) as usize) };
    d.count -= 1;
    1
}

/// DSA_DeleteAllItems (ordinal 327).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DSA_DeleteAllItems(h: *mut Dsa) -> i32 {
    let Some(d) = dsa(h) else { return 0 };
    d.count = 0;
    1
}

/// DSA_EnumCallback (ordinal 387): `f(item, lp)` for each item until it
/// gives 0.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DSA_EnumCallback(h: *mut Dsa, f: usize, lp: usize) {
    let Some(d) = dsa(h) else { return };
    if f == 0 {
        return;
    }
    let f: EnumProc = unsafe { core::mem::transmute(f) };
    let mut i = 0;
    while i < d.count {
        if unsafe { f(d.at(i) as usize, lp) } == 0 {
            break;
        }
        i += 1;
    }
}

/// DSA_DestroyCallback (ordinal 388): DSA_EnumCallback, then DSA_Destroy.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DSA_DestroyCallback(h: *mut Dsa, f: usize, lp: usize) {
    DSA_EnumCallback(h, f, lp);
    DSA_Destroy(h);
}
