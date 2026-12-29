//! Printing: printer DCs (CreateDC, CreateIC, DeleteDC), Escape and
//! the Windows 3.1 printing calls (StartDoc, StartPage, EndPage, EndDoc,
//! AbortDoc, SetAbortProc, QueryAbort), GetDeviceCaps of printers, and
//! the WIN.INI entries programs read to find the printers.
//!
//! The printers are rs2's spooler queues (docs/PRINTING.md): a Windows
//! printer is a queue, its device name the queue's description, its
//! port the queue's name with a colon ("PSPRINT:"), its driver the
//! queue's (PSCRIPT). A printer DC is a queued PM DC (OD_QUEUED,
//! PM_Q_STD: the drawing is recorded and the spooler plays it on rs2's
//! PostScript driver) with a presentation space in device pels; GDI
//! draws on it as on a window's (gdi.rs), with y flipped by the page
//! height. CreateIC gives an OD_INFO DC: it answers queries and draws
//! nothing.
//!
//! WIN.INI is not a file here: GetProfileString answers [windows]
//! device=, [devices] and [PrinterPorts] from the queues (WIN16's, and
//! W32KERN's, ask `profile` through Rs2W32PrinterProfile).
//!
//! This is WIN16's printing in Win32's forms (DOCINFO, 32-bit POINTs
//! and RECTs from Escape); WIN16 converts its own.

use alloc::vec;
use alloc::vec::Vec;

use crate::{gdi, Global};

fn flat(p: usize) -> *mut u8 {
    p as *mut u8
}

unsafe extern "C" {
    #[link_name = "PMGPI.610"]
    fn DevOpenDC(hab: u32, ty: i32, tok: *const u8, n: i32, dop: *const u32, comp: u32) -> u32;
    #[link_name = "PMGPI.604"]
    fn DevCloseDC(hdc: u32) -> u32;
    #[link_name = "PMGPI.605"]
    fn DevEscape(hdc: u32, code: i32, nin: i32, pin: *const u8, nout: *mut i32, pout: *mut u8) -> i32;
    #[link_name = "PMGPI.606"]
    fn DevQueryCaps(hdc: u32, start: i32, n: i32, out: *mut i32) -> u32;
    #[link_name = "PMGPI.369"]
    fn GpiCreatePS(hab: u32, hdc: u32, size: *const i32, opts: u32) -> u32;
    #[link_name = "PMGPI.379"]
    fn GpiDestroyPS(hps: u32) -> u32;
    #[link_name = "PMGPI.351"]
    fn GpiAssociate(hps: u32, hdc: u32) -> u32;
    #[link_name = "PMGPI.609"]
    fn DevPostDeviceModes(hab: u32, drv: *mut u8, name: *const u8, dev: *const u8, pname: *const u8, fl: u32) -> i32;
}

const OD_QUEUED: i32 = 2;
const OD_INFO: i32 = 6;
const PU_PELS: u32 = 0x0008;
const GPIA_ASSOC: u32 = 0x4000;

const DEVESC_STARTDOC: i32 = 8150;
const DEVESC_ENDDOC: i32 = 8151;
const DEVESC_ABORTDOC: i32 = 8153;
const DEVESC_NEWFRAME: i32 = 16300;
const DEVESC_DRAFTMODE: i32 = 16301;
const DEVESC_FLUSHOUTPUT: i32 = 16302;
const DEVESC_RAWDATA: i32 = 16303;

/// SP_ERROR, SP_APPABORT.
const SP_ERROR: u32 = 0xffff;
const SP_APPABORT: u32 = 0xfffe;

/// A printer: one of the spooler's queues.
#[derive(Clone)]
pub struct Printer {
    pub queue: Vec<u8>,
    pub desc: Vec<u8>,
    /// The queue's driver ("PSCRIPT").
    pub driver: Vec<u8>,
    /// The driver's device ("Generic PostScript Printer").
    pub device: Vec<u8>,
    pub default: bool,
    /// The queue's job properties (DRIVDATA).
    pub drivdata: Vec<u8>,
}

