//! USER32's entry points, on wnd.rs (WIN16's window manager in 32-bit
//! form) and the modules around it. HWNDs, HMENUs and HICONs are small
//! numbers; a handle above 0xFFFF is no window.

use alloc::vec::Vec;

use crate::gdi;
use crate::pm::*;
use crate::res::Name;
use crate::wnd::{self, hw, wnd, ClassName, Msg, NewClass};
use crate::{far_str, read_rect, rd32, wide_str, wr32, write_point, write_rect};


/// A string argument (A or W) in the process code page; None for an ID.
fn str_arg(p: usize, wide: bool) -> Option<Vec<u8>> {
    if wide { wide_str(p) } else { far_str(p).map(|s| s.to_vec()) }
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "DefWindowProcA")]
    fn __w32t_DefWindowProcA();
    #[cfg_attr(target_arch = "x86_64", link_name = "DefWindowProcW")]
    fn __w32t_DefWindowProcW();
    #[cfg_attr(target_arch = "x86_64", link_name = "DefDlgProcA")]
    fn __w32t_DefDlgProcA();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2ScrollBarProc")]
    fn __w32t_Rs2ScrollBarProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2ButtonProc")]
    fn __w32t_Rs2ButtonProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2StaticProc")]
    fn __w32t_Rs2StaticProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2EditProc")]
    fn __w32t_Rs2EditProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2ListBoxProc")]
    fn __w32t_Rs2ListBoxProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2ComboBoxProc")]
    fn __w32t_Rs2ComboBoxProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2MDIClientProc")]
    fn __w32t_Rs2MDIClientProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2DefFrameNative")]
    fn __w32t_Rs2DefFrameNative();
    #[cfg_attr(target_arch = "x86_64", link_name = "DefMDIChildProcA")]
    fn __w32t_DefMDIChildProcA();
    #[cfg_attr(target_arch = "x86_64", link_name = "DefMDIChildProcW")]
    fn __w32t_DefMDIChildProcW();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2DdemlProc")]
    fn __w32t_Rs2DdemlProc();
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2ProgmanProc")]
    fn __w32t_Rs2ProgmanProc();
}

/// The address programs see of an exported procedure (its entry thunk).
pub fn thunk(f: unsafe extern "C" fn()) -> usize {
    f as *const () as usize
}

/// DefDlgProcA's entry.
pub fn def_dlg_a() -> unsafe extern "C" fn() {
    __w32t_DefDlgProcA
}

/// The built-in classes and procedures: (name, atom, procedure's entry,
/// the procedure, class style, extra bytes, cursor, brush).
pub fn register_builtin() {
    wnd::add_native(thunk(__w32t_DefWindowProcA), wnd::def_window_proc);
    wnd::add_native(thunk(__w32t_DefWindowProcW), def_window_proc_w);
    let dbl = wnd::CS_DBLCLKS | wnd::CS_PARENTDC;
    wnd::add_native(thunk(__w32t_DefMDIChildProcA), crate::mdi::def_child_proc);
    wnd::add_native(thunk(__w32t_DefMDIChildProcW), crate::mdi::def_child_proc);
    let classes: [(&[u8], u16, unsafe extern "C" fn(), wnd::Native, u32, u32, u32); 9] = [
        (b"BUTTON", 0x8080, __w32t_Rs2ButtonProc, crate::ctl::button, dbl, 0, 0),
        (b"STATIC", 0x8081, __w32t_Rs2StaticProc, crate::ctl::static_, wnd::CS_PARENTDC, 0, 0),
        (b"EDIT", 0x8082, __w32t_Rs2EditProc, crate::edit::proc_, dbl, 0, 0),
        (b"LISTBOX", 0x8083, __w32t_Rs2ListBoxProc, crate::listbox::proc_, dbl, 0, 0),
        (b"COMBOBOX", 0x8084, __w32t_Rs2ComboBoxProc, crate::listbox::combo_proc, dbl, 0, 0),
        (b"COMBOLBOX", 0x8085, __w32t_Rs2ListBoxProc, crate::listbox::proc_, dbl, 0, 0),
        (b"SCROLLBAR", 0x8086, __w32t_Rs2ScrollBarProc, crate::scroll::control_proc, dbl, 0, 0),
        // COLOR_APPWORKSPACE + 1
        (b"MDICLIENT", 0x8087, __w32t_Rs2MDIClientProc, crate::mdi::client_proc, 0, 0, 13),
        (b"#32770", 0x8002, __w32t_DefDlgProcA, crate::dialog::def_dlg_proc, wnd::CS_DBLCLKS | 0x0800, crate::dialog::DLGWINDOWEXTRA, 0),
    ];
    wnd::add_native(crate::comdlg::proc_addr() as usize, crate::comdlg::dlg_proc);
    // DDEML's windows (ddeml.rs).
    wnd::add_native(thunk(__w32t_Rs2DdemlProc), crate::ddeml::wnd_proc);
    wnd::register_system(crate::ddeml::CLASS, 0x8090, 0, thunk(__w32t_Rs2DdemlProc), 0, crate::icon::cursor_handle(32512), 0);
    wnd::add_native(thunk(__w32t_Rs2ProgmanProc), crate::progman::wnd_proc);
    wnd::register_system(crate::progman::CLASS, 0x8091, 0, thunk(__w32t_Rs2ProgmanProc), 0, crate::icon::cursor_handle(32512), 0);
    wnd::add_native(thunk(__w32t_Rs2DefFrameNative), def_frame_native);
    for (name, atom, entry, f, style, extra, brush) in classes {
        wnd::add_native(thunk(entry), f);
        let cursor = crate::icon::cursor_handle(if name == b"EDIT" { 32513 } else { 32512 });
        wnd::register_system(name, atom, style, thunk(entry), extra, cursor, brush);
    }
}

/// DefWindowProcW as a native procedure (it takes the W form: natives
/// are given the A form, so this is DefWindowProcA).
fn def_window_proc_w(h: u16, m: u16, wp: usize, lp: usize) -> usize {
    wnd::def_window_proc(h, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2ButtonProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    crate::ctl::button(hw(h), m as u16, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2StaticProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    crate::ctl::static_(hw(h), m as u16, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2EditProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    crate::edit::proc_(hw(h), m as u16, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2ListBoxProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    crate::listbox::proc_(hw(h), m as u16, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2ComboBoxProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    crate::listbox::combo_proc(hw(h), m as u16, wp, lp)
}

/// The procedure of DDEML's windows (ddeml.rs).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2DdemlProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    crate::ddeml::wnd_proc(hw(h), m as u16, wp, lp)
}

/// The procedure of the Program Manager stand-in's windows (progman.rs).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2ProgmanProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    crate::progman::wnd_proc(hw(h), m as u16, wp, lp)
}

/// The MDICLIENT class's procedure.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2MDIClientProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    crate::mdi::client_proc(hw(h), m as u16, wp, lp)
}

// ---- MDI (mdi.rs) ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn DefFrameProcA(h: u32, mc: u32, m: u32, wp: usize, lp: usize) -> usize {
    crate::mdi::def_frame_proc(hw(h), hw(mc), m as u16, wp, lp)
}

/// The MDI client of the DefFrameProcW being converted.
static FRAME_CLIENT: crate::Global<u16> = crate::Global::new(0);

fn def_frame_native(h: u16, m: u16, wp: usize, lp: usize) -> usize {
    crate::mdi::def_frame_proc(h, *FRAME_CLIENT.get(), m, wp, lp)
}

/// DefFrameProcW: the text messages converted to the A form.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DefFrameProcW(h: u32, mc: u32, m: u32, wp: usize, lp: usize) -> usize {
    let saved = core::mem::replace(FRAME_CLIENT.get(), hw(mc));
    let r = wnd::call_conv(thunk(__w32t_Rs2DefFrameNative), false, hw(h), m as u16, wp, lp, true);
    *FRAME_CLIENT.get() = saved;
    r
}

/// DefFrameProcW's A side, a native (call_conv calls it with the A form).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2DefFrameNative(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    def_frame_native(hw(h), m as u16, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DefMDIChildProcA(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    crate::mdi::def_child_proc(hw(h), m as u16, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DefMDIChildProcW(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    wnd::call_conv(thunk(__w32t_DefMDIChildProcA), false, hw(h), m as u16, wp, lp, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TranslateMDISysAccel(mc: u32, p: usize) -> i32 {
    wnd::Msg::read(p).is_some_and(|m| crate::mdi::translate_accel(hw(mc), &m)) as i32
}

