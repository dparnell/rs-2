//! MMDEVAPI: WASAPI, the sound of Windows since Vista, on the kernel's
//! streams. An output and an input device (IMMDeviceEnumerator), each with
//! IAudioClient(2) in shared mode; the engine's format is 32-bit float,
//! stereo, 48 kHz, a period 10 ms.
//!
//! A stream's thread is Windows' audio engine: it takes what the program
//! put in the buffer to the kernel, a period at a time (or the other way),
//! and sets the program's event after each. The kernel's mixer needs more
//! ahead than Windows' engine, so it starts by taking several periods
//! quickly; what the program sees of its buffer is the same.
//!
//! Not here: exclusive mode and loopback (refused), IAudioClient3,
//! the sessions and the devices' own volume.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use mmfmt::wav::WaveFormat;

use crate::format::{self, Format};
use crate::sys::*;
use crate::trace;

const S_OK: u32 = 0;
const S_FALSE: u32 = 1;
const E_NOTIMPL: u32 = 0x8000_4001;
const E_NOINTERFACE: u32 = 0x8000_4002;
const E_POINTER: u32 = 0x8000_4003;
const E_INVALIDARG: u32 = 0x8007_0057;
const E_NOTFOUND: u32 = 0x8007_0490;
const E_OUTOFMEMORY: u32 = 0x8007_000e;
const CLASS_E_NOAGGREGATION: u32 = 0x8004_0110;
const CLASS_E_CLASSNOTAVAILABLE: u32 = 0x8004_0111;

const NOT_INITIALIZED: u32 = 0x8889_0001;
const ALREADY_INITIALIZED: u32 = 0x8889_0002;
const WRONG_ENDPOINT_TYPE: u32 = 0x8889_0003;
const NOT_STOPPED: u32 = 0x8889_0005;
const BUFFER_TOO_LARGE: u32 = 0x8889_0006;
const OUT_OF_ORDER: u32 = 0x8889_0007;
const UNSUPPORTED_FORMAT: u32 = 0x8889_0008;
const INVALID_SIZE: u32 = 0x8889_0009;
const DEVICE_IN_USE: u32 = 0x8889_000a;
const EXCLUSIVE_MODE_NOT_ALLOWED: u32 = 0x8889_000e;
const EVENTHANDLE_NOT_EXPECTED: u32 = 0x8889_0011;
const EVENTHANDLE_NOT_SET: u32 = 0x8889_0014;
const BUFFER_EMPTY: u32 = 0x0889_0001;

const STREAMFLAGS_LOOPBACK: u32 = 0x2_0000;
const STREAMFLAGS_EVENTCALLBACK: u32 = 0x4_0000;
const STREAMFLAGS_AUTOCONVERTPCM: u32 = 0x8000_0000;
const BUFFERFLAGS_DISCONTINUITY: u32 = 1;
const BUFFERFLAGS_SILENT: u32 = 2;

const RATE: u32 = 48000;
const PERIOD_MS: u32 = 10;
/// How much sound the kernel gets ahead (waveout.rs).
const AHEAD_MS: u32 = 200;

/// eRender, eCapture; eAll for a collection.
const RENDER: u32 = 0;
const CAPTURE: u32 = 1;
const ALL: u32 = 2;

type Guid = [u8; 16];