/// Load a DLL of 32-bit code.
#[cfg(target_arch = "x86")]
use os2::DosLoadModule as load_module_32;
#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    #[link_name = "DOSCALLS.2040"]
    fn load_module_32(fail: *mut u8, cbfail: u32, name: *const u8, phmod: *mut u32) -> u32;
}

/// A PMSPL entry point (PMSPL is loaded when first needed): splcall!.
pub fn spl_entry(ord: u32) -> usize {
    static MODULE: Global<u32> = Global::new(0);
    let m = MODULE.get();
    if *m == 0 {
        let mut fail = [0u8; 32];
        if unsafe { load_module_32(fail.as_mut_ptr(), 32, b"PMSPL\0".as_ptr(), m) } != 0 {
            return 0;
        }
    }
    let mut f = 0usize;
    if unsafe { os2::DosQueryProcAddr(*m, ord, core::ptr::null(), &mut f) } != 0 {
        return 0;
    }
    f
}

/// The printers (SplEnumQueue level 3).
pub fn printers() -> Vec<Printer> {
    let Some(enum_queue) = crate::splcall!(399, fn(*const u8, u32, *mut u8, u32, *mut u32, *mut u32, *mut u32, u32) -> u32) else { return Vec::new() };
    let mut buf = vec![0u8; 16384];
    let (mut ret, mut total, mut need) = (0u32, 0u32, 0u32);
    if enum_queue(core::ptr::null(), 3, buf.as_mut_ptr(), buf.len() as u32, &mut ret, &mut total, &mut need, 0) != 0 {
        return Vec::new();
    }
    let s = |p: u32| unsafe { crate::cstr(p as *const u8) }.to_vec();
    let mut out = Vec::new();
    for i in 0..ret as usize {
        let rd = |o: usize| u32::from_le_bytes(buf[i * 44 + o..i * 44 + o + 4].try_into().unwrap());
        let ty = u16::from_le_bytes([buf[i * 44 + 10], buf[i * 44 + 11]]);
        let driver = s(rd(36));
        let dd = rd(40) as *const u8;
        let drivdata = if dd.is_null() {
            Vec::new()
        } else {
            let cb = unsafe { (dd as *const u32).read_unaligned() } as usize;
            if (40..0x10000).contains(&cb) { unsafe { core::slice::from_raw_parts(dd, cb) }.to_vec() } else { Vec::new() }
        };
        let device = if drivdata.len() >= 40 { unsafe { crate::cstr(drivdata.as_ptr().add(8)) }.to_vec() } else { driver.split(|&c| c == b'.').nth(1).unwrap_or(b"").to_vec() };
        let driver = driver.split(|&c| c == b'.').next().unwrap_or(b"").to_vec();
        // PRQ3_TYPE_APPDEFAULT
        out.push(Printer { queue: s(rd(0)), desc: s(rd(24)), driver, device, default: ty & 4 != 0, drivdata });
    }
    if !out.iter().any(|p| p.default) {
        if let Some(p) = out.first_mut() {
            p.default = true;
        }
    }
    out
}

/// The Windows device name of a printer: the queue's description.
pub fn device_name(p: &Printer) -> Vec<u8> {
    let d = if p.desc.is_empty() { &p.queue } else { &p.desc };
    // No commas (WIN.INI's lists use them) and 31 characters at most.
    d.iter().map(|&c| if c == b',' || c < b' ' { b' ' } else { c }).take(31).collect()
}

/// The Windows port of a printer: "QUEUE:".
pub fn port_name(p: &Printer) -> Vec<u8> {
    let mut s = p.queue.clone();
    s.push(b':');
    s
}

/// The printer named by a device name and a port (either may be empty).
pub fn find(list: &[Printer], dev: &[u8], port: &[u8]) -> Option<usize> {
    let port = port.strip_suffix(b":").unwrap_or(port);
    if !port.is_empty() {
        if let Some(i) = list.iter().position(|p| p.queue.eq_ignore_ascii_case(port)) {
            return Some(i);
        }
    }
    if !dev.is_empty() {
        let i = list.iter().position(|p| device_name(p).eq_ignore_ascii_case(dev) || p.queue.eq_ignore_ascii_case(dev) || p.device.eq_ignore_ascii_case(dev));
        if i.is_some() {
            return i;
        }
    }
    None
}

