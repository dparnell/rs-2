//! Help libraries and books: files found along HELP (help libraries) or
//! BOOKSHELF (books), read whole and kept parsed. A Windows help file
//! (WinHelp's `.HLP`) stays open instead and is converted a topic at a
//! time (`crates/winhlp`): the library's document is its outline (every
//! panel's heading and index entries, no text), and a panel's text is
//! compiled into a document of its own when it is shown
//! ([`Library::panel`]); its lookups (context strings, map numbers,
//! keywords) stay with it for WINHELP.EXE's commands.

use crate::pm::*;
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::mem::ManuallyDrop;
use os2::dos::*;

/// An IPF document and the bytes it reads.
pub struct OwnedDoc {
    doc: ManuallyDrop<ipf::Doc<'static>>,
    data: *mut [u8],
}

impl OwnedDoc {
    fn parse(data: Vec<u8>) -> Result<OwnedDoc, ipf::Error> {
        let data: &'static mut [u8] = Box::leak(data.into_boxed_slice());
        let raw = data as *mut [u8];
        match ipf::Doc::parse(data) {
            Ok(doc) => Ok(OwnedDoc { doc: ManuallyDrop::new(doc), data: raw }),
            Err(e) => {
                unsafe { drop(Box::from_raw(raw)) };
                Err(e)
            }
        }
    }
}

impl Drop for OwnedDoc {
    fn drop(&mut self) {
        unsafe {
            ManuallyDrop::drop(&mut self.doc);
            drop(Box::from_raw(self.data));
        }
    }
}

/// A help file open to be read as needed.
struct HelpFile {
    hf: u32,
    size: usize,
}

impl winhlp::ReadAt for HelpFile {
    fn size(&self) -> usize {
        self.size
    }
    fn read_at(&self, off: usize, buf: &mut [u8]) -> bool {
        let mut got = 0u32;
        unsafe { DosSetFilePtr(self.hf, off as i32, 0, &mut got) == 0 && got as usize == off && DosRead(self.hf, buf.as_mut_ptr(), buf.len() as u32, &mut got) == 0 && got as usize == buf.len() }
    }
}

impl Drop for HelpFile {
    fn drop(&mut self) {
        unsafe { DosClose(self.hf) };
    }
}

/// Topics' documents kept (the panels shown last; a window showing one
/// holds it too).
const KEPT_TOPICS: usize = 8;

/// What converts a help file's topics: WinHelp's or HTML Help's.
enum Topics {
    Win(winhlp::Lazy<'static>),
    Chm(chm::Lazy<'static>),
}

impl Topics {
    fn topic(&self, res: u16) -> Option<Vec<u8>> {
        match self {
            Topics::Win(l) => l.topic(res).ok(),
            Topics::Chm(l) => l.topic(res).ok(),
        }
    }
}

/// A Windows help file (WinHelp's or HTML Help's) converted a topic at
/// a time.
struct Lazy {
    /// Reads `file` (which is freed after it).
    lazy: ManuallyDrop<Topics>,
    file: *mut HelpFile,
    /// Panels converted lately: res and document.
    kept: RefCell<Vec<(u16, Rc<OwnedDoc>)>>,
}

impl Drop for Lazy {
    fn drop(&mut self) {
        unsafe {
            ManuallyDrop::drop(&mut self.lazy);
            drop(Box::from_raw(self.file));
        }
    }
}

/// The document with a panel's text and the panel's TOC number in it
/// (for a Windows help file, a document of its own, kept while this is).
#[derive(Clone)]
pub struct PanelDoc {
    doc: *const ipf::Doc<'static>,
    pub toc: u16,
    _keep: Option<Rc<OwnedDoc>>,
}

impl PanelDoc {
    pub fn doc(&self) -> &ipf::Doc<'static> {
        unsafe { &*self.doc }
    }

    /// Whether this is in the same document as `o`.
    pub fn same_doc(&self, o: &PanelDoc) -> bool {
        core::ptr::eq(self.doc, o.doc)
    }
}

/// An open IPF file.
pub struct Library {
    doc: OwnedDoc,
    /// The file found.
    pub path: Vec<u8>,
    /// First TOC index of this file in the instance's numbering.
    pub base: u32,
    /// Opened for a search of the library list (Libraries), not one of
    /// the instance's own.
    pub extra: bool,
    /// A Windows help file's lookups (its outline is `doc`).
    pub winhelp: Option<Box<winhlp::Converted>>,
    /// An HTML Help file's topic paths (lower case, from its root) and
    /// their panels.
    pub chm_paths: Option<Vec<(alloc::string::String, u16)>>,
    lazy: Option<Lazy>,
}

impl Library {
    pub fn doc(&self) -> &ipf::Doc<'static> {
        &self.doc.doc
    }

