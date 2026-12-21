//! What the page asks of the program (WebRS2's `q` lines, embed.rs):
//! `res:` resources from its modules, its scripts' dialogs (through the
//! site's IDocHostShowUI, as Internet Explorer's are) and `window.external`
//! (IDocHostUIHandler::GetExternal's object).

use alloc::string::String;
use alloc::vec::Vec;

use crate::browser::Browser;
use crate::com::*;
use crate::log;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetModuleHandleW"]
    fn GetModuleHandleW(name: *const u16) -> u32;
    #[link_name = "W32KERN.LoadLibraryExW"]
    fn LoadLibraryExW(name: *const u16, file: u32, flags: u32) -> u32;
    #[link_name = "W32KERN.FindResourceW"]
    fn FindResourceW(m: u32, name: usize, ty: usize) -> u32;
    #[link_name = "W32KERN.LoadResource"]
    fn LoadResource(m: u32, r: u32) -> u32;
    #[link_name = "W32KERN.LockResource"]
    fn LockResource(h: u32) -> *const u8;
    #[link_name = "W32KERN.SizeofResource"]
    fn SizeofResource(m: u32, r: u32) -> u32;
    #[link_name = "W32USER.MessageBoxW"]
    fn MessageBoxW(h: u32, text: *const u16, caption: *const u16, ty: u32) -> i32;
    #[link_name = "W32USER.GetAncestor"]
    fn GetAncestor(h: u32, how: u32) -> u32;
    #[link_name = "W32USER.DialogBoxIndirectParamW"]
    fn DialogBoxIndirectParamW(inst: u32, t: *const u8, owner: u32, proc_: u32, param: u32) -> i32;
    #[link_name = "W32USER.EndDialog"]
    fn EndDialog(h: u32, r: i32) -> i32;
    #[link_name = "W32USER.SetDlgItemTextW"]
    fn SetDlgItemTextW(h: u32, id: i32, s: *const u16) -> i32;
    #[link_name = "W32USER.GetDlgItemTextW"]
    fn GetDlgItemTextW(h: u32, id: i32, s: *mut u16, n: i32) -> u32;
    #[link_name = "W32USER.SetWindowLongW"]
    fn SetWindowLongW(h: u32, i: i32, v: u32) -> u32;
    #[link_name = "W32USER.GetWindowLongW"]
    fn GetWindowLongW(h: u32, i: i32) -> u32;
    #[link_name = "W32USER.SendDlgItemMessageW"]
    fn SendDlgItemMessageW(h: u32, id: i32, m: u32, w: u32, l: u32) -> u32;
}

const IID_IDOCHOSTUIHANDLER: Guid = guid(0xBD3F_23C0, 0xD43E, 0x11CF, [0x89, 0x3B, 0x00, 0xAA, 0x00, 0xBD, 0xCE, 0x1A]);
const IID_IDOCHOSTSHOWUI: Guid = guid(0xC4D2_44B0, 0xD43E, 0x11CF, [0x89, 0x3B, 0x00, 0xAA, 0x00, 0xBD, 0xCE, 0x1A]);
const IID_NULL: Guid = [0; 16];

fn ok(v: &[&str]) -> Vec<String> {
    let mut a = alloc::vec![String::from("ok")];
    a.extend(v.iter().map(|s| String::from(*s)));
    a
}

fn err(m: &str) -> Vec<String> {
    alloc::vec![String::from("err"), String::from(m)]
}

/// The answer to a question: `ok ...` or `err MESSAGE`.
pub fn answer(b: &Browser, q: &[String]) -> Vec<String> {
    let arg = |i: usize| q.get(i).map_or("", |s| s.as_str());
    match arg(0) {
        "get" => match resource(arg(1)) {
            Some((ty, data)) => ok(&[ty, &base64(&data)]),
            None => err("no such resource"),
        },
        "alert" => {
            message(b, arg(1), 0x30);
            ok(&[])
        }
        "confirm" => ok(&[if message(b, arg(1), 0x21) == 1 { "b1" } else { "b0" }]),
        "prompt" => match prompt(b, arg(1), arg(2)) {
            Some(s) => ok(&[&alloc::format!("s{s}")]),
            None => ok(&["n"]),
        },
        "ext" => match external(b, arg(1), arg(2), &q[3.min(q.len())..]) {
            Ok(v) => ok(&[&v]),
            Err(e) => err(&e),
        },
        _ => err("unknown question"),
    }
}