/// rs2's PostScript driver's job properties of a printer: the form
/// (index in its forms) and landscape. (The DRIVDATA after the device
/// name: "RSPS", form, orientation, copies.)
pub fn props(p: &Printer) -> (u32, bool) {
    let d = &p.drivdata;
    if d.len() >= 56 && &d[40..44] == b"RSPS" {
        let rd = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
        return (rd(44), rd(48) != 0);
    }
    (0, false)
}

/// A printer's job properties with a DEVMODE's changes applied.
fn drivdata_with(p: &Printer, dm: Option<usize>) -> Vec<u8> {
    let mut d = p.drivdata.clone();
    let Some(dm) = dm.filter(|&dm| dm != 0) else { return d };
    if d.len() < 56 || &d[40..44] != b"RSPS" {
        return d;
    }
    let rd16 = |o: usize| unsafe { (flat(dm as usize).add(o) as *const u16).read_unaligned() };
    let fields = rd16(40) as u32 | (rd16(42) as u32) << 16;
    let mut put = |o: usize, v: u32| d[o..o + 4].copy_from_slice(&v.to_le_bytes());
    // DM_PAPERSIZE: DMPAPER_LETTER 1, LEGAL 5, EXECUTIVE 7, A3 8, A4 9,
    // A5 11 -> the driver's forms.
    if fields & 0x2 != 0 {
        let form = match rd16(46) {
            9 => 1,
            5 => 2,
            8 => 3,
            11 => 4,
            7 => 5,
            _ => 0,
        };
        put(44, form);
    }
    // DM_ORIENTATION
    if fields & 0x1 != 0 {
        put(48, (rd16(44) == 2) as u32);
    }
    // DM_COPIES
    if fields & 0x100 != 0 {
        put(52, rd16(54).clamp(1, 999) as u32);
    }
    d
}

/// Print Setup's Options: the driver's job properties dialog on the
/// printer's properties with this orientation (1, 2) and paper
/// (DMPAPER_*): the new ones, None when cancelled.
pub fn job_properties(p: &Printer, orient: u16, paper: u16) -> Option<(u16, u16)> {
    let mut dm = [0u8; 68];
    dm[40] = 0x03;
    dm[44..46].copy_from_slice(&orient.to_le_bytes());
    dm[46..48].copy_from_slice(&paper.to_le_bytes());
    let mut dd = drivdata_with(p, Some(((dm.as_ptr() as usize) as u32) as usize));
    if dd.len() < 56 {
        return None;
    }
    let z = |v: &[u8]| crate::z(v);
    let (drv, dev, q) = (z(if p.driver.is_empty() { b"PSCRIPT" } else { &p.driver }), z(&p.device), z(&p.queue));
    let hab = crate::hab();
    // DPDM_POSTJOBPROP: DEV_OK when changed.
    if unsafe { DevPostDeviceModes(hab, dd.as_mut_ptr(), drv.as_ptr(), dev.as_ptr(), q.as_ptr(), 0) } != 1 {
        return None;
    }
    let rd = |o: usize| u32::from_le_bytes(dd[o..o + 4].try_into().unwrap());
    Some((if rd(48) != 0 { 2 } else { 1 }, PAPERS.get(rd(44) as usize).map_or(1, |x| x.1)))
}

/// A printer DC's state.
struct Pdc {
    hdc: u16,
    /// The PM DC.
    pm: u32,
    hps: u32,
    info: bool,
    abort: usize,
    in_doc: bool,
    band: bool,
    page: (i32, i32),
}

static PDCS: Global<Vec<Pdc>> = Global::new(Vec::new());

fn pdc(hdc: u16) -> Option<&'static mut Pdc> {
    PDCS.get().iter_mut().find(|p| p.hdc == hdc)
}