    /// The document with panel `toc`'s text (a Windows help file's
    /// topic is converted now, unless it was lately).
    pub fn panel(&self, toc: u16) -> Option<PanelDoc> {
        let Some(l) = &self.lazy else {
            self.doc().toc(toc).ok()?;
            return Some(PanelDoc { doc: &*self.doc.doc, toc, _keep: None });
        };
        let res = self.doc().res_of_panel(toc)?;
        let mut kept = l.kept.borrow_mut();
        let d = match kept.iter().position(|k| k.0 == res) {
            Some(i) => {
                let k = kept.remove(i);
                let d = k.1.clone();
                kept.push(k);
                d
            }
            None => {
                let d = Rc::new(OwnedDoc::parse(l.lazy.topic(res)?).ok()?);
                if kept.len() >= KEPT_TOPICS {
                    kept.remove(0);
                }
                kept.push((res, d.clone()));
                d
            }
        };
        let toc = d.doc.panel_by_res(res)?;
        Some(PanelDoc { doc: &*d.doc, toc, _keep: Some(d) })
    }
}

const SEARCH_CUR_DIRECTORY: u32 = 1;
const SEARCH_ENVIRONMENT: u32 = 2;
const SEARCH_IGNORENETERRS: u32 = 4;

fn open_file(path: &[u8]) -> Option<HelpFile> {
    let p = z(path);
    let (mut hf, mut action) = (0u32, 0u32);
    // OPEN_ACTION_OPEN_IF_EXISTS, read-only, deny write.
    if unsafe { DosOpen(p.as_ptr(), &mut hf, &mut action, 0, 0, 0x0001, 0x0020, core::ptr::null_mut()) } != 0 {
        return None;
    }
    let mut size = 0u32;
    unsafe { DosSetFilePtr(hf, 0, 2, &mut size) };
    Some(HelpFile { hf, size: size as usize })
}

fn read_file(f: &HelpFile) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; f.size];
    winhlp::ReadAt::read_at(f, 0, &mut buf).then_some(buf)
}

fn has_ext(name: &[u8]) -> bool {
    let base = name.rsplit(|&c| c == b'\\' || c == b'/' || c == b':').next().unwrap_or(name);
    base.contains(&b'.')
}

/// Where file `name` is: as given if it has a path, else in the current
/// directory or along the environment variables `vars`.
fn find(name: &[u8], vars: &[&[u8]]) -> Option<Vec<u8>> {
    let mut buf = [0u8; 260];
    let n = z(name);
    if name.iter().any(|&c| c == b'\\' || c == b':' || c == b'/') {
        return open_file(name).map(|_| name.to_vec());
    }
    if unsafe { DosSearchPath(SEARCH_CUR_DIRECTORY, b"\0".as_ptr(), n.as_ptr(), buf.as_mut_ptr(), 260) } == 0 {
        return Some(unsafe { cstr(buf.as_ptr()) }.to_vec());
    }
    for v in vars {
        let var = z(v);
        if unsafe { DosSearchPath(SEARCH_ENVIRONMENT | SEARCH_IGNORENETERRS, var.as_ptr(), n.as_ptr(), buf.as_mut_ptr(), 260) } == 0 {
            return Some(unsafe { cstr(buf.as_ptr()) }.to_vec());
        }
    }
    None
}

