//! MEDIA64.DLL: FFmpeg behind the calls of userland64/ffmpeg/media.h.

use std::cell::Cell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::null;
use std::sync::{Arc, OnceLock};

use mse::{Desc, Frame, Kind};

type Handle = *mut c_void;

pub const EOF: c_int = -1;
pub const AGAIN: c_int = -2;
const NO_TIME: i64 = i64::MIN;

#[repr(C)]
struct RmStream {
    kind: i32,
    width: i32,
    height: i32,
    rate: i32,
    channels: i32,
    extra_size: i32,
    extra: *const u8,
    delay: i64,
    codec: [c_char; 16],
}

#[repr(C)]
struct RmPacket {
    stream: i32,
    key: i32,
    pts: i64,
    dts: i64,
    duration: i64,
    data: *const u8,
    size: i32,
}

#[repr(C)]
#[derive(Default)]
pub struct RmFrame {
    pub pts: i64,
    pub duration: i64,
    pub width: i32,
    pub height: i32,
    pub samples: i32,
}

type ReadFn = unsafe extern "C" fn(*mut c_void, *mut u8, c_int) -> c_int;
type SeekFn = unsafe extern "C" fn(*mut c_void, i64) -> c_int;

macro_rules! dll {
    ($($name:ident($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Dll { $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?),* }

        fn load() -> Result<Dll, String> {
            unsafe {
                // On the LIBPATH, or beside the program: on rs2's disc.
                let mut module = libc::dlopen(c"MEDIA64".as_ptr(), libc::RTLD_NOW);
                let beside = std::env::current_exe().ok().map(|p| p.with_file_name("MEDIA64.DLL"));
                if module.is_null() && let Some(p) = beside.and_then(|p| CString::new(p.to_str()?).ok()) {
                    module = libc::dlopen(p.as_ptr(), libc::RTLD_NOW);
                }
                if module.is_null() {
                    return Err("MEDIA64.DLL is not there".into());
                }
                Ok(Dll { $($name: {
                    let name = concat!(stringify!($name), "\0");
                    let p = libc::dlsym(module, name.as_ptr().cast());
                    if p.is_null() {
                        return Err(format!("MEDIA64.DLL has no {name}"));
                    }
                    std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $ret)?>(p.cast())
                }),* })
            }
        }
    };
}

dll! {
    rm_error() -> *const c_char;
    rm_has_decoder(*const c_char) -> c_int;
    rm_open(*mut c_void, ReadFn, Option<SeekFn>, i64) -> Handle;
    rm_close(Handle);
    rm_duration(Handle) -> i64;
    rm_streams(Handle) -> c_int;
    rm_stream_info(Handle, c_int, *mut RmStream) -> c_int;
    rm_ignore(Handle, c_int, c_int);
    rm_read(Handle, *mut RmPacket) -> c_int;
    rm_seek(Handle, i64) -> c_int;
    rm_decoder_open(*const RmStream, c_int) -> Handle;
    rm_decoder_close(Handle);
    rm_send(Handle, *const RmPacket) -> c_int;
    rm_receive(Handle, *mut RmFrame) -> c_int;
    rm_flush(Handle);
    rm_bgra(Handle, *mut u8, c_int, c_int, c_int) -> c_int;
    rm_sound(Handle, c_int, c_int);
    rm_pcm(Handle, *mut f32, c_int) -> c_int;
}

fn dll() -> Option<&'static Dll> {
    static DLL: OnceLock<Option<Dll>> = OnceLock::new();
    DLL.get_or_init(|| load().inspect_err(|e| log::warn!("no sound or film: {e}")).ok()).as_ref()
}

/// Is MEDIA64.DLL there?
pub fn present() -> bool {
    dll().is_some()
}

pub fn has_decoder(name: &str) -> bool {
    let Ok(name) = CString::new(name) else { return false };
    dll().is_some_and(|d| unsafe { (d.rm_has_decoder)(name.as_ptr()) != 0 })
}

fn error(d: &Dll) -> String {
    unsafe { CStr::from_ptr((d.rm_error)()) }.to_string_lossy().into_owned()
}