// ---- res: ----

fn hex(c: u8) -> Option<u8> {
    (c as char).to_digit(16).map(|d| d as u8)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut o = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                o.push(h << 4 | l);
                i += 3;
                continue;
            }
        }
        o.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&o).into_owned()
}

/// A resource's name or type as FindResource takes it: `#12` or `12` is a
/// number, anything else a name (the Wide keeps it alive).
fn res_id(s: &str, keep: &mut Vec<Wide>) -> usize {
    let n = s.strip_prefix('#').unwrap_or(s);
    if let Ok(v) = n.parse::<u16>() {
        return v as usize;
    }
    keep.push(wz(&w(s)));
    keep.last().unwrap().as_ptr() as usize
}

/// `res://MODULE/[TYPE/]NAME`: the resource and its content type. TYPE is
/// RT_HTML (23) when not given.
fn resource(url: &str) -> Option<(&'static str, Vec<u8>)> {
    let rest = url.strip_prefix("res://").or_else(|| url.strip_prefix("res:"))?;
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let (module, path) = rest.split_once('/')?;
    let module = percent_decode(module);
    let path = percent_decode(path);
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let (ty, name) = match parts.as_slice() {
        [n] => ("23", *n),
        [t, n] => (*t, *n),
        _ => return None,
    };
    let m16 = wz(&w(&module));
    let m = unsafe {
        match GetModuleHandleW(m16.as_ptr()) {
            0 => LoadLibraryExW(m16.as_ptr(), 0, 2),
            h => h,
        }
    };
    if m == 0 {
        log!("res: no module {module}");
        return None;
    }
    let mut keep = Vec::new();
    let tid = res_id(ty, &mut keep);
    let nid = res_id(name, &mut keep);
    let r = unsafe { FindResourceW(m, nid, tid) };
    if r == 0 {
        log!("res: no {ty}/{name} in {module}");
        return None;
    }
    let data = unsafe {
        let p = LockResource(LoadResource(m, r));
        let n = SizeofResource(m, r) as usize;
        if p.is_null() {
            return None;
        }
        core::slice::from_raw_parts(p, n).to_vec()
    };
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e).to_ascii_lowercase();
    let ctype = match ext.as_str() {
        "htm" | "html" | "hta" => "text/html",
        "css" => "text/css",
        "js" => "application/javascript",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "bmp" => "image/bmp",
        "txt" => "text/plain",
        _ if ty == "23" || ty == "#23" => "text/html",
        _ => "application/octet-stream",
    };
    Some((ctype, data))
}

pub fn base64(d: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(d.len().div_ceil(3) * 4);
    for c in d.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                o.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                o.push('=');
            }
        }
    }
    o
}

// ---- Dialogs ----

/// The top-level window the page is in (dialogs' owner).
fn owner(b: &Browser) -> u32 {
    let h = b.st().view.hwnd;
    if h == 0 {
        return 0;
    }
    match unsafe { GetAncestor(h, 2) } {
        0 => h,
        r => r,
    }
}

/// alert() and confirm(): the site's IDocHostShowUI::ShowMessage first,
/// else a message box as Internet Explorer 5's. The button pressed.
fn message(b: &Browser, text: &str, ty: u32) -> i32 {
    let t = wz(&w(text));
    let caption = wz(&w("Microsoft Internet Explorer"));
    let hwnd = owner(b);
    if let Some(ui) = b.st().site.as_ref().and_then(|s| query(s.get(), &IID_IDOCHOSTSHOWUI)) {
        let mut result: i32 = 0;
        // ShowMessage(hwnd, text, caption, type, helpfile, helpcontext, result)
        let r = call(ui.get(), 3, &[hwnd, t.as_ptr() as u32, caption.as_ptr() as u32, ty, 0, 0, &mut result as *mut i32 as u32]);
        if r == S_OK {
            return result;
        }
    }
    unsafe { MessageBoxW(hwnd, t.as_ptr(), caption.as_ptr(), ty) }
}

struct Prompt {
    text: Wide,
    value: Wide,
}

const ID_TEXT: i32 = 100;
const ID_EDIT: i32 = 101;