/// A DC on a printer (CreateDC, or CreateIC when not `output`).
pub fn create_dc(p: &Printer, dm: Option<usize>, output: bool) -> u16 {
    let mut q = p.queue.clone();
    q.push(0);
    let mut drv = if p.driver.is_empty() { b"PSCRIPT".to_vec() } else { p.driver.clone() };
    drv.push(0);
    let dd = drivdata_with(p, dm);
    let dop: [u32; 9] = [
        (q.as_ptr() as usize) as u32,
        (drv.as_ptr() as usize) as u32,
        if dd.is_empty() { 0 } else { (dd.as_ptr() as usize) as u32 },
        (b"PM_Q_RAW\0".as_ptr() as usize) as u32,
        (b"Windows program\0".as_ptr() as usize) as u32,
        0,
        0,
        0,
        0,
    ];
    let hab = crate::hab();
    let pm = unsafe { DevOpenDC(hab, if output { OD_QUEUED } else { OD_INFO }, b"*\0".as_ptr(), 9, dop.as_ptr(), 0) };
    if pm == 0 {
        return 0;
    }
    let size = [0i32, 0];
    let hps = unsafe { GpiCreatePS(hab, pm, size.as_ptr(), PU_PELS | GPIA_ASSOC) };
    if hps == 0 {
        unsafe { DevCloseDC(pm) };
        return 0;
    }
    // CAPS_WIDTH, CAPS_HEIGHT
    let mut caps = [0i32; 2];
    unsafe { DevQueryCaps(pm, 4, 2, caps.as_mut_ptr()) };
    let hdc = gdi::new_dc(hps, 0, caps[1], gdi::DcKind::Printer);
    if hdc == 0 {
        unsafe {
            GpiAssociate(hps, 0);
            GpiDestroyPS(hps);
            DevCloseDC(pm);
        }
        return 0;
    }
    PDCS.get().push(Pdc { hdc, pm, hps, info: !output, abort: 0, in_doc: false, band: false, page: (caps[0], caps[1]) });
    hdc
}

/// A printer DC is going (DeleteDC): its PS and PM DC.
pub fn close(hdc: u16) {
    let list = PDCS.get();
    let Some(i) = list.iter().position(|p| p.hdc == hdc) else { return };
    let p = list.remove(i);
    unsafe {
        if p.in_doc {
            DevEscape(p.pm, DEVESC_ABORTDOC, 0, core::ptr::null(), core::ptr::null_mut(), core::ptr::null_mut());
        }
        GpiAssociate(p.hps, 0);
        GpiDestroyPS(p.hps);
        DevCloseDC(p.pm);
    }
}

fn escape(p: &Pdc, code: i32, data: &[u8]) -> bool {
    unsafe { DevEscape(p.pm, code, data.len() as i32, data.as_ptr(), core::ptr::null_mut(), core::ptr::null_mut()) == 1 }
}

/// The program's abort procedure (hdc, error): go on printing?
pub fn keep_going(hdc: u16) -> bool {
    let Some(proc_) = pdc(hdc).map(|p| p.abort).filter(|&a| a != 0) else { return true };
    if let Some(f) = crate::wnd::far16(proc_ as usize) {
        return crate::kern::host().is_none_or(|h| unsafe { (h.call16)(2, f, hdc as usize, 0, 0, 0) } as u16 != 0);
    }
    crate::call4_2(proc_ as usize, hdc as usize, 0) != 0
}

pub fn start_doc(hdc: u16, name: &[u8]) -> u32 {
    let Some(p) = pdc(hdc) else { return SP_ERROR };
    if p.info {
        return SP_ERROR;
    }
    if p.in_doc {
        return 1;
    }
    let name = if name.is_empty() { b"Windows document" as &[u8] } else { name };
    if !escape(p, DEVESC_STARTDOC, name) {
        return SP_ERROR;
    }
    p.in_doc = true;
    p.band = false;
    1
}

