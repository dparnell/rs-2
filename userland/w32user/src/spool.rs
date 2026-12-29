//! WINSPOOL: the printers as a program finds them (EnumPrinters,
//! OpenPrinter, GetPrinter, GetDefaultPrinter, DocumentProperties,
//! DeviceCapabilities), over rs2's spooler queues as print.rs sees them:
//! a printer's name is its device name (the queue's description), its
//! port the queue ("QUEUE:"), its driver PSCRIPT. Drawing on a printer
//! is a printer DC's (print.rs); the raw-data calls (StartDocPrinter,
//! WritePrinter) and the rest are spool2.rs's.

use alloc::vec::Vec;

use crate::print::{self, Printer};

const PRINTER_ENUM_DEFAULT: u32 = 0x01;
const PRINTER_ATTRIBUTE_DEFAULT: u32 = 0x04;
const PRINTER_ATTRIBUTE_LOCAL: u32 = 0x40;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_INVALID_PRINTER_NAME: u32 = 1801;
const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_LEVEL: u32 = 124;
const ERROR_FILE_NOT_FOUND: u32 = 2;
/// OpenPrinter's handles: this plus the printer's index.
const HANDLE_BASE: u32 = 0x5350_0000;
const DRIVER: &[u8] = b"PSCRIPT";
pub const ENVIRONMENT: &[u8] = if crate::W == 8 { b"Windows x64" } else { b"Windows NT x86" };

fn wr32(p: usize, v: u32) {
    if p != 0 {
        unsafe { (p as *mut u32).write_unaligned(v) };
    }
}

fn arg(p: usize, wide: bool) -> Option<Vec<u8>> {
    if p == 0 {
        return None;
    }
    if wide { crate::wide_str(p) } else { crate::far_str(p).map(|s| s.to_vec()) }
}

/// A structure array with its strings after it, as Windows packs them:
/// each record's pointer fields point into the same buffer.
pub struct Packer {
    pub recs: Vec<Vec<u32>>,
    /// (record, field, bytes): what a pointer field points to.
    data: Vec<(usize, usize, Vec<u8>)>,
    wide: bool,
    /// The fields that are pointers (bit 0: the first), in every record:
    /// in Win64 they are 8 bytes, the others 4.
    ptrs: u32,
}

impl Packer {
    pub fn new(wide: bool, ptrs: u32) -> Self {
        Packer { recs: Vec::new(), data: Vec::new(), wide, ptrs }
    }

    fn is_ptr(&self, field: usize) -> bool {
        self.ptrs >> field & 1 != 0
    }

    /// Where the fields of a record of `n` are, and its size.
    fn layout(&self, n: usize) -> (Vec<usize>, usize) {
        let mut o = 0usize;
        let at = (0..n)
            .map(|i| {
                let size = if self.is_ptr(i) { crate::W } else { 4 };
                let at = o.next_multiple_of(size);
                o = at + size;
                at
            })
            .collect();
        (at, if self.ptrs != 0 { o.next_multiple_of(crate::W) } else { o })
    }

    pub fn string(&mut self, rec: usize, field: usize, s: &[u8]) {
        let b: Vec<u8> = if self.wide {
            let mut w: Vec<u8> = crate::to_wide(s).iter().flat_map(|c| c.to_le_bytes()).collect();
            w.extend_from_slice(&[0, 0]);
            w
        } else {
            let mut v = s.to_vec();
            v.push(0);
            v
        };
        self.data.push((rec, field, b));
    }

    pub fn bytes(&mut self, rec: usize, field: usize, b: Vec<u8>) {
        self.data.push((rec, field, b));
    }

    fn size(&self) -> usize {
        let head: usize = self.recs.iter().map(|r| self.layout(r.len()).1).sum();
        head + self.data.iter().map(|d| d.2.len().next_multiple_of(crate::W)).sum::<usize>()
    }