/// prompt(): Internet Explorer's "Explorer User Prompt" dialog. None for
/// Cancel.
fn prompt(b: &Browser, text: &str, default: &str) -> Option<String> {
    let mut p = Prompt { text: wz(&w(text)), value: wz(&w(default)) };
    let t = template();
    let r = unsafe { DialogBoxIndirectParamW(crate::HMOD.load(core::sync::atomic::Ordering::Relaxed), t.as_ptr() as *const u8, owner(b), __w32t_Rs2IePromptProc as *const () as usize as u32, &mut p as *mut Prompt as u32) };
    (r == 1).then(|| show(&p.value))
}

unsafe extern "C" {
    fn __w32t_Rs2IePromptProc();
}

/// The prompt dialog's procedure.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2IePromptProc(h: u32, m: u32, wp: u32, lp: u32) -> u32 {
    const WM_INITDIALOG: u32 = 0x110;
    const WM_COMMAND: u32 = 0x111;
    const EM_SETSEL: u32 = 0xB1;
    match m {
        WM_INITDIALOG => unsafe {
            SetWindowLongW(h, 8, lp); // DWLP_USER
            let p = &*(lp as *const Prompt);
            SetDlgItemTextW(h, ID_TEXT, p.text.as_ptr());
            SetDlgItemTextW(h, ID_EDIT, p.value.as_ptr());
            SendDlgItemMessageW(h, ID_EDIT, EM_SETSEL, 0, u32::MAX);
            1
        },
        WM_COMMAND => {
            let id = (wp & 0xFFFF) as i32;
            if id == 1 {
                let p = unsafe { &mut *(GetWindowLongW(h, 8) as *mut Prompt) };
                let mut buf = alloc::vec![0u16; 2048];
                let n = unsafe { GetDlgItemTextW(h, ID_EDIT, buf.as_mut_ptr(), buf.len() as i32) } as usize;
                buf.truncate(n);
                p.value = buf;
                unsafe { EndDialog(h, 1) };
            } else if id == 2 {
                unsafe { EndDialog(h, 2) };
            }
            1
        }
        _ => 0,
    }
}

/// The prompt's DLGTEMPLATE: the question, the answer, OK and Cancel.
fn template() -> Vec<u32> {
    let mut t: Vec<u16> = Vec::new();
    let dw = |t: &mut Vec<u16>, v: u32| {
        t.push(v as u16);
        t.push((v >> 16) as u16);
    };
    let s = |t: &mut Vec<u16>, v: &str| {
        t.extend(v.encode_utf16());
        t.push(0);
    };
    // DS_SETFONT | DS_MODALFRAME | DS_CENTER | WS_POPUP | WS_CAPTION | WS_SYSMENU
    dw(&mut t, 0x40 | 0x80 | 0x800 | 0x8000_0000 | 0x00C0_0000 | 0x0008_0000);
    dw(&mut t, 0);
    let items = [
        // (style, x, y, cx, cy, id, class atom, text)
        (0x5000_0000u32, 7, 7, 200, 30, ID_TEXT, 0x82u16, ""),
        (0x5081_0080, 7, 40, 254, 13, ID_EDIT, 0x81, ""),
        (0x5001_0001, 211, 7, 50, 14, 1, 0x80, "OK"),
        (0x5001_0000, 211, 24, 50, 14, 2, 0x80, "Cancel"),
    ];
    t.push(items.len() as u16);
    for v in [0u16, 0, 268, 61] {
        t.push(v);
    }
    t.push(0); // menu
    t.push(0); // class
    s(&mut t, "Explorer User Prompt");
    t.push(8);
    s(&mut t, "MS Sans Serif");
    for (style, x, y, cx, cy, id, class, text) in items {
        if t.len() % 2 == 1 {
            t.push(0);
        }
        dw(&mut t, style);
        dw(&mut t, 0);
        for v in [x, y, cx, cy, id] {
            t.push(v as u16);
        }
        t.push(0xFFFF);
        t.push(class);
        s(&mut t, text);
        t.push(0);
    }
    if t.len() % 2 == 1 {
        t.push(0);
    }
    t.chunks(2).map(|c| c[0] as u32 | (c[1] as u32) << 16).collect()
}

// ---- window.external ----

/// The program's IDocHostUIHandler: ICustomDoc's, else the site's.
fn ui_handler(b: &Browser) -> Option<Ref> {
    let st = b.st();
    if let Some(h) = &st.ui_handler {
        add_ref(h.get());
        return Ref::take(h.get());
    }
    st.site.as_ref().and_then(|s| query(s.get(), &IID_IDOCHOSTUIHANDLER))
}