const fn guid(a: u32, b: u16, c: u16, d: [u8; 8]) -> Guid {
    let (a, b, c) = (a.to_le_bytes(), b.to_le_bytes(), c.to_le_bytes());
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

const CLSID_ENUMERATOR: Guid = guid(0xbcde_0395, 0xe52f, 0x467c, [0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e]);
const IID_IUNKNOWN: Guid = guid(0, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_IAGILEOBJECT: Guid = guid(0x94ea_2b94, 0xe9cc, 0x49e0, [0xc0, 0xff, 0xee, 0x64, 0xca, 0x8f, 0x5b, 0x90]);
const IID_ICLASSFACTORY: Guid = guid(1, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46]);
const IID_ENUMERATOR: Guid = guid(0xa956_64d2, 0x9614, 0x4f35, [0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6]);
const IID_COLLECTION: Guid = guid(0x0bd7_a1be, 0x7a1a, 0x44db, [0x83, 0x97, 0xcc, 0x53, 0x92, 0x38, 0x7b, 0x5e]);
const IID_DEVICE: Guid = guid(0xd666_063f, 0x1587, 0x4e43, [0x81, 0xf1, 0xb9, 0x48, 0xe8, 0x07, 0x36, 0x3f]);
const IID_ENDPOINT: Guid = guid(0x1be0_9788, 0x6894, 0x4089, [0x85, 0x86, 0x9a, 0x2a, 0x6c, 0x26, 0x5a, 0xc5]);
const IID_PROPERTYSTORE: Guid = guid(0x886d_8eeb, 0x8cf2, 0x4446, [0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99]);
const IID_CLIENT: Guid = guid(0x1cb9_ad4c, 0xdbfa, 0x4c32, [0xb1, 0x78, 0xc2, 0xf5, 0x68, 0xa7, 0x03, 0xb2]);
const IID_CLIENT2: Guid = guid(0x7267_78cd, 0xf60a, 0x4eda, [0x82, 0xde, 0xe4, 0x76, 0x10, 0xcd, 0x78, 0xaa]);
const IID_RENDER: Guid = guid(0xf294_acfc, 0x3146, 0x4483, [0xa7, 0xbf, 0xad, 0xdc, 0xa7, 0xc2, 0x60, 0xe2]);
const IID_CAPTURE: Guid = guid(0xc8ad_bd64, 0xe71e, 0x48a0, [0xa4, 0xde, 0x18, 0x5c, 0x39, 0x5c, 0xd3, 0x17]);
const IID_CLOCK: Guid = guid(0xcd63_314f, 0x3fba, 0x4a1b, [0x81, 0x2c, 0xef, 0x96, 0x35, 0x87, 0x28, 0xe7]);
const IID_VOLUME: Guid = guid(0x87ce_5498, 0x68d6, 0x44e5, [0x92, 0x15, 0x6d, 0xa4, 0x7e, 0xf8, 0x83, 0xd8]);
const IID_OPERATION: Guid = guid(0x72a2_2d78, 0xcde4, 0x431d, [0xb8, 0xcc, 0x84, 0x3a, 0x71, 0x19, 0x9b, 0x6d]);

fn iid(p: usize) -> Guid {
    unsafe { (p as *const Guid).read_unaligned() }
}

// ---- The streams ----

struct Stream {
    id: u32,
    flow: u32,
    fmt: Format,
    kernel: u32,
    wake: Event,
    /// The program's event, and whether it said it has one.
    event: u32,
    wants_event: bool,
    running: bool,
    closed: bool,
    /// The program's buffer: how many frames, and the part it has now.
    frames: u32,
    given: Vec<u8>,
    held: Option<u32>,
    /// Output: what it filled, as the device's bytes.
    filled: VecDeque<u8>,
    /// Input: packets (the first frame's number, the time, the bytes).
    packets: VecDeque<(u64, u64, Vec<u8>)>,
    lost: bool,
    /// Device bytes written and played (or recorded) since the last reset,
    /// and the kernel's last count.
    written: u64,
    played: u64,
    last: u32,
    ticked: u32,
    volume: f32,
    mute: bool,
}

static STREAMS: Global<Vec<Box<Stream>>> = Global::new(Vec::new());

fn with<R>(id: u32, f: impl FnOnce(&mut Stream) -> Result<R, u32>) -> Result<R, u32> {
    STREAMS.with(|v| v.iter_mut().find(|s| s.id == id && !s.closed).map_or(Err(NOT_INITIALIZED), |s| f(s)))
}

/// The time in 100 ns units, as QueryPerformanceCounter counts it.
fn now() -> u64 {
    let (mut t, mut hz) = (0u64, 0u32);
    unsafe {
        DosTmrQueryTime(&mut t);
        DosTmrQueryFreq(&mut hz);
    }
    (t as u128 * 10_000_000 / hz.max(1) as u128) as u64
}

impl Stream {
    fn block(&self) -> u32 {
        self.fmt.app.block_align as u32
    }

    fn dev_block(&self) -> u64 {
        self.fmt.dev.block_align.max(1) as u64
    }

    fn dev_bytes(&self, ms: u32) -> usize {
        (self.fmt.dev.rate * ms / 1000).max(1) as usize * self.dev_block() as usize
    }

    fn update(&mut self) {
        let mut n = 0;
        if self.flow == RENDER && unsafe { Rs2AudioQueryPos(self.kernel, &mut n) } == 0 {
            self.played += n.wrapping_sub(self.last) as u64;
            self.last = n;
        }
    }

    /// Frames in the buffer.
    fn padding(&self) -> u32 {
        if self.flow == RENDER {
            (self.filled.len() as u64 / self.dev_block()) as u32
        } else {
            self.packets.iter().map(|p| p.2.len() as u32 / self.block()).sum()
        }
    }

    /// Take a period from the buffer to the kernel.
    fn play(&mut self) -> bool {
        let ahead = self.dev_bytes(AHEAD_MS) as u64;
        if self.filled.is_empty() || self.written.saturating_sub(self.played) >= ahead {
            return false;
        }
        let n = self.dev_bytes(PERIOD_MS).min(self.filled.len());
        let d: Vec<u8> = self.filled.drain(..n).collect();
        unsafe { Rs2AudioWrite(self.kernel, d.as_ptr(), n as u32) };
        self.written += n as u64;
        true
    }

    /// Read what was recorded, as packets of a period.
    fn record(&mut self) -> bool {
        let (want, block) = (self.dev_bytes(PERIOD_MS), self.dev_block());
        let mut d = alloc::vec![0u8; want];
        let mut n = 0;
        unsafe { Rs2AudioRead(self.kernel, d.as_mut_ptr(), want as u32, 0, &mut n) };
        d.truncate(n as usize);
        if n == 0 {
            return false;
        }
        let at = self.played / block;
        self.played += n as u64;
        // (The first is not taken away while the program reads it.)
        while self.padding() + n / block as u32 > self.frames && self.packets.len() > self.held.is_some() as usize {
            self.packets.remove(self.held.is_some() as usize);
            self.lost = true;
        }
        self.packets.push_back((at, now(), from_device(&self.fmt, &d)));
        true
    }

    fn set_volume(&self) {
        let v = if self.mute { 0 } else { (self.volume * 65535.0) as u32 };
        unsafe { Rs2AudioSetVolume(self.kernel, format::kernel_volume(v)) };
    }
}

/// The device's 16-bit samples as the program's.
fn from_device(f: &Format, d: &[u8]) -> Vec<u8> {
    if f.direct() {
        return d.to_vec();
    }
    let s = d.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]));
    match (f.app.tag, f.app.bits) {
        (3, _) => s.flat_map(|x| (x as f32 / 32768.0).to_le_bytes()).collect(),
        (_, 24) => s.flat_map(|x| ((x as i32) << 8).to_le_bytes().into_iter().take(3)).collect(),
        (_, 32) => s.flat_map(|x| ((x as i32) << 16).to_le_bytes()).collect(),
        _ => d.to_vec(),
    }
}

extern "stdcall" fn run(id: usize) -> u32 {
    let id = id as u32;
    urgent();
    loop {
        let step = STREAMS.with(|v| {
            let i = v.iter().position(|s| s.id == id)?;
            let s = &mut v[i];
            if s.closed {
                let s = v.remove(i);
                unsafe { Rs2AudioClose(s.kernel) };
                s.wake.close();
                return None;
            }
            if !s.running {
                return Some((s.wake, 0, FOREVER));
            }
            s.update();
            let moved = if s.flow == RENDER { s.play() } else { s.record() };
            // The engine ticks whether there is anything in the buffer or not.
            let t = GetTickCount();
            let tick = moved || t.wrapping_sub(s.ticked) >= PERIOD_MS;
            if tick {
                s.ticked = t;
            }
            Some((s.wake, if tick { s.event } else { 0 }, if moved { 1 } else { 4 }))
        });
        let Some((wake, event, ms)) = step else { return 0 };
        if event != 0 {
            unsafe { SetEvent(event) };
        }
        wake.wait(ms);
    }
}