    /// Write into `buf` (which has room for `size()`).
    fn write(&self, buf: usize) {
        let mut offs = Vec::new();
        let mut o = 0usize;
        for r in &self.recs {
            offs.push(o);
            o += self.layout(r.len()).1;
        }
        let mut recs = self.recs.clone();
        for (rec, field, b) in &self.data {
            recs[*rec][*field] = (buf + o as usize) as u32;
            unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), (buf as usize + o) as *mut u8, b.len()) };
            o += b.len().next_multiple_of(crate::W);
        }
        for (r, off) in recs.iter().zip(offs) {
            for (i, (v, at)) in r.iter().zip(self.layout(r.len()).0).enumerate() {
                if self.is_ptr(i) { crate::wrw(buf, off + at, *v as usize) } else { wr32(buf + off + at, *v) }
            }
        }
    }
}

/// The pointers of a PRINTER_INFO_`level`.
fn printer_ptrs(level: u32) -> u32 {
    match level {
        1 => 0xe,
        2 => 0x1fff,
        _ => 3,
    }
}

fn attributes(p: &Printer) -> u32 {
    PRINTER_ATTRIBUTE_LOCAL | if p.default { PRINTER_ATTRIBUTE_DEFAULT } else { 0 }
}

/// Add printer `p` as a PRINTER_INFO_`level`; false for a level not known.
fn add(pk: &mut Packer, level: u32, p: &Printer) -> bool {
    let name = print::device_name(p);
    let port = print::port_name(p);
    let r = pk.recs.len();
    match level {
        // Flags, pDescription, pName, pComment
        1 => {
            pk.recs.push(alloc::vec![0x0080_0000, 0, 0, 0]); // PRINTER_ENUM_ICON8
            let mut d = name.clone();
            d.push(b',');
            d.extend_from_slice(DRIVER);
            d.push(b',');
            pk.string(r, 1, &d);
            pk.string(r, 2, &name);
            pk.string(r, 3, &p.queue);
        }
        2 => {
            let mut rec = alloc::vec![0u32; 21];
            rec[13] = attributes(p);
            rec[14] = 1;
            pk.recs.push(rec);
            pk.string(r, 1, &name);
            pk.string(r, 3, &port);
            pk.string(r, 4, DRIVER);
            pk.string(r, 5, &p.desc);
            let (o, pa) = print::defaults(p);
            let dm = print::devmode(&name, o, pa, 1, pk.wide);
            pk.bytes(r, 7, dm);
            pk.string(r, 9, b"PMPRINT");
            pk.string(r, 10, b"RAW");
        }
        // pPrinterName, pServerName, Attributes
        4 => {
            pk.recs.push(alloc::vec![0, 0, attributes(p)]);
            pk.string(r, 0, &name);
        }
        // pPrinterName, pPortName, Attributes, timeouts
        5 => {
            pk.recs.push(alloc::vec![0, 0, attributes(p), 15000, 45000]);
            pk.string(r, 0, &name);
            pk.string(r, 1, &port);
        }
        _ => return false,
    }
    true
}