fn to_variant(v: &str) -> Variant {
    let (k, rest) = v.split_at(v.len().min(1));
    match k {
        "n" => Variant::of(1, 0),
        "b" => Variant::bool(rest == "1"),
        "d" => match rest.parse::<f64>() {
            // Whole numbers as VT_I4, as JScript passes them.
            Ok(n) if n >= i32::MIN as f64 && n <= i32::MAX as f64 && (n as i32) as f64 == n => Variant::of(VT_I4, n as i32 as u32),
            Ok(n) => {
                let bits = n.to_bits();
                Variant { vt: 5, r: [0; 3], lo: bits as u32, hi: (bits >> 32) as u32 }
            }
            Err(_) => Variant::default(),
        },
        "s" => Variant::str(&w(rest)),
        _ => Variant::default(),
    }
}

fn from_variant(v: &Variant) -> String {
    match v.vt {
        0 => "u".into(),
        1 => "n".into(),
        VT_BOOL => alloc::format!("b{}", (v.lo as u16 != 0) as u8),
        VT_BSTR => alloc::format!("s{}", show(&bstr_text(v.lo))),
        VT_DISPATCH | 13 => "u".into(),
        _ => {
            if let Some(d) = convert(v, 5) {
                return alloc::format!("d{}", f64::from_bits(d.lo as u64 | (d.hi as u64) << 32));
            }
            match var_text(v) {
                Some(t) => alloc::format!("s{}", show(&t)),
                None => "u".into(),
            }
        }
    }
}

/// A call, read or write of a member of the program's external object.
fn external(b: &Browser, kind: &str, name: &str, args: &[String]) -> Result<String, String> {
    const NOT: &str = "Object doesn't support this property or method";
    let h = ui_handler(b).ok_or_else(|| String::from(NOT))?;
    let mut disp = 0u32;
    // GetExternal(IDispatch**)
    if failed(call(h.get(), 15, &[&mut disp as *mut u32 as u32])) || disp == 0 {
        return Err(NOT.into());
    }
    let disp = Ref::take(disp).ok_or_else(|| String::from(NOT))?;
    let n = wz(&w(name));
    let names = [n.as_ptr() as u32];
    let mut id: i32 = 0;
    // GetIDsOfNames(riid, names, 1, lcid, ids)
    if failed(call(disp.get(), 5, &[IID_NULL.as_ptr() as u32, names.as_ptr() as u32, 1, 0x0409, &mut id as *mut i32 as u32])) {
        return Err(NOT.into());
    }
    // DISPPARAMS take the arguments last first.
    let mut vars: Vec<Variant> = args.iter().rev().map(|a| to_variant(a)).collect();
    let mut put_id: i32 = -3;
    let (flags, named) = match kind {
        "1" => (2u32, 0u32),
        "2" => (4, 1),
        _ => (3, 0),
    };
    let params: [u32; 4] = [if vars.is_empty() { 0 } else { vars.as_mut_ptr() as u32 }, if named == 1 { &mut put_id as *mut i32 as u32 } else { 0 }, vars.len() as u32, named];
    let mut result = Variant::default();
    let mut exc = [0u32; 8];
    let mut argerr = 0u32;
    log!("external {name} kind {kind}, {} argument(s)", vars.len());
    // Invoke(id, riid, lcid, flags, params, result, excepinfo, argerr)
    let r = call(disp.get(), 6, &[id as u32, IID_NULL.as_ptr() as u32, 0x0409, flags, params.as_ptr() as u32, &mut result as *mut Variant as u32, exc.as_mut_ptr() as u32, &mut argerr as *mut u32 as u32]);
    for v in vars.iter_mut() {
        unsafe { VariantClear(v) };
    }
    if failed(r) {
        // EXCEPINFO: wCode, reserved, bstrSource, bstrDescription, ...
        let msg = if exc[2] != 0 { show(&bstr_text(exc[2])) } else { alloc::format!("{NOT} ({r:#x})") };
        for i in [1usize, 2, 3] {
            if exc[i] != 0 {
                free_bstr(exc[i]);
            }
        }
        return Err(msg);
    }
    let v = from_variant(&result);
    unsafe { VariantClear(&mut result) };
    Ok(v)
}