// ---- The objects ----

/// Every object here: its vtable, its references, what it is.
#[repr(C)]
struct Com {
    vtbl: *const unsafe extern "C" fn(),
    refs: AtomicU32,
    iids: &'static [Guid],
    /// RENDER, CAPTURE (or ALL).
    flow: u32,
    /// A client's stream (0 before Initialize).
    stream: AtomicU32,
    /// The client a service is of; an activation's result.
    owner: AtomicUsize,
    /// It is a client: its stream ends with it.
    client: bool,
    result: AtomicU32,
}

fn com<'a>(p: usize) -> &'a Com {
    unsafe { &*(p as *const Com) }
}

fn make<const N: usize>(vtbl: &'static Vtbl<N>, iids: &'static [Guid], flow: u32) -> usize {
    Box::into_raw(Box::new(Com {
        vtbl: vtbl.0.as_ptr(),
        refs: AtomicU32::new(1),
        iids,
        flow,
        stream: AtomicU32::new(0),
        owner: AtomicUsize::new(0),
        client: false,
        result: AtomicU32::new(0),
    })) as usize
}

/// Slot `n` of a COM object of the program's or of this DLL's.
fn slot(p: usize, n: usize) -> usize {
    rdp(rdp(p, 0), n * crate::PTR)
}

fn release(p: usize) {
    if p != 0 {
        let f: unsafe extern "stdcall" fn(usize) -> u32 = unsafe { core::mem::transmute(slot(p, 2)) };
        unsafe { f(p) };
    }
}

extern "stdcall" fn query(p: usize, id: usize, out: usize) -> u32 {
    if out == 0 || id == 0 {
        return E_POINTER;
    }
    let g = iid(id);
    let c = com(p);
    if g == IID_IUNKNOWN || g == IID_IAGILEOBJECT || c.iids.contains(&g) {
        c.refs.fetch_add(1, Ordering::Relaxed);
        wrp(out, 0, p);
        return S_OK;
    }
    // A device is an IMMEndpoint too.
    if g == IID_ENDPOINT && c.iids.contains(&IID_DEVICE) {
        wrp(out, 0, make(&ENDPOINT, &[IID_ENDPOINT], c.flow));
        return S_OK;
    }
    wrp(out, 0, 0);
    E_NOINTERFACE
}

extern "stdcall" fn com_add_ref(p: usize) -> u32 {
    com(p).refs.fetch_add(1, Ordering::Relaxed) + 1
}

extern "stdcall" fn com_release(p: usize) -> u32 {
    let n = com(p).refs.fetch_sub(1, Ordering::AcqRel) - 1;
    if n == 0 {
        let c = unsafe { Box::from_raw(p as *mut Com) };
        if c.client {
            let _ = with(c.stream.load(Ordering::Acquire), |s| {
                s.closed = true;
                s.wake.post();
                Ok(())
            });
        }
        release(c.owner.load(Ordering::Acquire));
    }
    n
}

/// Hand out a new object as the interface asked for.
fn hand(p: usize, id: usize, out: usize) -> u32 {
    let r = query(p, id, out);
    com_release(p);
    r
}

/// CoTaskMemAlloc's memory with `d` in it.
fn task_mem(d: &[u8]) -> usize {
    static F: AtomicUsize = AtomicUsize::new(0);
    let mut f = F.load(Ordering::Relaxed);
    if f == 0 {
        f = ole_function(c"CoTaskMemAlloc");
        F.store(f, Ordering::Relaxed);
    }
    if f == 0 {
        return 0;
    }
    let f: extern "stdcall" fn(usize) -> usize = unsafe { core::mem::transmute(f) };
    let p = f(d.len());
    if p != 0 {
        put(p, d.len() as u32, d);
    }
    p
}

/// OLE32's function (a program that has come this far has OLE32).
#[cfg(target_arch = "x86")]
fn ole_function(name: &core::ffi::CStr) -> usize {
    let (mut h, mut a) = (0, 0usize);
    unsafe {
        if DosQueryModuleHandle(c"W32OLE".as_ptr() as _, &mut h) == 0 {
            DosQueryProcAddr(h, 0, name.as_ptr() as _, &mut a);
        }
    }
    a
}

#[cfg(target_arch = "x86_64")]
fn ole_function(name: &core::ffi::CStr) -> usize {
    unsafe extern "stdcall" {
        #[link_name = "W32KERN.GetProcAddress"]
        fn GetProcAddress(h: usize, name: *const u8) -> usize;
    }
    unsafe { GetProcAddress(LoadLibraryA(c"OLE32.DLL".as_ptr() as *const u8), name.as_ptr() as *const u8) }
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect()
}

fn wide_at(p: usize) -> String {
    let mut n = 0;
    while p != 0 && n < 256 && rd16(p, 2 * n) != 0 {
        n += 1;
    }
    (0..n).map(|i| char::from_u32(rd16(p, 2 * i)).unwrap_or('?')).collect()
}

fn there(flow: u32) -> bool {
    match flow {
        RENDER => crate::waveout::waveOutGetNumDevs() != 0,
        CAPTURE => crate::wavein::waveInGetNumDevs() != 0,
        _ => false,
    }
}

fn device_id(flow: u32) -> &'static str {
    if flow == RENDER {
        "{0.0.0.00000000}.{72733200-6175-6469-6f00-000000000001}"
    } else {
        "{0.0.1.00000000}.{72733200-6175-6469-6f00-000000000002}"
    }
}

fn device(flow: u32) -> usize {
    make(&DEVICE, &[IID_DEVICE], flow)
}

// ---- IClassFactory, IMMDeviceEnumerator, IMMDeviceCollection ----