/// Where a file's bytes come from.
pub trait Bytes: Send + Sync {
    /// 0 at the end; `None` to give up.
    fn read(&self, at: u64, to: &mut [u8]) -> Option<usize>;
    fn size(&self) -> Option<u64>;
}

struct User {
    bytes: Arc<dyn Bytes>,
    at: Cell<u64>,
}

unsafe extern "C" fn read(user: *mut c_void, to: *mut u8, size: c_int) -> c_int {
    let (user, to) = unsafe { (&*user.cast::<User>(), std::slice::from_raw_parts_mut(to, size.max(0) as usize)) };
    match user.bytes.read(user.at.get(), to) {
        Some(n) => {
            user.at.set(user.at.get() + n as u64);
            n as c_int
        }
        None => -1,
    }
}

unsafe extern "C" fn seek(user: *mut c_void, at: i64) -> c_int {
    unsafe { &*user.cast::<User>() }.at.set(at as u64);
    0
}

/// An open file. (Its user data must stay where it is: a box.)
pub struct File {
    dll: &'static Dll,
    file: Handle,
    descs: Vec<Option<Arc<Desc>>>,
    _user: Box<User>,
}

unsafe impl Send for File {}

pub enum Read {
    Frame(Kind, Frame),
    End,
    Failed(String),
}

impl File {
    pub fn open(bytes: Arc<dyn Bytes>) -> Result<File, String> {
        let dll = dll().ok_or("MEDIA64.DLL is not there")?;
        let size = bytes.size().map_or(-1, |s| s as i64);
        let user = Box::new(User { bytes, at: Cell::new(0) });
        unsafe {
            let file = (dll.rm_open)((&raw const *user).cast_mut().cast(), read, Some(seek), size);
            if file.is_null() {
                return Err(error(dll));
            }
            let mut f = File { dll, file, descs: Vec::new(), _user: user };
            // The first of each kind.
            let mut seen = Vec::new();
            for i in 0..(dll.rm_streams)(file) {
                let mut s: RmStream = std::mem::zeroed();
                let ok = (dll.rm_stream_info)(file, i, &mut s) == 0;
                let kind = match s.kind {
                    1 if ok => Some(Kind::Video),
                    2 if ok => Some(Kind::Audio),
                    _ => None,
                };
                let desc = kind.filter(|k| !seen.contains(k)).map(|kind| {
                    seen.push(kind);
                    let extra = match s.extra.is_null() {
                        true => Vec::new(),
                        false => std::slice::from_raw_parts(s.extra, s.extra_size.max(0) as usize).to_vec(),
                    };
                    let codec = CStr::from_ptr(s.codec.as_ptr()).to_string_lossy().into_owned();
                    let [width, height, rate, channels] = [s.width, s.height, s.rate, s.channels].map(|v| v.max(0) as u32);
                    // (A handful of names in a program's life.)
                    Arc::new(Desc { kind, codec: codec.leak(), width, height, rate, channels, extra })
                });
                if desc.is_none() {
                    (dll.rm_ignore)(file, i, 1);
                }
                f.descs.push(desc);
            }
            Ok(f)
        }
    }

    pub fn desc(&self, kind: Kind) -> Option<Arc<Desc>> {
        self.descs.iter().flatten().find(|d| d.kind == kind).cloned()
    }

    pub fn duration(&self) -> Option<i64> {
        Some(unsafe { (self.dll.rm_duration)(self.file) }).filter(|d| *d != NO_TIME && *d > 0)
    }

    pub fn seek(&mut self, time: i64) -> Result<(), String> {
        match unsafe { (self.dll.rm_seek)(self.file, time) } {
            0 => Ok(()),
            _ => Err(error(self.dll)),
        }
    }

