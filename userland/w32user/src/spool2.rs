//! The rest of WINSPOOL, over rs2's spooler (PMSPL): raw jobs
//! (StartDocPrinter, WritePrinter, EndDocPrinter, AddJob/ScheduleJob)
//! go to the printer's queue through its queue manager as PM_Q_RAW
//! jobs (or to DOC_INFO_1's output file); EnumJobs, GetJob and SetJob
//! see and change the queue's jobs; SetPrinter holds, releases and
//! purges it; EnumPorts and EnumPrintProcessors are PMSPL's; the forms
//! are rs2's PostScript driver's (and those AddForm adds); printer data
//! is kept for the process; the driver calls describe the one driver.
//! What only Windows' spooler service and its drivers do (monitors,
//! providers, packages, change notifications) answers as a system
//! without them would.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::print::{self, Printer};
use crate::spool::{self, Packer};

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_LEVEL: u32 = 124;
const ERROR_INVALID_PRINTER_NAME: u32 = 1801;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_INVALID_FORM_NAME: u32 = 1902;
const ERROR_SPL_NO_STARTDOC: u32 = 3003;
const E_NOTIMPL: u32 = 0x8000_4001;

fn rd(p: usize, o: u32) -> u32 {
    crate::rd32(p, o as usize)
}

fn wr(p: usize, o: u32, v: u32) {
    if p != 0 {
        crate::wr32(p, o as usize, v)
    }
}

fn str_arg(p: usize, wide: bool) -> Vec<u8> {
    match (p, wide) {
        (0, _) => Vec::new(),
        (_, true) => crate::narrow(unsafe { crate::wstr(p as *const u16) }),
        (_, false) => unsafe { crate::cstr(p as *const u8) }.to_vec(),
    }
}

fn z(s: &[u8]) -> Vec<u8> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

/// A PMSPL entry point by ordinal, to call.
#[macro_export]
macro_rules! splcall {
    ($ord:expr, fn($($t:ty),*) -> $r:ty) => {{
        let f = $crate::print::spl_entry($ord);
        #[cfg(target_arch = "x86")]
        let f = (f != 0).then(|| unsafe { core::mem::transmute::<usize, extern "C" fn($($t),*) -> $r>(f) });
        // (PMSPL is a 32-bit DLL.)
        #[cfg(target_arch = "x86_64")]
        let f = (f != 0).then(|| $crate::callback::fn32!(f, [a b c d e f g h i] [$($t),*] []));
        f
    }};
}

fn printer(h: u32) -> Option<Printer> {
    spool::printer_of(h)
}

// ---- Raw jobs ----

/// A document a handle is printing: the queue manager's handle, or the
/// file DOC_INFO_1 named.
struct Doc {
    hspl: u32,
    file: Vec<u8>,
    data: Vec<u8>,
    job: u32,
}

static DOCS: crate::Global<BTreeMap<u32, Doc>> = crate::Global::new(BTreeMap::new());