/// MMDEVAPI's DllGetClassObject: the device enumerator's class.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DllGetClassObject(clsid: usize, id: usize, out: usize) -> u32 {
    if clsid == 0 || id == 0 || out == 0 {
        return E_POINTER;
    }
    if iid(clsid) != CLSID_ENUMERATOR {
        wrp(out, 0, 0);
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    hand(make(&FACTORY, &[IID_ICLASSFACTORY], ALL), id, out)
}

extern "stdcall" fn factory_create(_p: usize, outer: usize, id: usize, out: usize) -> u32 {
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    hand(make(&ENUMERATOR, &[IID_ENUMERATOR], ALL), id, out)
}

extern "stdcall" fn ok2(_p: usize, _a: usize) -> u32 {
    S_OK
}

extern "stdcall" fn enum_endpoints(_p: usize, flow: u32, mask: u32, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    if flow > ALL || mask == 0 || mask & !0xf != 0 {
        return E_INVALIDARG;
    }
    // (Both are active; there are no others. 3: none.)
    let flow = if mask & 1 == 0 {
        3
    } else {
        flow
    };
    wrp(out, 0, make(&COLLECTION, &[IID_COLLECTION], flow));
    S_OK
}

extern "stdcall" fn enum_default(_p: usize, flow: u32, role: u32, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    wrp(out, 0, 0);
    if flow > CAPTURE || role > 2 {
        return E_INVALIDARG;
    }
    if !there(flow) {
        return E_NOTFOUND;
    }
    wrp(out, 0, device(flow));
    S_OK
}

extern "stdcall" fn enum_device(_p: usize, id: usize, out: usize) -> u32 {
    if out == 0 || id == 0 {
        return E_POINTER;
    }
    wrp(out, 0, 0);
    let id = wide_at(id);
    match [RENDER, CAPTURE].into_iter().find(|&f| there(f) && device_id(f).eq_ignore_ascii_case(&id)) {
        Some(f) => {
            wrp(out, 0, device(f));
            S_OK
        }
        None => E_NOTFOUND,
    }
}

fn members(p: usize) -> impl Iterator<Item = u32> {
    let f = com(p).flow;
    [RENDER, CAPTURE].into_iter().filter(move |&x| (f == x || f == ALL) && there(x))
}

extern "stdcall" fn list_count(p: usize, n: usize) -> u32 {
    if n == 0 {
        return E_POINTER;
    }
    wr(n, 0, members(p).count() as u32);
    S_OK
}

extern "stdcall" fn list_item(p: usize, i: u32, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    let d = members(p).nth(i as usize);
    wrp(out, 0, d.map_or(0, device));
    if d.is_some() { S_OK } else { E_INVALIDARG }
}

// ---- IMMDevice, IMMEndpoint, its properties ----

extern "stdcall" fn dev_activate(p: usize, id: usize, _ctx: u32, _params: usize, out: usize) -> u32 {
    if out == 0 || id == 0 {
        return E_POINTER;
    }
    wrp(out, 0, 0);
    if ![IID_CLIENT, IID_CLIENT2].contains(&iid(id)) {
        trace!("IMMDevice::Activate: no such interface {:x?}", iid(id));
        return E_NOINTERFACE;
    }
    let c = make(&CLIENT, &[IID_CLIENT, IID_CLIENT2], com(p).flow);
    unsafe { (*(c as *mut Com)).client = true };
    wrp(out, 0, c);
    S_OK
}

extern "stdcall" fn dev_store(p: usize, _access: u32, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    wrp(out, 0, make(&STORE, &[IID_PROPERTYSTORE], com(p).flow));
    S_OK
}

extern "stdcall" fn dev_id(p: usize, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    let m = task_mem(&wide(device_id(com(p).flow)));
    wrp(out, 0, m);
    if m == 0 { E_OUTOFMEMORY } else { S_OK }
}

/// DEVICE_STATE_ACTIVE.
extern "stdcall" fn dev_state(_p: usize, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    wr(out, 0, 1);
    S_OK
}

extern "stdcall" fn end_flow(p: usize, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    wr(out, 0, com(p).flow);
    S_OK
}

const PKEY_DEVICE: Guid = guid(0xa45c_254e, 0xdf1c, 0x4efd, [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0]);
const PKEY_INTERFACE: Guid = guid(0x026e_516e, 0xb814, 0x414b, [0x83, 0xcd, 0x85, 0x6d, 0x6f, 0xef, 0x48, 0x22]);
const PKEY_ENDPOINT: Guid = guid(0x1da5_d803, 0xd492, 0x4edd, [0x8c, 0x23, 0xe0, 0xc0, 0xff, 0xee, 0x7f, 0x0e]);
const PKEY_ENGINE: Guid = guid(0xf19f_064d, 0x082c, 0x4e27, [0xbc, 0x73, 0x68, 0x82, 0xa1, 0xbb, 0x8e, 0x4c]);

/// Device_FriendlyName, Device_DeviceDesc, DeviceInterface_FriendlyName,
/// AudioEndpoint_FormFactor, AudioEngine_DeviceFormat.
const KEYS: [(Guid, u32); 5] = [(PKEY_DEVICE, 14), (PKEY_DEVICE, 2), (PKEY_INTERFACE, 2), (PKEY_ENDPOINT, 0), (PKEY_ENGINE, 0)];

extern "stdcall" fn store_count(_p: usize, n: usize) -> u32 {
    if n == 0 {
        return E_POINTER;
    }
    wr(n, 0, KEYS.len() as u32);
    S_OK
}

extern "stdcall" fn store_at(_p: usize, i: u32, key: usize) -> u32 {
    let Some(k) = KEYS.get(i as usize).filter(|_| key != 0) else { return E_INVALIDARG };
    put(key, 16, &k.0);
    wr(key, 16, k.1);
    S_OK
}