    pub fn read(&mut self) -> Read {
        loop {
            let mut p: RmPacket = unsafe { std::mem::zeroed() };
            match unsafe { (self.dll.rm_read)(self.file, &mut p) } {
                0 => {}
                EOF => return Read::End,
                _ => return Read::Failed(error(self.dll)),
            }
            let Some(Some(desc)) = self.descs.get(p.stream as usize) else { continue };
            let data = match p.data.is_null() {
                true => &[][..],
                false => unsafe { std::slice::from_raw_parts(p.data, p.size.max(0) as usize) },
            };
            let frame = Frame { pts: p.pts, dts: p.dts, duration: p.duration, key: p.key != 0, data: data.into(), desc: desc.clone(), gop: 0 };
            return Read::Frame(desc.kind, frame);
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        unsafe { (self.dll.rm_close)(self.file) }
    }
}

pub struct Decoder {
    dll: &'static Dll,
    decoder: Handle,
    pub desc: Arc<Desc>,
}

unsafe impl Send for Decoder {}

#[derive(PartialEq)]
pub enum Sent {
    Taken,
    /// Receive first, then send it again.
    Full,
    Failed,
}

impl Decoder {
    pub fn open(desc: Arc<Desc>) -> Result<Decoder, String> {
        let dll = dll().ok_or("MEDIA64.DLL is not there")?;
        let mut codec = [0; 16];
        for (to, from) in codec[..15].iter_mut().zip(desc.codec.bytes()) {
            *to = from as c_char;
        }
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(6));
        let s = RmStream {
            kind: if desc.kind == Kind::Video { 1 } else { 2 },
            width: desc.width as i32,
            height: desc.height as i32,
            rate: desc.rate as i32,
            channels: desc.channels as i32,
            extra_size: desc.extra.len() as i32,
            extra: if desc.extra.is_empty() { null() } else { desc.extra.as_ptr() },
            delay: 0,
            codec,
        };
        let decoder = unsafe { (dll.rm_decoder_open)(&s, threads as c_int) };
        if decoder.is_null() {
            return Err(error(dll));
        }
        Ok(Decoder { dll, decoder, desc })
    }

    /// `None`: no more frames are coming.
    pub fn send(&mut self, f: Option<&Frame>) -> Sent {
        let r = match f {
            None => unsafe { (self.dll.rm_send)(self.decoder, null()) },
            Some(f) => {
                let p = RmPacket {
                    stream: 0,
                    key: f.key as i32,
                    pts: f.pts,
                    dts: f.dts,
                    duration: f.duration,
                    data: f.data.as_ptr(),
                    size: f.data.len() as i32,
                };
                unsafe { (self.dll.rm_send)(self.decoder, &p) }
            }
        };
        match r {
            0 | EOF => Sent::Taken,
            AGAIN => Sent::Full,
            _ => {
                log::warn!("{}: {}", self.desc.codec, error(self.dll));
                Sent::Failed
            }
        }
    }

    pub fn receive(&mut self) -> Option<RmFrame> {
        let mut f = RmFrame::default();
        (unsafe { (self.dll.rm_receive)(self.decoder, &mut f) } == 0).then_some(f)
    }

    pub fn flush(&mut self) {
        unsafe { (self.dll.rm_flush)(self.decoder) }
    }

    pub fn bgra(&mut self, width: usize, height: usize) -> Option<Vec<u8>> {
        let mut to = vec![0; width * height * 4];
        let r = unsafe { (self.dll.rm_bgra)(self.decoder, to.as_mut_ptr(), width as c_int * 4, width as c_int, height as c_int) };
        (r == 0).then_some(to)
    }

    pub fn sound(&mut self, rate: u32, channels: u32) {
        unsafe { (self.dll.rm_sound)(self.decoder, rate as c_int, channels as c_int) }
    }

    /// The samples of a frame received, interleaved.
    pub fn pcm(&mut self, f: &RmFrame, channels: usize) -> Vec<f32> {
        let mut to = vec![0.0; f.samples.max(0) as usize * channels];
        let n = unsafe { (self.dll.rm_pcm)(self.decoder, to.as_mut_ptr(), f.samples) };
        to.truncate(n.max(0) as usize * channels);
        to
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        unsafe { (self.dll.rm_decoder_close)(self.decoder) }
    }
}