fn create_mdi_window(class: usize, title: usize, style: u32, x: i32, y: i32, cx: i32, cy: i32, mc: u32, hi: usize, lp: usize, wide: bool) -> u32 {
    let cs = crate::layout::MdiCreate { class, title, owner: hi, x, y, cx, cy, style, param: lp };
    crate::mdi::create(hw(mc), &cs as *const _ as usize, wide) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateMDIWindowA(class: usize, title: usize, style: u32, x: i32, y: i32, cx: i32, cy: i32, mc: u32, hi: usize, lp: usize) -> usize {
    crate::handle(create_mdi_window(class, title, style, x, y, cx, cy, mc, hi, lp, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateMDIWindowW(class: usize, title: usize, style: u32, x: i32, y: i32, cx: i32, cy: i32, mc: u32, hi: usize, lp: usize) -> usize {
    crate::handle(create_mdi_window(class, title, style, x, y, cx, cy, mc, hi, lp, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ArrangeIconicWindows(h: u32) -> u32 {
    crate::mdi::arrange_iconic(hw(h))
}

/// The SCROLLBAR class's procedure (programs see its address).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2ScrollBarProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    crate::scroll::control_proc(hw(h), m as u16, wp, lp)
}

// ---- Classes ----

/// WNDCLASS(A/W) (Ex: cbSize first, hIconSm last).
fn register(p: usize, ex: bool, wide: bool) -> u32 {
    if p == 0 {
        return 0;
    }
    let c = crate::layout::WndClassEx::read(p, ex);
    let Some(name) = (if c.name >> 16 == 0 { None } else { str_arg(c.name, wide) }) else { return crate::fail(87, 0) };
    wnd::register_class(NewClass {
        name,
        style: c.style,
        proc_: c.proc_,
        unicode: wide,
        cls_extra: c.cls_extra,
        wnd_extra: c.wnd_extra,
        hinst: c.hinst,
        icon: c.icon as u32,
        icon_sm: c.icon_sm as u32,
        cursor: c.cursor as u32,
        brush: c.brush as u32,
        menu: unsafe { Name::of(c.menu, wide) },
    }) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterClassA(p: usize) -> u32 {
    register(p, false, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterClassW(p: usize) -> u32 {
    register(p, false, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterClassExA(p: usize) -> u32 {
    register(p, true, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterClassExW(p: usize) -> u32 {
    register(p, true, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterClassA(n: usize, hi: usize) -> i32 {
    wnd::unregister_class(&ClassName::of(n, false), hi) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterClassW(n: usize, hi: usize) -> i32 {
    wnd::unregister_class(&ClassName::of(n, true), hi) as i32
}

/// GetClassInfo(Ex): the class's WNDCLASS(EX); the atom.
fn class_info(hi: usize, n: usize, p: usize, ex: bool, wide: bool) -> u32 {
    let name = ClassName::of(n, wide);
    let found = wnd::find_class(&name, hi).or_else(|| {
        // The built-in classes are there from the thread's queue on.
        crate::queue();
        wnd::find_class(&name, hi)
    });
    let Some(ci) = found else { return crate::fail(1411, 0) };
    let Some(c) = wnd::class(ci) else { return 0 };
    if p == 0 {
        return 0;
    }
    let hx = |h: u32| crate::handle(h);
    crate::layout::WndClassEx { size: 0, style: c.style, proc_: c.proc_, cls_extra: c.cls_extra.len() as u32, wnd_extra: c.wnd_extra, hinst: c.hinst, icon: hx(c.icon), cursor: hx(c.cursor), brush: hx(c.brush), menu: 0, name: n, icon_sm: hx(c.icon_sm) }.write(p, ex);
    c.atom as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClassInfoA(hi: usize, n: usize, p: usize) -> i32 {
    class_info(hi, n, p, false, false) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClassInfoW(hi: usize, n: usize, p: usize) -> i32 {
    class_info(hi, n, p, false, true) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClassInfoExA(hi: usize, n: usize, p: usize) -> u32 {
    class_info(hi, n, p, true, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClassInfoExW(hi: usize, n: usize, p: usize) -> u32 {
    class_info(hi, n, p, true, true)
}

fn class_name(h: u32, buf: usize, max: i32, wide: bool) -> i32 {
    let Some(ci) = wnd(hw(h)).map(|w| w.class) else { return crate::fail(1400, 0) };
    let name = wnd::class(ci).map_or(Vec::new(), |c| c.name.clone());
    out_text(&name, buf, max, wide)
}

/// Text into an A or W buffer of `max` characters: the characters.
fn out_text(t: &[u8], buf: usize, max: i32, wide: bool) -> i32 {
    if wide { crate::copy_out_w(&crate::to_wide(t), buf as *mut u16, max) as i32 } else { crate::copy_out(t, buf as *mut u8, max) as i32 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClassNameA(h: u32, b: usize, m: i32) -> i32 {
    class_name(h, b, m, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClassNameW(h: u32, b: usize, m: i32) -> i32 {
    class_name(h, b, m, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RealGetWindowClassA(h: u32, b: usize, m: u32) -> u32 {
    class_name(h, b, m as i32, false) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RealGetWindowClassW(h: u32, b: usize, m: u32) -> u32 {
    class_name(h, b, m as i32, true) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClassLongA(h: u32, i: i32) -> u32 {
    (wnd::class_value(hw(h), i, None, 4)) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClassLongW(h: u32, i: i32) -> u32 {
    (wnd::class_value(hw(h), i, None, 4)) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetClassLongA(h: u32, i: i32, v: u32) -> u32 {
    (wnd::class_value(hw(h), i, Some(v as usize), 4)) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetClassLongW(h: u32, i: i32, v: u32) -> u32 {
    (wnd::class_value(hw(h), i, Some(v as usize), 4)) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClassWord(h: u32, i: i32) -> u32 {
    (wnd::class_value(hw(h), i, None, 2) & 0xffff) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetClassWord(h: u32, i: i32, v: u32) -> u32 {
    (wnd::class_value(hw(h), i, Some((v & 0xffff) as usize), 2) & 0xffff) as u32
}

// ---- Windows ----

pub fn create_window(ex: u32, class: usize, title: usize, style: u32, x: i32, y: i32, cx: i32, cy: i32, parent: u32, menu: u32, hi: usize, param: usize, wide: bool) -> u32 {
    // The built-in classes are there from the thread's queue on.
    crate::queue();
    let cname = ClassName::of(class, wide);
    let Some(ci) = wnd::find_class(&cname, hi) else {
        if crate::tracing() {
            let n = match &cname {
                ClassName::Name(n) => alloc::string::String::from_utf8_lossy(n).into_owned(),
                ClassName::Atom(a) => alloc::format!("#{a:#x}"),
            };
            crate::trace(format_args!("W32 CreateWindow: no class {n}"));
        }
        return crate::fail(1407, 0); // ERROR_CANNOT_FIND_WND_CLASS
    };
    let text = str_arg(title, wide).unwrap_or_default();
    // WS_EX_MDICHILD: lpCreateParams is an MDICREATESTRUCT with the
    // caller's parameter in its lParam.
    let mcs = crate::layout::MdiCreate { class, title, owner: hi, x, y, cx, cy, style, param };
    let param = if ex & 0x40 != 0 && crate::mdi::is_client(hw(parent)) { &mcs as *const _ as usize } else { param };
    // HWND_MESSAGE (-3): a message-only window, a hidden top-level one.
    let parent = if parent == 0xffff_fffd { 0 } else { hw(parent) };
    wnd::create(&wnd::Create {
        exstyle: ex,
        class: ci,
        title: text,
        title_arg: title,
        class_arg: class,
        wide,
        style,
        pos: [x, y, cx, cy],
        parent,
        menu,
        hinst: hi,
        param,
    }) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateWindowExA(ex: u32, c: usize, t: usize, s: u32, x: i32, y: i32, cx: i32, cy: i32, p: u32, m: u32, hi: usize, lp: usize) -> usize {
    crate::handle(create_window(ex, c, t, s, x, y, cx, cy, p, m, hi, lp, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateWindowExW(ex: u32, c: usize, t: usize, s: u32, x: i32, y: i32, cx: i32, cy: i32, p: u32, m: u32, hi: usize, lp: usize) -> usize {
    crate::handle(create_window(ex, c, t, s, x, y, cx, cy, p, m, hi, lp, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DestroyWindow(h: u32) -> i32 {
    if wnd(hw(h)).is_none() {
        return crate::fail(1400, 0);
    }
    wnd::destroy_window(hw(h)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ShowWindow(h: u32, cmd: i32) -> i32 {
    wnd::show_window(hw(h), cmd as u32) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ShowWindowAsync(h: u32, cmd: i32) -> i32 {
    wnd::show_window(hw(h), cmd as u32) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UpdateWindow(h: u32) -> i32 {
    match wnd(hw(h)) {
        Some(w) => {
            let c = w.client;
            unsafe { WinUpdateWindow(c) };
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MoveWindow(h: u32, x: i32, y: i32, cx: i32, cy: i32, _rp: i32) -> i32 {
    // As SetWindowPos with SWP_NOZORDER | SWP_NOACTIVATE.
    wnd::set_window_pos(hw(h), 0, x, y, cx, cy, 0x14) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowPos(h: u32, after: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> i32 {
    wnd::set_window_pos(hw(h), after, x, y, cx, cy, fl) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BeginDeferWindowPos(_n: i32) -> usize {
    0x00ee_0001
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeferWindowPos(d: u32, h: u32, after: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> usize {
    wnd::set_window_pos(hw(h), after, x, y, cx, cy, fl);
    crate::handle(d)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EndDeferWindowPos(_d: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowRect(h: u32, r: usize) -> i32 {
    if h == 0 || h == DESKTOP {
        let (cx, cy) = wnd::screen_size();
        write_rect(r, [0, 0, cx, cy]);
        return 1;
    }
    if wnd(hw(h)).is_none() {
        return crate::fail(1400, 0);
    }
    write_rect(r, wnd::window_screen_rect(hw(h)));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClientRect(h: u32, r: usize) -> i32 {
    if h == 0 || h == DESKTOP {
        let (cx, cy) = wnd::screen_size();
        write_rect(r, [0, 0, cx, cy]);
        return 1;
    }
    if wnd(hw(h)).is_none() {
        return crate::fail(1400, 0);
    }
    let (cx, cy) = wnd::client_size(hw(h));
    if crate::tracing() { crate::trace(format_args!("W32 GetClientRect {h:#x} -> {cx}x{cy}")); }
    write_rect(r, [0, 0, cx, cy]);
    1
}

/// GetWindowInfo: WINDOWINFO (cbSize, rcWindow, rcClient, dwStyle,
/// dwExStyle, dwWindowStatus, cxWindowBorders, cyWindowBorders,
/// atomWindowType, wCreatorVersion).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowInfo(h: u32, p: usize) -> i32 {
    let Some((style, ex, ci)) = wnd(hw(h)).map(|w| (w.style, w.exstyle, w.class)) else { return 0 };
    write_rect(p + 4, wnd::window_screen_rect(hw(h)));
    let (cx, cy) = wnd::client_size(hw(h));
    let (x, y) = wnd::to_screen(hw(h), 0, 0);
    write_rect(p + 20, [x, y, x + cx, y + cy]);
    wr32(p, 36, style);
    wr32(p, 40, ex);
    wr32(p, 44, (wnd::focus() == hw(h)) as u32);
    wr32(p, 48, 1);
    wr32(p, 52, 1);
    wr32(p, 56, wnd::class(ci).map_or(0, |c| c.atom as u32) | 0x0500 << 16);
    1
}

const DESKTOP: u32 = 0x0001_0010;

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDesktopWindow() -> usize {
    crate::handle(DESKTOP)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetShellWindow() -> usize {
    0
}

fn map_points(from: u32, to: u32, p: usize, n: u32) -> i32 {
    let (f, t) = (if from == DESKTOP { 0 } else { hw(from) }, if to == DESKTOP { 0 } else { hw(to) });
    let (fx, fy) = if f == 0 { (0, 0) } else { wnd::to_screen(f, 0, 0) };
    let (tx, ty) = if t == 0 { (0, 0) } else { wnd::to_screen(t, 0, 0) };
    let (dx, dy) = (fx - tx, fy - ty);
    for i in 0..n {
        if let Some((x, y)) = crate::read_point(p + (8 * i) as usize) {
            write_point(p + (8 * i) as usize, (x + dx, y + dy));
        }
    }
    ((dy as u32 & 0xffff) << 16 | dx as u32 & 0xffff) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MapWindowPoints(from: u32, to: u32, p: usize, n: u32) -> i32 {
    map_points(from, to, p, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ClientToScreen(h: u32, p: usize) -> i32 {
    if wnd(hw(h)).is_none() {
        return 0;
    }
    map_points(h, 0, p, 1);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScreenToClient(h: u32, p: usize) -> i32 {
    if wnd(hw(h)).is_none() {
        return 0;
    }
    map_points(0, h, p, 1);
    1
}

#[cfg_attr(target_arch = "x86", unsafe(no_mangle))]
pub extern "stdcall" fn WindowFromPoint(x: i32, y: i32) -> u32 {
    let sy = wnd::screen_size().1;
    let pm = unsafe { WinWindowFromPoint(HWND_DESKTOP, &PointL { x, y: sy - 1 - y }, 1) };
    wnd::hwnd_above(pm) as u32
}

#[cfg_attr(target_arch = "x86", unsafe(no_mangle))]
pub extern "stdcall" fn ChildWindowFromPoint(h: u32, x: i32, y: i32) -> u32 {
    wnd::child_from_point(hw(h), x, y, 0) as u32
}

#[cfg_attr(target_arch = "x86", unsafe(no_mangle))]
pub extern "stdcall" fn ChildWindowFromPointEx(h: u32, x: i32, y: i32, fl: u32) -> u32 {
    wnd::child_from_point(hw(h), x, y, fl) as u32
}

#[cfg_attr(target_arch = "x86", unsafe(no_mangle))]
pub extern "stdcall" fn RealChildWindowFromPoint(h: u32, x: i32, y: i32) -> u32 {
    wnd::child_from_point(hw(h), x, y, 1) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetParent(h: u32) -> usize {
    // A child's parent, a pop-up's owner.
    wnd(hw(h)).map_or(0, |w| if w.style & (wnd::WS_CHILD | wnd::WS_POPUP) != 0 { crate::handle(w.parent as u32) } else { 0 })
}

/// GetAncestor(hwnd, GA_PARENT 1, GA_ROOT 2, GA_ROOTOWNER 3).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetAncestor(h: u32, how: u32) -> usize {
    let h = hw(h);
    match how {
        1 => wnd(h).map_or(0, |w| if w.style & wnd::WS_CHILD != 0 { crate::handle(w.parent as u32) } else { crate::handle(DESKTOP) }),
        2 => crate::handle(wnd::top_level(h) as u32),
        _ => {
            let mut t = wnd::top_level(h);
            for _ in 0..32 {
                match wnd(t).map(|w| w.parent).filter(|&p| p != 0) {
                    Some(p) => t = wnd::top_level(p),
                    None => break,
                }
            }
            crate::handle(t as u32)
        }
    }
}

/// SetParent: a child window moves to another parent (its PM window
/// too); the old parent.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetParent(h: u32, p: u32) -> usize {
    let (h, p) = (hw(h), hw(p));
    let Some((old, f, child)) = wnd(h).map(|w| (w.parent, w.frame, w.style & wnd::WS_CHILD != 0)) else { return 0 };
    let pm = if p == 0 { HWND_DESKTOP } else { wnd(p).map_or(HWND_DESKTOP, |w| w.client) };
    // A child keeps its place from the top left of its parent's client
    // area, the new one's (PM keeps the bottom left: a child moved out of
    // a smaller parent, as ActiveX controls are out of the window they
    // wait in, would end up below the new one).
    let at = (child && p != 0).then(|| wnd::window_rect(h));
    if child || p != 0 {
        unsafe { WinSetParent(f, pm, 1) };
    }
    if crate::tracing() {
        crate::trace(format_args!("W32 SetParent {h:#x}: {old:#x} -> {p:#x} at {at:?}"));
    }
    // A child of the desktop (a drop-down list: SetParent(NULL)) is not
    // activated by a click: the window it drops from keeps the focus.
    if child {
        let bit = if p == 0 { crate::pm::NOACTIVATE } else { 0 };
        unsafe { crate::pm::WinSetWindowBits(f, crate::pm::QWL_STYLE, bit, crate::pm::NOACTIVATE) };
    }
    if let Some(w) = wnd(h) {
        w.parent = p;
    }
    if old != p {
        wnd::restack(h, 0);
    }
    if let Some(r) = at {
        wnd::move_window(h, r[0], r[1], r[2] - r[0], r[3] - r[1], crate::pm::SWP_MOVE);
    }
    crate::handle(old as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindow(h: u32, cmd: u32) -> usize {
    crate::handle(wnd::get_window(hw(h), cmd) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTopWindow(h: u32) -> usize {
    if h == 0 || h == DESKTOP {
        return crate::handle(wnd::top_levels().first().copied().unwrap_or(0) as u32);
    }
    crate::handle(wnd::children(hw(h)).first().copied().unwrap_or(0) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetNextWindow(h: u32, cmd: u32) -> u32 {
    wnd::get_window(hw(h), cmd) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetLastActivePopup(h: u32) -> usize {
    crate::handle(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsWindow(h: u32) -> i32 {
    (wnd(hw(h)).is_some() || crate::foreign::pm(h).is_some()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsWindowVisible(h: u32) -> i32 {
    let v = wnd::is_visible(hw(h));
    if crate::tracing() { crate::trace(format_args!("W32 IsWindowVisible {h:#x} -> {v}")); }
    v as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsWindowEnabled(h: u32) -> i32 {
    wnd(hw(h)).is_some_and(|w| w.style & wnd::WS_DISABLED == 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnableWindow(h: u32, on: i32) -> i32 {
    if crate::tracing() {
        crate::trace(format_args!("W32 EnableWindow {h:#x} {}", on != 0));
    }
    wnd::enable_window(hw(h), on != 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsChild(p: u32, h: u32) -> i32 {
    wnd::is_child(hw(p), hw(h)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsIconic(h: u32) -> i32 {
    wnd::is_iconic(hw(h)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsZoomed(h: u32) -> i32 {
    wnd::is_zoomed(hw(h)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsWindowUnicode(h: u32) -> i32 {
    wnd(hw(h)).is_some_and(|w| w.unicode) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseWindow(h: u32) -> i32 {
    wnd::show_window(hw(h), 6);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenIcon(h: u32) -> i32 {
    wnd::show_window(hw(h), 9);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AnyPopup() -> i32 {
    wnd::top_levels().iter().any(|&w| wnd(w).is_some_and(|x| x.style & 0x9000_0000 == 0x9000_0000)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ShowOwnedPopups(h: u32, show: i32) -> i32 {
    for w in wnd::owned_popups(hw(h)) {
        wnd::show_window(w, if show != 0 { 5 } else { 0 });
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LockWindowUpdate(_h: u32) -> i32 {
    1
}

fn find(class: usize, title: usize, parent: Option<u16>, after: u32, wide: bool) -> u32 {
    let name = (class != 0).then(|| ClassName::of(class, wide));
    let ci = name.as_ref().and_then(|n| wnd::find_class(n, 0));
    let t = if title != 0 { str_arg(title, wide) } else { None };
    // Ours first, then (top-level windows) other processes'.
    let mut r = if crate::foreign::pm(after).is_some() { 0 } else { wnd::find_window(ci, class != 0, t.as_deref(), parent, hw(after)) as u32 };
    if r == 0 && parent.is_none() {
        r = crate::foreign::find(name.as_ref(), t.as_deref(), after);
    }
    if r == 0 {
        crate::fail(2, 0)
    } else {
        r
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindWindowA(c: usize, t: usize) -> usize {
    crate::handle(find(c, t, None, 0, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindWindowW(c: usize, t: usize) -> usize {
    crate::handle(find(c, t, None, 0, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindWindowExA(p: u32, after: u32, c: usize, t: usize) -> usize {
    crate::handle(find(c, t, (p != 0 && p != DESKTOP).then_some(hw(p)), after, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindWindowExW(p: u32, after: u32, c: usize, t: usize) -> usize {
    crate::handle(find(c, t, (p != 0 && p != DESKTOP).then_some(hw(p)), after, true))
}

fn enum_list(list: Vec<u16>, f: usize, lp: usize) -> i32 {
    for w in list {
        if wnd(w).is_some() && crate::call4_2(f, w as usize, lp) == 0 {
            return 0;
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumWindows(f: usize, lp: usize) -> i32 {
    enum_list(wnd::top_levels(), f, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumChildWindows(h: u32, f: usize, lp: usize) -> i32 {
    let list = if h == 0 || h == DESKTOP { wnd::top_levels() } else { wnd::descendants(hw(h)) };
    enum_list(list, f, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumThreadWindows(t: u32, f: usize, lp: usize) -> i32 {
    let list = wnd::top_levels().into_iter().filter(|&w| wnd(w).is_some_and(|x| x.tid == t)).collect();
    enum_list(list, f, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDesktopWindows(_d: u32, f: usize, lp: usize) -> i32 {
    enum_list(wnd::top_levels(), f, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowTextA(h: u32, buf: usize, max: i32) -> i32 {
    if buf == 0 || max <= 0 {
        return 0;
    }
    wnd::deliver(hw(h), wnd::W_GETTEXT, max as usize, buf, false) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowTextW(h: u32, buf: usize, max: i32) -> i32 {
    if buf == 0 || max <= 0 {
        return 0;
    }
    wnd::deliver(hw(h), wnd::W_GETTEXT, max as usize, buf, true) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InternalGetWindowText(h: u32, buf: usize, max: i32) -> i32 {
    out_text(&wnd::window_text(hw(h)), buf, max, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowTextA(h: u32, t: usize) -> i32 {
    wnd::deliver(hw(h), wnd::W_SETTEXT, 0, t, false) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowTextW(h: u32, t: usize) -> i32 {
    wnd::deliver(hw(h), wnd::W_SETTEXT, 0, t, true) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowTextLengthA(h: u32) -> i32 {
    wnd::deliver(hw(h), wnd::W_GETTEXTLENGTH, 0, 0, false) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowTextLengthW(h: u32) -> i32 {
    wnd::deliver(hw(h), wnd::W_GETTEXTLENGTH, 0, 0, true) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowLongA(h: u32, i: i32) -> u32 {
    (wnd::window_value(hw(h), i, None, 4, false)) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowLongW(h: u32, i: i32) -> u32 {
    (wnd::window_value(hw(h), i, None, 4, true)) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowLongA(h: u32, i: i32, v: u32) -> u32 {
    (wnd::window_value(hw(h), i, Some(v as usize), 4, false)) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowLongW(h: u32, i: i32, v: u32) -> u32 {
    (wnd::window_value(hw(h), i, Some(v as usize), 4, true)) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowWord(h: u32, i: i32) -> u32 {
    (wnd::window_value(hw(h), i, None, 2, false) & 0xffff) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowWord(h: u32, i: i32, v: u32) -> u32 {
    (wnd::window_value(hw(h), i, Some((v & 0xffff) as usize), 2, false) & 0xffff) as u32
}

/// A thread ends (W32KERN's ExitThread): its windows are destroyed, as
/// Windows does (nobody would answer a message sent to them).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32UserThreadEnd(_tid: u32) {
    // One queue for all threads (a Win16 program's): nothing is the
    // thread's own.
    if crate::kern::one_queue() {
        return;
    }
    for h in wnd::of_thread(crate::tid()) {
        if wnd(h).is_some() {
            wnd::destroy_window(h);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowThreadProcessId(h: u32, pid: usize) -> u32 {
    if let Some(p) = crate::foreign::pm(h) {
        let (t, pr) = crate::foreign::owner(p);
        if pid != 0 {
            wr32(pid, 0, pr);
        }
        return t;
    }
    let Some(t) = wnd(hw(h)).map(|w| w.tid) else { return 0 };
    if pid != 0 {
        wr32(pid, 0, crate::this_pid());
    }
    t
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetForegroundWindow(h: u32) -> i32 {
    // Another process's window (Microsoft Agent gives Word back the
    // foreground when its character is clicked): PM's frame of it.
    if wnd(hw(h)).is_none() {
        let Some(f) = foreign_frame(h) else { return 0 };
        let r = unsafe { WinSetActiveWindow(HWND_DESKTOP, f) };
        if crate::tracing() {
            crate::trace(format_args!("W32 SetForegroundWindow {h:#x} (another process's, PM {f:#x}): {r}, active {:#x}", unsafe { WinQueryActiveWindow(HWND_DESKTOP) }));
        }
        return 1;
    }
    match wnd(wnd::top_level(hw(h))) {
        Some(w) => {
            let f = w.frame;
            unsafe { WinSetActiveWindow(HWND_DESKTOP, f) };
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetForegroundWindow() -> usize {
    let a = unsafe { WinQueryActiveWindow(HWND_DESKTOP) };
    match wnd::hwnd_of(a) {
        0 => crate::handle(foreign_hwnd(a)),
        h => crate::handle(h as u32),
    }
}

/// The PM window to activate for another process's top-level window:
/// its frame (the parent of a frame's client), else the window itself.
fn foreign_frame(h: u32) -> Option<u32> {
    let mut p = crate::foreign::pm(h)?;
    for _ in 0..64 {
        let up = unsafe { WinQueryWindow(p, crate::pm::QW_PARENT) };
        if up == 0 || up == HWND_DESKTOP {
            return Some(p);
        }
        p = up;
    }
    Some(p)
}

/// The system's HWND of another process's active PM window (a frame's
/// client is its Windows window), 0 when it is not a Windows window.
fn foreign_hwnd(a: u32) -> u32 {
    if a == 0 {
        return 0;
    }
    let c = unsafe { WinWindowFromID(a, crate::pm::FID_CLIENT) };
    for p in [c, a] {
        if p != 0 {
            let h = crate::foreign::hwnd_of_pm(p);
            if h <= 0xffff && crate::foreign::pm(h).is_some() {
                return h;
            }
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetActiveWindow(h: u32) -> usize {
    let old = GetForegroundWindow();
    if let Some(f) = wnd(wnd::top_level(hw(h))).map(|w| w.frame).or_else(|| foreign_frame(h)) {
        unsafe { WinSetActiveWindow(HWND_DESKTOP, f) };
    }
    old
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetActiveWindow() -> usize {
    crate::handle(wnd::hwnd_of(unsafe { WinQueryActiveWindow(HWND_DESKTOP) }) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BringWindowToTop(h: u32) -> i32 {
    if wnd::is_child_style(hw(h)) {
        return wnd::set_window_pos(hw(h), 0, 0, 0, 0, 0, 3) as i32;
    }
    if let Some(f) = wnd(hw(h)).map(|w| w.frame) {
        unsafe { WinSetWindowPos(f, HWND_TOP, 0, 0, 0, 0, SWP_ZORDER) };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetFocus(h: u32) -> usize {
    let r = wnd::set_focus(hw(h)) as u32;
    if crate::tracing() {
        crate::trace(format_args!("W32 SetFocus {h:#x} -> {r:#x}"));
    }
    crate::handle(r)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFocus() -> usize {
    crate::handle(wnd::focus() as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetCapture(h: u32) -> usize {
    crate::handle(wnd::set_capture(hw(h)) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ReleaseCapture() -> i32 {
    wnd::release_capture();
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCapture() -> usize {
    crate::handle(wnd::hwnd_above(unsafe { WinQueryCapture(HWND_DESKTOP) }) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDlgCtrlID(h: u32) -> i32 {
    wnd(hw(h)).map_or(0, |w| w.id as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDlgItem(h: u32, id: i32) -> usize {
    let h = hw(h);
    crate::handle(wnd::children(h).into_iter().find(|&c| wnd(c).is_some_and(|w| w.id == crate::handle(id as u32))).map_or_else(|| crate::fail(1421, 0), |c| c as u32))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowRgn(h: u32, r: u32, redraw: i32) -> i32 {
    crate::wnd::set_window_rgn(hw(h), r as u16, redraw != 0) as i32
}

/// GetWindowRgn: a copy of the window's region in `r`; its complexity,
/// or ERROR (0) when it has none.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowRgn(h: u32, r: u32) -> i32 {
    let Some(rs) = wnd(hw(h)).and_then(|w| w.rgn.clone()) else { return 0 };
    crate::region::set(r as u16, rs) as i32
}

/// WINDOWPLACEMENT: length, flags, showCmd, ptMinPosition,
/// ptMaxPosition, rcNormalPosition.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowPlacement(h: u32, p: usize) -> i32 {
    let h = hw(h);
    if wnd(h).is_none() || p == 0 {
        return 0;
    }
    let show = if wnd::is_iconic(h) { 2 } else if wnd::is_zoomed(h) { 3 } else { 1 };
    wr32(p, 4, 0);
    wr32(p, 8, show);
    write_point(p + 12, (-1, -1));
    write_point(p + 20, (-1, -1));
    write_rect(p + 28, wnd::window_rect(h));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowPlacement(h: u32, p: usize) -> i32 {
    let h = hw(h);
    if wnd(h).is_none() || p == 0 {
        return 0;
    }
    if let Some(r) = read_rect(p + 28) {
        wnd::move_window(h, r[0], r[1], r[2] - r[0], r[3] - r[1], SWP_MOVE | SWP_SIZE);
    }
    wnd::show_window(h, rd32(p, 8));
    1
}

fn adjust(r: usize, style: u32, menu: i32, ex: u32) -> i32 {
    let Some(rc) = read_rect(r) else { return 0 };
    // (By the style's bits alone: WS_OVERLAPPED, which is 0, adds no caption
    // here, though CreateWindow gives such a window one. Office's docks and
    // status bars are measured so.)
    let (l, t, rr, b) = wnd::frame_insets(style & !(wnd::WS_VSCROLL | wnd::WS_HSCROLL), ex, menu != 0);
    write_rect(r, [rc[0] - l, rc[1] - t, rc[2] + rr, rc[3] + b]);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AdjustWindowRect(r: usize, style: u32, menu: i32) -> i32 {
    adjust(r, style, menu, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AdjustWindowRectEx(r: usize, style: u32, menu: i32, ex: u32) -> i32 {
    adjust(r, style, menu, ex)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlashWindow(h: u32, on: i32) -> i32 {
    if let Some(f) = wnd(hw(h)).map(|w| w.frame) {
        unsafe { WinFlashWindow(f, on as u32) };
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlashWindowEx(p: usize) -> i32 {
    FlashWindow(rd32(p, crate::at(4, 8)), (rd32(p, crate::at(8, 16)) != 0) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowModuleFileNameA(_h: u32, b: usize, n: u32) -> u32 {
    crate::kern::module_file_name(0, b, n)
}

// ---- Properties ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPropA(h: u32, n: usize, v: usize) -> i32 {
    wnd::set_prop(hw(h), wnd::prop_name(n, false), v) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPropW(h: u32, n: usize, v: usize) -> i32 {
    wnd::set_prop(hw(h), wnd::prop_name(n, true), v) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPropA(h: u32, n: usize) -> usize {
    wnd::get_prop(hw(h), &wnd::prop_name(n, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPropW(h: u32, n: usize) -> usize {
    wnd::get_prop(hw(h), &wnd::prop_name(n, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RemovePropA(h: u32, n: usize) -> usize {
    wnd::remove_prop(hw(h), &wnd::prop_name(n, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RemovePropW(h: u32, n: usize) -> usize {
    wnd::remove_prop(hw(h), &wnd::prop_name(n, true))
}

// ---- Messages ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn SendMessageA(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    send(h, m, wp, lp, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SendMessageW(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    send(h, m, wp, lp, true)
}

fn send(h: u32, m: u32, wp: usize, lp: usize, wide: bool) -> usize {
    // DDEML's monitors (MF_SENDMSGS; WIN16 tells its own).
    if (0x3e0..=0x3e8).contains(&(m & 0xffff)) {
        crate::ddeml::monitor_msg(false, h, m, wp, lp);
    }
    if h == 0xffff || h == 0xffff_ffff {
        let acks = crate::progman::acks();
        for t in wnd::top_levels() {
            wnd::deliver(t, m as u16, wp, lp, wide);
        }
        // WM_DDE_INITIATE: the other processes' too (dde.rs); nobody
        // answered for Program Manager: its stand-in does.
        if m & 0xffff == crate::dde::WM_DDE_INITIATE && crate::kern::host().is_none() {
            crate::dde::broadcast(m, wp, lp);
            if crate::progman::acks() == acks {
                crate::progman::initiate(wp as u32, lp);
            }
        }
        return 1;
    }
    if let Some(p) = crate::foreign::pm(h) {
        return crate::foreign::send(p, m, wp, lp, wide);
    }
    if wnd(hw(h)).is_none() {
        return crate::fail(1400, 0);
    }
    wnd::deliver(hw(h), m as u16, wp, lp, wide)
}

/// SendMessageTimeout: sent (and waited for), the result stored.
fn send_timeout(h: u32, m: u32, wp: usize, lp: usize, res: usize, wide: bool) -> usize {
    if wnd(hw(h)).is_none() && h != 0xffff && crate::foreign::pm(h).is_none() {
        return 0;
    }
    let r = send(h, m, wp, lp, wide);
    if res != 0 {
        crate::wrw(res, 0, r);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SendMessageTimeoutA(h: u32, m: u32, wp: usize, lp: usize, _f: u32, _t: u32, res: usize) -> usize {
    send_timeout(h, m, wp, lp, res, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SendMessageTimeoutW(h: u32, m: u32, wp: usize, lp: usize, _f: u32, _t: u32, res: usize) -> usize {
    send_timeout(h, m, wp, lp, res, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SendNotifyMessageA(h: u32, m: u32, wp: usize, lp: usize) -> i32 {
    send(h, m, wp, lp, false);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SendNotifyMessageW(h: u32, m: u32, wp: usize, lp: usize) -> i32 {
    send(h, m, wp, lp, true);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PostMessageA(h: u32, m: u32, wp: usize, lp: usize) -> i32 {
    if (0x3e0..=0x3e8).contains(&(m & 0xffff)) {
        crate::ddeml::monitor_msg(true, h, m, wp, lp);
    }
    if let Some(p) = crate::foreign::pm(h) {
        return crate::foreign::post(p, m, wp, lp) as i32;
    }
    wnd::post(if h == 0xffff_ffff { 0xffff } else { hw(h) }, m as u16, wp, lp) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PostMessageW(h: u32, m: u32, wp: usize, lp: usize) -> i32 {
    PostMessageA(h, m, wp, lp)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PostThreadMessageA(t: u32, m: u32, wp: usize, lp: usize) -> i32 {
    let r = wnd::post_thread(t, m as u16, wp, lp) as i32;
    if crate::tracing() {
        crate::trace(format_args!("W32 PostThreadMessage {t} {m:#x} {wp:#x} {lp:#x} -> {r}"));
    }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PostThreadMessageW(t: u32, m: u32, wp: usize, lp: usize) -> i32 {
    wnd::post_thread(t, m as u16, wp, lp) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PostQuitMessage(code: i32) {
    unsafe { WinPostQueueMsg(crate::queue().hmq, WM_QUIT, code as u32, 0) };
}

/// A MSG for a W caller: a character message's character in UTF-16.
fn widen(m: &mut Msg) {
    if matches!(m.msg as u16, wnd::W_CHAR | wnd::W_SYSCHAR | wnd::W_DEADCHAR) && m.wp < 0x100 {
        m.wp = crate::to_wide(&[m.wp as u8]).first().copied().unwrap_or(0x3f) as usize;
    }
}

fn get(p: usize, h: u32, lo: u32, hi: u32, wide: bool) -> i32 {
    let Some(mut m) = wnd::get_message(hw(h), lo, hi, None) else { return -1 };
    if wide {
        widen(&mut m);
    }
    m.write(p);
    (m.msg != wnd::W_QUIT as u32) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMessageA(p: usize, h: u32, lo: u32, hi: u32) -> i32 {
    get(p, h, lo, hi, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMessageW(p: usize, h: u32, lo: u32, hi: u32) -> i32 {
    get(p, h, lo, hi, true)
}

fn peek(p: usize, h: u32, lo: u32, hi: u32, fl: u32, wide: bool) -> i32 {
    let h = if h == 0xffff_ffff { 0 } else { hw(h) };
    match wnd::get_message(h, lo, hi, Some(fl)) {
        Some(mut m) => {
            if wide {
                widen(&mut m);
            }
            m.write(p);
            1
        }
        None => {
            // A program polling in a loop lets the others run.
            unsafe { os2::DosSleep(0) };
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PeekMessageA(p: usize, h: u32, lo: u32, hi: u32, fl: u32) -> i32 {
    peek(p, h, lo, hi, fl, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PeekMessageW(p: usize, h: u32, lo: u32, hi: u32, fl: u32) -> i32 {
    peek(p, h, lo, hi, fl, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TranslateMessage(p: usize) -> i32 {
    Msg::read(p).is_some_and(|m| wnd::translate(&m)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DispatchMessageA(p: usize) -> usize {
    Msg::read(p).map_or(0, |m| wnd::dispatch(&m, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DispatchMessageW(p: usize) -> usize {
    Msg::read(p).map_or(0, |m| wnd::dispatch(&m, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WaitMessage() -> i32 {
    wnd::wait_message();
    1
}

/// MsgWaitForMultipleObjects(Ex): until a handle is signalled (the
/// handle's index) or a message of the mask's kinds (QS_*) waits
/// (WAIT_OBJECT_0 + n): waiting for the handles, and looking for messages
/// every 10 ms.
fn msg_wait(n: u32, hs: *const usize, all: bool, timeout: u32, mask: u32, alertable: bool) -> u32 {
    let start = crate::kern::tick_count();
    let mut ms = 0;
    loop {
        if n > 0 {
            let r = crate::kern::wait_objects(n, hs, all as i32, ms, alertable as i32);
            if r != 0x102 {
                return r;
            }
        } else if ms != 0 {
            unsafe { os2::DosSleep(ms) };
        }
        let s = wnd::queue_status();
        if s & mask != 0 {
            return n;
        }
        // Messages sent are answered here unless the caller asked to know
        // of them.
        if s & 0x40 != 0 {
            wnd::input_waiting();
        }
        if timeout != 0xffff_ffff && crate::kern::tick_count().wrapping_sub(start) >= timeout {
            return 0x102;
        }
        ms = 10;
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsgWaitForMultipleObjects(n: u32, hs: *const usize, all: i32, timeout: u32, mask: u32) -> u32 {
    let r = msg_wait(n, hs, all != 0, timeout, mask, false);
    if crate::tracing() && n > 0 {
        crate::trace(format_args!("W32 MsgWaitForMultipleObjects {n} {:#x} timeout {timeout:#x} -> {r:#x}", unsafe { *hs }));
    }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsgWaitForMultipleObjectsEx(n: u32, hs: *const usize, timeout: u32, mask: u32, fl: u32) -> u32 {
    msg_wait(n, hs, fl & 1 != 0, timeout, mask, fl & 2 != 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMessagePos() -> u32 {
    wnd::message_pos()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMessageTime() -> u32 {
    wnd::message_time()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMessageExtraInfo() -> usize {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMessageExtraInfo(_v: usize) -> usize {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetQueueStatus(f: u32) -> u32 {
    let s = wnd::queue_status() & f;
    s << 16 | s
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetInputState() -> i32 {
    // QS_KEY, QS_MOUSEBUTTON
    (wnd::queue_status() & 5 != 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InSendMessage() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InSendMessageEx(_r: usize) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ReplyMessage(_r: usize) -> i32 {
    0
}

/// CallWindowProc(A/W): a procedure in its own form (a known one's, or
/// the caller's).
fn call_window_proc(p: usize, h: u32, m: u32, wp: usize, lp: usize, wide: bool) -> usize {
    let form = wnd::proc_form(p).unwrap_or(wide);
    wnd::call_conv(p, form, hw(h), m as u16, wp, lp, wide)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CallWindowProcA(p: usize, h: u32, m: u32, wp: usize, lp: usize) -> usize {
    call_window_proc(p, h, m, wp, lp, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CallWindowProcW(p: usize, h: u32, m: u32, wp: usize, lp: usize) -> usize {
    call_window_proc(p, h, m, wp, lp, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DefWindowProcA(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    wnd::def_window_proc(hw(h), m as u16, wp, lp)
}

/// DefWindowProcW: the text messages converted to the A form.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DefWindowProcW(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    wnd::call_conv(thunk(__w32t_DefWindowProcA), false, hw(h), m as u16, wp, lp, true)
}

unsafe extern "C" {
    #[link_name = "PMWIN.830"]
    fn WinQuerySystemAtomTable() -> u32;
    #[link_name = "PMWIN.700"]
    fn WinAddAtom(table: u32, name: *const u8) -> u32;
}

/// RegisterWindowMessage: PM's atom table (0xC000 and up), the same
/// in every process.
pub fn register_message(name: &[u8]) -> u32 {
    if name.is_empty() {
        return 0;
    }
    let z = crate::z(name);
    let m = unsafe { WinAddAtom(WinQuerySystemAtomTable(), z.as_ptr()) };
    if crate::tracing() {
        crate::trace(format_args!("W32 RegisterWindowMessage {} -> {m:#x}", alloc::string::String::from_utf8_lossy(name)));
    }
    m
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterWindowMessageA(n: usize) -> u32 {
    register_message(far_str(n).unwrap_or(b""))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterWindowMessageW(n: usize) -> u32 {
    register_message(&wide_str(n).unwrap_or_default())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BroadcastSystemMessageA(_f: u32, _r: usize, m: u32, wp: usize, lp: usize) -> i32 {
    send(0xffff, m, wp, lp, false);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BroadcastSystemMessageW(_f: u32, _r: usize, m: u32, wp: usize, lp: usize) -> i32 {
    send(0xffff, m, wp, lp, true);
    1
}

// ---- Hooks (hook.rs) ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowsHookExA(id: i32, f: u32, _hi: usize, t: u32) -> usize {
    crate::handle(crate::hook::set(id, crate::handle(f), t))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowsHookExW(id: i32, f: u32, _hi: usize, t: u32) -> usize {
    crate::handle(crate::hook::set(id, crate::handle(f), t))
}

/// SetWindowsHook(kind, proc): the old form, for the thread.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowsHookA(id: i32, f: u32) -> usize {
    crate::handle(crate::hook::set(id, crate::handle(f), crate::tid()))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnhookWindowsHookEx(h: u32) -> i32 {
    crate::hook::unhook(h) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnhookWindowsHook(id: i32, f: usize) -> i32 {
    crate::hook::unhook_proc(id, f) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CallNextHookEx(h: u32, c: i32, wp: usize, lp: usize) -> usize {
    crate::hook::call_next(h, c, wp, lp)
}

/// CallMsgFilter(lpMsg, code): WH_MSGFILTER hooks see the message.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CallMsgFilterA(p: usize, code: i32) -> i32 {
    wnd::Msg::read(p).is_some_and(|m| crate::hook::filter(&m, code)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CallMsgFilterW(p: usize, code: i32) -> i32 {
    CallMsgFilterA(p, code)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWinEventHook(_a: u32, _b: u32, _m: usize, _f: usize, _p: u32, _t: u32, _fl: u32) -> usize {
    0x00ec_0002
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnhookWinEvent(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NotifyWinEvent(_e: u32, _h: u32, _o: i32, _c: i32) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AttachThreadInput(_a: u32, _b: u32, _on: i32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WaitForInputIdle(_p: u32, _t: u32) -> u32 {
    0
}

// ---- Painting ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn BeginPaint(h: u32, ps: usize) -> usize {
    let dc = wnd::begin_paint(hw(h), ps) as u32;
    if crate::tracing() {
        crate::pm::trace(format_args!("W32 BeginPaint {h:#x} -> {dc:#x} {:?}", if ps != 0 { read_rect(ps + 8) } else { None }));
    }
    crate::handle(dc)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EndPaint(_h: u32, ps: usize) -> i32 {
    if ps != 0 {
        gdi::end_paint(rd32(ps, 0) as u16);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDC(h: u32) -> usize {
    let dc = wnd::get_dc(if h == DESKTOP { 0 } else { hw(h) }) as u32;
    if crate::tracing() {
        crate::pm::trace(format_args!("W32 GetDC {h:#x} -> {dc:#x}"));
    }
    crate::handle(dc)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDCEx(h: u32, _r: u32, fl: u32) -> usize {
    // DCX_CACHE: not the window's own DC.
    if fl & 2 != 0 && h != 0 && h != DESKTOP {
        return crate::handle(wnd::cache_dc(hw(h)) as u32);
    }
    GetDC(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowDC(h: u32) -> usize {
    if h == 0 || h == DESKTOP || wnd(hw(h)).is_none() {
        return GetDC(h);
    }
    crate::handle(wnd::get_window_dc(hw(h)) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ReleaseDC(_h: u32, hdc: u32) -> i32 {
    if hdc > 0xffff {
        return 0;
    }
    gdi::release_dc(hdc as u16) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WindowFromDC(hdc: u32) -> usize {
    gdi::dc(hdc as u16).map_or(0, |d| crate::handle(wnd::hwnd_of(d.pmwnd) as u32))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InvalidateRect(h: u32, r: usize, _erase: i32) -> i32 {
    if crate::tracing() {
        crate::pm::trace(format_args!("W32 InvalidateRect {h:#x} {:?}", read_rect(r)));
    }
    if h == 0 || h == DESKTOP {
        // Every window for no window at all, whatever the rectangle.
        wnd::invalidate_screen(if h == 0 { None } else { read_rect(r) });
        return 1;
    }
    wnd::invalidate(hw(h), read_rect(r));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ValidateRect(h: u32, r: usize) -> i32 {
    if crate::tracing() {
        crate::pm::trace(format_args!("W32 ValidateRect {h:#x} {:?}", read_rect(r)));
    }
    wnd::validate(hw(h), read_rect(r));
    1
}

fn region_rects(r: u32) -> Option<Vec<[i32; 4]>> {
    if r == 0 { None } else { crate::region::rects(r as u16) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InvalidateRgn(h: u32, r: u32, _erase: i32) -> i32 {
    if crate::tracing() {
        crate::pm::trace(format_args!("W32 InvalidateRgn {h:#x} {:?}", region_rects(r)));
    }
    match region_rects(r) {
        Some(rs) => rs.into_iter().for_each(|q| wnd::invalidate(hw(h), Some(q))),
        None => wnd::invalidate(hw(h), None),
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ValidateRgn(h: u32, r: u32) -> i32 {
    match region_rects(r) {
        Some(rs) => rs.into_iter().for_each(|q| wnd::validate(hw(h), Some(q))),
        None => wnd::validate(hw(h), None),
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetUpdateRect(h: u32, r: usize, _erase: i32) -> i32 {
    match wnd::update_rect(hw(h)) {
        Some(u) => {
            write_rect(r, u);
            1
        }
        None => {
            write_rect(r, [0; 4]);
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetUpdateRgn(h: u32, r: u32, _erase: i32) -> i32 {
    let u = wnd::update_rect(hw(h));
    if crate::tracing() {
        crate::pm::trace(format_args!("W32 GetUpdateRgn {h:#x} -> {u:?}"));
    }
    crate::region::set(r as u16, u.map_or(Vec::new(), |q| alloc::vec![q])) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExcludeUpdateRgn(hdc: u32, h: u32) -> i32 {
    if let Some(r) = wnd::update_rect(hw(h)) {
        if let Some(d) = gdi::dc(hdc as u16) {
            let rc = gdi::pm_rect_dev(d, r);
            unsafe { GpiExcludeClipRectangle(d.hps, &rc) };
            d.clipped = true;
        }
    }
    2
}

/// RedrawWindow(hwnd, rect, rgn, flags): RDW_INVALIDATE 1, RDW_VALIDATE
/// 8, RDW_UPDATENOW 0x100, RDW_ERASENOW 0x200, RDW_ALLCHILDREN 0x80,
/// RDW_INTERNALPAINT 2 (a WM_PAINT with nothing invalid: how winit's
/// programs ask for their next picture), RDW_NOINTERNALPAINT 0x10.
#[unsafe(no_mangle)]
pub extern "stdcall" fn RedrawWindow(h: u32, r: usize, rgn: u32, fl: u32) -> i32 {
    if h == 0 || h == DESKTOP {
        // The desktop, with the windows on it (Vermin's bugs crawl over
        // all of them, and are wiped so).
        if fl & 1 != 0 {
            match (read_rect(r), region_rects(rgn)) {
                (Some(q), _) => wnd::invalidate_screen(Some(q)),
                (None, Some(rs)) => rs.into_iter().for_each(|q| wnd::invalidate_screen(Some(q))),
                _ => wnd::invalidate_screen(None),
            }
        }
        if fl & 0x300 != 0 {
            wnd::update_screen();
        }
        return 1;
    }
    for t in [hw(h)] {
        if fl & 1 != 0 {
            match (read_rect(r), region_rects(rgn)) {
                (Some(q), _) => wnd::invalidate(t, Some(q)),
                (None, Some(rs)) => rs.into_iter().for_each(|q| wnd::invalidate(t, Some(q))),
                _ => wnd::invalidate(t, None),
            }
            if fl & 0x80 != 0 {
                for c in wnd::descendants(t) {
                    wnd::invalidate(c, None);
                }
            }
        }
        if fl & 8 != 0 {
            wnd::validate(t, read_rect(r));
        }
        if fl & 0x12 != 0 {
            wnd::set_internal_paint(t, fl & 2 != 0);
        }
        if fl & 0x300 != 0 {
            UpdateWindow(t as u32);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScrollWindow(h: u32, dx: i32, dy: i32, r: usize, c: usize) -> i32 {
    wnd::scroll_window(hw(h), dx, dy, read_rect(r), read_rect(c), false);
    1
}

/// ScrollWindowEx(hwnd, dx, dy, scroll, clip, hrgnUpdate, lprcUpdate,
/// flags): SW_SCROLLCHILDREN 1, SW_INVALIDATE 2.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ScrollWindowEx(h: u32, dx: i32, dy: i32, r: usize, c: usize, _rgn: u32, up: usize, fl: u32) -> i32 {
    wnd::scroll_window(hw(h), dx, dy, read_rect(r), read_rect(c), fl & 1 != 0);
    if up != 0 {
        let (cx, cy) = wnd::client_size(hw(h));
        write_rect(up, [0, 0, cx, cy]);
    }
    2
}

/// ScrollDC(hdc, dx, dy, scroll, clip, hrgnUpdate, lprcUpdate): only
/// what can be seen moves. Where the pels would come from under another
/// window (the Office Assistant over Excel's sheet), or from a part not
/// painted yet, nothing is copied, and the update region has that too.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ScrollDC(hdc: u32, dx: i32, dy: i32, sr: usize, cr: usize, rgn: u32, up: usize) -> i32 {
    use crate::region::{combine, rect};
    const AND: u16 = 1;
    const OR: u16 = 2;
    const DIFF: u16 = 4;
    if crate::tracing() {
        crate::pm::trace(format_args!("W32 ScrollDC {hdc:#x} {dx},{dy} {:?} in {:?} rgn {rgn:#x} rect {up:#x}", read_rect(sr), read_rect(cr)));
    }
    let h = hdc as u16;
    let Some(d) = gdi::dc(h) else { return 0 };
    // All in device units.
    let (a, b) = (gdi::to_dev(d, 0, 0), gdi::to_dev(d, dx, dy));
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let (w, hh) = gdi::dc_size(h);
    let all = [0, 0, w, hh];
    let r = read_rect(sr).map_or(all, |r| gdi::dev_rect(d, r));
    let mut seen = read_rect(cr).map_or_else(|| rect(0, 0, w, hh), |c| {
        let c = gdi::dev_rect(d, c);
        rect(c[0], c[1], c[2], c[3])
    });
    if cr == 0 && sr != 0 {
        seen = rect(r[0], r[1], r[2], r[3]);
    }
    if let Some(v) = gdi::visible(h) {
        seen = combine(&seen, &v, AND);
    }
    let own = crate::region::clip_of(h);
    if let Some(c) = &own {
        seen = combine(&seen, c, AND);
    }
    let by = |v: &crate::region::Rects| -> crate::region::Rects { v.iter().map(|q| [q[0] + dx, q[1] + dy, q[2] + dx, q[3] + dy]).collect() };
    // What is seen of the source (the clip rectangle is the target's).
    let mut src = rect(r[0], r[1], r[2], r[3]);
    if let Some(v) = gdi::painted(h) {
        src = combine(&src, &v, AND);
    } else {
        src = combine(&src, &rect(0, 0, w, hh), AND);
    }
    let mut copy = combine(&by(&src), &seen, AND);
    if !copy.is_empty() && (dx, dy) != (0, 0) {
        let b = crate::region::bounds(&copy);
        let set = |v: Option<crate::region::Rects>| {
            let g = v.map_or(0, crate::region::new);
            crate::region::select_clip(h, g);
            if g != 0 {
                gdi::delete_object(g);
            }
        };
        set(Some(copy.clone()));
        // (One copy, clipped: the pieces may overlap each other's source.)
        let (p, q) = (gdi::to_log(d, b[0], b[1]), gdi::to_log(d, b[2], b[3]));
        let s = gdi::to_log(d, b[0] - dx, b[1] - dy);
        crate::gdi32::BitBlt(hdc, p.0, p.1, q.0 - p.0, q.1 - p.1, hdc, s.0, s.1, 0x00cc_0020);
        set(own);
        // A window above may have moved or changed its shape meanwhile
        // (the Assistant does with each picture): what came from there
        // is not good either.
        if let Some(v) = gdi::painted(h) {
            copy = combine(&copy, &by(&v), AND);
        }
    }
    let whole = rect(r[0], r[1], r[2], r[3]);
    let upd = combine(&combine(&combine(&whole, &by(&whole), OR), &seen, AND), &copy, DIFF);
    if up != 0 {
        let b = crate::region::bounds(&upd);
        let (p, q) = (gdi::to_log(d, b[0], b[1]), gdi::to_log(d, b[2], b[3]));
        write_rect(up, if upd.is_empty() { [0; 4] } else { [p.0, p.1, q.0, q.1] });
    }
    if rgn != 0 {
        crate::region::set(rgn as u16, upd);
    }
    1
}

fn draw_text(hdc: u32, s: usize, n: i32, r: usize, fmt: u32, wide: bool) -> i32 {
    crate::gdi32::drawing(hdc as u16, hdc as u16, || draw_text_(hdc, s, n, r, fmt, wide))
}

fn draw_text_(hdc: u32, s: usize, n: i32, r: usize, fmt: u32, wide: bool) -> i32 {
    let Some(rect) = read_rect(r) else { return 0 };
    let text = crate::gdi32::text_arg(s, n, wide);
    if crate::tracing() {
        crate::pm::trace(format_args!("W32 DrawText {fmt:#x} {:?} {:?}", rect, alloc::string::String::from_utf8_lossy(&text)));
    }
    crate::emf::draw_text(hdc as u16, &text, rect, (fmt & 0xffff) as u16);
    // DT_END_ELLIPSIS, DT_PATH_ELLIPSIS, DT_MODIFYSTRING and the others
    // above the 3.1 flags draw as plain text.
    let (h, out) = gdi::draw_text_bytes(hdc as u16, &text, rect, (fmt & 0xffff) as u16);
    if fmt & gdi::DT_CALCRECT as u32 != 0 {
        write_rect(r, out);
    }
    h
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawTextA(hdc: u32, s: usize, n: i32, r: usize, fmt: u32) -> i32 {
    draw_text(hdc, s, n, r, fmt, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawTextW(hdc: u32, s: usize, n: i32, r: usize, fmt: u32) -> i32 {
    draw_text(hdc, s, n, r, fmt, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawTextExA(hdc: u32, s: usize, n: i32, r: usize, fmt: u32, _p: usize) -> i32 {
    draw_text(hdc, s, n, r, fmt, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawTextExW(hdc: u32, s: usize, n: i32, r: usize, fmt: u32, _p: usize) -> i32 {
    draw_text(hdc, s, n, r, fmt, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FillRect(hdc: u32, r: usize, br: u32) -> i32 {
    if let Some(rc) = read_rect(r) { crate::emf::fill_rect(hdc as u16, rc, br as u16); }
    let hdc_ = hdc as u16;
    crate::gdi32::drawing(hdc_, hdc_, || {
        if let Some(r) = read_rect(r) {
            gdi::fill_rect(hdc as u16, r, br as u16);
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FrameRect(hdc: u32, r: usize, br: u32) -> i32 {
    if crate::tracing() {
        crate::trace(format_args!("W32 FrameRect {hdc:#x} {:?}", read_rect(r)));
    }
    if let Some(rc) = read_rect(r) { crate::emf::frame_rect(hdc as u16, rc, br as u16); }
    let hdc_ = hdc as u16;
    crate::gdi32::drawing(hdc_, hdc_, || {
        if let Some([l, t, rr, b]) = read_rect(r) {
            for e in [[l, t, rr, t + 1], [l, b - 1, rr, b], [l, t, l + 1, b], [rr - 1, t, rr, b]] {
                gdi::fill_rect(hdc as u16, e, br as u16);
            }
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InvertRect(hdc: u32, r: usize) -> i32 {
    if let Some(rc) = read_rect(r) { crate::emf::pat_blt(hdc as u16, rc[0], rc[1], rc[2] - rc[0], rc[3] - rc[1], 0x0055_0009); }
    let hdc_ = hdc as u16;
    crate::gdi32::drawing(hdc_, hdc_, || {
        if let Some(r) = read_rect(r) {
            gdi::invert(hdc as u16, r);
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawFocusRect(hdc: u32, r: usize) -> i32 {
    if crate::tracing() {
        crate::trace(format_args!("W32 DrawFocusRect {hdc:#x} {:?}", read_rect(r)));
    }
    let hdc_ = hdc as u16;
    crate::gdi32::drawing(hdc_, hdc_, || {
        if let Some(r) = read_rect(r) {
            gdi::focus_rect(hdc as u16, r);
        }
        1
    })
}

/// DrawEdge(hdc, rect, edge, flags): BDR_RAISEDOUTER 1, BDR_SUNKENOUTER
/// 2, BDR_RAISEDINNER 4, BDR_SUNKENINNER 8; BF_LEFT 1, BF_TOP 2,
/// BF_RIGHT 4, BF_BOTTOM 8, BF_MIDDLE 0x800, BF_ADJUST 0x2000, BF_FLAT
/// 0x4000, BF_MONO 0x8000.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawEdge(hdc: u32, r: usize, edge: u32, fl: u32) -> i32 {
    let hdc_ = hdc as u16;
    crate::gdi32::drawing(hdc_, hdc_, || {
        let Some(mut rc) = read_rect(r) else { return 0 };
        let h = hdc as u16;
        let c = |i| gdi::sys_color(i);
        let (light, face, shadow, dark) = (c(gdi::COLOR_BTNHIGHLIGHT), c(gdi::COLOR_BTNFACE), c(gdi::COLOR_BTNSHADOW), 0x000000);
        let ring = |outer: bool, rc: &mut [i32; 4]| {
            let (raised, sunken) = if outer { (edge & 1 != 0, edge & 2 != 0) } else { (edge & 4 != 0, edge & 8 != 0) };
            if !raised && !sunken {
                return;
            }
            let (tl, br) = if fl & 0x4000 != 0 {
                (shadow, shadow)
            } else if raised {
                if outer { (face, dark) } else { (light, shadow) }
            } else if outer {
                (shadow, light)
            } else {
                (dark, face)
            };
            let [l, t, rr, b] = *rc;
            if fl & 2 != 0 {
                gdi::fill(h, [l, t, rr, t + 1], tl);
            }
            if fl & 1 != 0 {
                gdi::fill(h, [l, t, l + 1, b], tl);
            }
            if fl & 8 != 0 {
                gdi::fill(h, [l, b - 1, rr, b], br);
            }
            if fl & 4 != 0 {
                gdi::fill(h, [rr - 1, t, rr, b], br);
            }
            *rc = [l + (fl & 1 != 0) as i32, t + (fl & 2 != 0) as i32, rr - (fl & 4 != 0) as i32, b - (fl & 8 != 0) as i32];
        };
        ring(true, &mut rc);
        ring(false, &mut rc);
        if fl & 0x800 != 0 {
            gdi::fill(h, rc, face);
        }
        if fl & 0x2000 != 0 {
            write_rect(r, rc);
        }
        1
    })
}

/// DrawFrameControl(hdc, rect, type, state): buttons (DFC_BUTTON 4:
/// push, check, radio), scroll arrows (DFC_SCROLL 3), caption buttons
/// (DFC_CAPTION 1), menu marks (DFC_MENU 2), drawn in the 3.1 style.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawFrameControl(hdc: u32, r: usize, ty: u32, st: u32) -> i32 {
    let hdc_ = hdc as u16;
    crate::gdi32::drawing(hdc_, hdc_, || {
        let Some(rc) = read_rect(r) else { return 0 };
        let h = hdc as u16;
        let pushed = st & 0x0200 != 0;
        let checked = st & 0x0400 != 0;
        match ty {
            // DFCS_BUTTONPUSH (0x10); DFCS_BUTTONCHECK is 0.
            4 if st & 0x10 != 0 => crate::scroll::raised(h, rc, pushed),
            4 => {
                gdi::fill(h, rc, 0xffffff);
                gdi::frame(h, rc, 0);
                if checked {
                    gdi::tick(h, rc, 0);
                }
            }
            3 => {
                crate::scroll::raised(h, rc, pushed);
                // DFCS_SCROLLUP, DOWN, LEFT, RIGHT, COMBOBOX (down);
                // DFCS_INACTIVE grey.
                let dir = match st & 0xff {
                    0 => b'u',
                    1 | 5 => b'd',
                    2 => b'l',
                    _ => b'r',
                };
                crate::scroll::triangle(h, rc, dir, if st & 0x100 != 0 { gdi::sys_color(gdi::COLOR_GRAYTEXT) } else { 0 });
            }
            1 => {
                crate::scroll::raised(h, rc, pushed);
                let dir = if st & 0xff == 2 { b'u' } else { b'd' };
                crate::scroll::triangle(h, rc, dir, 0);
            }
            _ => {
                if checked || st & 0xff == 1 {
                    crate::scroll::triangle(h, rc, b'r', 0);
                }
            }
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawIcon(hdc: u32, x: i32, y: i32, h: u32) -> i32 {
    let hdc_ = hdc as u16;
    crate::gdi32::drawing(hdc_, hdc_, || {
        crate::icon::draw(hdc as u16, x, y, h) as i32
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawIconEx(hdc: u32, x: i32, y: i32, h: u32, cx: i32, cy: i32, _step: u32, br: u32, fl: u32) -> i32 {
    if crate::tracing() {
        crate::trace(format_args!("W32 DrawIconEx {hdc:#x} {x},{y} {h:#x} {cx}x{cy} br {br:#x} fl {fl:#x}"));
    }
    let hdc_ = hdc as u16;
    // DI_DEFAULTSIZE (8): 32 x 32 where no size is given.
    let size = |v: i32| if v == 0 && fl & 8 != 0 { 32 } else { v };
    let (cx, cy) = (size(cx), size(cy));
    // No flags draw it all: Office's menu bar passes 0 for the document's
    // icon.
    let fl = if fl & 3 == 0 { 3 } else { fl };
    crate::gdi32::drawing(hdc_, hdc_, || {
        // The flicker-free brush: the background first.
        if br != 0 && let Some((w, ih)) = crate::icon::get(h).map(|i| (i.w, i.h)) {
            let (w, ih) = (if cx > 0 { cx } else { w }, if cy > 0 { cy } else { ih });
            gdi::fill_rect(hdc_, [x, y, x + w, y + ih], br as u16);
        }
        crate::icon::draw_ex(hdc_, x, y, h, cx, cy, fl) as i32
    })
}

/// GrayString(hdc, hbr, proc, data, n, x, y, cx, cy): the text (or what
/// the procedure draws) in the gray text colour.
fn gray_string(hdc: u32, p: usize, data: usize, n: i32, x: i32, y: i32, wide: bool) -> i32 {
    crate::gdi32::drawing(hdc as u16, hdc as u16, || gray_string_(hdc, p, data, n, x, y, wide))
}

fn gray_string_(hdc: u32, p: usize, data: usize, n: i32, x: i32, y: i32, wide: bool) -> i32 {
    let h = hdc as u16;
    let old = gdi::set_text_color(h, gdi::sys_color(gdi::COLOR_GRAYTEXT));
    let r = if p != 0 {
        crate::call4_3(p, hdc as usize, data, n as usize) != 0
    } else {
        let s = crate::gdi32::text_arg(data, if n > 0 { n } else { -1 }, wide);
        gdi::text_at(h, x, y, &s);
        true
    };
    gdi::set_text_color(h, old);
    r as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GrayStringA(hdc: u32, _br: u32, p: usize, d: usize, n: i32, x: i32, y: i32, _cx: i32, _cy: i32) -> i32 {
    gray_string(hdc, p, d, n, x, y, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GrayStringW(hdc: u32, _br: u32, p: usize, d: usize, n: i32, x: i32, y: i32, _cx: i32, _cy: i32) -> i32 {
    gray_string(hdc, p, d, n, x, y, true)
}

/// DrawState(hdc, hbr, proc, data, wData, x, y, cx, cy, flags):
/// DST_TEXT 1, DST_PREFIXTEXT 2, DST_ICON 3, DST_BITMAP 4; DSS_DISABLED
/// 0x20 grays it.
/// A picture as Windows draws it disabled: its dark pels in the shadow
/// colour, with a highlight down and to the right.
fn draw_embossed(h: u16, x: i32, y: i32, icon: bool, image: u32) {
    let Some((w, hh)) = (if icon { crate::icon::get(image).map(|i| (i.w, i.h)) } else { crate::bitmap::bitmap_of(image as u16).map(|b| (b.1, b.2)) }) else { return };
    let mem = crate::bitmap::create_memory_dc();
    let tmp = if icon { crate::gdi32::CreateCompatibleBitmap(h as u32, w, hh) as u16 } else { image as u16 };
    let old = crate::bitmap::select(mem, tmp);
    if icon {
        gdi::fill(mem, [0, 0, w, hh], 0xffffff);
        crate::icon::draw(mem, 0, 0, image);
    }
    let dark = |i: i32, j: i32| {
        let c = crate::gdi32::GetPixel(mem as u32, i, j);
        (c & 0xff) * 3 + (c >> 8 & 0xff) * 6 + (c >> 16 & 0xff) < 0xa0 * 10
    };
    // Runs of dark pels per row.
    let mut runs: Vec<(i32, i32, i32)> = Vec::new();
    for j in 0..hh {
        let mut i = 0;
        while i < w {
            let a = i;
            while i < w && dark(i, j) {
                i += 1;
            }
            if i > a {
                runs.push((a, i, j));
            }
            i += 1;
        }
    }
    for (o, c) in [(1, 0xffffff), (0, gdi::sys_color(gdi::COLOR_BTNSHADOW))] {
        for &(a, b, j) in &runs {
            gdi::fill(h, [x + a + o, y + j + o, x + b + o, y + j + o + 1], c);
        }
    }
    crate::bitmap::select(mem, old);
    crate::bitmap::deselect(mem);
    gdi::release_dc(mem);
    if icon {
        gdi::delete_object(tmp);
    }
}

pub fn draw_state(hdc: u32, p: usize, data: usize, wd: usize, x: i32, y: i32, cx: i32, cy: i32, fl: u32, wide: bool) -> i32 {
    let h = hdc as u16;
    let old = if fl & 0x20 != 0 { Some(gdi::set_text_color(h, gdi::sys_color(gdi::COLOR_GRAYTEXT))) } else { None };
    match fl & 0xf {
        1 | 2 => {
            let s = crate::gdi32::text_arg(data, if wd > 0 { wd as i32 } else { -1 }, wide);
            let f = if fl & 0xf == 1 { gdi::DT_NOPREFIX } else { 0 };
            gdi::draw_text_bytes(h, &s, [x, y, x + cx.max(1000), y + cy.max(100)], f | gdi::DT_SINGLELINE);
        }
        3 | 4 if fl & 0x20 != 0 => draw_embossed(h, x, y, fl & 0xf == 3, data as u32),
        3 => {
            crate::icon::draw(h, x, y, data as u32);
        }
        4 => {
            let mem = crate::bitmap::create_memory_dc();
            let b = data as u16;
            let (bw, bh) = crate::bitmap::bitmap_of(b).map_or((0, 0), |v| (v.1, v.2));
            crate::bitmap::select(mem, b);
            crate::bitmap::blit(h, x, y, if cx > 0 { cx } else { bw }, if cy > 0 { cy } else { bh }, mem, 0, 0, 0x00cc_0020);
            crate::bitmap::deselect(mem);
            gdi::release_dc(mem);
        }
        _ => {
            if p != 0 {
                crate::call4_5(p, hdc as usize, data, wd, cx as usize, cy as usize);
            }
        }
    }
    if let Some(c) = old {
        gdi::set_text_color(h, c);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawStateA(hdc: u32, _br: u32, p: usize, d: usize, wd: usize, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> i32 {
    draw_state(hdc, p, d, wd, x, y, cx, cy, fl, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawStateW(hdc: u32, _br: u32, p: usize, d: usize, wd: usize, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> i32 {
    draw_state(hdc, p, d, wd, x, y, cx, cy, fl, true)
}

fn tabbed(hdc: u32, x: i32, y: i32, s: usize, n: i32, nt: i32, tp: usize, origin: i32, draw: bool, wide: bool) -> u32 {
    let text = crate::gdi32::text_arg(s, n.max(0), wide);
    if !draw {
        let tabs: Vec<i32> = if tp == 0 { Vec::new() } else { (0..nt.max(0) as u32).map(|i| rd32(tp, (4 * i) as usize) as i32).collect() };
        return crate::draw::tabbed(hdc as u16, x, y, &text, &tabs, origin, false);
    }
    let tabs: Vec<i32> = if tp == 0 { Vec::new() } else { (0..nt.max(0) as u32).map(|i| rd32(tp, (4 * i) as usize) as i32).collect() };
    crate::gdi32::drawing(hdc as u16, hdc as u16, || crate::draw::tabbed(hdc as u16, x, y, &text, &tabs, origin, draw))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TabbedTextOutA(hdc: u32, x: i32, y: i32, s: usize, n: i32, nt: i32, tp: usize, o: i32) -> u32 {
    tabbed(hdc, x, y, s, n, nt, tp, o, true, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TabbedTextOutW(hdc: u32, x: i32, y: i32, s: usize, n: i32, nt: i32, tp: usize, o: i32) -> u32 {
    tabbed(hdc, x, y, s, n, nt, tp, o, true, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTabbedTextExtentA(hdc: u32, s: usize, n: i32, nt: i32, tp: usize) -> u32 {
    tabbed(hdc, 0, 0, s, n, nt, tp, 0, false, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTabbedTextExtentW(hdc: u32, s: usize, n: i32, nt: i32, tp: usize) -> u32 {
    tabbed(hdc, 0, 0, s, n, nt, tp, 0, false, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PaintDesktop(_hdc: u32) -> i32 {
    1
}

// ---- Rectangles ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetRect(r: usize, l: i32, t: i32, rr: i32, b: i32) -> i32 {
    write_rect(r, [l, t, rr, b]);
    (r != 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetRectEmpty(r: usize) -> i32 {
    write_rect(r, [0; 4]);
    (r != 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CopyRect(d: usize, s: usize) -> i32 {
    match read_rect(s) {
        Some(r) if d != 0 => {
            write_rect(d, r);
            1
        }
        _ => 0,
    }
}

fn empty(r: [i32; 4]) -> bool {
    r[2] <= r[0] || r[3] <= r[1]
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsRectEmpty(r: usize) -> i32 {
    read_rect(r).is_none_or(empty) as i32
}

#[cfg_attr(target_arch = "x86", unsafe(no_mangle))]
pub extern "stdcall" fn PtInRect(r: usize, x: i32, y: i32) -> i32 {
    read_rect(r).is_some_and(|r| x >= r[0] && x < r[2] && y >= r[1] && y < r[3]) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OffsetRect(p: usize, dx: i32, dy: i32) -> i32 {
    let Some(r) = read_rect(p) else { return 0 };
    write_rect(p, [r[0] + dx, r[1] + dy, r[2] + dx, r[3] + dy]);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InflateRect(p: usize, dx: i32, dy: i32) -> i32 {
    let Some(r) = read_rect(p) else { return 0 };
    write_rect(p, [r[0] - dx, r[1] - dy, r[2] + dx, r[3] + dy]);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IntersectRect(d: usize, a: usize, b: usize) -> i32 {
    let (Some(x), Some(y)) = (read_rect(a), read_rect(b)) else { return 0 };
    let r = [x[0].max(y[0]), x[1].max(y[1]), x[2].min(y[2]), x[3].min(y[3])];
    let r = if empty(r) { [0; 4] } else { r };
    write_rect(d, r);
    !empty(r) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnionRect(d: usize, a: usize, b: usize) -> i32 {
    let (Some(x), Some(y)) = (read_rect(a), read_rect(b)) else { return 0 };
    let r = if empty(x) {
        y
    } else if empty(y) {
        x
    } else {
        [x[0].min(y[0]), x[1].min(y[1]), x[2].max(y[2]), x[3].max(y[3])]
    };
    let r = if empty(r) { [0; 4] } else { r };
    write_rect(d, r);
    !empty(r) as i32
}

/// SubtractRect: `a` less `b` when that is a rectangle (b covers a whole
/// side of a), else `a`.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SubtractRect(d: usize, a: usize, b: usize) -> i32 {
    let (Some(mut x), Some(y)) = (read_rect(a), read_rect(b)) else { return 0 };
    if y[1] <= x[1] && y[3] >= x[3] {
        if y[0] <= x[0] && y[2] > x[0] {
            x[0] = y[2];
        } else if y[2] >= x[2] && y[0] < x[2] {
            x[2] = y[0];
        }
    }
    if y[0] <= x[0] && y[2] >= x[2] {
        if y[1] <= x[1] && y[3] > x[1] {
            x[1] = y[3];
        } else if y[3] >= x[3] && y[1] < x[3] {
            x[3] = y[1];
        }
    }
    let r = if empty(x) { [0; 4] } else { x };
    write_rect(d, r);
    !empty(r) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EqualRect(a: usize, b: usize) -> i32 {
    match (read_rect(a), read_rect(b)) {
        (Some(x), Some(y)) => (x == y) as i32,
        _ => 0,
    }
}

// ---- Timers ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetTimer(h: u32, id: usize, ms: u32, p: usize) -> usize {
    wnd::set_timer(hw(h), id, ms, p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn KillTimer(h: u32, id: usize) -> i32 {
    wnd::kill_timer(hw(h), id) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetCoalescableTimer(h: u32, id: usize, ms: u32, p: usize, _t: u32) -> usize {
    wnd::set_timer(hw(h), id, ms, p)
}

// ---- Keyboard and mouse ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKeyState(vk: i32) -> i16 {
    wnd::key_state(vk as u16) as i16
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetAsyncKeyState(vk: i32) -> i16 {
    wnd::async_key_state(vk as u16) as i16
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKeyboardState(p: *mut u8) -> i32 {
    if p.is_null() {
        return 0;
    }
    for vk in 0..256u16 {
        let s = wnd::key_state(vk);
        unsafe { *p.add(vk as usize) = (if s & 0x8000 != 0 { 0x80 } else { 0 }) | (s & 1) as u8 };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetKeyboardState(p: *const [u8; 256]) -> i32 {
    if p.is_null() {
        return 0;
    }
    wnd::set_key_states(unsafe { &*p });
    1
}

/// MapVirtualKey(code, type): MAPVK_VK_TO_VSC 0, MAPVK_VSC_TO_VK 1,
/// MAPVK_VK_TO_CHAR 2 (letters and digits).
#[unsafe(no_mangle)]
pub extern "stdcall" fn MapVirtualKeyA(code: u32, ty: u32) -> u32 {
    const ROWS: [(u8, &[u8]); 4] = [(0x02, b"1234567890"), (0x10, b"QWERTYUIOP"), (0x1e, b"ASDFGHJKL"), (0x2c, b"ZXCVBNM")];
    match ty {
        0 => {
            for (base, keys) in ROWS {
                if let Some(i) = keys.iter().position(|&k| k as u32 == code) {
                    return base as u32 + i as u32;
                }
            }
            match code {
                0x0d => 0x1c,
                0x20 => 0x39,
                0x1b => 0x01,
                0x08 => 0x0e,
                0x09 => 0x0f,
                0x10 => 0x2a,
                0x11 => 0x1d,
                0x12 => 0x38,
                0x70..=0x79 => 0x3b + code - 0x70,
                _ => 0,
            }
        }
        1 | 3 => {
            for (base, keys) in ROWS {
                if code >= base as u32 && ((code - base as u32) as usize) < keys.len() {
                    return keys[(code - base as u32) as usize] as u32;
                }
            }
            0
        }
        2 => {
            if (b'0' as u32..=b'9' as u32).contains(&code) || (b'A' as u32..=b'Z' as u32).contains(&code) || code == 0x20 {
                code
            } else {
                0
            }
        }
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MapVirtualKeyW(code: u32, ty: u32) -> u32 {
    MapVirtualKeyA(code, ty)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MapVirtualKeyExA(code: u32, ty: u32, _l: u32) -> u32 {
    MapVirtualKeyA(code, ty)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MapVirtualKeyExW(code: u32, ty: u32, _l: u32) -> u32 {
    MapVirtualKeyA(code, ty)
}

/// The US keyboard's punctuation keys: (virtual key, plain, shifted).
const OEM_KEYS: [(u8, u8, u8); 11] = [
    (0xba, b';', b':'),
    (0xbb, b'=', b'+'),
    (0xbc, b',', b'<'),
    (0xbd, b'-', b'_'),
    (0xbe, b'.', b'>'),
    (0xbf, b'/', b'?'),
    (0xc0, b'`', b'~'),
    (0xdb, b'[', b'{'),
    (0xdc, b'\\', b'|'),
    (0xdd, b']', b'}'),
    (0xde, b'\'', b'"'),
];
const SHIFTED_DIGITS: &[u8; 10] = b")!@#$%^&*(";

/// The character a virtual key types on a US keyboard, with Shift, Caps
/// Lock and Ctrl as given (Ctrl with a letter: its control character).
pub fn vk_char(vk: u32, shift: bool, caps: bool, ctrl: bool) -> Option<u8> {
    let vk = vk as u8;
    let c = match vk {
        b'A'..=b'Z' => {
            if ctrl {
                return Some(vk - b'A' + 1);
            }
            if shift != caps { vk } else { vk + 32 }
        }
        b'0'..=b'9' => if shift { SHIFTED_DIGITS[(vk - b'0') as usize] } else { vk },
        0x60..=0x69 => b'0' + vk - 0x60,
        0x6a => b'*',
        0x6b => b'+',
        0x6d => b'-',
        0x6e => b'.',
        0x6f => b'/',
        0x20 => b' ',
        0x0d => b'\r',
        0x08 => 8,
        0x09 => b'\t',
        0x1b => 27,
        _ => {
            let &(_, plain, shifted) = OEM_KEYS.iter().find(|k| k.0 == vk)?;
            match (ctrl, plain) {
                (true, b'[') => 27,
                (true, b'\\') => 28,
                (true, b']') => 29,
                (true, _) => return None,
                _ => if shift { shifted } else { plain },
            }
        }
    };
    Some(c)
}

/// ToAscii(virtual key, scan code, key state[256], out WORD, flags): the
/// character the key makes in that state (1), or none (0). Delphi's
/// editor key bindings (Code Insight's Ctrl+Space) turn keys into
/// characters with it.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ToAscii(vk: u32, scan: u32, state: usize, out: usize, _fl: u32) -> i32 {
    if scan & 0x8000 != 0 || out == 0 {
        return 0; // a release
    }
    let down = |k: usize| state != 0 && unsafe { *((state as usize + k) as *const u8) } & 0x80 != 0;
    let caps = state != 0 && unsafe { *((state as usize + 0x14) as *const u8) } & 1 != 0;
    let (shift, ctrl, alt) = (down(0x10), down(0x11), down(0x12));
    if alt && !ctrl {
        return 0;
    }
    match vk_char(vk, shift, caps, ctrl && !alt) {
        Some(c) => {
            unsafe { *(out as *mut u16) = c as u16 };
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ToAsciiEx(vk: u32, scan: u32, state: usize, out: usize, fl: u32, _hkl: u32) -> i32 {
    ToAscii(vk, scan, state, out, fl)
}

/// ToUnicode: as ToAscii, into a buffer of WCHARs.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ToUnicode(vk: u32, scan: u32, state: usize, out: usize, n: i32, fl: u32) -> i32 {
    if n < 1 {
        return 0;
    }
    let mut w = 0u16;
    let r = ToAscii(vk, scan, state, &mut w as *mut u16 as usize, fl);
    if r == 1 && out != 0 {
        unsafe { *(out as *mut u16) = w };
    }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ToUnicodeEx(vk: u32, scan: u32, state: usize, out: usize, n: i32, fl: u32, _hkl: u32) -> i32 {
    ToUnicode(vk, scan, state, out, n, fl)
}

/// VkKeyScan: the virtual key of a character, shift (1) in the high
/// byte.
#[unsafe(no_mangle)]
pub extern "stdcall" fn VkKeyScanA(c: u32) -> i16 {
    let c = c as u8;
    match c {
        b'a'..=b'z' => (c - 32) as i16,
        b'A'..=b'Z' => 0x100 | c as i16,
        b'0'..=b'9' | b' ' => c as i16,
        b'\r' => 0x0d,
        b'\t' => 0x09,
        8 => 0x08,
        27 => 0x1b,
        _ => {
            if let Some(i) = SHIFTED_DIGITS.iter().position(|&d| d == c) {
                return 0x100 | (b'0' + i as u8) as i16;
            }
            match OEM_KEYS.iter().find(|k| k.1 == c || k.2 == c) {
                Some(&(vk, plain, _)) => if c == plain { vk as i16 } else { 0x100 | vk as i16 },
                None => -1,
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VkKeyScanW(c: u32) -> i16 {
    if c < 0x80 { VkKeyScanA(c) } else { -1 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VkKeyScanExA(c: u32, _l: u32) -> i16 {
    VkKeyScanA(c)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VkKeyScanExW(c: u32, _l: u32) -> i16 {
    VkKeyScanW(c)
}

fn key_name(lp: usize, buf: usize, max: i32, wide: bool) -> i32 {
    let scan = (lp >> 16) & 0xff;
    let vk = MapVirtualKeyA(scan as u32, 1);
    let name: Vec<u8> = match scan {
        0x01 => b"Esc".to_vec(),
        0x0e => b"Backspace".to_vec(),
        0x0f => b"Tab".to_vec(),
        0x1c => b"Enter".to_vec(),
        0x1d => b"Ctrl".to_vec(),
        0x2a => b"Shift".to_vec(),
        0x38 => b"Alt".to_vec(),
        0x39 => b"Space".to_vec(),
        0x3b..=0x44 => alloc::format!("F{}", scan - 0x3a).into_bytes(),
        _ if vk != 0 => alloc::vec![vk as u8],
        _ => Vec::new(),
    };
    out_text(&name, buf, max, wide)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKeyNameTextA(lp: usize, b: usize, m: i32) -> i32 {
    key_name(lp, b, m, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKeyNameTextW(lp: usize, b: usize, m: i32) -> i32 {
    key_name(lp, b, m, true)
}

/// GetKeyboardLayout: US English (0x04090409).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKeyboardLayout(_t: u32) -> usize {
    0x0409_0409
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKeyboardLayoutList(n: i32, p: usize) -> i32 {
    if n > 0 && p != 0 {
        wr32(p, 0, 0x0409_0409);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKeyboardLayoutNameA(p: usize) -> i32 {
    crate::copy_out(b"00000409", p as *mut u8, 9);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKeyboardLayoutNameW(p: usize) -> i32 {
    crate::copy_out_w(&crate::to_wide(b"00000409"), p as *mut u16, 9);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ActivateKeyboardLayout(_h: u32, _f: u32) -> usize {
    0x0409_0409
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadKeyboardLayoutA(_n: usize, _f: u32) -> usize {
    0x0409_0409
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadKeyboardLayoutW(_n: usize, _f: u32) -> usize {
    0x0409_0409
}

/// GetKeyboardType: an enhanced 101/102-key keyboard, 12 function keys.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKeyboardType(i: i32) -> i32 {
    match i {
        0 => 4,
        2 => 12,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCursorPos(p: usize) -> i32 {
    let mut pt = PointL::default();
    unsafe { WinQueryPointerPos(HWND_DESKTOP, &mut pt) };
    let sy = wnd::screen_size().1;
    write_point(p, (pt.x, sy - 1 - pt.y));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPhysicalCursorPos(p: usize) -> i32 {
    GetCursorPos(p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetCursorPos(x: i32, y: i32) -> i32 {
    let sy = wnd::screen_size().1;
    unsafe { WinSetPointerPos(HWND_DESKTOP, x, sy - 1 - y) };
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetCursor(c: u32) -> usize {
    crate::handle(wnd::set_cursor(c))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCursor() -> usize {
    crate::handle(wnd::cursor())
}

/// ShowCursor: the display count (PM's pointer stays).
#[unsafe(no_mangle)]
pub extern "stdcall" fn ShowCursor(show: i32) -> i32 {
    static COUNT: crate::Global<i32> = crate::Global::new(0);
    let c = COUNT.get();
    *c += if show != 0 { 1 } else { -1 };
    *c
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ClipCursor(_r: usize) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClipCursor(r: usize) -> i32 {
    let (cx, cy) = wnd::screen_size();
    write_rect(r, [0, 0, cx, cy]);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDoubleClickTime() -> u32 {
    500
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDoubleClickTime(_t: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SwapMouseButton(_s: i32) -> i32 {
    0
}

/// TrackMouseEvent(TRACKMOUSEEVENT: size, TME_* flags, window, hover
/// time): WM_MOUSELEAVE when the pointer leaves the window's client area,
/// WM_MOUSEHOVER when it rests there.
#[unsafe(no_mangle)]
pub extern "stdcall" fn TrackMouseEvent(p: usize) -> i32 {
    const TME_QUERY: u32 = 0x4000_0000;
    if p == 0 || crate::rd32(p, 0) < crate::at(16, 24) as u32 {
        return crate::fail(87, 0);
    }
    let fl = crate::rd32(p, 4);
    if fl & TME_QUERY != 0 {
        let (fl, h, ms) = wnd::mouse_tracking();
        crate::wr32(p, 4, fl);
        crate::wrw(p, 8, h as usize);
        crate::wr32(p, crate::at(12, 16), ms);
        return 1;
    }
    let h = hw(crate::rd32(p, 8));
    if wnd(h).is_none() {
        return crate::fail(1400, 0);
    }
    wnd::track_mouse(h, fl, crate::rd32(p, crate::at(12, 16)));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn _TrackMouseEvent(p: usize) -> i32 {
    TrackMouseEvent(p)
}

#[cfg_attr(target_arch = "x86", unsafe(no_mangle))]
pub extern "stdcall" fn DragDetect(_h: u32, _x: i32, _y: i32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn keybd_event(_vk: u32, _scan: u32, _f: u32, _x: usize) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn mouse_event(_f: u32, _x: u32, _y: u32, _d: u32, _e: usize) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SendInput(_n: u32, _p: usize, _cb: i32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BlockInput(_b: i32) -> i32 {
    0
}

// ---- System metrics, colours, parameters ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSystemMetrics(i: i32) -> i32 {
    let r = wnd::system_metric(i);
    if crate::tracing() { crate::trace(format_args!("W32 GetSystemMetrics {i} -> {r}")); }
    r
}

/// GetSysColor: Windows 3.1's colours for 0-20; the later indexes
/// (COLOR_3DDKSHADOW 21, COLOR_3DLIGHT 22, COLOR_INFOTEXT 23,
/// COLOR_INFOBK 24, gradients 27, 28, hot light 26, menu 29/30).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSysColor(i: i32) -> u32 {
    match i {
        0..=20 => gdi::sys_color(i as u16),
        21 => 0x404040,
        22 => 0xe0e0e0,
        23 => 0x000000,
        24 => 0xe1ffff,
        26 => 0xff0000,
        27 => 0x800000,
        28 => 0x808080,
        29 => 0x800000,
        30 => 0xc0c0c0,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSysColorBrush(i: i32) -> usize {
    if (0..=20).contains(&i) {
        return crate::handle(gdi::sys_brush(i as u16) as u32);
    }
    crate::gdi32::CreateSolidBrush(GetSysColor(i))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetSysColors(_n: i32, _i: usize, _c: usize) -> i32 {
    1
}

/// NONCLIENTMETRICS's LOGFONTs: 8-point MS Sans Serif (A: 60 bytes, W:
/// 92).
fn put_logfont(p: usize, wide: bool, bold: bool) {
    unsafe { core::ptr::write_bytes(p as *mut u8, 0, if wide { 92 } else { 60 }) };
    wr32(p, 0, (-11i32) as u32);
    wr32(p, 16, if bold { 700 } else { 400 });
    let name = b"MS Sans Serif";
    if wide {
        crate::copy_out_w(&crate::to_wide(name), (p + 28) as *mut u16, 32);
    } else {
        crate::copy_out(name, (p + 28) as *mut u8, 32);
    }
}

fn spi(act: u32, param: u32, pv: usize, wide: bool) -> i32 {
    if crate::tracing() { crate::trace(format_args!("W32 SPI {act:#x} {param:#x} {pv:#x}")); }
    let put = |v: u32| {
        if pv != 0 {
            wr32(pv, 0, v);
        }
    };
    let q = |v| unsafe { WinQuerySysValue(HWND_DESKTOP, v) };
    match act {
        // SPI_GETBEEP, SPI_GETMOUSE (3 ints), SPI_GETBORDER
        1 => put(1),
        3 => {
            if pv != 0 {
                wr32(pv, 0, 6);
                wr32(pv, 4, 10);
                wr32(pv, 8, 1);
            }
        }
        5 => put(1),
        10 => put(31),
        13 | 24 => put(75),
        14 | 16 | 18 | 27 => put(0),
        22 => put(1),
        25 => put(1),
        // SPI_GETICONTITLELOGFONT
        31 => {
            if pv != 0 {
                put_logfont(pv, wide, false);
            }
        }
        // SPI_GETMINIMIZEDMETRICS: cbSize, iWidth, iHorzGap, iVertGap,
        // iArrange (ARW_BOTTOMLEFT | ARW_LEFT).
        43 => {
            if pv == 0 {
                return 0;
            }
            for (o, v) in [(4, wnd::system_metric(57)), (8, 2), (12, 2), (16, 0)] {
                wr32(pv, o, v as u32);
            }
        }
        // SPI_GETICONMETRICS: cbSize, iHorzSpacing, iVertSpacing,
        // iTitleWrap, lfFont (the icon title font).
        45 => {
            if pv == 0 {
                return 0;
            }
            for (o, v) in [(4, 75), (8, 75), (12, 1)] {
                wr32(pv, o, v);
            }
            put_logfont(pv + 16, wide, false);
        }
        // SPI_GETNONCLIENTMETRICS: cbSize, iBorderWidth, iScrollWidth,
        // iScrollHeight, iCaptionWidth, iCaptionHeight, lfCaptionFont,
        // iSmCaptionWidth, iSmCaptionHeight, lfSmCaptionFont,
        // iMenuWidth, iMenuHeight, lfMenuFont, lfStatusFont,
        // lfMessageFont.
        41 => {
            if pv == 0 {
                return 0;
            }
            let lf = if wide { 92 } else { 60 };
            let mut o = 4;
            for v in [1, q(SV_CXVSCROLL), q(SV_CYHSCROLL), q(SV_CYTITLEBAR), q(SV_CYTITLEBAR)] {
                wr32(pv, o, v as u32);
                o += 4;
            }
            put_logfont(pv + o, wide, true);
            o += lf;
            for v in [q(SV_CYTITLEBAR) - 4, q(SV_CYTITLEBAR) - 4] {
                wr32(pv, o, v as u32);
                o += 4;
            }
            put_logfont(pv + o, wide, true);
            o += lf;
            for v in [q(SV_CYMENU), q(SV_CYMENU)] {
                wr32(pv, o, v as u32);
                o += 4;
            }
            for _ in 0..3 {
                put_logfont(pv + o, wide, false);
                o += lf;
            }
        }
        // SPI_GETWORKAREA
        48 => {
            let (cx, cy) = wnd::screen_size();
            write_rect(pv, [0, 0, cx, cy]);
        }
        // SPI_GETHIGHCONTRAST, SPI_GETANIMATION...: none.
        66 | 72 => {
            if pv != 0 && rd32(pv, 0) >= 8 {
                wr32(pv, 4, 0);
            }
        }
        // SPI_SETDRAGFULLWINDOWS, SPI_GETDRAGFULLWINDOWS: PM's setting
        // (SV_FULLWINDOWDRAG).
        0x25 => return unsafe { WinSetSysValue(HWND_DESKTOP, 99, (param != 0) as i32) } as i32,
        0x26 => put((q(99) != 0) as u32),
        // SPI_GETKEYBOARDPREF, SPI_GETSCREENREADER, SPI_GETFONTSMOOTHING,
        // SPI_GETSHOWSOUNDS
        68 | 70 | 74 | 56 => put(0),
        // SPI_GETWHEELSCROLLLINES
        104 => put(3),
        // SPI_GETMENUSHOWDELAY
        106 => put(400),
        // The UI effects (SPI_GETMENUANIMATION, ...): off.
        0x1002..=0x101f | 0x103e => put(0),
        // SPI_GETFOCUSBORDERWIDTH/HEIGHT
        0x200e | 0x2010 => put(1),
        // SPI_GETCARETWIDTH
        0x2006 => put(1),
        _ => {
            let _ = param;
            put(0);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SystemParametersInfoA(a: u32, p: u32, pv: usize, _ini: u32) -> i32 {
    spi(a, p, pv, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SystemParametersInfoW(a: u32, p: u32, pv: usize, _ini: u32) -> i32 {
    spi(a, p, pv, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MessageBeep(t: u32) -> i32 {
    unsafe { WinAlarm(HWND_DESKTOP, if t == 0x10 { 1 } else if t == 0x30 { 0 } else { 2 }) };
    1
}

/// Words on the stack that may be return addresses into a program or its
/// DLLs (0x00401000 to 0x70000000), for a trace of who called.
#[inline(never)]
fn callers() -> alloc::string::String {
    let esp = crate::stack_pointer();
    let mut out = alloc::string::String::new();
    let mut n = 0;
    for i in 0..4096 {
        let a = esp + i * crate::W;
        // The stack's end: a page that is not there.
        if a & 0xfff == 0 {
            let (mut cb, mut fl) = (0x1000u32, 0u32);
            // PAG_COMMIT 0x10, PAG_READ 1.
            if unsafe { os2::DosQueryMem(a as *mut u8, &mut cb, &mut fl) } != 0 || fl & 0x11 != 0x11 {
                break;
            }
        }
        let w = unsafe { *(a as *const usize) };
        // (Not the stack's own addresses.)
        if (0x0040_1000..0x7000_0000).contains(&w) && w.abs_diff(esp) > 0x10_0000 {
            out.push_str(&alloc::format!(" {w:08x}"));
            n += 1;
            if n >= 240 {
                break;
            }
        }
    }
    out
}

fn message_box(h: u32, text: usize, cap: usize, ty: u32, wide: bool) -> i32 {
    let t = str_arg(text, wide).unwrap_or_default();
    let c = str_arg(cap, wide).unwrap_or_else(|| b"Error".to_vec());
    if crate::tracing() {
        crate::trace(format_args!("W32 MessageBox {:?}: {:?}", alloc::string::String::from_utf8_lossy(&c), alloc::string::String::from_utf8_lossy(&t)));
        // (Nine characters a word; a line of the log holds 500.)
        for l in callers().as_bytes().chunks(9 * 50) {
            crate::trace(format_args!("  from{}", core::str::from_utf8(l).unwrap_or("")));
        }
    }
    wnd::message_box(hw(h), &t, &c, ty) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MessageBoxA(h: u32, t: usize, c: usize, ty: u32) -> i32 {
    message_box(h, t, c, ty, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MessageBoxW(h: u32, t: usize, c: usize, ty: u32) -> i32 {
    message_box(h, t, c, ty, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MessageBoxExA(h: u32, t: usize, c: usize, ty: u32, _l: u32) -> i32 {
    message_box(h, t, c, ty, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MessageBoxExW(h: u32, t: usize, c: usize, ty: u32, _l: u32) -> i32 {
    message_box(h, t, c, ty, true)
}

/// MessageBoxIndirect: MSGBOXPARAMS (cbSize, hwndOwner, hInstance,
/// lpszText, lpszCaption, dwStyle, ...).
#[unsafe(no_mangle)]
pub extern "stdcall" fn MessageBoxIndirectA(p: usize) -> i32 {
    message_box(rd32(p, crate::W), crate::rdw(p, 3 * crate::W), crate::rdw(p, 4 * crate::W), rd32(p, 5 * crate::W), false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MessageBoxIndirectW(p: usize) -> i32 {
    message_box(rd32(p, crate::W), crate::rdw(p, 3 * crate::W), crate::rdw(p, 4 * crate::W), rd32(p, 5 * crate::W), true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MessageBoxTimeoutA(h: u32, t: usize, c: usize, ty: u32, _l: u32, _ms: u32) -> i32 {
    message_box(h, t, c, ty, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MessageBoxTimeoutW(h: u32, t: usize, c: usize, ty: u32, _l: u32, _ms: u32) -> i32 {
    message_box(h, t, c, ty, true)
}

// ---- Resources: strings, icons, cursors, bitmaps, images ----

fn load_string(hi: usize, id: u32, buf: usize, max: i32, wide: bool) -> i32 {
    let s = crate::res::string(hi, id);
    if wide && max == 0 {
        // A pointer to the string itself (read-only), its length.
        let Some(s) = s else { return 0 };
        crate::wrw(buf, 0, s.as_ptr() as usize);
        return s.len() as i32;
    }
    let Some(s) = s else {
        if buf != 0 && max > 0 {
            if wide { crate::copy_out_w(&[], buf as *mut u16, max) } else { crate::copy_out(&[], buf as *mut u8, max) };
        }
        return 0;
    };
    if wide { crate::copy_out_w(s, buf as *mut u16, max) as i32 } else { crate::copy_out(&crate::narrow(s), buf as *mut u8, max) as i32 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadStringA(hi: usize, id: u32, b: usize, m: i32) -> i32 {
    load_string(hi, id, b, m, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadStringW(hi: usize, id: u32, b: usize, m: i32) -> i32 {
    load_string(hi, id, b, m, true)
}

/// LoadIcon / LoadCursor: the program's resources, or the built-in
/// ones (IDI_*: their IDs are their handles; IDC_*: icon.rs).
fn load_icon(hi: usize, n: usize, cursor: bool, wide: bool) -> u32 {
    if n >> 16 == 0 && (hi == 0 || (32512..=32651).contains(&n)) {
        let n = n as u32 & 0xffff;
        return if cursor && (32512..=32651).contains(&n) { crate::icon::cursor_handle(n) } else { n };
    }
    let Some(name) = (unsafe { Name::of(n, wide) }) else { return 0 };
    match crate::icon::load(hi, &name, cursor, 32) {
        0 if cursor => crate::fail(1814, 0),
        0 => crate::fail(1814, 0),
        h => h as u32,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadIconA(hi: usize, n: usize) -> usize {
    crate::handle(load_icon(hi, n, false, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadIconW(hi: usize, n: usize) -> usize {
    crate::handle(load_icon(hi, n, false, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadCursorA(hi: usize, n: usize) -> usize {
    crate::handle(load_icon(hi, n, true, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadCursorW(hi: usize, n: usize) -> usize {
    crate::handle(load_icon(hi, n, true, true))
}

fn load_bitmap(hi: usize, n: usize, wide: bool) -> u32 {
    let Some(name) = (unsafe { Name::of(n, wide) }) else { return 0 };
    if hi == 0 {
        return match name {
            Name::Id(id) if id >= 32734 => crate::bitmap::system_bitmap(id) as u32,
            _ => 0,
        };
    }
    crate::res::find(hi, crate::res::RT_BITMAP, &name).map_or(0, |d| crate::bitmap::from_dib(d) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadBitmapA(hi: usize, n: usize) -> usize {
    crate::handle(load_bitmap(hi, n, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadBitmapW(hi: usize, n: usize) -> usize {
    crate::handle(load_bitmap(hi, n, true))
}

/// LoadImage(hinst, name, type, cx, cy, flags): IMAGE_BITMAP 0,
/// IMAGE_ICON 1, IMAGE_CURSOR 2, from the resources (LR_LOADFROMFILE
/// 0x10: a .bmp file).
fn load_image(hi: usize, n: usize, ty: u32, size: (i32, i32), fl: u32, wide: bool) -> u32 {
    if fl & 0x10 != 0 && ty == 0 {
        let Some(path) = str_arg(n, wide) else { return 0 };
        return bmp_file(&path);
    }
    if fl & 0x10 != 0 {
        let Some(path) = str_arg(n, wide) else { return 0 };
        return crate::emf::read_path(&path).map_or(0, |d| sized(crate::icon::from_file(&d) as u32, size));
    }
    match ty {
        0 => load_bitmap(hi, n, wide),
        1 | 2 => sized(load_icon(hi, n, ty == 2, wide), size),
        _ => 0,
    }
}

/// LoadImage's icon or cursor at the size asked for (0: as loaded), from
/// the nearest image of its group.
fn sized(h: u32, (cx, cy): (i32, i32)) -> u32 {
    let Some(i) = crate::icon::get(h) else { return h };
    if (cx <= 0 || cx == i.w) && (cy <= 0 || cy == i.h) {
        return h;
    }
    match crate::icon::resized(h, cx, cy, true) {
        0 => h,
        n => {
            crate::icon::destroy(h);
            n as u32
        }
    }
}

/// A .bmp file (BITMAPFILEHEADER, then a DIB) as a bitmap.
fn bmp_file(path: &[u8]) -> u32 {
    let z = crate::z(path);
    let mut f = 0u32;
    let mut action = 0;
    if unsafe { os2::DosOpen(z.as_ptr(), &mut f, &mut action, 0, 0, 0x0001, 0x0040, core::ptr::null_mut()) } != 0 {
        return 0;
    }
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut n = 0;
        if unsafe { os2::DosRead(f, buf.as_mut_ptr(), buf.len() as u32, &mut n) } != 0 || n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n as usize]);
    }
    unsafe { os2::DosClose(f) };
    if data.len() < 14 || &data[..2] != b"BM" {
        return 0;
    }
    crate::bitmap::from_dib(&data[14..]) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadImageA(hi: usize, n: usize, ty: u32, cx: i32, cy: i32, fl: u32) -> usize {
    crate::handle(load_image(hi, n, ty, (cx, cy), fl, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadImageW(hi: usize, n: usize, ty: u32, cx: i32, cy: i32, fl: u32) -> usize {
    crate::handle(load_image(hi, n, ty, (cx, cy), fl, true))
}

/// CopyImage: a bitmap is copied at its own size, an icon or cursor at
/// the size asked for (LR_COPYFROMRESOURCE 0x4000: from the nearest image
/// of its group). LR_COPYRETURNORG 4: the original if it has the size;
/// LR_COPYDELETEORG 8: the original goes.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CopyImage(h: u32, ty: u32, cx: i32, cy: i32, fl: u32) -> usize {
    if ty == 0 {
        return crate::handle(crate::bitmap::copy_bitmap(h as u16) as u32);
    }
    // A built-in one's ID is its handle.
    let Some(i) = crate::icon::get(h) else { return crate::handle(h) };
    if fl & 4 != 0 && (cx <= 0 || cx == i.w) && (cy <= 0 || cy == i.h) {
        return crate::handle(h);
    }
    let n = crate::icon::resized(h, cx, cy, fl & 0x4000 != 0) as u32;
    if n != 0 && fl & 8 != 0 {
        crate::icon::destroy(h);
    }
    crate::handle(n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DestroyIcon(h: u32) -> i32 {
    crate::icon::destroy(h);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DestroyCursor(h: u32) -> i32 {
    crate::icon::destroy(h);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CopyIcon(h: u32) -> usize {
    if crate::icon::get(h).is_none() { crate::handle(h) } else { crate::handle(crate::icon::resized(h, 0, 0, false) as u32) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateIcon(_hi: usize, w: i32, h: i32, planes: u32, bpp: u32, and: *const u8, xor: *const u8) -> usize {
    // (BYTEs: on x64 the rest of their registers is anything.)
    crate::handle(crate::icon::create(w, h, planes as u8 as u16, bpp as u8 as u16, and, xor) as u32)
}

/// CreateIconIndirect(ICONINFO: fIcon, xHotspot, yHotspot, hbmMask,
/// hbmColor).
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateIconIndirect(p: usize) -> usize {
    if p == 0 {
        return 0;
    }
    let (mask, color) = (rd32(p, crate::at(12, 16)) as u16, rd32(p, crate::at(16, 24)) as u16);
    // (What the program wrote into a DIB section's memory.)
    for b in [mask, color] {
        if crate::gdi32::section(b).is_some() {
            crate::gdi32::upload(b);
        }
    }
    let Some((_, w, h, _)) = crate::bitmap::bitmap_of(mask) else { return 0 };
    // A monochrome icon has the mask over the image in one bitmap.
    let (and, xor, hh) = if color == 0 {
        let a = crate::bitmap::new_bitmap(w, h / 2, 1);
        let x = crate::bitmap::new_bitmap(w, h / 2, 1);
        copy_part(mask, a, 0, w, h / 2);
        copy_part(mask, x, h / 2, w, h / 2);
        (a, x, h / 2)
    } else {
        (crate::bitmap::copy_bitmap(mask), crate::bitmap::copy_bitmap(color), h)
    };
    let cursor = rd32(p, 0) == 0;
    let hot = if cursor { (rd32(p, 4) as i32, rd32(p, 8) as i32) } else { (w / 2, hh / 2) };
    crate::handle(crate::icon::add(crate::icon::Icon { w, h: hh, hot, and, xor, cursor, pm: 0, res: None, small: 0 }) as u32)
}

fn copy_part(from: u16, to: u16, y: i32, w: i32, h: i32) {
    let (a, b) = (crate::bitmap::create_memory_dc(), crate::bitmap::create_memory_dc());
    crate::bitmap::select(a, from);
    crate::bitmap::select(b, to);
    crate::bitmap::blit(b, 0, 0, w, h, a, 0, y, 0x00cc_0020);
    crate::bitmap::deselect(a);
    crate::bitmap::deselect(b);
    gdi::release_dc(a);
    gdi::release_dc(b);
}

/// GetIconInfo: ICONINFO with copies of the mask and image.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetIconInfo(h: u32, p: usize) -> i32 {
    let h = if crate::icon::get(h).is_none() { crate::icon::system(h).map_or(h, |s| s as u32) } else { h };
    let Some(i) = crate::icon::get(h) else { return 0 };
    let (w, ih, hot, cursor, and, xor) = (i.w, i.h, i.hot, i.cursor, i.and, i.xor);
    let _ = (w, ih);
    wr32(p, 0, !cursor as u32);
    wr32(p, 4, hot.0 as u32);
    wr32(p, 8, hot.1 as u32);
    crate::wrw(p, crate::at(12, 16), crate::bitmap::copy_bitmap(and) as usize);
    crate::wrw(p, crate::at(16, 24), crate::bitmap::copy_bitmap(xor) as usize);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LookupIconIdFromDirectoryEx(p: usize, f: i32, _cx: i32, _cy: i32, _fl: u32) -> i32 {
    if p == 0 {
        return 0;
    }
    // A group's directory: 6 bytes, then 14-byte entries.
    let n = unsafe { (p as *const u16).add(2).read_unaligned() } as usize;
    let d = unsafe { core::slice::from_raw_parts(p as *const u8, 6 + 14 * n) };
    crate::icon::pick(d, f == 0, 32).map_or(0, |id| id as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateIconFromResourceEx(p: *const u8, n: u32, icon: i32, _v: u32, _cx: i32, _cy: i32, _fl: u32) -> usize {
    if p.is_null() {
        return 0;
    }
    let d = unsafe { core::slice::from_raw_parts(p, n as usize) };
    if icon != 0 {
        crate::handle(crate::icon::from_image(d, (0, 0), false) as u32)
    } else {
        let hot = (crate::res::w16(d, 0) as i32, crate::res::w16(d, 2) as i32);
        d.get(4..).map_or(0, |x| crate::handle(crate::icon::from_image(x, hot, true) as u32))
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateIconFromResource(p: *const u8, n: u32, icon: i32, v: u32) -> usize {
    CreateIconFromResourceEx(p, n, icon, v, 0, 0, 0)
}

// ---- Menus ----

fn menu_name(hi: usize, n: usize, wide: bool) -> u32 {
    unsafe { Name::of(n, wide) }.map_or(0, |n| crate::menu::load(hi, &n) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadMenuA(hi: usize, n: usize) -> usize {
    crate::handle(menu_name(hi, n, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadMenuW(hi: usize, n: usize) -> usize {
    crate::handle(menu_name(hi, n, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadMenuIndirectA(p: *const u8) -> usize {
    if p.is_null() {
        return 0;
    }
    crate::handle(crate::menu::from_template(unsafe { core::slice::from_raw_parts(p, 0x10000) }) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadMenuIndirectW(p: *const u8) -> usize {
    LoadMenuIndirectA(p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateMenu() -> usize {
    crate::handle(crate::menu::create(true) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreatePopupMenu() -> usize {
    crate::handle(crate::menu::create(false) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DestroyMenu(h: u32) -> i32 {
    let pm = crate::menu::pm_of(h as u16);
    if pm == 0 {
        return 0;
    }
    crate::menu::forget_tree(pm);
    unsafe { WinDestroyWindow(pm) };
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenu(h: u32) -> usize {
    wnd(hw(h)).map_or(0, |w| crate::handle(w.menu))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMenu(h: u32, m: u32) -> i32 {
    crate::menu::set_menu(hw(h), m) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSubMenu(h: u32, pos: i32) -> usize {
    let pm = crate::menu::pm_of(h as u16);
    let id = crate::menu::send(pm, crate::menu::MM_ITEMIDFROMPOSITION, pos as u32, 0);
    if pm == 0 || id == crate::menu::MIT_NONE {
        return 0;
    }
    crate::menu::query(pm, id as u16).map_or(0, |mi| if mi.sub != 0 { crate::handle(crate::menu::handle_of(mi.sub) as u32) } else { 0 })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSystemMenu(h: u32, revert: i32) -> usize {
    if revert != 0 {
        return 0;
    }
    crate::handle(crate::menu::system_menu(hw(h)) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawMenuBar(h: u32) -> i32 {
    crate::menu::draw_bar(hw(h));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AppendMenuA(h: u32, fl: u32, id: usize, t: usize) -> i32 {
    crate::menu::insert(h as u16, -1, fl as u16, id as u16, &crate::menu::item_text(fl, t, false)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AppendMenuW(h: u32, fl: u32, id: usize, t: usize) -> i32 {
    crate::menu::insert(h as u16, -1, fl as u16, id as u16, &crate::menu::item_text(fl, t, true)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InsertMenuA(h: u32, pos: u32, fl: u32, id: usize, t: usize) -> i32 {
    crate::menu::insert_menu(h as u16, pos, fl, id as u32, &crate::menu::item_text(fl, t, false)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InsertMenuW(h: u32, pos: u32, fl: u32, id: usize, t: usize) -> i32 {
    crate::menu::insert_menu(h as u16, pos, fl, id as u32, &crate::menu::item_text(fl, t, true)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ModifyMenuA(h: u32, pos: u32, fl: u32, id: usize, t: usize) -> i32 {
    crate::menu::modify_menu(h as u16, pos, fl, id as u32, &crate::menu::item_text(fl, t, false)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ModifyMenuW(h: u32, pos: u32, fl: u32, id: usize, t: usize) -> i32 {
    crate::menu::modify_menu(h as u16, pos, fl, id as u32, &crate::menu::item_text(fl, t, true)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RemoveMenu(h: u32, pos: u32, fl: u32) -> i32 {
    crate::menu::remove(h as u16, pos as u16, fl as u16, false) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteMenu(h: u32, pos: u32, fl: u32) -> i32 {
    crate::menu::remove(h as u16, pos as u16, fl as u16, true) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CheckMenuItem(h: u32, id: u32, fl: u32) -> u32 {
    crate::menu::set_attr(h as u16, id as u16, fl as u16, crate::menu::MIA_CHECKED, fl & crate::menu::MF_CHECKED as u32 != 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnableMenuItem(h: u32, id: u32, fl: u32) -> u32 {
    crate::menu::set_attr(h as u16, id as u16, fl as u16, crate::menu::MIA_DISABLED, fl & (crate::menu::MF_GRAYED | crate::menu::MF_DISABLED) as u32 != 0)
}

/// CheckMenuRadioItem(hmenu, first, last, check, flags).
#[unsafe(no_mangle)]
pub extern "stdcall" fn CheckMenuRadioItem(h: u32, first: u32, last: u32, check: u32, fl: u32) -> i32 {
    for i in first..=last {
        crate::menu::set_attr(h as u16, i as u16, fl as u16, crate::menu::MIA_CHECKED, i == check);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuItemCount(h: u32) -> i32 {
    let pm = crate::menu::pm_of(h as u16);
    if pm == 0 { -1 } else { crate::menu::send(pm, crate::menu::MM_QUERYITEMCOUNT, 0, 0) as i32 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuItemID(h: u32, pos: i32) -> u32 {
    let pm = crate::menu::pm_of(h as u16);
    let id = crate::menu::send(pm, crate::menu::MM_ITEMIDFROMPOSITION, pos as u32, 0);
    if pm == 0 || id == crate::menu::MIT_NONE || id >= 0xf800 { 0xffff_ffff } else { id }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuState(h: u32, id: u32, fl: u32) -> u32 {
    let pm = crate::menu::pm_of(h as u16);
    match crate::menu::item_id(pm, id as u16, fl as u16) {
        Some(i) => crate::menu::state(crate::menu::holder(pm, i).unwrap_or(pm), i),
        None => 0xffff_ffff,
    }
}

fn menu_string(h: u32, which: u32, buf: usize, max: i32, fl: u32, wide: bool) -> i32 {
    let pm = crate::menu::pm_of(h as u16);
    let Some(id) = crate::menu::item_id(pm, which as u16, fl as u16) else { return 0 };
    let owner = crate::menu::holder(pm, id).unwrap_or(pm);
    let mut b = [0u8; 256];
    crate::menu::send(owner, crate::menu::MM_QUERYITEMTEXT, crate::menu::mp(id as u32, 255), (b.as_mut_ptr() as usize) as u32);
    let t = crate::menu::win_text(unsafe { crate::cstr(b.as_ptr()) });
    if buf == 0 {
        return t.len() as i32;
    }
    out_text(&t, buf, max, wide)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuStringA(h: u32, id: u32, b: usize, m: i32, fl: u32) -> i32 {
    menu_string(h, id, b, m, fl, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuStringW(h: u32, id: u32, b: usize, m: i32, fl: u32) -> i32 {
    menu_string(h, id, b, m, fl, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuItemInfoA(h: u32, i: u32, pos: i32, p: usize) -> i32 {
    crate::menu::get_item_info(h as u16, i, pos != 0, p, false) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuItemInfoW(h: u32, i: u32, pos: i32, p: usize) -> i32 {
    crate::menu::get_item_info(h as u16, i, pos != 0, p, true) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMenuItemInfoA(h: u32, i: u32, pos: i32, p: usize) -> i32 {
    crate::menu::set_item_info(h as u16, i, pos != 0, p, false) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMenuItemInfoW(h: u32, i: u32, pos: i32, p: usize) -> i32 {
    crate::menu::set_item_info(h as u16, i, pos != 0, p, true) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InsertMenuItemA(h: u32, i: u32, pos: i32, p: usize) -> i32 {
    crate::menu::insert_item_info(h as u16, i, pos != 0, p, false) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InsertMenuItemW(h: u32, i: u32, pos: i32, p: usize) -> i32 {
    crate::menu::insert_item_info(h as u16, i, pos != 0, p, true) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsMenu(h: u32) -> i32 {
    (crate::menu::pm_of(h as u16) != 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HiliteMenuItem(_h: u32, _m: u32, _i: u32, _f: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMenuDefaultItem(_h: u32, _i: u32, _p: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuDefaultItem(_h: u32, _p: u32, _f: u32) -> u32 {
    0xffff_ffff
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuCheckMarkDimensions() -> u32 {
    0x000e_000e
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMenuItemBitmaps(_h: u32, _p: u32, _f: u32, _a: u32, _b: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMenuInfo(_h: u32, _p: usize) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuInfo(_h: u32, _p: usize) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMenuItemRect(_h: u32, _m: u32, _i: u32, r: usize) -> i32 {
    write_rect(r, [0; 4]);
    0
}

#[cfg_attr(target_arch = "x86", unsafe(no_mangle))]
pub extern "stdcall" fn MenuItemFromPoint(_h: u32, _m: u32, _x: i32, _y: i32) -> i32 {
    -1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EndMenu() -> i32 {
    crate::menu::end_menu();
    1
}

/// TrackPopupMenu(hmenu, flags, x, y, reserved, hwnd, rect):
/// TPM_RETURNCMD gives the command back.
#[unsafe(no_mangle)]
pub extern "stdcall" fn TrackPopupMenu(h: u32, fl: u32, x: i32, y: i32, _r: i32, hwnd: u32, _rc: usize) -> i32 {
    crate::menu::track_popup(h as u16, x, y, hw(hwnd), fl) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TrackPopupMenuEx(h: u32, fl: u32, x: i32, y: i32, hwnd: u32, _p: usize) -> i32 {
    crate::menu::track_popup(h as u16, x, y, hw(hwnd), fl) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadAcceleratorsA(hi: usize, n: usize) -> usize {
    unsafe { Name::a(n as *const u8) }.map_or(0, |n| crate::handle(crate::menu::load_accel(hi, &n)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadAcceleratorsW(hi: usize, n: usize) -> usize {
    unsafe { Name::w(n as *const u16) }.map_or(0, |n| crate::handle(crate::menu::load_accel(hi, &n)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateAcceleratorTableA(p: usize, n: i32) -> usize {
    crate::handle(crate::menu::create_accel(p, n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateAcceleratorTableW(p: usize, n: i32) -> usize {
    crate::handle(crate::menu::create_accel(p, n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CopyAcceleratorTableA(h: u32, p: usize, n: i32) -> i32 {
    crate::menu::copy_accel(h, p, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CopyAcceleratorTableW(h: u32, p: usize, n: i32) -> i32 {
    crate::menu::copy_accel(h, p, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DestroyAcceleratorTable(h: u32) -> i32 {
    crate::menu::destroy_accel(h) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TranslateAcceleratorA(h: u32, a: u32, p: usize) -> i32 {
    Msg::read(p).is_some_and(|m| crate::menu::translate_accel(hw(h), a, &m)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TranslateAcceleratorW(h: u32, a: u32, p: usize) -> i32 {
    TranslateAcceleratorA(h, a, p)
}

// ---- The caret ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateCaret(h: u32, bm: u32, cx: i32, cy: i32) -> i32 {
    crate::caret::create(hw(h), bm, cx, cy);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DestroyCaret() -> i32 {
    crate::caret::destroy();
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetCaretPos(x: i32, y: i32) -> i32 {
    crate::caret::set_pos(x, y);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCaretPos(p: usize) -> i32 {
    match crate::caret::CARET.get().as_ref() {
        Some(c) => {
            write_point(p, (c.x, c.y));
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ShowCaret(h: u32) -> i32 {
    crate::caret::show(hw(h), true);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HideCaret(h: u32) -> i32 {
    crate::caret::show(hw(h), false);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetCaretBlinkTime(ms: u32) -> i32 {
    *crate::caret::BLINK.get() = ms;
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCaretBlinkTime() -> u32 {
    *crate::caret::BLINK.get()
}

// ---- Scroll bars ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetScrollPos(h: u32, bar: i32, pos: i32, _rd: i32) -> i32 {
    crate::scroll::set_pos(hw(h), bar as u16, pos)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetScrollPos(h: u32, bar: i32) -> i32 {
    crate::scroll::get(hw(h), bar as u16).map_or(0, |b| b.2)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetScrollRange(h: u32, bar: i32, lo: i32, hi: i32, _rd: i32) -> i32 {
    crate::scroll::set_range(hw(h), bar as u16, lo, hi);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetScrollRange(h: u32, bar: i32, lo: usize, hi: usize) -> i32 {
    let (a, b) = crate::scroll::get(hw(h), bar as u16).map_or((0, 0), |b| (b.0, b.1));
    if lo != 0 {
        wr32(lo, 0, a as u32);
    }
    if hi != 0 {
        wr32(hi, 0, b as u32);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetScrollInfo(h: u32, bar: i32, si: usize, _rd: i32) -> i32 {
    crate::scroll::set_info(hw(h), bar as u16, si)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetScrollInfo(h: u32, bar: i32, si: usize) -> i32 {
    crate::scroll::get_info(hw(h), bar as u16, si) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ShowScrollBar(h: u32, bar: i32, show: i32) -> i32 {
    crate::scroll::show(hw(h), bar as u16, show != 0);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnableScrollBar(h: u32, bar: u32, fl: u32) -> i32 {
    crate::scroll::enable(hw(h), bar as u16, fl as u16) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetScrollBarInfo(_h: u32, _o: i32, _p: usize) -> i32 {
    0
}

// ---- Window stations, desktops and the rest ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetProcessWindowStation() -> usize {
    0x00ed_0001
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetThreadDesktop(_t: u32) -> usize {
    0x00ed_0002
}

/// GetUserObjectInformation(h, UOI_FLAGS 1 / UOI_NAME 2): WSF_VISIBLE
/// for the window station ("WinSta0"), "Default" for the desktop.
fn user_object(h: u32, i: u32, p: usize, n: u32, need: usize, wide: bool) -> i32 {
    match i {
        1 => {
            if n < 12 {
                return 0;
            }
            wr32(p, 0, 0);
            wr32(p, 4, 0);
            wr32(p, 8, 1);
            if need != 0 {
                wr32(need, 0, 12);
            }
            1
        }
        2 => {
            let name: &[u8] = if h == 0x00ed_0001 { b"WinSta0" } else { b"Default" };
            let len = (name.len() as u32 + 1) * if wide { 2 } else { 1 };
            if need != 0 {
                wr32(need, 0, len);
            }
            if n < len || p == 0 {
                return crate::fail(122, 0);
            }
            out_text(name, p, name.len() as i32 + 1, wide);
            1
        }
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetUserObjectInformationA(h: u32, i: u32, p: usize, n: u32, need: usize) -> i32 {
    user_object(h, i, p, n, need, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetUserObjectInformationW(h: u32, i: u32, p: usize, n: u32, need: usize) -> i32 {
    user_object(h, i, p, n, need, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenDesktopA(_n: usize, _f: u32, _i: i32, _a: u32) -> usize {
    0x00ed_0002
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenDesktopW(_n: usize, _f: u32, _i: i32, _a: u32) -> usize {
    0x00ed_0002
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenInputDesktop(_f: u32, _i: i32, _a: u32) -> usize {
    0x00ed_0002
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseDesktop(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseWindowStation(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadDesktop(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SwitchDesktop(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExitWindowsEx(f: u32, _r: u32) -> i32 {
    // rs2 is not shut down for a Windows program; a restart or a log off
    // does what the next logon would (W32ADV's Rs2RunLogon), so setups'
    // "after the restart" steps are done. EWX_SHUTDOWN, EWX_POWEROFF: no.
    const EWX_SHUTDOWN: u32 = 1;
    const EWX_REBOOT: u32 = 2;
    const EWX_POWEROFF: u32 = 8;
    if f & EWX_REBOOT == 0 && f & (EWX_SHUTDOWN | EWX_POWEROFF) != 0 {
        return 0;
    }
    let mut fail = [0u8; 32];
    let mut m = 0u32;
    let mut p = 0usize;
    unsafe {
        if os2::DosLoadModule(fail.as_mut_ptr(), 32, b"W32ADV\0".as_ptr(), &mut m) != 0 || os2::DosQueryProcAddr(m, 0, b"Rs2RunLogon\0".as_ptr(), &mut p) != 0 {
            return 0;
        }
        let run: extern "stdcall" fn() -> u32 = core::mem::transmute(p);
        run();
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsGUIThread(_c: i32) -> i32 {
    (crate::queue_of(crate::tid()).is_some_and(|q| q.hmq != 0)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetGUIThreadInfo(_t: u32, p: usize) -> i32 {
    if p == 0 {
        return 0;
    }
    crate::wrw(p, 8, GetActiveWindow());
    crate::wrw(p, crate::at(12, 16), GetFocus());
    crate::wrw(p, crate::at(16, 24), GetCapture());
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetProcessDPIAware() -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsProcessDPIAware() -> i32 {
    1
}

/// GetMonitorInfo(hmonitor, MONITORINFO(EX)): the screen.
#[unsafe(no_mangle)]
pub extern "stdcall" fn MonitorFromWindow(_h: u32, _f: u32) -> usize {
    0x00ee_0010
}

#[cfg_attr(target_arch = "x86", unsafe(no_mangle))]
pub extern "stdcall" fn MonitorFromPoint(_x: i32, _y: i32, _f: u32) -> u32 {
    0x00ee_0010
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MonitorFromRect(_r: usize, _f: u32) -> usize {
    0x00ee_0010
}

fn monitor_info(p: usize, wide: bool) -> i32 {
    if p == 0 {
        return 0;
    }
    let (cx, cy) = wnd::screen_size();
    write_rect(p + 4, [0, 0, cx, cy]);
    write_rect(p + 20, [0, 0, cx, cy]);
    wr32(p, 36, 1);
    if rd32(p, 0) >= 72 {
        out_text(b"\\\\.\\DISPLAY1", p + 40, 32, wide);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMonitorInfoA(_m: u32, p: usize) -> i32 {
    monitor_info(p, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMonitorInfoW(_m: u32, p: usize) -> i32 {
    monitor_info(p, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDisplayMonitors(hdc: u32, _r: usize, f: usize, lp: usize) -> i32 {
    let (cx, cy) = wnd::screen_size();
    let r = [0i32, 0, cx, cy];
    crate::call4(f, 0x00ee_0010, hdc as usize, r.as_ptr() as usize, lp);
    1
}

/// EnumDisplaySettings(device, mode, DEVMODE): the screen's mode
/// (dmBitsPerPel at 104, dmPelsWidth 108, dmPelsHeight 112,
/// dmDisplayFrequency 120 in DEVMODEA; 32 more for DEVMODEW's names).
fn display_settings(n: u32, p: usize, wide: bool) -> i32 {
    if n != 0xffff_ffff && n != 0xffff_fffe && n != 0 || p == 0 {
        return 0;
    }
    let o = if wide { 32 * 2 - 32 } else { 0 };
    let (cx, cy) = wnd::screen_size();
    wr32(p, o + 40, 0x0004_0000 | 0x0008_0000 | 0x0010_0000 | 0x0040_0000);
    wr32(p, o + 104, if crate::bitmap::display_bits() == 8 { 8 } else { 32 });
    wr32(p, o + 108, cx as u32);
    wr32(p, o + 112, cy as u32);
    wr32(p, o + 120, 60);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDisplaySettingsA(_d: usize, n: u32, p: usize) -> i32 {
    display_settings(n, p, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDisplaySettingsW(_d: usize, n: u32, p: usize) -> i32 {
    display_settings(n, p, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDisplaySettingsExA(_d: usize, n: u32, p: usize, _f: u32) -> i32 {
    display_settings(n, p, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDisplaySettingsExW(_d: usize, n: u32, p: usize, _f: u32) -> i32 {
    display_settings(n, p, true)
}

/// ChangeDisplaySettings: DISP_CHANGE_FAILED (-1) for a new mode.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeDisplaySettingsA(p: usize, _f: u32) -> i32 {
    if p == 0 { 0 } else { -1 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeDisplaySettingsW(p: usize, _f: u32) -> i32 {
    if p == 0 { 0 } else { -1 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDisplayDevicesA(_d: usize, n: u32, p: usize, _f: u32) -> i32 {
    if n != 0 || p == 0 {
        return 0;
    }
    crate::copy_out(b"\\\\.\\DISPLAY1", (p + 4) as *mut u8, 32);
    crate::copy_out(b"rs2 display", (p + 36) as *mut u8, 128);
    wr32(p, 164, 0x5);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumDisplayDevicesW(_d: usize, n: u32, p: usize, _f: u32) -> i32 {
    if n != 0 || p == 0 {
        return 0;
    }
    crate::copy_out_w(&crate::to_wide(b"\\\\.\\DISPLAY1"), (p + 4) as *mut u16, 32);
    crate::copy_out_w(&crate::to_wide(b"rs2 display"), (p + 68) as *mut u16, 128);
    wr32(p, 324, 0x5);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowContextHelpId(_h: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowContextHelpId(_h: u32, _i: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WinHelpA(h: u32, f: usize, c: u32, d: usize) -> i32 {
    crate::winhelp::win_help(h, f, c, d, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WinHelpW(h: u32, f: usize, c: u32, d: usize) -> i32 {
    crate::winhelp::win_help(h, f, c, d, true)
}

/// HHCTRL.OCX's HtmlHelpA (the loader maps HHCTRL to W32USER).
#[unsafe(no_mangle)]
pub extern "stdcall" fn HtmlHelpA(h: u32, f: u32, c: u32, d: u32) -> u32 {
    crate::winhelp::html_help(h, f as usize, c, d as usize, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HtmlHelpW(h: u32, f: u32, c: u32, d: u32) -> u32 {
    crate::winhelp::html_help(h, f as usize, c, d as usize, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterHotKey(_h: u32, _i: i32, _m: u32, _v: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterHotKey(_h: u32, _i: i32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetLayeredWindowAttributes(h: u32, k: u32, a: u8, f: u32) -> i32 {
    crate::user2::set_layered(h, k, a, f);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UpdateLayeredWindow(h: u32, d: u32, p: usize, s: usize, sd: u32, sp: usize, k: u32, b: usize, f: u32) -> i32 {
    crate::user2::update_layered(h, d, p, s, sd, sp, k, b, f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterDeviceNotificationA(_h: u32, _f: usize, _fl: u32) -> usize {
    0x00ee_0020
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterDeviceNotificationW(_h: u32, _f: usize, _fl: u32) -> usize {
    0x00ee_0020
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterDeviceNotification(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterRawInputDevices(p: usize, n: u32, s: u32) -> i32 {
    crate::user2::register_raw(p, n, s)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSystemMenuDummy() -> u32 {
    0
}

// ---- WINSPOOL (spool.rs) ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrintersA(flags: u32, _name: usize, level: u32, buf: usize, cb: u32, needed: usize, returned: usize) -> i32 {
    crate::spool::enum_printers(flags, level, buf, cb, needed, returned, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumPrintersW(flags: u32, _name: usize, level: u32, buf: usize, cb: u32, needed: usize, returned: usize) -> i32 {
    crate::spool::enum_printers(flags, level, buf, cb, needed, returned, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenPrinterA(name: usize, out: usize, _defaults: usize) -> i32 {
    crate::spool::open_printer(name, out, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenPrinterW(name: usize, out: usize, _defaults: usize) -> i32 {
    crate::spool::open_printer(name, out, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ClosePrinter(h: u32) -> i32 {
    crate::spool::close_printer(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterA(h: u32, level: u32, buf: usize, cb: u32, needed: usize) -> i32 {
    crate::spool::get_printer(h, level, buf, cb, needed, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterW(h: u32, level: u32, buf: usize, cb: u32, needed: usize) -> i32 {
    crate::spool::get_printer(h, level, buf, cb, needed, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDriverA(h: u32, env: usize, level: u32, buf: usize, cb: u32, needed: usize) -> i32 {
    let _ = env;
    crate::spool::get_printer_driver(h, level, buf, cb, needed, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPrinterDriverW(h: u32, env: usize, level: u32, buf: usize, cb: u32, needed: usize) -> i32 {
    let _ = env;
    crate::spool::get_printer_driver(h, level, buf, cb, needed, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDefaultPrinterA(buf: usize, size: usize) -> i32 {
    crate::spool::get_default_printer(buf, size, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDefaultPrinterW(buf: usize, size: usize) -> i32 {
    crate::spool::get_default_printer(buf, size, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DocumentPropertiesA(_hwnd: u32, h: u32, dev: usize, out: usize, inp: usize, mode: u32) -> i32 {
    crate::spool::document_properties(h, dev, out, inp, mode, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DocumentPropertiesW(_hwnd: u32, h: u32, dev: usize, out: usize, inp: usize, mode: u32) -> i32 {
    crate::spool::document_properties(h, dev, out, inp, mode, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeviceCapabilitiesA(dev: usize, _port: usize, cap: u32, out: usize, _dm: usize) -> i32 {
    crate::spool::device_capabilities(dev, cap as u16, out, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeviceCapabilitiesW(dev: usize, _port: usize, cap: u32, out: usize, _dm: usize) -> i32 {
    crate::spool::device_capabilities(dev, cap as u16, out, true)
}