pub fn new_frame(hdc: u16) -> u32 {
    if !keep_going(hdc) {
        abort_doc(hdc);
        return SP_APPABORT;
    }
    let Some(p) = pdc(hdc) else { return SP_ERROR };
    if !p.in_doc || !escape(p, DEVESC_NEWFRAME, &[]) {
        return SP_ERROR;
    }
    gdi::page_done(hdc);
    1
}

pub fn end_doc(hdc: u16) -> u32 {
    let Some(p) = pdc(hdc) else { return SP_ERROR };
    if !p.in_doc {
        return SP_ERROR;
    }
    p.in_doc = false;
    let mut id = [0u8; 2];
    let mut n = 2;
    let ok = unsafe { DevEscape(p.pm, DEVESC_ENDDOC, 0, core::ptr::null(), &mut n, id.as_mut_ptr()) } == 1;
    if ok { 1 } else { SP_ERROR }
}

pub fn abort_doc(hdc: u16) -> u32 {
    let Some(p) = pdc(hdc) else { return SP_ERROR };
    if p.in_doc {
        p.in_doc = false;
        escape(p, DEVESC_ABORTDOC, &[]);
    }
    1
}

/// CreateDC / CreateIC (`output` false) of a printer: by device name or
/// port, or the default printer for neither; None for the display.
pub fn create(drv: &[u8], dev: &[u8], out: &[u8], dm: usize, output: bool) -> Option<u16> {
    if drv.eq_ignore_ascii_case(b"DISPLAY") || drv.eq_ignore_ascii_case(b"DISPLAY.DRV") || (drv.is_empty() && dev.is_empty()) {
        return None;
    }
    let list = printers();
    let i = find(&list, dev, out).or_else(|| find(&list, drv, b"")).or_else(|| (dev.is_empty() && out.is_empty()).then(|| list.iter().position(|p| p.default)).flatten());
    let Some(i) = i else { return Some(0) };
    Some(create_dc(&list[i], Some((dm as u32) as usize), output))
}

pub fn is_printer(hdc: u16) -> bool {
    pdc(hdc).is_some()
}

pub fn in_doc(hdc: u16) -> bool {
    pdc(hdc).is_some_and(|p| p.in_doc)
}

/// SetAbortProc(hdc, proc)
pub fn set_abort(hdc: u16, p: usize) -> bool {
    match pdc(hdc) {
        Some(d) => {
            d.abort = p;
            true
        }
        None => false,
    }
}