/// Hand a packed result to the caller: TRUE, or FALSE with
/// ERROR_INSUFFICIENT_BUFFER and the size needed.
fn deliver(pk: &Packer, buf: usize, cb: u32, needed: usize) -> i32 {
    let n = pk.size() as u32;
    wr32(needed, n);
    if n > cb || buf == 0 && n > 0 {
        return crate::fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    if n > 0 {
        pk.write(buf);
    }
    1
}

pub fn enum_printers(flags: u32, level: u32, buf: usize, cb: u32, needed: usize, returned: usize, wide: bool) -> i32 {
    wr32(returned, 0);
    let list = print::printers();
    let mut pk = Packer::new(wide, printer_ptrs(level));
    for p in list.iter().filter(|p| flags & PRINTER_ENUM_DEFAULT == 0 || p.default) {
        if !add(&mut pk, level, p) {
            return crate::fail(ERROR_INVALID_LEVEL, 0);
        }
    }
    let r = deliver(&pk, buf, cb, needed);
    if r != 0 {
        wr32(returned, pk.recs.len() as u32);
    }
    r
}

fn by_name(name: &[u8]) -> Option<usize> {
    let list = print::printers();
    print::find(&list, name, b"")
}

/// deliver as a bool (spool2.rs).
pub fn deliver_pub(pk: &Packer, buf: usize, cb: u32, needed: usize) -> bool {
    deliver(pk, buf, cb, needed) != 0
}

/// The printer an OpenPrinter handle is.
pub fn printer_of(h: u32) -> Option<Printer> {
    by_handle(h)
}

/// The OpenPrinter handle of printer `i`.
pub fn handle_of(i: usize) -> u32 {
    HANDLE_BASE + i as u32
}

fn by_handle(h: u32) -> Option<Printer> {
    let i = h.checked_sub(HANDLE_BASE)? as usize;
    print::printers().into_iter().nth(i)
}

pub fn open_printer(name: usize, out: usize, wide: bool) -> i32 {
    if out == 0 {
        return crate::fail(87, 0);
    }
    crate::wrw(out, 0, 0);
    let Some(n) = arg(name, wide) else { return crate::fail(ERROR_INVALID_PRINTER_NAME, 0) };
    match by_name(&n) {
        Some(i) => {
            crate::wrw(out, 0, crate::handle(HANDLE_BASE + i as u32));
            1
        }
        None => crate::fail(ERROR_INVALID_PRINTER_NAME, 0),
    }
}

pub fn close_printer(h: u32) -> i32 {
    if h >= HANDLE_BASE && h < HANDLE_BASE + 0x1000 { 1 } else { crate::fail(ERROR_INVALID_HANDLE, 0) }
}

pub fn get_printer(h: u32, level: u32, buf: usize, cb: u32, needed: usize, wide: bool) -> i32 {
    let Some(p) = by_handle(h) else { return crate::fail(ERROR_INVALID_HANDLE, 0) };
    let mut pk = Packer::new(wide, printer_ptrs(level));
    if !add(&mut pk, level, &p) {
        return crate::fail(ERROR_INVALID_LEVEL, 0);
    }
    deliver(&pk, buf, cb, needed)
}

/// GetPrinterDriver: a DRIVER_INFO_`level` (1 to 6) describing rs2's one
/// driver, the PostScript one, as Windows NT's PSCRIPT5 would be.
pub fn get_printer_driver(h: u32, level: u32, buf: usize, cb: u32, needed: usize, wide: bool) -> i32 {
    if by_handle(h).is_none() {
        return crate::fail(ERROR_INVALID_HANDLE, 0);
    }
    const DIR: &[u8] = if crate::W == 8 { b"C:\\WINDOWS\\SYSTEM32\\SPOOL\\DRIVERS\\X64\\3\\" } else { b"C:\\WINDOWS\\SYSTEM32\\SPOOL\\DRIVERS\\W32X86\\3\\" };
    // DRIVER_INFO_6: dwlDriverVersion, on 8 bytes after 13 fields.
    const V6: usize = crate::at(14, 13);
    let path = |f: &[u8]| {
        let mut v = DIR.to_vec();
        v.extend_from_slice(f);
        v
    };
    let ptrs = match level {
        1 => 1,
        2 | 5 => 0x3e,
        3 => 0x3fe,
        4 => 0x7fe,
        _ => 0x7fe | 0xf << (V6 + 2),
    };
    let mut pk = Packer::new(wide, ptrs);
    // Fields: cVersion, pName, pEnvironment, pDriverPath, pDataFile,
    // pConfigFile, then (3+) pHelpFile, pDependentFiles, pMonitorName,
    // pDefaultDataType, then (4+) pszzPreviousNames, then (6) the date,
    // version and manufacturer fields.
    let fields = match level {
        1 => 1,
        2 => 6,
        3 => 10,
        4 => 11,
        5 => 9,
        6 => V6 + 6,
        _ => return crate::fail(ERROR_INVALID_LEVEL, 0),
    };
    if level == 1 {
        pk.recs.push(alloc::vec![0]);
        pk.string(0, 0, DRIVER);
        return deliver(&pk, buf, cb, needed);
    }
    let mut rec = alloc::vec![0u32; fields];
    rec[0] = 3;
    pk.recs.push(rec);
    pk.string(0, 1, DRIVER);
    pk.string(0, 2, ENVIRONMENT);
    pk.string(0, 3, &path(b"PSCRIPT5.DLL"));
    pk.string(0, 4, &path(b"PSCRIPT.PPD"));
    pk.string(0, 5, &path(b"PS5UI.DLL"));
    if level == 5 {
        // DRIVER_INFO_5: dwDriverAttributes, dwConfigVersion, dwDriverVersion.
        return deliver(&pk, buf, cb, needed);
    }
    if level >= 3 {
        pk.string(0, 6, &path(b"PSCRIPT.HLP"));
        // pDependentFiles: a list ending with an empty string.
        let dep = path(b"PSCRIPT.NTF");
        if wide {
            let mut w: Vec<u8> = crate::to_wide(&dep).iter().flat_map(|c| c.to_le_bytes()).collect();
            w.extend_from_slice(&[0, 0, 0, 0]);
            pk.bytes(0, 7, w);
        } else {
            let mut v = dep;
            v.extend_from_slice(&[0, 0]);
            pk.bytes(0, 7, v);
        }
        pk.string(0, 9, b"RAW");
    }
    if level == 6 {
        pk.string(0, V6 + 2, b"rs2");
        pk.string(0, V6 + 5, b"rs2");
    }
    deliver(&pk, buf, cb, needed)
}

pub fn get_default_printer(buf: usize, size: usize, wide: bool) -> i32 {
    let list = print::printers();
    let Some(p) = list.iter().find(|p| p.default) else { return crate::fail(ERROR_FILE_NOT_FOUND, 0) };
    let name = print::device_name(p);
    let have = if size == 0 { 0 } else { unsafe { (size as *const u32).read_unaligned() } };
    let need = name.len() as u32 + 1;
    wr32(size, need);
    if buf == 0 || have < need {
        return crate::fail(ERROR_INSUFFICIENT_BUFFER, 0);
    }
    if wide {
        let w = crate::to_wide(&name);
        for (i, c) in w.iter().chain(core::iter::once(&0)).enumerate() {
            unsafe { ((buf as *mut u16).add(i)).write_unaligned(*c) };
        }
    } else {
        unsafe {
            core::ptr::copy_nonoverlapping(name.as_ptr(), buf as *mut u8, name.len());
            *((buf as usize + name.len()) as *mut u8) = 0;
        }
    }
    1
}

const DM_OUT_BUFFER: u32 = 2;
const DM_IN_PROMPT: u32 = 4;
const DM_IN_BUFFER: u32 = 8;

/// DocumentProperties: with no mode, the size of the printer's DEVMODE;
/// DM_OUT_BUFFER fills `out` with its defaults, DM_IN_BUFFER's changes
/// (orientation, paper, copies) applied, DM_IN_PROMPT asking first with
/// the driver's job properties dialog. IDOK (1), IDCANCEL (2) or -1.
pub fn document_properties(h: u32, dev: usize, out: usize, inp: usize, mode: u32, wide: bool) -> i32 {
    let p = match by_handle(h) {
        Some(p) => p,
        None => match arg(dev, wide).and_then(|n| by_name(&n)) {
            Some(i) => print::printers().swap_remove(i),
            None => return -1,
        },
    };
    let size = if wide { 220 } else { 156 };
    if mode == 0 {
        return size;
    }
    let (mut o, mut pa) = print::defaults(&p);
    let mut copies = 1u16;
    if mode & DM_IN_BUFFER != 0 && inp != 0 {
        let base = inp as usize + if wide { 64 } else { 32 };
        let rd16 = |off: usize| unsafe { ((base + off) as *const u16).read_unaligned() };
        let fields = unsafe { ((base + 8) as *const u32).read_unaligned() };
        if fields & 0x1 != 0 {
            o = rd16(12);
        }
        if fields & 0x2 != 0 {
            pa = rd16(14);
        }
        if fields & 0x100 != 0 {
            copies = rd16(22).max(1);
        }
    }
    if mode & DM_IN_PROMPT != 0 {
        match print::job_properties(&p, o, pa) {
            Some((no, np)) => (o, pa) = (no, np),
            None => return 2,
        }
    }
    if mode & DM_OUT_BUFFER != 0 && out != 0 {
        let b = print::devmode(&print::device_name(&p), o, pa, copies, wide);
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), out as *mut u8, b.len()) };
    }
    1
}

