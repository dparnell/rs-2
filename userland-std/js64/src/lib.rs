//! JSENGINE.DLL for JS64 and PMJS64: found when they start, also where it is
//! not installed (the live CD has it in its root).

use std::ffi::{CStr, CString};
use std::ptr::null_mut;

use os2::*;
use rs2libc as _;

pub mod debug;

macro_rules! functions {
    ($($name:ident: fn($($t:ty),*) -> $r:ty;)*) => {
        /// The DLL's functions (userland64/api/jsengine.api).
        #[allow(non_snake_case)]
        pub struct Js {
            $(pub $name: unsafe extern "C" fn($($t),*) -> $r,)*
        }
        impl Js {
            fn bind(h: HMODULE) -> Option<Js> {
                Some(Js {$($name: unsafe { std::mem::transmute::<usize, unsafe extern "C" fn($($t),*) -> $r>(find(h, concat!(stringify!($name), "\0"))?) },)*})
            }
        }
    };
}

functions! {
    JsCreate: fn(ULONG, PHJS) -> APIRET;
    JsDestroy: fn(HJS) -> APIRET;
    JsError: fn(HJS) -> PCSZ;
    JsSetArgs: fn(HJS, ULONG, PPCSZ) -> APIRET;
    JsEval: fn(HJS, PCSZ, ULONG_PTR, PCSZ, ULONG, PJSVAL) -> APIRET;
    JsRunFile: fn(HJS, PCSZ) -> APIRET;
    JsRunLoop: fn(HJS) -> APIRET;
    JsInterrupt: fn(HJS) -> APIRET;
    JsDebug: fn(HJS, PFNJSDEBUG, PVOID) -> APIRET;
    JsBreak: fn(HJS) -> APIRET;
    JsCollect: fn(HJS) -> APIRET;
    JsGlobal: fn(HJS) -> JSVAL;
    JsNull: fn(HJS) -> JSVAL;
    JsBool: fn(HJS, BOOL) -> JSVAL;
    JsNumber: fn(HJS, DOUBLE) -> JSVAL;
    JsString: fn(HJS, PCSZ, ULONG_PTR) -> JSVAL;
    JsObject: fn(HJS) -> JSVAL;
    JsArray: fn(HJS) -> JSVAL;
    JsBuffer: fn(HJS, PCVOID, ULONG_PTR) -> JSVAL;
    JsFunction: fn(HJS, PCSZ, PFNJS, PVOID) -> JSVAL;
    JsFree: fn(HJS, JSVAL) -> APIRET;
    JsTypeOf: fn(HJS, JSVAL) -> ULONG;
    JsToBool: fn(HJS, JSVAL) -> BOOL;
    JsToNumber: fn(HJS, JSVAL, PDOUBLE) -> APIRET;
    JsToString: fn(HJS, JSVAL, PSZ, ULONG_PTR, PULONG_PTR) -> APIRET;
    JsToBytes: fn(HJS, JSVAL, PVOID, ULONG_PTR, PULONG_PTR) -> APIRET;
    JsGet: fn(HJS, JSVAL, PCSZ, PJSVAL) -> APIRET;
    JsSet: fn(HJS, JSVAL, PCSZ, JSVAL) -> APIRET;
    JsGetAt: fn(HJS, JSVAL, ULONG, PJSVAL) -> APIRET;
    JsSetAt: fn(HJS, JSVAL, ULONG, JSVAL) -> APIRET;
    JsCall: fn(HJS, JSVAL, JSVAL, ULONG, PCJSVAL, PJSVAL) -> APIRET;
    JsThrow: fn(HJS, PCSZ) -> APIRET;
}

fn find(h: HMODULE, name: &str) -> Option<usize> {
    let mut p: PVOID = null_mut();
    let rc = unsafe { DosQueryProcAddr(h, 0, name.as_ptr(), (&raw mut p).cast()) };
    (rc == 0 && !p.is_null()).then_some(p as usize)
}

/// Load the DLL: installed, or in the root of a drive (the live CD).
pub fn load() -> Result<Js, String> {
    let names = std::iter::once("JSENGINE\0".to_string()).chain((b'C'..=b'Z').map(|d| format!("{}:\\JSENGINE.DLL\0", d as char)));
    // (No question on the screen about a drive with nothing in it.)
    unsafe { DosError(FERR_DISABLEHARDERR) };
    let r = look(names);
    unsafe { DosError(FERR_ENABLEHARDERR) };
    r
}