/// Open help library or book `name` (with no extension: `.HLP`, or for
/// books `.INF`).
pub fn open(name: &[u8], book: bool) -> Result<Library, u32> {
    let mut tries: Vec<Vec<u8>> = Vec::new();
    if has_ext(name) {
        tries.push(name.to_vec());
    } else {
        let exts: &[&[u8]] = if book { &[b".INF", b".HLP"] } else { &[b".HLP", b".INF"] };
        for e in exts {
            let mut n = name.to_vec();
            n.extend_from_slice(e);
            tries.push(n);
        }
    }
    let vars: &[&[u8]] = if book { &[b"BOOKSHELF", b"HELP"] } else { &[b"HELP", b"BOOKSHELF"] };
    for t in &tries {
        let Some(path) = find(t, vars) else { continue };
        let Some(f) = open_file(&path) else { return Err(crate::HMERR_READ_LIB_FILE) };
        let mut magic = [0u8; 4];
        if winhlp::ReadAt::read_at(&f, 0, &mut magic) && winhlp::is_winhelp(&magic) {
            let base = path.rsplit(|&c| c == b'\\' || c == b'/' || c == b':').next().unwrap_or(&path);
            let opts = winhlp::Options { name: Some(base), ..Default::default() };
            let file = Box::into_raw(Box::new(f));
            let file_ref: &'static HelpFile = unsafe { &*file };
            let (mut c, lazy) = match winhlp::open(winhlp::Src::File(file_ref), &opts) {
                Ok(r) => r,
                Err(_) => {
                    unsafe { drop(Box::from_raw(file)) };
                    return Err(crate::HMERR_LOAD_DLL_BAD_FORMAT);
                }
            };
            let lazy = Lazy { lazy: ManuallyDrop::new(Topics::Win(lazy)), file, kept: RefCell::new(Vec::new()) };
            let Ok(doc) = OwnedDoc::parse(core::mem::take(&mut c.ipf)) else { return Err(crate::HMERR_LOAD_DLL_BAD_FORMAT) };
            return Ok(Library { doc, path, base: 0, extra: false, winhelp: Some(Box::new(c)), chm_paths: None, lazy: Some(lazy) });
        }
        if winhlp::ReadAt::read_at(&f, 0, &mut magic) && chm::is_chm(&magic) {
            // An HTML Help file (HtmlHelp's, through WINHELP.EXE).
            let file = Box::into_raw(Box::new(f));
            let file_ref: &'static HelpFile = unsafe { &*file };
            let (o, lazy) = match chm::open(winhlp::Src::File(file_ref)) {
                Ok(r) => r,
                Err(e) => {
                    crate::trace(format_args!("HELPMGR {}: {e:?}", alloc::string::String::from_utf8_lossy(&path)));
                    unsafe { drop(Box::from_raw(file)) };
                    return Err(crate::HMERR_LOAD_DLL_BAD_FORMAT);
                }
            };
            let mut c = o.help;
            let lazy = Lazy { lazy: ManuallyDrop::new(Topics::Chm(lazy)), file, kept: RefCell::new(Vec::new()) };
            let Ok(doc) = OwnedDoc::parse(core::mem::take(&mut c.ipf)) else { return Err(crate::HMERR_LOAD_DLL_BAD_FORMAT) };
            return Ok(Library { doc, path, base: 0, extra: false, winhelp: Some(Box::new(c)), chm_paths: Some(o.paths), lazy: Some(lazy) });
        }
        let Some(data) = read_file(&f) else { return Err(crate::HMERR_READ_LIB_FILE) };
        drop(f);
        match OwnedDoc::parse(data) {
            Ok(doc) if book || doc.doc.is_help() || doc.doc.header.kind == ipf::KIND_BOOK => {
                return Ok(Library { doc, path, base: 0, extra: false, winhelp: None, chm_paths: None, lazy: None });
            }
            _ => return Err(crate::HMERR_LOAD_DLL_BAD_FORMAT),
        }
    }
    Err(crate::HMERR_OPEN_LIB_FILE)
}

/// The files of a library name list ("A.HLP B.HLP", "A+B"); a name in
/// double quotes may have spaces (WinHelp's and HtmlHelp's files, as
/// "D:\Program Files\...").
pub fn names(list: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut cur = Vec::new();
    let mut quoted = false;
    for &c in list {
        match c {
            b'"' => quoted = !quoted,
            b' ' | b'+' | b',' if !quoted => {
                if !cur.is_empty() {
                    out.push(core::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}