/// DeviceCapabilities: what rs2's PostScript driver can do (its forms,
/// one paper bin, 300 dpi, portrait and landscape, colour).
pub fn device_capabilities(dev: usize, cap: u16, out: usize, wide: bool) -> i32 {
    if arg(dev, wide).and_then(|n| by_name(&n)).is_none() {
        return -1;
    }
    let n = print::PAPERS.len();
    let put16 = |i: usize, v: u16| unsafe { ((out as *mut u16).add(i)).write_unaligned(v) };
    let put32 = |i: usize, v: i32| unsafe { ((out as *mut i32).add(i)).write_unaligned(v) };
    // A name in a field of `chars` characters.
    let put_name = |i: usize, chars: usize, s: &[u8]| {
        let s = &s[..s.len().min(chars - 1)];
        if wide {
            let w = crate::to_wide(s);
            for k in 0..chars {
                put16(i * chars + k, *w.get(k).unwrap_or(&0));
            }
        } else {
            for k in 0..chars {
                unsafe { *((out as usize + i * chars + k) as *mut u8) = *s.get(k).unwrap_or(&0) };
            }
        }
    };
    match cap {
        // DC_FIELDS
        1 => 0x103,
        // DC_PAPERS
        2 => {
            if out != 0 {
                for (i, p) in print::PAPERS.iter().enumerate() {
                    put16(i, p.1);
                }
            }
            n as i32
        }
        // DC_PAPERSIZE (tenths of a millimetre)
        3 => {
            if out != 0 {
                for (i, p) in print::PAPERS.iter().enumerate() {
                    put32(2 * i, p.2.0);
                    put32(2 * i + 1, p.2.1);
                }
            }
            n as i32
        }
        // DC_MINEXTENT, DC_MAXEXTENT: a POINT as the return value.
        4 => (1000 << 16) | 1000,
        5 => (4200 << 16) | 2970,
        // DC_BINS: DMBIN_AUTO
        6 => {
            if out != 0 {
                put16(0, 7);
            }
            1
        }
        // DC_DUPLEX
        7 => 0,
        // DC_SIZE, DC_EXTRA, DC_VERSION, DC_DRIVER
        8 => if wide { 220 } else { 156 },
        9 => 0,
        10 => 0x0401,
        11 => 0x0100,
        // DC_BINNAMES (24 characters each)
        12 => {
            if out != 0 {
                put_name(0, 24, b"Automatically Select");
            }
            1
        }
        // DC_ENUMRESOLUTIONS
        13 => {
            if out != 0 {
                put32(0, 300);
                put32(1, 300);
            }
            1
        }
        // DC_PAPERNAMES (64 characters each)
        16 => {
            if out != 0 {
                for (i, p) in print::PAPERS.iter().enumerate() {
                    put_name(i, 64, p.0);
                }
            }
            n as i32
        }
        // DC_ORIENTATION, DC_COPIES, DC_COLORDEVICE
        17 => 90,
        18 => 999,
        32 => 1,
        _ => -1,
    }
}