/// A PROPVARIANT: VT_LPWSTR (31), VT_UI4 (19), VT_BLOB (65), VT_EMPTY for
/// what there is not.
extern "stdcall" fn store_get(p: usize, key: usize, v: usize) -> u32 {
    if key == 0 || v == 0 {
        return E_POINTER;
    }
    put(v, 24, &[0; 8 + 2 * crate::PTR]);
    let out = com(p).flow == RENDER;
    let name = match KEYS.iter().position(|k| *k == (iid(key), rd(key, 16))) {
        Some(0) if out => "Speakers (rs2 Audio)",
        Some(0) => "Microphone (rs2 Audio)",
        Some(1) if out => "Speakers",
        Some(1) => "Microphone",
        Some(2) => "rs2 Audio",
        Some(3) => {
            // Speakers (1), Microphone (4).
            wr16(v, 0, 19);
            wr(v, 8, if out { 1 } else { 4 });
            return S_OK;
        }
        Some(4) => {
            let f = mix_format();
            let m = task_mem(&f);
            if m == 0 {
                return E_OUTOFMEMORY;
            }
            wr16(v, 0, 65);
            wr(v, 8, f.len() as u32);
            wrp(v, 8 + crate::PTR, m);
            return S_OK;
        }
        _ => return S_OK,
    };
    let m = task_mem(&wide(name));
    if m == 0 {
        return E_OUTOFMEMORY;
    }
    wr16(v, 0, 31);
    wrp(v, 8, m);
    S_OK
}

/// STG_E_ACCESSDENIED.
extern "stdcall" fn store_set(_p: usize, _key: usize, _v: usize) -> u32 {
    0x8003_0005
}

extern "stdcall" fn store_commit(_p: usize) -> u32 {
    S_OK
}

// ---- IAudioClient ----

/// WAVEFORMATEXTENSIBLE of the engine's format.
fn mix_format() -> [u8; 40] {
    let mut f = [0u8; 40];
    let b = f.as_mut_ptr() as usize;
    wr16(b, 0, 0xfffe);
    wr16(b, 2, 2);
    wr(b, 4, RATE);
    wr(b, 8, RATE * 8);
    wr16(b, 12, 8);
    wr16(b, 14, 32);
    wr16(b, 16, 22);
    wr16(b, 18, 32);
    // Front left and right; KSDATAFORMAT_SUBTYPE_IEEE_FLOAT.
    wr(b, 20, 3);
    f[24..].copy_from_slice(&guid(3, 0, 0x10, [0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]));
    f
}

/// The format at `p`, if a stream can have it (`any`: with the rate and
/// the channels converted, which the kernel does).
fn format_at(p: usize, any: bool) -> Option<Format> {
    let f = Format::read(p)?;
    let a: &WaveFormat = &f.app;
    (matches!(a.tag, 1 | 3) && (any || a.rate == RATE && a.channels == 2)).then_some(f)
}

extern "stdcall" fn cl_initialize(p: usize, mode: u32, flags: u32, duration: i64, _period: i64, fmt: usize, _session: usize) -> u32 {
    let c = com(p);
    if fmt == 0 {
        return E_POINTER;
    }
    if c.stream.load(Ordering::Acquire) != 0 {
        return ALREADY_INITIALIZED;
    }
    if mode != 0 {
        return if mode == 1 { EXCLUSIVE_MODE_NOT_ALLOWED } else { E_INVALIDARG };
    }
    if flags & STREAMFLAGS_LOOPBACK != 0 {
        return if c.flow == RENDER { E_NOTIMPL } else { WRONG_ENDPOINT_TYPE };
    }
    let Some(f) = format_at(fmt, flags & STREAMFLAGS_AUTOCONVERTPCM != 0) else { return UNSUPPORTED_FORMAT };
    // At least three periods, at most two seconds.
    let ms = (duration.clamp(0, 20_000_000) as u32).div_ceil(10_000).max(3 * PERIOD_MS);
    let frames = (f.app.rate * ms).div_ceil(1000);
    let mut kernel = 0;
    let (rate, ch, bits) = (f.dev.rate, f.dev.channels as u32, f.dev.bits as u32);
    let r = unsafe { if c.flow == RENDER { Rs2AudioOpen(rate, ch, bits, &mut kernel) } else { Rs2AudioOpenInput(rate, ch, bits, &mut kernel) } };
    if r != 0 {
        return DEVICE_IN_USE;
    }
    unsafe { Rs2AudioPause(kernel, 1) };
    let id = crate::waveout::new_handle();
    let s = Stream {
        id,
        flow: c.flow,
        fmt: f,
        kernel,
        wake: Event::new(),
        event: 0,
        wants_event: flags & STREAMFLAGS_EVENTCALLBACK != 0,
        running: false,
        closed: false,
        frames,
        given: alloc::vec![0; (frames * f.app.block_align as u32) as usize],
        held: None,
        filled: VecDeque::new(),
        packets: VecDeque::new(),
        lost: false,
        written: 0,
        played: 0,
        last: 0,
        ticked: 0,
        volume: 1.0,
        mute: false,
    };
    s.set_volume();
    STREAMS.with(|v| v.push(Box::new(s)));
    if !crate::sys::spawn(run, id as usize) {
        STREAMS.with(|v| v.retain(|s| s.id != id));
        unsafe { Rs2AudioClose(kernel) };
        return E_OUTOFMEMORY;
    }
    c.stream.store(id, Ordering::Release);
    trace!("IAudioClient::Initialize {:?}: {frames} frames, flags {flags:#x} -> {id:x}", f.app);
    S_OK
}

/// A value of the stream's to `out`.
fn tell(p: usize, out: usize, f: impl FnOnce(&mut Stream) -> u32) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    match with(com(p).stream.load(Ordering::Acquire), |s| Ok(f(s))) {
        Ok(v) => {
            wr(out, 0, v);
            S_OK
        }
        Err(e) => e,
    }
}

fn act(p: usize, f: impl FnOnce(&mut Stream) -> Result<u32, u32>) -> u32 {
    with(com(p).stream.load(Ordering::Acquire), f).unwrap_or_else(|e| e)
}

extern "stdcall" fn cl_size(p: usize, out: usize) -> u32 {
    tell(p, out, |s| s.frames)
}

fn wr64(p: usize, v: u64) {
    if p != 0 {
        unsafe { (p as *mut u64).write_unaligned(v) }
    }
}