pub fn esc_call(hdc: u16, esc: i32, n: i32, pin: usize, pout: usize) -> u32 {
    let in_word = || if pin == 0 { 0 } else { unsafe { (flat(pin) as *const u16).read_unaligned() } };
    let out_point = |x: i32, y: i32| {
        if pout != 0 {
            crate::wr32(pout, 0, x as u32);
            crate::wr32(pout, 4, y as u32);
        }
    };
    let Some(page) = pdc(hdc).map(|p| p.page) else {
        // Escapes on the screen: QUERYESCSUPPORT says none.
        return 0;
    };
    match esc {
        // NEWFRAME
        1 => new_frame(hdc),
        // ABORTDOC
        2 => abort_doc(hdc),
        // NEXTBAND: the whole page, then an empty band (the page is done).
        3 => {
            let Some(p) = pdc(hdc) else { return SP_ERROR };
            let r = if p.band { [0, 0, 0, 0] } else { [0, 0, page.0, page.1] };
            let done = p.band;
            p.band = !p.band;
            crate::write_rect(pout, r);
            if done { new_frame(hdc) } else { 1 }
        }
        // QUERYESCSUPPORT(escape)
        8 => matches!(in_word(), 1..=3 | 6..=13 | 17 | 19..=23 | 33 | 37) as u32,
        // SETABORTPROC(proc)
        9 => {
            if let (Some(p), false) = (pdc(hdc), pin == 0) {
                p.abort = pin;
            }
            1
        }
        // STARTDOC(name)
        10 => {
            let name = if pin == 0 || n <= 0 { Vec::new() } else { unsafe { core::slice::from_raw_parts(flat(pin), n as usize) }.iter().copied().take_while(|&c| c != 0).collect() };
            start_doc(hdc, &name)
        }
        // ENDDOC
        11 => end_doc(hdc),
        // GETPHYSPAGESIZE
        12 => {
            out_point(page.0, page.1);
            1
        }
        // GETPRINTINGOFFSET, GETSCALINGFACTOR
        13 | 14 => {
            out_point(0, 0);
            1
        }
        // FLUSHOUTPUT, DRAFTMODE
        6 | 7 => {
            if let Some(p) = pdc(hdc) {
                let code = if esc == 6 { DEVESC_FLUSHOUTPUT } else { DEVESC_DRAFTMODE };
                if p.in_doc {
                    escape(p, code, &(in_word() as u32).to_le_bytes());
                }
            }
            1
        }
        // SETCOPYCOUNT(n): copies are the job properties' (one here).
        17 => {
            let p = flat(pout) as *mut u16;
            if !p.is_null() {
                unsafe { p.write_unaligned(1) };
            }
            1
        }
        // GETTECHNOLOGY
        20 => {
            crate::copy_out(b"PostScript", flat(pout), 32);
            1
        }
        // SETLINECAP, SETLINEJOIN, SETMITERLIMIT; EPSPRINTING
        21..=23 | 33 => 1,
        // PASSTHROUGH, POSTSCRIPT_DATA: a count and PostScript, sent as it
        // is (the DC spools the driver's PostScript).
        19 | 37 => {
            let Some(p) = pdc(hdc) else { return SP_ERROR };
            let k = in_word() as usize;
            if pin == 0 || !p.in_doc {
                return SP_ERROR;
            }
            let data = unsafe { core::slice::from_raw_parts(flat(pin).add(2), k) };
            if escape(p, DEVESC_RAWDATA, data) { k as u32 } else { SP_ERROR }
        }
        _ => 0,
    }
}

/// GetDeviceCaps of a printer DC.
pub fn caps(hdc: u16, i: u16) -> Option<u32> {
    let p = pdc(hdc)?;
    let (w, h) = p.page;
    Some(match i {
        0 => 0x300,
        2 => 2,                            // TECHNOLOGY: DT_RASPRINTER
        4 => (w * 254 / 3000) as u32,      // HORZSIZE (mm)
        6 => (h * 254 / 3000) as u32,      // VERTSIZE
        8 => w as u32,                     // HORZRES
        10 => h as u32,                    // VERTRES
        12 => 1,                           // BITSPIXEL
        14 => 1,                           // PLANES
        16 => 0xffff,                      // NUMBRUSHES
        18 => 0xffff,                      // NUMPENS
        22 => 0,                           // NUMFONTS
        24 => 8,                           // NUMCOLORS
        26 => 0,                           // PDEVICESIZE
        28 => 0x01ff,                      // CURVECAPS
        30 => 0x00fe,                      // LINECAPS
        32 => 0x00ff,                      // POLYGONALCAPS
        34 => 0x7807,                      // TEXTCAPS: OP_CHARACTER, CP_STROKE, CR_90, SA_*, UA_ABLE...
        36 => 1,                           // CLIPCAPS: CP_RECTANGLE
        38 => 0x0001 | 0x0008 | 0x0080 | 0x0800 | 0x2000, // RASTERCAPS: BITBLT, BITMAP64, DI_BITMAP, STRETCHBLT, STRETCHDIB
        40 | 42 => 300,                    // ASPECTX, ASPECTY
        44 => 424,                         // ASPECTXY
        88 | 90 => 300,                    // LOGPIXELSX, LOGPIXELSY
        104..=108 => 0,
        110 => w as u32,                   // PHYSICALWIDTH: the page is printable to its edges
        111 => h as u32,                   // PHYSICALHEIGHT
        112 | 113 => 0,                    // PHYSICALOFFSETX, PHYSICALOFFSETY
        114 | 115 => 0,                    // SCALINGFACTORX, SCALINGFACTORY
        _ => 0,
    })
}