fn look(names: impl Iterator<Item = String>) -> Result<Js, String> {
    let mut first = 0;
    for (i, name) in names.enumerate() {
        // (Asking for a file first is quicker than loading from no drive.)
        if i > 0 && std::fs::metadata(name.trim_end_matches('\0')).is_err() {
            continue;
        }
        let (mut fail, mut h) = ([0u8; 260], 0);
        let rc = unsafe { DosLoadModule(fail.as_mut_ptr(), 260, name.as_ptr(), &mut h) };
        if rc == 0 {
            return Js::bind(h).ok_or_else(|| "JSENGINE.DLL is of another version".into());
        }
        if i == 0 || first == 2 {
            first = rc;
        }
    }
    Err(format!("JSENGINE.DLL cannot be loaded (error {first}). It belongs in \\RS2\\DLL64; rs2's CD has it in its root."))
}

/// An engine with everything, as these programs give it to their scripts.
pub struct Engine<'a> {
    pub js: &'a Js,
    pub h: HJS,
}

impl<'a> Engine<'a> {
    pub fn new(js: &'a Js, flags: u32) -> Result<Engine<'a>, String> {
        let mut h = null_mut();
        match unsafe { (js.JsCreate)(flags, &mut h) } {
            0 => Ok(Engine { js, h }),
            rc => Err(format!("the JavaScript engine does not start: error {rc}")),
        }
    }

    pub fn error(&self) -> String {
        unsafe { CStr::from_ptr((self.js.JsError)(self.h).cast()) }.to_string_lossy().into_owned()
    }

    fn check(&self, rc: u32) -> Result<(), String> {
        if rc == 0 { Ok(()) } else { Err(self.error()) }
    }

    pub fn set_args(&self, args: &[String]) {
        let list: Vec<CString> = args.iter().map(|a| CString::new(a.as_str()).unwrap_or_default()).collect();
        let mut p: Vec<PCSZ> = list.iter().map(|a| a.as_ptr().cast()).collect();
        unsafe { (self.js.JsSetArgs)(self.h, p.len() as u32, p.as_mut_ptr()) };
    }

    /// Run source text; its value.
    pub fn eval(&self, source: &str, name: &CStr, flags: u32) -> Result<JSVAL, String> {
        let mut v = null_mut();
        let rc = unsafe { (self.js.JsEval)(self.h, source.as_ptr(), source.len() as _, name.as_ptr().cast(), flags, &mut v) };
        self.check(rc).map(|()| v)
    }

    /// Run a file, then what it left for later.
    pub fn run_file(&self, file: &str) -> Result<(), String> {
        let c = CString::new(file).map_err(|_| "not a file name")?;
        self.check(unsafe { (self.js.JsRunFile)(self.h, c.as_ptr().cast()) })?;
        self.run_loop()
    }

    pub fn run_loop(&self) -> Result<(), String> {
        self.check(unsafe { (self.js.JsRunLoop)(self.h) })
    }

    pub fn text(&self, v: JSVAL) -> Result<String, String> {
        let mut n = 0;
        self.check(unsafe { (self.js.JsToString)(self.h, v, null_mut(), 0, &mut n) })?;
        let mut b = vec![0u8; n as usize + 1];
        self.check(unsafe { (self.js.JsToString)(self.h, v, b.as_mut_ptr(), b.len() as _, &mut n) })?;
        b.pop();
        Ok(String::from_utf8_lossy(&b).into_owned())
    }

    /// The text of a script's value, or what it threw.
    pub fn value(&self, source: &str) -> String {
        match self.eval(source, c"test", 0).and_then(|v| {
            let t = self.text(v);
            unsafe { (self.js.JsFree)(self.h, v) };
            t
        }) {
            Ok(s) | Err(s) => s,
        }
    }
}

impl Drop for Engine<'_> {
    fn drop(&mut self) {
        unsafe { (self.js.JsDestroy)(self.h) };
    }
}

#[path = "../../webcore/src/codepage.rs"]
#[allow(dead_code)]
mod codepage;

/// The program's arguments: they come in the code page.
pub fn args() -> Vec<String> {
    use std::os::unix::ffi::OsStrExt;
    let cp = codepage::current();
    std::env::args_os().skip(1).map(|a| codepage::decode(a.as_bytes(), cp)).collect()
}

/// Both modules as global names, for typed lines.
pub const PRELOAD: &str = "import * as ffi from 'ffi'; import * as os2 from 'os2'; Object.assign(globalThis, { ffi, os2 });";