extern "stdcall" fn cl_latency(p: usize, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    act(p, |s| {
        wr64(out, if s.flow == RENDER { AHEAD_MS as u64 * 10_000 } else { 0 });
        Ok(S_OK)
    })
}

extern "stdcall" fn cl_padding(p: usize, out: usize) -> u32 {
    tell(p, out, |s| s.padding())
}

extern "stdcall" fn cl_supported(_p: usize, mode: u32, fmt: usize, closest: usize) -> u32 {
    if fmt == 0 || mode == 0 && closest == 0 {
        return E_POINTER;
    }
    if closest != 0 {
        wrp(closest, 0, 0);
    }
    if mode != 0 {
        return if mode == 1 { EXCLUSIVE_MODE_NOT_ALLOWED } else { E_INVALIDARG };
    }
    if format_at(fmt, false).is_some() {
        return S_OK;
    }
    wrp(closest, 0, task_mem(&mix_format()));
    S_FALSE
}

extern "stdcall" fn cl_mix(_p: usize, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    let m = task_mem(&mix_format());
    wrp(out, 0, m);
    if m == 0 { E_OUTOFMEMORY } else { S_OK }
}

extern "stdcall" fn cl_period(_p: usize, def: usize, min: usize) -> u32 {
    if def == 0 && min == 0 {
        return E_POINTER;
    }
    wr64(def, PERIOD_MS as u64 * 10_000);
    wr64(min, PERIOD_MS as u64 * 10_000);
    S_OK
}

extern "stdcall" fn cl_start(p: usize) -> u32 {
    act(p, |s| {
        if s.running {
            return Err(NOT_STOPPED);
        }
        if s.wants_event && s.event == 0 {
            return Err(EVENTHANDLE_NOT_SET);
        }
        s.running = true;
        unsafe { Rs2AudioPause(s.kernel, 0) };
        s.wake.post();
        Ok(S_OK)
    })
}

extern "stdcall" fn cl_stop(p: usize) -> u32 {
    act(p, |s| {
        if !s.running {
            return Ok(S_FALSE);
        }
        s.running = false;
        unsafe { Rs2AudioPause(s.kernel, 1) };
        Ok(S_OK)
    })
}

extern "stdcall" fn cl_reset(p: usize) -> u32 {
    act(p, |s| {
        if s.running {
            return Err(NOT_STOPPED);
        }
        if s.held.is_some() {
            // AUDCLNT_E_BUFFER_OPERATION_PENDING.
            return Err(0x8889_000b);
        }
        s.filled.clear();
        s.packets.clear();
        unsafe { Rs2AudioStop(s.kernel) };
        unsafe { Rs2AudioPause(s.kernel, 1) };
        s.update();
        s.written = 0;
        s.played = 0;
        Ok(S_OK)
    })
}

extern "stdcall" fn cl_event(p: usize, h: usize) -> u32 {
    if h == 0 {
        return E_INVALIDARG;
    }
    act(p, |s| {
        if !s.wants_event {
            return Err(EVENTHANDLE_NOT_EXPECTED);
        }
        s.event = h as u32;
        Ok(S_OK)
    })
}

extern "stdcall" fn cl_service(p: usize, id: usize, out: usize) -> u32 {
    if id == 0 || out == 0 {
        return E_POINTER;
    }
    wrp(out, 0, 0);
    let c = com(p);
    let stream = c.stream.load(Ordering::Acquire);
    if stream == 0 {
        return NOT_INITIALIZED;
    }
    let o = match iid(id) {
        IID_RENDER if c.flow == RENDER => make(&RENDERER, &[IID_RENDER], c.flow),
        IID_CAPTURE if c.flow == CAPTURE => make(&CAPTURER, &[IID_CAPTURE], c.flow),
        IID_RENDER | IID_CAPTURE => return WRONG_ENDPOINT_TYPE,
        IID_CLOCK => make(&CLOCK, &[IID_CLOCK], c.flow),
        IID_VOLUME => make(&VOLUME, &[IID_VOLUME], c.flow),
        g => {
            trace!("IAudioClient::GetService: no such interface {g:x?}");
            return E_NOINTERFACE;
        }
    };
    com_add_ref(p);
    com(o).owner.store(p, Ordering::Release);
    com(o).stream.store(stream, Ordering::Release);
    wrp(out, 0, o);
    S_OK
}

extern "stdcall" fn cl_offload(_p: usize, _category: u32, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    wr(out, 0, 0);
    S_OK
}

/// AUDCLNT_E_OFFLOAD_MODE_ONLY.
extern "stdcall" fn cl_limits(_p: usize, _fmt: usize, _event: u32, _min: usize, _max: usize) -> u32 {
    0x8889_0024
}

// ---- IAudioRenderClient, IAudioCaptureClient ----

extern "stdcall" fn rn_get(p: usize, n: u32, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    wrp(out, 0, 0);
    act(p, |s| {
        if s.held.is_some() {
            return Err(OUT_OF_ORDER);
        }
        if n > s.frames - s.padding().min(s.frames) {
            return Err(BUFFER_TOO_LARGE);
        }
        if n != 0 {
            s.held = Some(n);
            wrp(out, 0, s.given.as_mut_ptr() as usize);
        }
        Ok(S_OK)
    })
}

extern "stdcall" fn rn_release(p: usize, n: u32, flags: u32) -> u32 {
    act(p, |s| {
        let Some(had) = s.held else { return if n == 0 { Ok(S_OK) } else { Err(OUT_OF_ORDER) } };
        if n > had {
            return Err(INVALID_SIZE);
        }
        s.held = None;
        let d = &mut s.given[..(n * s.fmt.app.block_align as u32) as usize];
        if flags & BUFFERFLAGS_SILENT != 0 {
            d.fill(if s.fmt.app.bits == 8 { 0x80 } else { 0 });
        }
        s.filled.extend(s.fmt.convert(d).iter());
        s.wake.post();
        Ok(S_OK)
    })
}