/// WIN.INI's printer entries: [windows] device=, [devices] and
/// [PrinterPorts] (key None: the list of keys).
pub fn profile(app: &[u8], key: Option<&[u8]>) -> Option<Vec<u8>> {
    let app = app.to_ascii_lowercase();
    let list = || printers();
    let entry = |p: &Printer, ports: bool| {
        let mut s = if p.driver.is_empty() { b"PSCRIPT".to_vec() } else { p.driver.clone() };
        s.push(b',');
        s.extend_from_slice(&port_name(p));
        if ports {
            s.extend_from_slice(b",15,45");
        }
        s
    };
    match (&app[..], key.map(|k| k.to_ascii_lowercase())) {
        (b"windows", Some(k)) if k == b"device" => {
            let l = list();
            let p = l.iter().find(|p| p.default)?;
            let mut s = device_name(p);
            s.push(b',');
            s.extend_from_slice(&entry(p, false));
            Some(s)
        }
        (b"devices" | b"printerports", None) => {
            let mut s = Vec::new();
            for p in list() {
                s.extend_from_slice(&device_name(&p));
                s.push(0);
            }
            Some(s)
        }
        (b"devices" | b"printerports", Some(k)) => {
            let l = list();
            let p = l.iter().find(|p| device_name(p).eq_ignore_ascii_case(&k))?;
            Some(entry(p, app == b"printerports"))
        }
        _ => None,
    }
}

/// The paper sizes (DMPAPER_*) in rs2's PostScript driver's forms order,
/// with their size in tenths of a millimetre.
pub const PAPERS: [(&[u8], u16, (i32, i32)); 6] = [
    (b"Letter 8 1/2 x 11 in", 1, (2159, 2794)),
    (b"A4 210 x 297 mm", 9, (2100, 2970)),
    (b"Legal 8 1/2 x 14 in", 5, (2159, 3556)),
    (b"A3 297 x 420 mm", 8, (2970, 4200)),
    (b"A5 148 x 210 mm", 11, (1480, 2100)),
    (b"Executive 7 1/4 x 10 1/2 in", 7, (1841, 2667)),
];

/// A printer's orientation (1 portrait, 2 landscape) and paper (DMPAPER_*)
/// from its queue's job properties.
pub fn defaults(p: &Printer) -> (u16, u16) {
    let (form, landscape) = props(p);
    (if landscape { 2 } else { 1 }, PAPERS.get(form as usize).map_or(1, |x| x.1))
}

/// A DEVMODEA (156 bytes) or DEVMODEW (220) for a device: orientation,
/// paper and copies set (DM_ORIENTATION | DM_PAPERSIZE | DM_COPIES).
pub fn devmode(dev: &[u8], orient: u16, paper: u16, copies: u16, wide: bool) -> Vec<u8> {
    let (size, name_len) = if wide { (220u32, 64usize) } else { (156u32, 32usize) };
    let mut b = vec![0u8; size as usize];
    let n = dev.len().min(31);
    if wide {
        for (i, c) in crate::to_wide(&dev[..n]).iter().enumerate() {
            b[2 * i..2 * i + 2].copy_from_slice(&c.to_le_bytes());
        }
    } else {
        b[..n].copy_from_slice(&dev[..n]);
    }
    let f = &mut b[name_len - 32..];
    f[32..34].copy_from_slice(&0x0401u16.to_le_bytes());
    f[34..36].copy_from_slice(&0x0100u16.to_le_bytes());
    f[36..38].copy_from_slice(&(size as u16).to_le_bytes());
    f[40..44].copy_from_slice(&0x0000_0103u32.to_le_bytes());
    f[44..46].copy_from_slice(&orient.to_le_bytes());
    f[46..48].copy_from_slice(&paper.to_le_bytes());
    f[52..54].copy_from_slice(&100u16.to_le_bytes());
    f[54..56].copy_from_slice(&copies.max(1).to_le_bytes());
    f[58..60].copy_from_slice(&300u16.to_le_bytes());
    f[60..62].copy_from_slice(&2u16.to_le_bytes());
    b
}