/// The job ID of the queue manager's current (or last) job.
fn job_id(hspl: u32) -> u32 {
    let Some(f) = splcall!(608, fn(u32, u32, *mut u8, u32, *mut u32) -> u32) else { return 0 };
    let mut b = [0u8; 64];
    let mut need = 0u32;
    if f(hspl, 0, b.as_mut_ptr(), 64, &mut need) != 0 {
        return 0;
    }
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// StartDocPrinter(A/W)(h, 1, DOC_INFO_1: name, output file, data type):
/// the job's ID.
fn start_doc(h: u32, level: u32, di: usize, wide: bool) -> u32 {
    let Some(p) = printer(h) else { return crate::fail(ERROR_INVALID_HANDLE, 0) };
    if level != 1 && level != 2 && level != 3 {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    if DOCS.get().contains_key(&h) {
        return crate::fail(ERROR_INVALID_PARAMETER, 0);
    }
    let name = if di != 0 { str_arg(crate::rdw(di, 0), wide) } else { Vec::new() };
    let file = if di != 0 { str_arg(crate::rdw(di, crate::W), wide) } else { Vec::new() };
    if !file.is_empty() && !file.ends_with(b":") {
        DOCS.get().insert(h, Doc { hspl: 0, file, data: Vec::new(), job: 1 });
        return 1;
    }
    let (Some(open), Some(startdoc)) = (splcall!(301, fn(*const u8, i32, *const u32) -> u32), splcall!(302, fn(u32, *const u8) -> u32)) else { return crate::fail(ERROR_NOT_SUPPORTED, 0) };
    let q = z(&p.queue);
    let drv = z(&p.driver);
    let raw = z(b"PM_Q_RAW");
    let doc = z(&name);
    let dop: [u32; 5] = [q.as_ptr(), drv.as_ptr(), core::ptr::null(), raw.as_ptr(), doc.as_ptr()].map(|p| p as usize as u32);
    let tok = z(b"*");
    let hspl = open(tok.as_ptr(), dop.len() as i32, dop.as_ptr());
    if hspl == 0 || startdoc(hspl, doc.as_ptr()) == 0 {
        return crate::fail(ERROR_ACCESS_DENIED, 0);
    }
    let job = job_id(hspl).max(1);
    DOCS.get().insert(h, Doc { hspl, file: Vec::new(), data: Vec::new(), job });
    job
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartDocPrinterA(h: u32, level: u32, di: usize) -> u32 {
    start_doc(h, level, di, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartDocPrinterW(h: u32, level: u32, di: usize) -> u32 {
    start_doc(h, level, di, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartPagePrinter(h: u32) -> i32 {
    if DOCS.get().contains_key(&h) { 1 } else { crate::fail(ERROR_SPL_NO_STARTDOC, 0) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EndPagePrinter(h: u32) -> i32 {
    let Some(d) = DOCS.get().get(&h) else { return crate::fail(ERROR_SPL_NO_STARTDOC, 0) };
    if d.hspl != 0
        && let Some(f) = splcall!(607, fn(u32, u32) -> u32)
    {
        f(d.hspl, 0);
    }
    1
}

/// WritePrinter(h, data, n, &written).
#[unsafe(no_mangle)]
pub extern "stdcall" fn WritePrinter(h: u32, p: *const u8, n: u32, written: usize) -> i32 {
    wr(written, 0, 0);
    let Some(d) = DOCS.get().get_mut(&h) else { return crate::fail(ERROR_SPL_NO_STARTDOC, 0) };
    if n > 0 && p.is_null() {
        return crate::fail(ERROR_INVALID_PARAMETER, 0);
    }
    let b = unsafe { core::slice::from_raw_parts(p, n as usize) };
    if d.hspl == 0 {
        d.data.extend_from_slice(b);
    } else {
        let Some(f) = splcall!(304, fn(u32, i32, *const u8) -> u32) else { return 0 };
        if n > 0 && f(d.hspl, n as i32, p) == 0 {
            return crate::fail(ERROR_ACCESS_DENIED, 0);
        }
    }
    wr(written, 0, n);
    1
}

/// FlushPrinter(h, data, n, &written, sleep): as WritePrinter.
#[unsafe(no_mangle)]
pub extern "stdcall" fn FlushPrinter(h: u32, p: *const u8, n: u32, written: usize, _sleep: u32) -> i32 {
    WritePrinter(h, p, n, written)
}

/// EndDocPrinter: the job is queued (or the file written).
#[unsafe(no_mangle)]
pub extern "stdcall" fn EndDocPrinter(h: u32) -> i32 {
    let Some(d) = DOCS.get().remove(&h) else { return crate::fail(ERROR_SPL_NO_STARTDOC, 0) };
    if d.hspl == 0 {
        return crate::emf::write_path(&d.file, &d.data) as i32;
    }
    let (Some(end), Some(close)) = (splcall!(303, fn(u32) -> u32), splcall!(306, fn(u32) -> u32)) else { return 0 };
    end(d.hspl);
    close(d.hspl);
    1
}

/// AbortPrinter: the document is dropped.
#[unsafe(no_mangle)]
pub extern "stdcall" fn AbortPrinter(h: u32) -> i32 {
    let Some(d) = DOCS.get().remove(&h) else { return crate::fail(ERROR_SPL_NO_STARTDOC, 0) };
    if d.hspl != 0 {
        if let Some(abort) = splcall!(308, fn(u32) -> u32) {
            abort(d.hspl);
        }
        if let Some(close) = splcall!(306, fn(u32) -> u32) {
            close(d.hspl);
        }
    }
    1
}

/// ReadPrinter and SeekPrinter: the printers do not talk back.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ReadPrinter(_h: u32, _p: usize, _n: u32, read: usize) -> i32 {
    wr(read, 0, 0);
    crate::fail(ERROR_NOT_SUPPORTED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SeekPrinter(_h: u32, _lo: u32, _hi: i32, _np: u32, _m: u32, _w: i32) -> i32 {
    crate::fail(ERROR_NOT_SUPPORTED, 0)
}

/// AddJob(A/W)(h, 1, ADDJOB_INFO_1 (path, job ID), n, &needed): a file
/// for the job's data; ScheduleJob spools it.
static ADDED_JOBS: crate::Global<Vec<(u32, u32, Vec<u8>)>> = crate::Global::new(Vec::new());

fn add_job(h: u32, level: u32, p: usize, n: u32, need: usize, wide: bool) -> i32 {
    if printer(h).is_none() {
        return crate::fail(ERROR_INVALID_HANDLE, 0);
    }
    if level != 1 {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    let jobs = ADDED_JOBS.get();
    let id = 0x8000 + jobs.len() as u32;
    let drive = crate::glyph::psfonts_path(b"").first().copied().unwrap_or(b'C') as char;
    let path = alloc::format!("{}:\\W32JOB{:04X}.SPL", drive, id).into_bytes();
    let mut pk = Packer::new(wide, 1);
    pk.recs.push(alloc::vec![0, id]);
    pk.string(0, 0, &path);
    if !spool::deliver_pub(&pk, p, n, need) {
        return 0;
    }
    jobs.push((h, id, path));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddJobA(h: u32, level: u32, p: usize, n: u32, need: usize) -> i32 {
    add_job(h, level, p, n, need, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddJobW(h: u32, level: u32, p: usize, n: u32, need: usize) -> i32 {
    add_job(h, level, p, n, need, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScheduleJob(h: u32, id: u32) -> i32 {
    let jobs = ADDED_JOBS.get();
    let Some(i) = jobs.iter().position(|j| j.0 == h && j.1 == id) else { return crate::fail(ERROR_INVALID_PARAMETER, 0) };
    let (_, _, path) = jobs.remove(i);
    let data = crate::emf::read_path(&path).unwrap_or_default();
    let doc = z(b"Spooled job");
    let di = [doc.as_ptr() as usize, 0, 0];
    if start_doc(h, 1, di.as_ptr() as usize, false) == 0 {
        return 0;
    }
    let mut w = 0u32;
    WritePrinter(h, data.as_ptr(), data.len() as u32, (&mut w) as *mut u32 as usize);
    EndDocPrinter(h)
}

// ---- The queue's jobs ----

/// The queue's jobs as PMSPL's PRJINFO3 (packed): id, priority, user,
/// position, status, submitted, size, comment, document, notify, data
/// type, ...
fn queue_jobs(p: &Printer) -> Vec<(u32, u32, Vec<u8>, u32, u32, u32, u32, Vec<u8>, Vec<u8>, Vec<u8>)> {
    let Some(f) = splcall!(392, fn(*const u8, *const u8, u32, *mut u8, u32, *mut u32, *mut u32, *mut u32, u32) -> u32) else { return Vec::new() };
    let q = z(&p.queue);
    let mut buf = alloc::vec![0u8; 65536];
    let (mut ret, mut total, mut need) = (0u32, 0u32, 0u32);
    if f(core::ptr::null(), q.as_ptr(), 3, buf.as_mut_ptr(), buf.len() as u32, &mut ret, &mut total, &mut need, 0) != 0 {
        return Vec::new();
    }
    let s = |p: u32| if p == 0 { Vec::new() } else { unsafe { crate::cstr(p as *const u8) }.to_vec() };
    (0..ret as usize)
        .map(|i| {
            let b = &buf[i * 68..];
            let w16 = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]) as u32;
            let w32 = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
            (w16(0), w16(2), s(w32(4)), w16(8), w16(10), w32(12), w32(16), s(w32(24)), s(w32(32)), s(w32(40)))
        })
        .collect()
}

/// A Windows job status from PMSPL's: paused 1, spooling 8, printing
/// 0x10, error 2.
fn job_status(s: u32) -> u32 {
    (match s & 3 {
        1 => 1,
        2 => 8,
        3 => 0x10,
        _ => 0,
    }) | if s & 0x10 != 0 { 2 } else { 0 }
}

/// SYSTEMTIME of seconds since 1970.
fn systemtime(t: u32) -> [u16; 8] {
    let days = t / 86400;
    let rem = t % 86400;
    let (mut y, mut d) = (1970u32, days);
    loop {
        let len = if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 { 366 } else { 365 };
        if d < len {
            break;
        }
        d -= len;
        y += 1;
    }
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let months = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut m = 0;
    while d >= months[m] {
        d -= months[m];
        m += 1;
    }
    [y as u16, m as u16 + 1, ((days + 4) % 7) as u16, d as u16 + 1, (rem / 3600) as u16, (rem / 60 % 60) as u16, (rem % 60) as u16, 0]
}

/// The pointers of a JOB_INFO_`level`.
fn job_ptrs(level: u32) -> u32 {
    if level == 1 { 0x7e } else { 0x1ffe }
}

/// A job as JOB_INFO_1 or JOB_INFO_2.
fn add_job_rec(pk: &mut Packer, level: u32, p: &Printer, j: &(u32, u32, Vec<u8>, u32, u32, u32, u32, Vec<u8>, Vec<u8>, Vec<u8>)) -> bool {
    let r = pk.recs.len();
    let st = systemtime(j.5);
    let st_words = [st[0] as u32 | (st[1] as u32) << 16, st[2] as u32 | (st[3] as u32) << 16, st[4] as u32 | (st[5] as u32) << 16, st[6] as u32 | (st[7] as u32) << 16];
    let name = print::device_name(p);
    match level {
        // JobId, pPrinterName, pMachineName, pUserName, pDocument,
        // pDatatype, pStatus, Status, Priority, Position, TotalPages,
        // PagesPrinted, Submitted (SYSTEMTIME).
        1 => {
            let mut rec = alloc::vec![j.0, 0, 0, 0, 0, 0, 0, job_status(j.4), j.1, j.3, 0, 0];
            rec.extend_from_slice(&st_words);
            pk.recs.push(rec);
            pk.string(r, 1, &name);
            pk.string(r, 2, b"rs2");
            pk.string(r, 3, &j.2);
            pk.string(r, 4, &j.8);
            pk.string(r, 5, if j.9.is_empty() { b"RAW" } else { &j.9 });
        }
        2 => {
            // JOB_INFO_2: JobId, pPrinterName, pMachineName, pUserName,
            // pDocument, pNotifyName, pDatatype, pPrintProcessor,
            // pParameters, pDriverName, pDevMode, pStatus,
            // pSecurityDescriptor, Status, Priority, Position, StartTime,
            // UntilTime, TotalPages, Size, Submitted, Time, PagesPrinted.
            let mut rec = alloc::vec![j.0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, job_status(j.4), j.1, j.3, 0, 0, 0, j.6];
            rec.extend_from_slice(&st_words);
            rec.extend_from_slice(&[0, 0]);
            pk.recs.push(rec);
            pk.string(r, 1, &name);
            pk.string(r, 2, b"rs2");
            pk.string(r, 3, &j.2);
            pk.string(r, 4, &j.8);
            pk.string(r, 5, &j.2);
            pk.string(r, 6, if j.9.is_empty() { b"RAW" } else { &j.9 });
            pk.string(r, 7, b"PMPRINT");
            pk.string(r, 9, &p.driver);
        }
        _ => return false,
    }
    true
}

/// EnumJobs(A/W)(h, first, n, level, buffer, size, &needed, &returned).
fn enum_jobs(h: u32, first: u32, n: u32, level: u32, buf: usize, cb: u32, need: usize, ret: usize, wide: bool) -> i32 {
    wr(ret, 0, 0);
    let Some(p) = printer(h) else { return crate::fail(ERROR_INVALID_HANDLE, 0) };
    let mut pk = Packer::new(wide, job_ptrs(level));
    for j in queue_jobs(&p).iter().skip(first as usize).take(n as usize) {
        if !add_job_rec(&mut pk, level, &p, j) {
            return crate::fail(ERROR_INVALID_LEVEL, 0);
        }
    }
    if !spool::deliver_pub(&pk, buf, cb, need) {
        return 0;
    }
    wr(ret, 0, pk.recs.len() as u32);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumJobsA(h: u32, f: u32, n: u32, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_jobs(h, f, n, l, b, cb, need, ret, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumJobsW(h: u32, f: u32, n: u32, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_jobs(h, f, n, l, b, cb, need, ret, true)
}

fn get_job(h: u32, id: u32, level: u32, buf: usize, cb: u32, need: usize, wide: bool) -> i32 {
    let Some(p) = printer(h) else { return crate::fail(ERROR_INVALID_HANDLE, 0) };
    let Some(j) = queue_jobs(&p).into_iter().find(|j| j.0 == id) else { return crate::fail(ERROR_INVALID_PARAMETER, 0) };
    let mut pk = Packer::new(wide, job_ptrs(level));
    if !add_job_rec(&mut pk, level, &p, &j) {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    spool::deliver_pub(&pk, buf, cb, need) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetJobA(h: u32, id: u32, l: u32, b: usize, cb: u32, need: usize) -> i32 {
    get_job(h, id, l, b, cb, need, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetJobW(h: u32, id: u32, l: u32, b: usize, cb: u32, need: usize) -> i32 {
    get_job(h, id, l, b, cb, need, true)
}

/// SetJob(A/W)(h, id, level, info, command): JOB_CONTROL_PAUSE 1,
/// RESUME 2, CANCEL 3, RESTART 4 (released), DELETE 5; the information
/// is not changed.
fn set_job(h: u32, id: u32, cmd: u32) -> i32 {
    let Some(p) = printer(h) else { return crate::fail(ERROR_INVALID_HANDLE, 0) };
    let ord = match cmd {
        0 => return 1,
        1 => 385,
        2 | 4 => 384,
        3 | 5 => 386,
        _ => return crate::fail(ERROR_INVALID_PARAMETER, 0),
    };
    let Some(f) = splcall!(ord, fn(*const u8, *const u8, u32) -> u32) else { return 0 };
    let q = z(&p.queue);
    if f(core::ptr::null(), q.as_ptr(), id) == 0 { 1 } else { crate::fail(ERROR_INVALID_PARAMETER, 0) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetJobA(h: u32, id: u32, _l: u32, _p: usize, cmd: u32) -> i32 {
    set_job(h, id, cmd)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetJobW(h: u32, id: u32, _l: u32, _p: usize, cmd: u32) -> i32 {
    set_job(h, id, cmd)
}

// ---- Printers ----

/// SetPrinter(A/W)(h, level, info, command): PRINTER_CONTROL_PAUSE 1,
/// RESUME 2, PURGE 3; settings are taken as they are.
fn set_printer(h: u32, cmd: u32) -> i32 {
    let Some(p) = printer(h) else { return crate::fail(ERROR_INVALID_HANDLE, 0) };
    let ord = match cmd {
        0 | 4 => return 1,
        1 => 394,
        2 => 395,
        3 => 404,
        _ => return crate::fail(ERROR_INVALID_PARAMETER, 0),
    };
    let Some(f) = splcall!(ord, fn(*const u8, *const u8) -> u32) else { return 0 };
    let q = z(&p.queue);
    (f(core::ptr::null(), q.as_ptr()) == 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPrinterA(h: u32, _l: u32, _p: usize, cmd: u32) -> i32 {
    set_printer(h, cmd)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPrinterW(h: u32, _l: u32, _p: usize, cmd: u32) -> i32 {
    set_printer(h, cmd)
}

/// AddPrinter: printers are made with the Printer template (the
/// spooler's queues); a program may not.
#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrinterA(_s: usize, _l: u32, _p: usize) -> usize {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrinterW(_s: usize, _l: u32, _p: usize) -> usize {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinter(h: u32) -> i32 {
    if printer(h).is_none() { crate::fail(ERROR_INVALID_HANDLE, 0) } else { crate::fail(ERROR_ACCESS_DENIED, 0) }
}

/// Network printers: none.
#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrinterConnectionA(_n: usize) -> i32 {
    crate::fail(ERROR_INVALID_PRINTER_NAME, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrinterConnectionW(_n: usize) -> i32 {
    crate::fail(ERROR_INVALID_PRINTER_NAME, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrinterConnection2A(_h: u32, _n: usize, _l: u32, _p: usize) -> i32 {
    crate::fail(ERROR_INVALID_PRINTER_NAME, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrinterConnection2W(_h: u32, _n: usize, _l: u32, _p: usize) -> i32 {
    crate::fail(ERROR_INVALID_PRINTER_NAME, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterConnectionA(_n: usize) -> i32 {
    crate::fail(ERROR_INVALID_PRINTER_NAME, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterConnectionW(_n: usize) -> i32 {
    crate::fail(ERROR_INVALID_PRINTER_NAME, 0)
}

/// SetDefaultPrinter(A/W)(name): the spooler's default queue.
fn set_default(name: Vec<u8>) -> i32 {
    let list = print::printers();
    let Some(i) = print::find(&list, &name, b"") else { return crate::fail(ERROR_INVALID_PRINTER_NAME, 0) };
    // PRQINFO3's fsType: PRQ3_TYPE_APPDEFAULT (4), parmnum 3.
    let Some(f) = splcall!(398, fn(*const u8, *const u8, u32, *const u8, u32, u32) -> u32) else { return 0 };
    let q = z(&list[i].queue);
    let v = 4u16.to_le_bytes();
    (f(core::ptr::null(), q.as_ptr(), 3, v.as_ptr(), 2, 3) == 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDefaultPrinterA(n: usize) -> i32 {
    set_default(str_arg(n, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDefaultPrinterW(n: usize) -> i32 {
    set_default(str_arg(n, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenPrinter2A(n: usize, out: usize, _d: usize, _o: usize) -> i32 {
    crate::spool::open_printer(n, out, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenPrinter2W(n: usize, out: usize, _d: usize, _o: usize) -> i32 {
    crate::spool::open_printer(n, out, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ResetPrinterA(h: u32, _d: usize) -> i32 {
    printer(h).is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ResetPrinterW(h: u32, _d: usize) -> i32 {
    printer(h).is_some() as i32
}

/// PrinterProperties(hwnd, h): the job properties dialog.
#[unsafe(no_mangle)]
pub extern "stdcall" fn PrinterProperties(hwnd: u32, h: u32) -> i32 {
    if printer(h).is_none() {
        return crate::fail(ERROR_INVALID_HANDLE, 0);
    }
    (crate::spool::document_properties(h, 0, 0, 0, 4, false) >= 0) as i32 | (hwnd & 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConnectToPrinterDlg(_h: u32, _f: u32) -> usize {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PrinterMessageBoxA(_h: u32, _e: u32, hwnd: u32, text: usize, cap: usize, ty: u32) -> u32 {
    crate::user32::MessageBoxA(hwnd, text, cap, ty) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PrinterMessageBoxW(_h: u32, _e: u32, hwnd: u32, text: usize, cap: usize, ty: u32) -> u32 {
    crate::user32::MessageBoxW(hwnd, text, cap, ty) as u32
}

// ---- Forms ----

/// Forms AddForm added: (name, width, height in thousandths of a mm).
static USER_FORMS: crate::Global<Vec<(Vec<u8>, u32, u32)>> = crate::Global::new(Vec::new());

/// All forms: the driver's (built in, by the spooler's names: "A4",
/// "Letter"), then the added ones.
fn forms() -> Vec<(Vec<u8>, u32, u32, bool)> {
    let short = |n: &[u8]| n.split(|&c| c == b' ').next().unwrap_or(n).to_vec();
    let mut v: Vec<(Vec<u8>, u32, u32, bool)> = print::PAPERS.iter().map(|p| (short(p.0), p.2.0 as u32 * 100, p.2.1 as u32 * 100, true)).collect();
    v.extend(USER_FORMS.get().iter().map(|f| (f.0.clone(), f.1, f.2, false)));
    v
}

/// FORM_INFO_1: Flags (FORM_BUILTIN 1), pName, Size, ImageableArea.
/// The pointers of FORM_INFO_1 and 2: pName; pKeyword, pMuiDll,
/// pDisplayName.
const FORM_PTRS: u32 = 1 << 1 | 1 << 8 | 1 << 10 | 1 << 12;

fn add_form(pk: &mut Packer, f: &(Vec<u8>, u32, u32, bool)) {
    let r = pk.recs.len();
    pk.recs.push(alloc::vec![if f.3 { 1 } else { 0 }, 0, f.1, f.2, 0, 0, f.1, f.2]);
    pk.string(r, 1, &f.0);
}

fn enum_forms(h: u32, level: u32, buf: usize, cb: u32, need: usize, ret: usize, wide: bool) -> i32 {
    wr(ret, 0, 0);
    if printer(h).is_none() {
        return crate::fail(ERROR_INVALID_HANDLE, 0);
    }
    if level != 1 && level != 2 {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    let mut pk = Packer::new(wide, FORM_PTRS);
    for f in forms() {
        add_form(&mut pk, &f);
        if level == 2 {
            // FORM_INFO_2's keyword, string type, MUI DLL, resource ID,
            // display name, language: none.
            let r = pk.recs.len() - 1;
            pk.recs[r].extend_from_slice(&[0, 1, 0, 0, 0, 0]);
        }
    }
    if !spool::deliver_pub(&pk, buf, cb, need) {
        return 0;
    }
    wr(ret, 0, pk.recs.len() as u32);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumFormsA(h: u32, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_forms(h, l, b, cb, need, ret, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumFormsW(h: u32, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_forms(h, l, b, cb, need, ret, true)
}

fn get_form(h: u32, name: Vec<u8>, level: u32, buf: usize, cb: u32, need: usize, wide: bool) -> i32 {
    if printer(h).is_none() {
        return crate::fail(ERROR_INVALID_HANDLE, 0);
    }
    if level != 1 {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    // The driver's long names ("A4 210 x 297 mm") find their form too.
    let long = print::PAPERS.iter().position(|p| p.0.eq_ignore_ascii_case(&name));
    let all = forms();
    let found = all.iter().position(|f| f.0.eq_ignore_ascii_case(&name)).or(long);
    let Some(f) = found.map(|i| all[i].clone()) else { return crate::fail(ERROR_INVALID_FORM_NAME, 0) };
    let mut pk = Packer::new(wide, FORM_PTRS);
    add_form(&mut pk, &f);
    spool::deliver_pub(&pk, buf, cb, need) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFormA(h: u32, n: usize, l: u32, b: usize, cb: u32, need: usize) -> i32 {
    get_form(h, str_arg(n, false), l, b, cb, need, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFormW(h: u32, n: usize, l: u32, b: usize, cb: u32, need: usize) -> i32 {
    get_form(h, str_arg(n, true), l, b, cb, need, true)
}

/// AddForm(A/W)(h, 1, FORM_INFO_1): a user form, for this process.
fn add_user_form(h: u32, p: usize, wide: bool) -> i32 {
    if printer(h).is_none() || p == 0 {
        return crate::fail(ERROR_INVALID_PARAMETER, 0);
    }
    let name = str_arg(crate::rdw(p, crate::W), wide);
    if name.is_empty() || forms().iter().any(|f| f.0.eq_ignore_ascii_case(&name)) {
        return crate::fail(80, 0);
    }
    USER_FORMS.get().push((name, rd(p, crate::at(8, 16) as u32), rd(p, crate::at(12, 20) as u32)));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddFormA(h: u32, _l: u32, p: usize) -> i32 {
    add_user_form(h, p, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddFormW(h: u32, _l: u32, p: usize) -> i32 {
    add_user_form(h, p, true)
}

fn delete_form(name: Vec<u8>) -> i32 {
    let f = USER_FORMS.get();
    match f.iter().position(|x| x.0.eq_ignore_ascii_case(&name)) {
        Some(i) => {
            f.remove(i);
            1
        }
        None => crate::fail(ERROR_INVALID_FORM_NAME, 0),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteFormA(_h: u32, n: usize) -> i32 {
    delete_form(str_arg(n, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteFormW(_h: u32, n: usize) -> i32 {
    delete_form(str_arg(n, true))
}

fn set_form(name: Vec<u8>, p: usize) -> i32 {
    let f = USER_FORMS.get();
    match f.iter_mut().find(|x| x.0.eq_ignore_ascii_case(&name)) {
        Some(x) if p != 0 => {
            x.1 = rd(p, crate::at(8, 16) as u32);
            x.2 = rd(p, crate::at(12, 20) as u32);
            1
        }
        _ => crate::fail(ERROR_INVALID_FORM_NAME, 0),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetFormA(_h: u32, n: usize, _l: u32, p: usize) -> i32 {
    set_form(str_arg(n, false), p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetFormW(_h: u32, n: usize, _l: u32, p: usize) -> i32 {
    set_form(str_arg(n, true), p)
}

// ---- Ports, monitors, print processors ----

/// PMSPL's ports.
fn ports() -> Vec<Vec<u8>> {
    let Some(f) = splcall!(408, fn(*const u8, u32, *mut u8, u32, *mut u32, *mut u32, *mut u32, u32) -> u32) else { return Vec::new() };
    let mut buf = alloc::vec![0u8; 16384];
    let (mut ret, mut total, mut need) = (0u32, 0u32, 0u32);
    if f(core::ptr::null(), 1, buf.as_mut_ptr(), buf.len() as u32, &mut ret, &mut total, &mut need, 0) != 0 {
        return Vec::new();
    }
    (0..ret as usize)
        .map(|i| {
            let p = u32::from_le_bytes(buf[i * 12..i * 12 + 4].try_into().unwrap());
            unsafe { crate::cstr(p as *const u8) }.to_vec()
        })
        .collect()
}

/// EnumPorts(A/W)(server, level, ...): PORT_INFO_1 (name) or 2 (name,
/// monitor, description, type: write 1 | read 2, reserved).
fn enum_ports(level: u32, buf: usize, cb: u32, need: usize, ret: usize, wide: bool) -> i32 {
    wr(ret, 0, 0);
    let mut pk = Packer::new(wide, if level == 1 { 1 } else { 7 });
    for p in ports() {
        let r = pk.recs.len();
        match level {
            1 => {
                pk.recs.push(alloc::vec![0]);
                pk.string(r, 0, &p);
            }
            2 => {
                pk.recs.push(alloc::vec![0, 0, 0, 3, 0]);
                pk.string(r, 0, &p);
                pk.string(r, 1, b"Local Port");
                pk.string(r, 2, b"Local Port");
            }
            _ => return crate::fail(ERROR_INVALID_LEVEL, 0),
        }
    }
    if !spool::deliver_pub(&pk, buf, cb, need) {
        return 0;
    }
    wr(ret, 0, pk.recs.len() as u32);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPortsA(_s: usize, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_ports(l, b, cb, need, ret, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPortsW(_s: usize, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_ports(l, b, cb, need, ret, true)
}

/// EnumMonitors(A/W): the one, "Local Port".
fn enum_monitors(level: u32, buf: usize, cb: u32, need: usize, ret: usize, wide: bool) -> i32 {
    wr(ret, 0, 0);
    let mut pk = Packer::new(wide, if level == 1 { 1 } else { 7 });
    match level {
        1 => {
            pk.recs.push(alloc::vec![0]);
            pk.string(0, 0, b"Local Port");
        }
        2 => {
            pk.recs.push(alloc::vec![0, 0, 0]);
            pk.string(0, 0, b"Local Port");
            pk.string(0, 1, spool::ENVIRONMENT);
            pk.string(0, 2, b"localspl.dll");
        }
        _ => return crate::fail(ERROR_INVALID_LEVEL, 0),
    }
    if !spool::deliver_pub(&pk, buf, cb, need) {
        return 0;
    }
    wr(ret, 0, 1);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumMonitorsA(_s: usize, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_monitors(l, b, cb, need, ret, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumMonitorsW(_s: usize, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_monitors(l, b, cb, need, ret, true)
}

/// PMSPL's queue processors.
fn qprocs() -> Vec<Vec<u8>> {
    let Some(f) = splcall!(407, fn(*const u8, u32, *mut u8, u32, *mut u32, *mut u32, *mut u32, u32) -> u32) else { return alloc::vec![b"PMPRINT".to_vec()] };
    let mut buf = alloc::vec![0u8; 4096];
    let (mut ret, mut total, mut need) = (0u32, 0u32, 0u32);
    if f(core::ptr::null(), 0, buf.as_mut_ptr(), buf.len() as u32, &mut ret, &mut total, &mut need, 0) != 0 {
        return alloc::vec![b"PMPRINT".to_vec()];
    }
    (0..ret as usize).map(|i| unsafe { crate::cstr(buf.as_ptr().add(i * 13)) }.to_vec()).collect()
}

fn enum_qprocs(level: u32, buf: usize, cb: u32, need: usize, ret: usize, wide: bool) -> i32 {
    wr(ret, 0, 0);
    if level != 1 {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    let mut pk = Packer::new(wide, 1);
    for (i, q) in qprocs().iter().enumerate() {
        pk.recs.push(alloc::vec![0]);
        pk.string(i, 0, q);
    }
    if !spool::deliver_pub(&pk, buf, cb, need) {
        return 0;
    }
    wr(ret, 0, pk.recs.len() as u32);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrintProcessorsA(_s: usize, _e: usize, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_qprocs(l, b, cb, need, ret, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrintProcessorsW(_s: usize, _e: usize, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_qprocs(l, b, cb, need, ret, true)
}

/// EnumPrintProcessorDatatypes: RAW.
fn enum_datatypes(level: u32, buf: usize, cb: u32, need: usize, ret: usize, wide: bool) -> i32 {
    wr(ret, 0, 0);
    if level != 1 {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    let mut pk = Packer::new(wide, 1);
    pk.recs.push(alloc::vec![0]);
    pk.string(0, 0, b"RAW");
    if !spool::deliver_pub(&pk, buf, cb, need) {
        return 0;
    }
    wr(ret, 0, 1);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrintProcessorDatatypesA(_s: usize, _p: usize, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_datatypes(l, b, cb, need, ret, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrintProcessorDatatypesW(_s: usize, _p: usize, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_datatypes(l, b, cb, need, ret, true)
}

/// A directory as a Get*Directory answers: the string in the buffer,
/// its bytes in `need`.
/// A directory of the spooler, with the processor's.
macro_rules! spool_dir {
    ($d:literal) => {
        if crate::W == 8 { concat!("C:\\WINDOWS\\SYSTEM32\\SPOOL\\", $d, "\\X64").as_bytes() } else { concat!("C:\\WINDOWS\\SYSTEM32\\SPOOL\\", $d, "\\W32X86").as_bytes() }
    };
}

fn directory(dir: &[u8], buf: usize, cb: u32, need: usize, wide: bool) -> i32 {
    let n = (dir.len() as u32 + 1) * if wide { 2 } else { 1 };
    wr(need, 0, n);
    if buf == 0 || cb < n {
        return crate::fail(122, 0);
    }
    if wide {
        crate::copy_out_w(&crate::to_wide(dir), buf as *mut u16, dir.len() as i32 + 1);
    } else {
        crate::copy_out(dir, buf as *mut u8, dir.len() as i32 + 1);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrintProcessorDirectoryA(_s: usize, _e: usize, l: u32, b: usize, cb: u32, need: usize) -> i32 {
    if l != 1 {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    directory(spool_dir!("PRTPROCS"), b, cb, need, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrintProcessorDirectoryW(_s: usize, _e: usize, l: u32, b: usize, cb: u32, need: usize) -> i32 {
    if l != 1 {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    directory(spool_dir!("PRTPROCS"), b, cb, need, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDriverDirectoryA(_s: usize, _e: usize, l: u32, b: usize, cb: u32, need: usize) -> i32 {
    if l != 1 {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    directory(spool_dir!("DRIVERS"), b, cb, need, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDriverDirectoryW(_s: usize, _e: usize, l: u32, b: usize, cb: u32, need: usize) -> i32 {
    if l != 1 {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    directory(spool_dir!("DRIVERS"), b, cb, need, true)
}

/// EnumPrinterDrivers(A/W): the one driver, as GetPrinterDriver gives it.
fn enum_drivers(level: u32, buf: usize, cb: u32, need: usize, ret: usize, wide: bool) -> i32 {
    wr(ret, 0, 0);
    let list = print::printers();
    let Some(i) = (!list.is_empty()).then_some(0) else {
        wr(need, 0, 0);
        return 1;
    };
    let h = spool::handle_of(i);
    let r = spool::get_printer_driver(h, level, buf, cb, need, wide);
    if r != 0 {
        wr(ret, 0, 1);
    }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrinterDriversA(_s: usize, _e: usize, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_drivers(l, b, cb, need, ret, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrinterDriversW(_s: usize, _e: usize, l: u32, b: usize, cb: u32, need: usize, ret: usize) -> i32 {
    enum_drivers(l, b, cb, need, ret, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDriver2A(_w: u32, h: u32, _e: usize, l: u32, b: usize, cb: u32, need: usize) -> i32 {
    spool::get_printer_driver(h, l, b, cb, need, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDriver2W(_w: u32, h: u32, _e: usize, l: u32, b: usize, cb: u32, need: usize) -> i32 {
    spool::get_printer_driver(h, l, b, cb, need, true)
}

// The administration calls a program may not make: ports, monitors,
// processors, providers and drivers are the system's.

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPortA(_s: usize, _w: u32, _m: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPortW(_s: usize, _w: u32, _m: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPortExA(_s: u32, _l: u32, _b: u32, _m: u32) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPortExW(_s: u32, _l: u32, _b: u32, _m: u32) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePortA(_s: usize, _w: u32, _p: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePortW(_s: usize, _w: u32, _p: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConfigurePortA(_s: usize, _w: u32, _p: usize) -> i32 {
    crate::fail(ERROR_NOT_SUPPORTED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConfigurePortW(_s: usize, _w: u32, _p: usize) -> i32 {
    crate::fail(ERROR_NOT_SUPPORTED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPortA(_s: usize, _p: usize, _l: u32, _b: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPortW(_s: usize, _p: usize, _l: u32, _b: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddMonitorA(_s: usize, _l: u32, _m: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddMonitorW(_s: usize, _l: u32, _m: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteMonitorA(_s: usize, _e: usize, _m: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteMonitorW(_s: usize, _e: usize, _m: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrintProcessorA(_s: usize, _e: usize, _p: usize, _n: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrintProcessorW(_s: usize, _e: usize, _p: usize, _n: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrintProcessorA(_s: usize, _e: usize, _n: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrintProcessorW(_s: usize, _e: usize, _n: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrintProvidorA(_s: usize, _l: u32, _p: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrintProvidorW(_s: usize, _l: u32, _p: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrintProvidorA(_s: usize, _e: usize, _p: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrintProvidorW(_s: usize, _e: usize, _p: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrinterDriverA(_s: usize, _l: u32, _p: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrinterDriverW(_s: usize, _l: u32, _p: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrinterDriverExA(_s: usize, _l: u32, _p: usize, _f: u32) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddPrinterDriverExW(_s: usize, _l: u32, _p: usize, _f: u32) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterDriverA(_s: usize, _e: usize, _d: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterDriverW(_s: usize, _e: usize, _d: usize) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterDriverExA(_s: usize, _e: usize, _d: usize, _f: u32, _v: u32) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterDriverExW(_s: usize, _e: usize, _d: usize, _f: u32, _v: u32) -> i32 {
    crate::fail(ERROR_ACCESS_DENIED, 0)
}

/// The driver package calls (Vista's): HRESULTs, not supported.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterDriverPackageA(_s: usize, _i: usize, _e: usize) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterDriverPackageW(_s: usize, _i: usize, _e: usize) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDriverPackagePathA(_s: usize, _e: usize, _l: usize, _i: usize, _b: usize, _n: u32, _r: usize) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDriverPackagePathW(_s: usize, _e: usize, _l: usize, _i: usize, _b: usize, _n: u32, _r: usize) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InstallPrinterDriverFromPackageA(_s: u32, _i: u32, _m: u32, _e: u32, _f: u32) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InstallPrinterDriverFromPackageW(_s: u32, _i: u32, _m: u32, _e: u32, _f: u32) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UploadPrinterDriverPackageA(_s: usize, _i: usize, _e: usize, _f: u32, _h: u32, _d: usize, _n: usize) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UploadPrinterDriverPackageW(_s: usize, _i: usize, _e: usize, _f: u32, _h: u32, _d: usize, _n: usize) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCorePrinterDriversA(_s: usize, _e: usize, _z: usize, _n: u32, _p: usize) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCorePrinterDriversW(_s: usize, _e: usize, _z: usize, _n: u32, _p: usize) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CorePrinterDriverInstalledA(_s: u32, _e: u32, _g0: u32, _g1: u32, _g2: u32, _g3: u32, _lo: u32, _hi: u32, _ver_lo: u32, _ver_hi: u32, r: usize) -> u32 {
    wr(r, 0, 0);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CorePrinterDriverInstalledW(_s: u32, _e: u32, _g0: u32, _g1: u32, _g2: u32, _g3: u32, _lo: u32, _hi: u32, _ver_lo: u32, _ver_hi: u32, r: usize) -> u32 {
    wr(r, 0, 0);
    0
}

// ---- Printer data (kept for the process) ----

/// (printer, key, value name) to (type, data).
static DATA: crate::Global<BTreeMap<(Vec<u8>, Vec<u8>, Vec<u8>), (u32, Vec<u8>)>> = crate::Global::new(BTreeMap::new());

fn pname(h: u32) -> Option<Vec<u8>> {
    printer(h).map(|p| p.queue.to_ascii_uppercase())
}

const DEFAULT_KEY: &[u8] = b"PRINTERDRIVERDATA";

fn get_data(h: u32, key: Vec<u8>, name: Vec<u8>, ty: usize, p: usize, n: u32, need: usize) -> u32 {
    let Some(pn) = pname(h) else { return ERROR_INVALID_HANDLE };
    let Some((t, v)) = DATA.get().get(&(pn, key.to_ascii_uppercase(), name.to_ascii_uppercase())) else { return ERROR_FILE_NOT_FOUND };
    wr(ty, 0, *t);
    wr(need, 0, v.len() as u32);
    if (n as usize) < v.len() {
        return ERROR_MORE_DATA;
    }
    if p != 0 {
        unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), p as *mut u8, v.len()) };
    }
    0
}

fn set_data(h: u32, key: Vec<u8>, name: Vec<u8>, ty: u32, p: usize, n: u32) -> u32 {
    let Some(pn) = pname(h) else { return ERROR_INVALID_HANDLE };
    let v = if p == 0 { Vec::new() } else { unsafe { core::slice::from_raw_parts(p as *const u8, n as usize) }.to_vec() };
    DATA.get().insert((pn, key.to_ascii_uppercase(), name.to_ascii_uppercase()), (ty, v));
    0
}

fn delete_data(h: u32, key: Vec<u8>, name: Option<Vec<u8>>) -> u32 {
    let Some(pn) = pname(h) else { return ERROR_INVALID_HANDLE };
    let key = key.to_ascii_uppercase();
    let d = DATA.get();
    let before = d.len();
    match name {
        Some(n) => {
            d.remove(&(pn, key, n.to_ascii_uppercase()));
        }
        None => d.retain(|k, _| !(k.0 == pn && (k.1 == key || k.1.starts_with(&[key.as_slice(), b"\\"].concat())))),
    }
    if d.len() < before { 0 } else { ERROR_FILE_NOT_FOUND }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDataA(h: u32, n: usize, t: usize, p: usize, cb: u32, need: usize) -> u32 {
    get_data(h, DEFAULT_KEY.to_vec(), str_arg(n, false), t, p, cb, need)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDataW(h: u32, n: usize, t: usize, p: usize, cb: u32, need: usize) -> u32 {
    get_data(h, DEFAULT_KEY.to_vec(), str_arg(n, true), t, p, cb, need)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDataExA(h: u32, k: usize, n: usize, t: usize, p: usize, cb: u32, need: usize) -> u32 {
    get_data(h, str_arg(k, false), str_arg(n, false), t, p, cb, need)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDataExW(h: u32, k: usize, n: usize, t: usize, p: usize, cb: u32, need: usize) -> u32 {
    get_data(h, str_arg(k, true), str_arg(n, true), t, p, cb, need)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPrinterDataA(h: u32, n: usize, t: u32, p: usize, cb: u32) -> u32 {
    set_data(h, DEFAULT_KEY.to_vec(), str_arg(n, false), t, p, cb)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPrinterDataW(h: u32, n: usize, t: u32, p: usize, cb: u32) -> u32 {
    set_data(h, DEFAULT_KEY.to_vec(), str_arg(n, true), t, p, cb)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPrinterDataExA(h: u32, k: usize, n: usize, t: u32, p: usize, cb: u32) -> u32 {
    set_data(h, str_arg(k, false), str_arg(n, false), t, p, cb)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPrinterDataExW(h: u32, k: usize, n: usize, t: u32, p: usize, cb: u32) -> u32 {
    set_data(h, str_arg(k, true), str_arg(n, true), t, p, cb)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterDataA(h: u32, n: usize) -> u32 {
    delete_data(h, DEFAULT_KEY.to_vec(), Some(str_arg(n, false)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterDataW(h: u32, n: usize) -> u32 {
    delete_data(h, DEFAULT_KEY.to_vec(), Some(str_arg(n, true)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterDataExA(h: u32, k: usize, n: usize) -> u32 {
    delete_data(h, str_arg(k, false), Some(str_arg(n, false)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterDataExW(h: u32, k: usize, n: usize) -> u32 {
    delete_data(h, str_arg(k, true), Some(str_arg(n, true)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterKeyA(h: u32, k: usize) -> u32 {
    delete_data(h, str_arg(k, false), None)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterKeyW(h: u32, k: usize) -> u32 {
    delete_data(h, str_arg(k, true), None)
}

/// EnumPrinterData(A/W)(h, index, name, name size, &name size, &type,
/// data, data size, &data size): the default key's values by index.
fn enum_data(h: u32, i: u32, name: usize, nsize: u32, nneed: usize, ty: usize, data: usize, dsize: u32, dneed: usize, wide: bool) -> u32 {
    let Some(pn) = pname(h) else { return ERROR_INVALID_HANDLE };
    let vals: Vec<(Vec<u8>, u32, Vec<u8>)> = DATA.get().iter().filter(|(k, _)| k.0 == pn && k.1 == DEFAULT_KEY).map(|(k, v)| (k.2.clone(), v.0, v.1.clone())).collect();
    let Some((n, t, v)) = vals.get(i as usize) else { return ERROR_NO_MORE_ITEMS };
    let nbytes = (n.len() as u32 + 1) * if wide { 2 } else { 1 };
    wr(nneed, 0, nbytes);
    wr(dneed, 0, v.len() as u32);
    if nsize < nbytes || dsize < v.len() as u32 {
        return ERROR_MORE_DATA;
    }
    if wide {
        crate::copy_out_w(&crate::to_wide(n), name as *mut u16, n.len() as i32 + 1);
    } else {
        crate::copy_out(n, name as *mut u8, n.len() as i32 + 1);
    }
    wr(ty, 0, *t);
    if data != 0 {
        unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), data as *mut u8, v.len()) };
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrinterDataA(h: u32, i: u32, n: usize, ns: u32, nn: usize, t: usize, d: usize, ds: u32, dn: usize) -> u32 {
    enum_data(h, i, n, ns, nn, t, d, ds, dn, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrinterDataW(h: u32, i: u32, n: usize, ns: u32, nn: usize, t: usize, d: usize, ds: u32, dn: usize) -> u32 {
    enum_data(h, i, n, ns, nn, t, d, ds, dn, true)
}

/// EnumPrinterDataEx(A/W)(h, key, buffer, size, &needed, &count): a
/// key's values as PRINTER_ENUM_VALUES (name, name size, type, data,
/// data size).
fn enum_data_ex(h: u32, key: Vec<u8>, buf: usize, cb: u32, need: usize, ret: usize, wide: bool) -> u32 {
    wr(ret, 0, 0);
    let Some(pn) = pname(h) else { return ERROR_INVALID_HANDLE };
    let key = key.to_ascii_uppercase();
    let mut pk = Packer::new(wide, 0b1001);
    for (k, v) in DATA.get().iter().filter(|(k, _)| k.0 == pn && k.1 == key) {
        let r = pk.recs.len();
        let nb = (k.2.len() as u32 + 1) * if wide { 2 } else { 1 };
        pk.recs.push(alloc::vec![0, nb, v.0, 0, v.1.len() as u32]);
        pk.string(r, 0, &k.2);
        pk.bytes(r, 3, v.1.clone());
    }
    let n = pk.recs.len() as u32;
    if !spool::deliver_pub(&pk, buf, cb, need) {
        return ERROR_MORE_DATA;
    }
    wr(ret, 0, n);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrinterDataExA(h: u32, k: usize, b: usize, cb: u32, need: usize, ret: usize) -> u32 {
    enum_data_ex(h, str_arg(k, false), b, cb, need, ret, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrinterDataExW(h: u32, k: usize, b: usize, cb: u32, need: usize, ret: usize) -> u32 {
    enum_data_ex(h, str_arg(k, true), b, cb, need, ret, true)
}

/// EnumPrinterKey(A/W)(h, key, buffer, size, &needed): the subkeys, a
/// list of strings ending with an empty one.
fn enum_key(h: u32, key: Vec<u8>, buf: usize, cb: u32, need: usize, wide: bool) -> u32 {
    let Some(pn) = pname(h) else { return ERROR_INVALID_HANDLE };
    let key = key.to_ascii_uppercase();
    let prefix = if key.is_empty() { Vec::new() } else { [key.as_slice(), b"\\"].concat() };
    let mut subs: Vec<Vec<u8>> = Vec::new();
    for k in DATA.get().keys().filter(|k| k.0 == pn) {
        if let Some(rest) = k.1.strip_prefix(prefix.as_slice()) {
            let first = rest.split(|&c| c == b'\\').next().unwrap_or(b"").to_vec();
            if !first.is_empty() && !subs.contains(&first) {
                subs.push(first);
            }
        }
    }
    let mut out = Vec::new();
    for s in &subs {
        out.extend_from_slice(s);
        out.push(0);
    }
    out.push(0);
    let bytes: Vec<u8> = if wide { crate::to_wide(&out).iter().flat_map(|c| c.to_le_bytes()).collect() } else { out };
    wr(need, 0, bytes.len() as u32);
    if subs.is_empty() {
        return ERROR_FILE_NOT_FOUND;
    }
    if (cb as usize) < bytes.len() || buf == 0 {
        return ERROR_MORE_DATA;
    }
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf as *mut u8, bytes.len()) };
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrinterKeyA(h: u32, k: usize, b: usize, cb: u32, need: usize) -> u32 {
    enum_key(h, str_arg(k, false), b, cb, need, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrinterKeyW(h: u32, k: usize, b: usize, cb: u32, need: usize) -> u32 {
    enum_key(h, str_arg(k, true), b, cb, need, true)
}

// ---- Change notifications: none come ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindFirstPrinterChangeNotification(_h: u32, _f: u32, _o: u32, _p: usize) -> usize {
    crate::fail(ERROR_NOT_SUPPORTED, 0xffff_ffff)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindNextPrinterChangeNotification(_h: u32, c: usize, _o: usize, i: usize) -> i32 {
    wr(c, 0, 0);
    wr(i, 0, 0);
    crate::fail(ERROR_INVALID_HANDLE, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindClosePrinterChangeNotification(_h: u32) -> i32 {
    crate::fail(ERROR_INVALID_HANDLE, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FreePrinterNotifyInfo(_p: usize) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WaitForPrinterChange(_h: u32, _f: u32) -> u32 {
    0
}

// ---- DEVMODEs and the Windows 3.x driver entries ----

/// AdvancedDocumentProperties(A/W)(hwnd, h, device, out, in): the job
/// properties dialog over `in`, into `out`; IDOK 1.
#[unsafe(no_mangle)]
pub extern "stdcall" fn AdvancedDocumentPropertiesA(hwnd: u32, h: u32, d: usize, out: usize, inp: usize) -> i32 {
    let r = crate::spool::document_properties(h, d, out, inp, 2 | 4 | if inp != 0 { 8 } else { 0 }, false);
    let _ = hwnd;
    (r == 1) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AdvancedDocumentPropertiesW(hwnd: u32, h: u32, d: usize, out: usize, inp: usize) -> i32 {
    let r = crate::spool::document_properties(h, d, out, inp, 2 | 4 | if inp != 0 { 8 } else { 0 }, true);
    let _ = hwnd;
    (r == 1) as i32
}

/// ExtDeviceMode(hwnd, hDriver, out, device, port, in, profile, mode):
/// Windows 3.x's DocumentProperties.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtDeviceMode(_hwnd: u32, _hd: u32, out: usize, dev: usize, _port: usize, inp: usize, _prof: usize, mode: u32) -> i32 {
    let mut h = 0u32;
    if crate::spool::open_printer(dev, (&mut h) as *mut u32 as usize, false) == 0 {
        return -1;
    }
    crate::spool::document_properties(h, dev, out, inp, mode, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EXTDEVICEMODE(hwnd: u32, hd: u32, out: usize, dev: usize, port: usize, inp: usize, prof: usize, mode: u32) -> i32 {
    ExtDeviceMode(hwnd, hd, out, dev, port, inp, prof, mode)
}

/// DeviceMode(hwnd, hDriver, device, port): the setup dialog.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DeviceMode(hwnd: u32, hd: u32, dev: usize, port: usize) {
    ExtDeviceMode(hwnd, hd, 0, dev, port, 0, 0, 4);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DEVICEMODE(hwnd: u32, hd: u32, dev: u32, port: u32) {
    DeviceMode(hwnd, hd, dev as usize, port as usize)
}

/// AdvancedSetupDialog(hwnd, hDriver, in, out).
#[unsafe(no_mangle)]
pub extern "stdcall" fn AdvancedSetupDialog(_hwnd: u32, _hd: u32, inp: usize, out: usize) -> i32 {
    if inp == 0 || out == 0 {
        return -1;
    }
    let size = (crate::rd32(inp, 36) & 0xffff) + (crate::rd32(inp, 36) >> 16);
    unsafe { core::ptr::copy_nonoverlapping(inp as *const u8, out as *mut u8, size as usize) };
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ADVANCEDSETUPDIALOG(hwnd: u32, hd: u32, inp: u32, out: u32) -> i32 {
    AdvancedSetupDialog(hwnd, hd, inp as usize, out as usize)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeviceCapabilities(d: usize, p: usize, cap: u32, out: usize, dm: usize) -> i32 {
    crate::user32::DeviceCapabilitiesA(d, p, cap, out, dm)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DEVICECAPABILITIES(d: usize, p: usize, cap: u32, out: usize, dm: usize) -> i32 {
    crate::user32::DeviceCapabilitiesA(d, p, cap, out, dm)
}

/// IsValidDevmode(A/W)(DEVMODE, size): its sizes fit.
fn valid_devmode(p: usize, size: usize, wide: bool) -> i32 {
    if p == 0 {
        return 0;
    }
    let o = if wide { 68 } else { 36 };
    let (sz, extra) = (crate::rd32(p, o) & 0xffff, crate::rd32(p, o) >> 16);
    let min = if wide { 64 * 2 + 28 } else { 64 + 28 };
    (sz >= min && sz + extra <= size as u32) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsValidDevmodeA(p: usize, size: usize) -> i32 {
    valid_devmode(p, size, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsValidDevmodeW(p: usize, size: usize) -> i32 {
    valid_devmode(p, size, true)
}

/// DEVMODEA <-> DEVMODEW: the device name (32 characters) and, at 102
/// (A) / 134 (W), the form name; the rest as it is.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertAnsiDevModeToUnicodeDevmode(a: usize, w: usize, size: u32) -> i32 {
    if a == 0 || w == 0 {
        return -1;
    }
    let (sz, extra) = (crate::rd32(a, 36) & 0xffff, crate::rd32(a, 36) >> 16);
    let out = sz + 64 + extra;
    if size < out {
        return -1;
    }
    let s = |o: u32, n: usize| unsafe { core::slice::from_raw_parts((a + o as usize) as *const u8, n) };
    let dev = crate::to_wide(&s(0, 32).iter().copied().take_while(|&c| c != 0).collect::<Vec<u8>>());
    unsafe { core::ptr::write_bytes(w as *mut u8, 0, out as usize) };
    crate::copy_out_w(&dev, w as *mut u16, 32);
    unsafe { core::ptr::copy_nonoverlapping((a + 32) as *const u8, (w + 64) as *mut u8, 70) };
    if sz > 102 {
        let form = crate::to_wide(&s(102, 32).iter().copied().take_while(|&c| c != 0).collect::<Vec<u8>>());
        crate::copy_out_w(&form, (w + 134) as *mut u16, 32);
        let rest = sz - 134;
        unsafe { core::ptr::copy_nonoverlapping((a + 134) as *const u8, (w + 198) as *mut u8, rest as usize) };
    }
    unsafe { core::ptr::copy_nonoverlapping((a + sz as usize) as *const u8, (w + sz as usize + 64) as *mut u8, extra as usize) };
    crate::wr32(w, 68, (sz + 64) | (extra << 16));
    out as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ConvertUnicodeDevModeToAnsiDevmode(w: usize, a: usize, size: u32) -> i32 {
    if a == 0 || w == 0 {
        return -1;
    }
    let (sz, extra) = (crate::rd32(w, 68) & 0xffff, crate::rd32(w, 68) >> 16);
    let out = sz.saturating_sub(64) + extra;
    if size < out || sz < 156 {
        return -1;
    }
    unsafe { core::ptr::write_bytes(a as *mut u8, 0, out as usize) };
    let ws = |o: u32| -> Vec<u8> { crate::narrow(&(0..32).map(|i| unsafe { *((w + o as usize + 2 * i) as *const u16) }).take_while(|&c| c != 0).collect::<Vec<u16>>()) };
    crate::copy_out(&ws(0), a as *mut u8, 32);
    unsafe { core::ptr::copy_nonoverlapping((w + 64) as *const u8, (a + 32) as *mut u8, 70) };
    if sz > 134 {
        crate::copy_out(&ws(134), (a + 102) as *mut u8, 32);
        unsafe { core::ptr::copy_nonoverlapping((w + 198) as *const u8, (a + 134) as *mut u8, (sz - 198) as usize) };
    }
    unsafe { core::ptr::copy_nonoverlapping((w + sz as usize) as *const u8, (a + sz as usize - 64) as *mut u8, extra as usize) };
    crate::wr32(a, 36, (sz - 64) | (extra << 16));
    out as i32
}

/// DevQueryPrint(Ex): every job can print.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DevQueryPrint(_h: u32, _dm: u32, r: usize) -> i32 {
    wr(r, 0, 0);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DevQueryPrintEx(_p: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SpoolerDevQueryPrintW(_h: u32, _dm: u32, r: usize, _e: u32, _n: u32) -> i32 {
    wr(r, 0, 0);
    1
}

/// DocumentEvent: the driver has no event handling
/// (DOCUMENTEVENT_UNSUPPORTED 0).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DocumentEvent(_h: u32, _dc: u32, _e: i32, _ni: u32, _pi: u32, _no: u32, _po: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DocumentPropertySheets(_p: u32, _l: u32) -> i32 {
    -1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DevicePropertySheets(_p: u32, _l: u32) -> i32 {
    -1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn QueryColorProfile(_h: u32, _dm: u32, _f: u32, _p: u32, _n: u32, _fl: u32) -> i32 {
    0
}

// ---- What GDI's printing and the spooler service use among
// themselves ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreatePrinterIC(h: u32, _dm: u32) -> u32 {
    if printer(h).is_some() { h | 0x8000 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeletePrinterIC(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PlayGdiScriptOnPrinterIC(_h: u32, _i: u32, _n: u32, _o: u32, _no: u32, _r: u32) -> i32 {
    crate::fail(ERROR_NOT_SUPPORTED, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn QueryRemoteFonts(_h: u32, _p: u32, _n: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn QuerySpoolMode(_h: u32, _f: u32, _v: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSpoolFileHandle(_h: u32) -> u32 {
    0xffff_ffff
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CommitSpoolData(_h: u32, _f: u32, _n: u32) -> usize {
    0xffff_ffff
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseSpoolFileHandle(_h: u32, _f: u32) -> i32 {
    0
}

/// StartDocDlg(A/W)(h, DOCINFO): no "print to file" question: the
/// output stays as given (NULL: nothing to change).
#[unsafe(no_mangle)]
pub extern "stdcall" fn StartDocDlgA(_h: u32, _d: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartDocDlgW(_h: u32, _d: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn XcvDataW(_h: u32, _n: usize, _i: usize, _ni: u32, _o: usize, _no: u32, _need: usize, st: usize) -> i32 {
    wr(st, 0, ERROR_NOT_SUPPORTED);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrintExecutionData(_p: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrintOutputInfo(_h: u32, _p: u32, _f: u32, _s: u32) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetJobNamedPropertyValue(_h: u32, _j: u32, _n: u32, _v: u32) -> u32 {
    ERROR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetJobNamedProperty(_h: u32, _j: u32, _p: u32) -> u32 {
    ERROR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteJobNamedProperty(_h: u32, _j: u32, _n: u32) -> u32 {
    ERROR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumJobNamedProperties(_h: u32, _j: u32, n: usize, p: usize) -> u32 {
    wr(n, 0, 0);
    wr(p, 0, 0);
    ERROR_NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FreePrintNamedPropertyArray(_n: u32, _p: u32) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FreePrintPropertyValue(_p: u32) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreatePrintAsyncNotifyChannel(_n: u32, _g: u32, _u: u32, _d: u32, _c: u32, out: usize) -> u32 {
    wr(out, 0, 0);
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterForPrintAsyncNotifications(_n: u32, _g: u32, _u: u32, _c: u32, _cb: u32, out: usize) -> u32 {
    wr(out, 0, 0);
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnRegisterForPrintAsyncNotifications(_h: u32) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ReportJobProcessingProgress(_h: u32, _j: u32, _o: u32, _p: u32) -> u32 {
    E_NOTIMPL
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PerfOpen(_p: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PerfClose() -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PerfCollect(_v: u32, _d: u32, n: usize, c: usize) -> u32 {
    wr(n, 0, 0);
    wr(c, 0, 0);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetAllocFailCount(_h: u32, _n: u32, _l: u32, _f: u32, _a: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SpoolerInit() -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SplDriverUnloadComplete(_d: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SpoolerPrinterEvent(_n: u32, _e: i32, _f: u32, _l: u32) -> i32 {
    1
}