extern "stdcall" fn cp_get(p: usize, data: usize, n: usize, flags: usize, pos: usize, time: usize) -> u32 {
    if data == 0 || n == 0 || flags == 0 {
        return E_POINTER;
    }
    wrp(data, 0, 0);
    wr(n, 0, 0);
    act(p, |s| {
        if s.held.is_some() {
            return Err(OUT_OF_ORDER);
        }
        let block = s.block();
        let Some(k) = s.packets.front() else { return Ok(BUFFER_EMPTY) };
        let frames = k.2.len() as u32 / block;
        wrp(data, 0, k.2.as_ptr() as usize);
        wr(n, 0, frames);
        wr(flags, 0, if core::mem::take(&mut s.lost) { BUFFERFLAGS_DISCONTINUITY } else { 0 });
        wr64(pos, k.0);
        wr64(time, k.1);
        s.held = Some(frames);
        Ok(S_OK)
    })
}

/// The whole packet, or nothing of it.
extern "stdcall" fn cp_release(p: usize, n: u32) -> u32 {
    act(p, |s| {
        let Some(had) = s.held else { return if n == 0 { Ok(S_OK) } else { Err(OUT_OF_ORDER) } };
        if n != 0 && n != had {
            return Err(INVALID_SIZE);
        }
        s.held = None;
        if n != 0 {
            s.packets.pop_front();
        }
        Ok(S_OK)
    })
}

extern "stdcall" fn cp_next(p: usize, out: usize) -> u32 {
    tell(p, out, |s| s.packets.front().map_or(0, |k| k.2.len() as u32 / s.fmt.app.block_align as u32))
}

// ---- IAudioClock, ISimpleAudioVolume ----

/// The position is in bytes of the program's format.
extern "stdcall" fn ck_frequency(p: usize, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    act(p, |s| {
        wr64(out, s.fmt.app.rate as u64 * s.block() as u64);
        Ok(S_OK)
    })
}

extern "stdcall" fn ck_position(p: usize, pos: usize, time: usize) -> u32 {
    if pos == 0 {
        return E_POINTER;
    }
    act(p, |s| {
        s.update();
        wr64(pos, s.played / s.dev_block() * s.block() as u64);
        wr64(time, now());
        Ok(S_OK)
    })
}

/// AUDIOCLOCK_CHARACTERISTIC_FIXED_FREQ.
extern "stdcall" fn ck_what(_p: usize, out: usize) -> u32 {
    if out == 0 {
        return E_POINTER;
    }
    wr(out, 0, 1);
    S_OK
}

extern "stdcall" fn vol_set(p: usize, v: f32, _ctx: usize) -> u32 {
    if !(0.0..=1.0).contains(&v) {
        return E_INVALIDARG;
    }
    act(p, |s| {
        s.volume = v;
        s.set_volume();
        Ok(S_OK)
    })
}

extern "stdcall" fn vol_get(p: usize, out: usize) -> u32 {
    tell(p, out, |s| s.volume.to_bits())
}

extern "stdcall" fn vol_set_mute(p: usize, on: u32, _ctx: usize) -> u32 {
    act(p, |s| {
        s.mute = on != 0;
        s.set_volume();
        Ok(S_OK)
    })
}

extern "stdcall" fn vol_get_mute(p: usize, out: usize) -> u32 {
    tell(p, out, |s| s.mute as u32)
}

// ---- ActivateAudioInterfaceAsync ----

extern "stdcall" fn op_result(p: usize, hr: usize, out: usize) -> u32 {
    if hr == 0 || out == 0 {
        return E_POINTER;
    }
    let c = com(p);
    let o = c.owner.load(Ordering::Acquire);
    if o != 0 {
        com_add_ref(o);
    }
    wr(hr, 0, c.result.load(Ordering::Acquire));
    wrp(out, 0, o);
    S_OK
}

/// Tell the program's handler, on a thread of its own as Windows does.
extern "stdcall" fn completed(p: usize) -> u32 {
    let (op, handler) = *unsafe { Box::from_raw(p as *mut (usize, usize)) };
    let f: unsafe extern "stdcall" fn(usize, usize) -> u32 = unsafe { core::mem::transmute(slot(handler, 3)) };
    unsafe { f(handler, op) };
    com_release(op);
    release(handler);
    0
}

/// The device `path` names, or the default one of an interface class
/// (DEVINTERFACE_AUDIO_RENDER, _CAPTURE).
#[unsafe(no_mangle)]
pub extern "stdcall" fn ActivateAudioInterfaceAsync(path: usize, id: usize, params: usize, handler: usize, out: usize) -> u32 {
    if path == 0 || id == 0 || handler == 0 || out == 0 {
        return E_POINTER;
    }
    let name = wide_at(path).to_ascii_uppercase();
    let is = |f: u32, class: &str| there(f) && (name == class || name.ends_with(&device_id(f).to_ascii_uppercase()));
    let flow = if is(RENDER, "{E6327CAD-DCEC-4949-AE8A-991E976A79D2}") {
        Some(RENDER)
    } else if is(CAPTURE, "{2EEF81BE-33FA-4800-9670-1CD474972C3F}") {
        Some(CAPTURE)
    } else {
        None
    };
    let op = make(&OPERATION, &[IID_OPERATION], ALL);
    let mut client = 0usize;
    let r = match flow {
        Some(f) => {
            let d = device(f);
            let r = dev_activate(d, id, 0, params, &raw mut client as usize);
            com_release(d);
            r
        }
        None => E_NOTFOUND,
    };
    com(op).owner.store(client, Ordering::Release);
    com(op).result.store(r, Ordering::Release);
    com_add_ref(op);
    let f: unsafe extern "stdcall" fn(usize) -> u32 = unsafe { core::mem::transmute(slot(handler, 1)) };
    unsafe { f(handler) };
    let p = Box::into_raw(Box::new((op, handler)));
    if !spawn(completed, p as usize) {
        drop(unsafe { Box::from_raw(p) });
        release(handler);
        com_release(op);
        com_release(op);
        wrp(out, 0, 0);
        return E_OUTOFMEMORY;
    }
    wrp(out, 0, op);
    S_OK
}

// ---- The vtables ----

#[repr(C)]
struct Vtbl<const N: usize>([unsafe extern "C" fn(); N]);

/// What programs call: in Win32 the stack is realigned to 16 bytes for
/// Rust and the `$n` dwords of arguments copied (as W32OLE's thunk!); in
/// Win64 it is the function.
#[cfg(target_arch = "x86")]
macro_rules! thunk {
    ($label:ident, $target:path, $n:expr) => {
        core::arch::global_asm!(
            concat!(".globl ", stringify!($label)),
            concat!(stringify!($label), ":"),
            "push ebp",
            "mov ebp, esp",
            "push esi",
            "push edi",
            "sub esp, {sz}",
            "and esp, -16",
            "mov ecx, {n}",
            "lea esi, [ebp+8]",
            "mov edi, esp",
            "cld",
            "rep movsd",
            "call {f}",
            "lea esp, [ebp-8]",
            "pop edi",
            "pop esi",
            "pop ebp",
            "ret {r}",
            f = sym $target,
            n = const $n,
            sz = const (($n * 4 + 15) & !15),
            r = const ($n * 4),
        );
        unsafe extern "C" {
            fn $label();
        }
    };
}

#[cfg(target_arch = "x86_64")]
macro_rules! thunk {
    ($label:ident, $target:path, $n:expr) => {
        core::arch::global_asm!(
            concat!(".globl ", stringify!($label)),
            concat!(stringify!($label), ":"),
            "jmp {f}",
            f = sym $target,
        );
        unsafe extern "C" {
            fn $label();
        }
    };
}

/// A vtable: IUnknown's methods, then these (function = label, dwords).
macro_rules! vtable {
    ($name:ident[$len:literal]: $($f:path = $label:ident / $n:expr),* $(,)?) => {
        $(thunk!($label, $f, $n);)*
        static $name: Vtbl<$len> = Vtbl([__wa_query, __wa_add_ref, __wa_release, $($label),*]);
    };
}

thunk!(__wa_query, query, 3);
thunk!(__wa_add_ref, com_add_ref, 1);
thunk!(__wa_release, com_release, 1);
thunk!(__wa_ok2, ok2, 2);

thunk!(__wa_fa_create, factory_create, 4);
static FACTORY: Vtbl<5> = Vtbl([__wa_query, __wa_add_ref, __wa_release, __wa_fa_create, __wa_ok2]);

thunk!(__wa_en_list, enum_endpoints, 4);
thunk!(__wa_en_default, enum_default, 4);
thunk!(__wa_en_device, enum_device, 3);
// (The devices never change: nobody is ever notified.)
static ENUMERATOR: Vtbl<8> = Vtbl([__wa_query, __wa_add_ref, __wa_release, __wa_en_list, __wa_en_default, __wa_en_device, __wa_ok2, __wa_ok2]);

thunk!(__wa_cl_props, cl_props, 2);

/// IAudioClient2::SetClientProperties: the kind of sound changes nothing.
extern "stdcall" fn cl_props(p: usize, props: usize) -> u32 {
    if props == 0 {
        return E_POINTER;
    }
    if com(p).stream.load(Ordering::Acquire) != 0 { ALREADY_INITIALIZED } else { S_OK }
}

vtable!(COLLECTION[5]: list_count = __wa_li_count / 2, list_item = __wa_li_item / 3);
vtable!(DEVICE[7]: dev_activate = __wa_de_activate / 5, dev_store = __wa_de_store / 3, dev_id = __wa_de_id / 2, dev_state = __wa_de_state / 2);
vtable!(ENDPOINT[4]: end_flow = __wa_ep_flow / 2);
vtable!(STORE[8]: store_count = __wa_st_count / 2, store_at = __wa_st_at / 3, store_get = __wa_st_get / 3, store_set = __wa_st_set / 3, store_commit = __wa_st_commit / 1);
vtable!(RENDERER[5]: rn_get = __wa_rn_get / 3, rn_release = __wa_rn_release / 3);
vtable!(CAPTURER[6]: cp_get = __wa_cp_get / 6, cp_release = __wa_cp_release / 2, cp_next = __wa_cp_next / 2);
vtable!(CLOCK[6]: ck_frequency = __wa_ck_frequency / 2, ck_position = __wa_ck_position / 3, ck_what = __wa_ck_what / 2);
vtable!(VOLUME[7]: vol_set = __wa_vo_set / 3, vol_get = __wa_vo_get / 2, vol_set_mute = __wa_vo_set_mute / 3, vol_get_mute = __wa_vo_get_mute / 2);
vtable!(OPERATION[4]: op_result = __wa_op_result / 3);

thunk!(__wa_cl_initialize, cl_initialize, 9);
thunk!(__wa_cl_size, cl_size, 2);
thunk!(__wa_cl_latency, cl_latency, 2);
thunk!(__wa_cl_padding, cl_padding, 2);
thunk!(__wa_cl_supported, cl_supported, 4);
thunk!(__wa_cl_mix, cl_mix, 2);
thunk!(__wa_cl_period, cl_period, 3);
thunk!(__wa_cl_start, cl_start, 1);
thunk!(__wa_cl_stop, cl_stop, 1);
thunk!(__wa_cl_reset, cl_reset, 1);
thunk!(__wa_cl_event, cl_event, 2);
thunk!(__wa_cl_service, cl_service, 3);
thunk!(__wa_cl_offload, cl_offload, 3);
thunk!(__wa_cl_limits, cl_limits, 5);

static CLIENT: Vtbl<18> = Vtbl([
    __wa_query,
    __wa_add_ref,
    __wa_release,
    __wa_cl_initialize,
    __wa_cl_size,
    __wa_cl_latency,
    __wa_cl_padding,
    __wa_cl_supported,
    __wa_cl_mix,
    __wa_cl_period,
    __wa_cl_start,
    __wa_cl_stop,
    __wa_cl_reset,
    __wa_cl_event,
    __wa_cl_service,
    __wa_cl_offload,
    __wa_cl_props,
    __wa_cl_limits,
]);
