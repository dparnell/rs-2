//! PGLTEST.EXE: OS/2's OpenGL (OPENGL.DLL, docs/GPU.md "PGL") from a
//! 32-bit PM program, importing by IBM's ordinals as OS/2 programs do:
//! PGL's visuals, contexts and windows; GL drawing read back; display
//! lists; GLU's projection, quadrics and tessellator (whose callbacks
//! call GL again); the current context used from another thread;
//! single- and double-buffered windows; color index visuals. Each check
//! prints PASS or FAIL.
//! `PGLTEST /SELFTEST` exits with the number of failures; otherwise the
//! window stays until it is closed.

#![no_std]
#![no_main]
#![allow(non_snake_case)]

use core::ptr::null_mut;
use core::sync::atomic::{AtomicU32, Ordering};

use os2::*;

os2::entry!(main);

#[repr(C)]
#[derive(Default)]
struct QMsg {
    hwnd: u32,
    msg: u32,
    mp1: u32,
    mp2: u32,
    time: u32,
    x: i32,
    y: i32,
    reserved: u32,
}

/// PGL's VISUALCONFIG.
#[repr(C)]
struct VisualConfig {
    vid: u32,
    rgba: u32,
    red: i32,
    green: i32,
    blue: i32,
    alpha: i32,
    masks: [u32; 3],
    accum: [i32; 4],
    double_buffer: u32,
    stereo: u32,
    buffer_size: i32,
    depth: i32,
    stencil: i32,
    aux: i32,
    level: i32,
    reserved: u32,
    next: *const VisualConfig,
}

type WndProc = extern "C" fn(u32, u32, u32, u32) -> u32;

unsafe extern "C" {
    #[link_name = "PMWIN.763"]
    fn WinInitialize(fl: u32) -> u32;
    #[link_name = "PMWIN.716"]
    fn WinCreateMsgQueue(hab: u32, n: i32) -> u32;
    #[link_name = "PMWIN.726"]
    fn WinDestroyMsgQueue(hmq: u32) -> u32;
    #[link_name = "PMWIN.888"]
    fn WinTerminate(hab: u32) -> u32;
    #[link_name = "PMWIN.926"]
    fn WinRegisterClass(hab: u32, name: *const u8, proc_: WndProc, style: u32, words: u32) -> u32;
    #[link_name = "PMWIN.908"]
    fn WinCreateStdWindow(parent: u32, style: u32, fcf: *mut u32, class: *const u8, title: *const u8, cstyle: u32, hmod: u32, id: u32, client: *mut u32) -> u32;
    #[link_name = "PMWIN.875"]
    fn WinSetWindowPos(h: u32, behind: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> u32;
    #[link_name = "PMWIN.915"]
    fn WinGetMsg(hab: u32, q: *mut QMsg, h: u32, a: u32, b: u32) -> u32;
    #[link_name = "PMWIN.912"]
    fn WinDispatchMsg(hab: u32, q: *const QMsg) -> u32;
    #[link_name = "PMWIN.911"]
    fn WinDefWindowProc(h: u32, m: u32, a: u32, b: u32) -> u32;
    #[link_name = "PMWIN.728"]
    fn WinDestroyWindow(h: u32) -> u32;

    #[link_name = "OPENGL.1"]
    fn pglCreateContext(hab: u32, vc: *const VisualConfig, share: u32, direct: u32) -> u32;
    #[link_name = "OPENGL.2"]
    fn pglMakeCurrent(hab: u32, hgc: u32, hwnd: u32) -> u32;
    #[link_name = "OPENGL.3"]
    fn pglChooseConfig(hab: u32, attribs: *const i32) -> *const VisualConfig;
    #[link_name = "OPENGL.4"]
    fn pglQueryConfigs(hab: u32) -> *const *const VisualConfig;
    #[link_name = "OPENGL.5"]
    fn pglDestroyContext(hab: u32, hgc: u32) -> u32;
    #[link_name = "OPENGL.7"]
    fn pglIsIndirect(hab: u32, hgc: u32) -> i32;
    #[link_name = "OPENGL.8"]
    fn pglSelectColorIndexPalette(hab: u32, hpal: u32, hgc: u32) -> i32;
    #[link_name = "OPENGL.10"]
    fn pglGetCurrentContext(hab: u32) -> u32;
    #[link_name = "OPENGL.11"]
    fn pglGetCurrentWindow(hab: u32) -> u32;
    #[link_name = "OPENGL.14"]
    fn pglSwapBuffers(hab: u32, hwnd: u32);
    #[link_name = "OPENGL.15"]
    fn pglQueryCapability(hab: u32) -> i32;
    #[link_name = "OPENGL.16"]
    fn pglQueryVersion(hab: u32, major: *mut i32, minor: *mut i32);

    #[link_name = "OPENGL.9"]
    fn pglUseFont(hab: u32, hps: u32, fattrs: *const u8, lcid: i32, first: i32, count: i32, base: i32) -> u32;
    #[link_name = "OPENGL.17"]
    fn pglUsePMBitmapFont(hab: u32, id: i32, first: i32, count: i32, base: i32) -> u32;
    #[link_name = "OPENGL.18"]
    fn pglGrabFrontBitmap(hab: u32, phps: *mut u32, phbm: *mut u32) -> u32;
    #[link_name = "OPENGL.19"]
    fn pglReleaseFrontBitmap(hab: u32) -> u32;
    #[link_name = "OPENGL.26"]
    fn glCallLists(n: i32, ty: u32, lists: *const u8);
    #[link_name = "OPENGL.70"]
    fn glDeleteLists(list: u32, n: i32);
    #[link_name = "OPENGL.103"]
    fn glGenLists(n: i32) -> u32;
    #[link_name = "OPENGL.108"]
    fn glGetFloatv(name: u32, out: *mut f32);
    #[link_name = "OPENGL.144"]
    fn glIsList(list: u32) -> u8;
    #[link_name = "OPENGL.155"]
    fn glListBase(base: u32);
    #[link_name = "OPENGL.208"]
    fn glRasterPos2f(x: f32, y: f32);
    #[link_name = "OPENGL.31"]
    fn glClearIndex(c: f32);
    #[link_name = "OPENGL.74"]
    fn glDisable(cap: u32);
    #[link_name = "OPENGL.79"]
    fn glEnable(cap: u32);
    #[link_name = "OPENGL.97"]
    fn glFogf(name: u32, v: f32);
    #[link_name = "OPENGL.99"]
    fn glFogi(name: u32, v: i32);
    #[link_name = "OPENGL.109"]
    fn glGetIntegerv(name: u32, out: *mut i32);
    #[link_name = "OPENGL.138"]
    fn glIndexi(c: i32);
    #[link_name = "OPENGL.170"]
    fn glMaterialfv(face: u32, name: u32, v: *const f32);
    #[link_name = "OPENGL.311"]
    fn glVertex3f(x: f32, y: f32, z: f32);
    #[link_name = "PMGPI.594"]
    fn GpiCreatePalette(hab: u32, opts: u32, format: u32, n: u32, table: *const u32) -> u32;
    #[link_name = "PMGPI.577"]
    fn GpiDeletePalette(hpal: u32) -> u32;
    #[link_name = "PMGPI.592"]
    fn GpiCreateLogColorTable(hps: u32, opts: u32, format: i32, start: i32, n: i32, table: *const i32) -> u32;
    #[link_name = "PMWIN.757"]
    fn WinGetPS(h: u32) -> u32;
    #[link_name = "PMWIN.848"]
    fn WinReleasePS(hps: u32) -> u32;
    #[link_name = "PMGPI.476"]
    fn GpiQueryPel(hps: u32, p: *const [i32; 2]) -> i32;
    #[link_name = "PMGPI.573"]
    fn GpiQueryBitmapParameters(h: u32, p: *mut u16) -> u32;
    #[link_name = "PMGPI.371"]
    fn GpiDeleteBitmap(h: u32) -> u32;

    #[link_name = "OPENGL.22"]
    fn glBegin(mode: u32);
    #[link_name = "OPENGL.25"]
    fn glCallList(list: u32);
    #[link_name = "OPENGL.27"]
    fn glClear(mask: u32);
    #[link_name = "OPENGL.29"]
    fn glClearColor(r: f32, g: f32, b: f32, a: f32);
    #[link_name = "OPENGL.38"]
    fn glColor3f(r: f32, g: f32, b: f32);
    #[link_name = "OPENGL.80"]
    fn glEnd();
    #[link_name = "OPENGL.81"]
    fn glEndList();
    #[link_name = "OPENGL.95"]
    fn glFinish();
    #[link_name = "OPENGL.96"]
    fn glFlush();
    #[link_name = "OPENGL.107"]
    fn glGetError() -> u32;
    #[link_name = "OPENGL.121"]
    fn glGetString(name: u32) -> *const u8;
    #[link_name = "OPENGL.156"]
    fn glLoadIdentity();
    #[link_name = "OPENGL.173"]
    fn glMatrixMode(mode: u32);
    #[link_name = "OPENGL.176"]
    fn glNewList(list: u32, mode: u32);
    #[link_name = "OPENGL.187"]
    fn glOrtho(l: f64, r: f64, b: f64, t: f64, n: f64, f: f64);
    #[link_name = "OPENGL.231"]
    fn glReadPixels(x: i32, y: i32, w: i32, h: i32, format: u32, ty: u32, pixels: *mut u8);
    #[link_name = "OPENGL.303"]
    fn glVertex2f(x: f32, y: f32);
    #[link_name = "OPENGL.310"]
    fn glVertex3dv(v: *const f64);
    #[link_name = "OPENGL.325"]
    fn glViewport(x: i32, y: i32, w: i32, h: i32);

    #[link_name = "OPENGL.326"]
    fn gluErrorString(e: u32) -> *const u8;
    #[link_name = "OPENGL.331"]
    fn gluProject(x: f64, y: f64, z: f64, model: *const f64, proj: *const f64, view: *const i32, wx: *mut f64, wy: *mut f64, wz: *mut f64) -> i32;
    #[link_name = "OPENGL.336"]
    fn gluNewQuadric() -> u32;
    #[link_name = "OPENGL.337"]
    fn gluDeleteQuadric(q: u32);
    #[link_name = "OPENGL.343"]
    fn gluDisk(q: u32, inner: f64, outer: f64, slices: i32, loops: i32);
    #[link_name = "OPENGL.347"]
    fn gluNewTess() -> u32;
    #[link_name = "OPENGL.348"]
    fn gluTessCallback(t: u32, which: u32, f: usize);
    #[link_name = "OPENGL.349"]
    fn gluDeleteTess(t: u32);
    #[link_name = "OPENGL.350"]
    fn gluBeginPolygon(t: u32);
    #[link_name = "OPENGL.351"]
    fn gluEndPolygon(t: u32);
    #[link_name = "OPENGL.353"]
    fn gluTessVertex(t: u32, v: *const f64, data: *const f64);
}

const PGL_RGBA: i32 = 4;
const PGL_DOUBLEBUFFER: i32 = 5;
const PGL_DEPTH_SIZE: i32 = 12;
const GL_COLOR_BUFFER_BIT: u32 = 0x4000;
const GL_TRIANGLES: u32 = 4;
const GL_QUADS: u32 = 7;
const GL_PROJECTION: u32 = 0x1701;
const GL_MODELVIEW: u32 = 0x1700;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_COMPILE: u32 = 0x1300;
const GL_VERSION: u32 = 0x1F02;
const GL_CURRENT_RASTER_POSITION: u32 = 0x0B07;
const GL_RENDERER: u32 = 0x1F01;
const GLU_BEGIN: u32 = 100100;
const GLU_VERTEX: u32 = 100101;
const GLU_END: u32 = 100102;
const GLU_INVALID_ENUM: u32 = 100900;
const GL_INDEX_MODE: u32 = 0x0C30;
const GL_INDEX_BITS: u32 = 0x0D51;
const GL_CURRENT_INDEX: u32 = 0x0B01;
const GL_COLOR_INDEX: u32 = 0x1900;
const GL_FOG: u32 = 0x0B60;
const GL_FOG_INDEX: u32 = 0x0B61;
const GL_FOG_START: u32 = 0x0B63;
const GL_FOG_END: u32 = 0x0B64;
const GL_FOG_MODE: u32 = 0x0B65;
const GL_LINEAR: i32 = 0x2601;
const GL_LIGHTING: u32 = 0x0B50;
const GL_LIGHT0: u32 = 0x4000;
const GL_FRONT: u32 = 0x0404;
const GL_COLOR_INDEXES: u32 = 0x1603;

/// The windows' client size.
const SIZE: i32 = 64;

static FAILS: AtomicU32 = AtomicU32::new(0);

fn check(name: &str, ok: bool) {
    if ok {
        println!("PASS {name}");
    } else {
        FAILS.fetch_add(1, Ordering::Relaxed);
        println!("FAIL {name}");
    }
}

extern "C" fn client_proc(h: u32, m: u32, a: u32, b: u32) -> u32 {
    unsafe { WinDefWindowProc(h, m, a, b) }
}

/// A shown window of SIZE x SIZE pels: (frame, client).
fn window(hab: u32, title: &[u8], x: i32) -> (u32, u32) {
    let _ = hab;
    unsafe {
        let mut fcf = 1 | 2; // FCF_TITLEBAR | FCF_SYSMENU
        let mut client = 0;
        let frame = WinCreateStdWindow(1, 0, &mut fcf, c"PglTest".as_ptr().cast(), title.as_ptr(), 0, 0, 1, &mut client);
        // SWP_SIZE | SWP_MOVE | SWP_SHOW; the frame a little larger.
        WinSetWindowPos(frame, 0, x, 300, SIZE + 8, SIZE + 30, 0x1 | 0x2 | 0x8);
        WinSetWindowPos(client, 0, 4, 4, SIZE, SIZE, 0x1 | 0x2);
        (frame, client)
    }
}

/// The pixel at (x, y) as 0xRRGGBB.
fn pixel(x: i32, y: i32) -> u32 {
    let mut p = [0u8; 4];
    unsafe { glReadPixels(x, y, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, p.as_mut_ptr()) };
    (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32
}

fn near(c: u32, want: u32) -> bool {
    (0..3).all(|i| ((c >> (i * 8)) & 0xff).abs_diff((want >> (i * 8)) & 0xff) <= 8)
}

unsafe fn cstr(p: *const u8) -> &'static str {
    if p.is_null() {
        return "";
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    core::str::from_utf8(unsafe { core::slice::from_raw_parts(p, n) }).unwrap_or("")
}

/// A unit square's view: x and y from -1 to 1.
fn square_view() {
    unsafe {
        glViewport(0, 0, SIZE, SIZE);
        glMatrixMode(GL_PROJECTION);
        glLoadIdentity();
        glOrtho(-1.0, 1.0, -1.0, 1.0, -1.0, 1.0);
        glMatrixMode(GL_MODELVIEW);
        glLoadIdentity();
    }
}

static VERTICES: AtomicU32 = AtomicU32::new(0);

/// GLU_VERTEX: count, then glVertex3dv (OPENGL.DLL again, from inside
/// gluEndPolygon).
extern "C" fn tess_vertex(v: *const f64) {
    VERTICES.fetch_add(1, Ordering::Relaxed);
    unsafe { glVertex3dv(v) };
}

static THREAD_PIXEL: AtomicU32 = AtomicU32::new(0);

/// Another thread draws with the context made current on thread 1.
extern "C" fn other_thread(_: u32) {
    unsafe {
        glClearColor(0.0, 1.0, 0.0, 1.0);
        glClear(GL_COLOR_BUFFER_BIT);
        glFinish();
    }
    THREAD_PIXEL.store(pixel(SIZE / 2, SIZE / 2) | 0x100_0000, Ordering::Release);
}

fn tests(hab: u32) {
    unsafe {
        check("pglQueryCapability says OpenGL is there", pglQueryCapability(hab) != 0);
        let (mut major, mut minor) = (0, 0);
        pglQueryVersion(hab, &mut major, &mut minor);
        check("pglQueryVersion is 1.0 or later", major >= 1);

        let list = pglQueryConfigs(hab);
        let mut n = 0;
        let (mut rgba, mut ci) = (0, 0);
        while !list.is_null() && !(*list.add(n)).is_null() {
            if (**list.add(n)).rgba != 0 { rgba += 1 } else { ci += 1 }
            n += 1;
        }
        check("pglQueryConfigs lists RGBA and color index visuals", rgba > 0 && ci > 0);

        let index = [0i32];
        let vci = pglChooseConfig(hab, index.as_ptr());
        check("pglChooseConfig: a single-buffered color index visual",
              !vci.is_null() && (*vci).rgba == 0 && (*vci).buffer_size == 8 && (*vci).double_buffer == 0);
        let want = [PGL_RGBA, PGL_DOUBLEBUFFER, PGL_DEPTH_SIZE, 16, 0];
        let vc = pglChooseConfig(hab, want.as_ptr());
        check("pglChooseConfig: double-buffered RGBA with depth", !vc.is_null() && (*vc).double_buffer != 0 && (*vc).depth >= 16);
        let single = [PGL_RGBA, 0];
        let vc1 = pglChooseConfig(hab, single.as_ptr());
        check("pglChooseConfig: single-buffered RGBA without depth", !vc1.is_null() && (*vc1).double_buffer == 0 && (*vc1).depth == 0);
        if vc.is_null() || vc1.is_null() {
            return;
        }

        let (frame, client) = window(hab, b"PGL double\0", 100);
        let hgc = pglCreateContext(hab, vc, 0, 1);
        check("pglCreateContext", hgc != 0);
        check("pglMakeCurrent", pglMakeCurrent(hab, hgc, client) != 0);
        check("pglGetCurrentContext, pglGetCurrentWindow", pglGetCurrentContext(hab) == hgc && pglGetCurrentWindow(hab) == client);
        check("pglIsIndirect: direct", pglIsIndirect(hab, hgc) == 0);
        let version = cstr(glGetString(GL_VERSION));
        println!("GL_VERSION {version}, GL_RENDERER {}", cstr(glGetString(GL_RENDERER)));
        check("glGetString(GL_VERSION)", version.as_bytes().first().is_some_and(|c| c.is_ascii_digit()));

        square_view();
        glClearColor(0.0, 0.0, 1.0, 1.0);
        glClear(GL_COLOR_BUFFER_BIT);
        glColor3f(1.0, 0.0, 0.0);
        glBegin(GL_TRIANGLES);
        glVertex2f(-0.8, -0.8);
        glVertex2f(0.8, -0.8);
        glVertex2f(0.0, 0.8);
        glEnd();
        glFinish();
        check("glBegin/glEnd: a red triangle", near(pixel(SIZE / 2, SIZE / 2), 0xff0000));
        check("glClear: the background is blue", near(pixel(1, SIZE - 2), 0x0000ff));
        check("glGetError: no error", glGetError() == 0);

        glNewList(1, GL_COMPILE);
        glColor3f(0.0, 1.0, 0.0);
        glBegin(GL_QUADS);
        glVertex2f(-0.5, -0.5);
        glVertex2f(0.5, -0.5);
        glVertex2f(0.5, 0.5);
        glVertex2f(-0.5, 0.5);
        glEnd();
        glEndList();
        glClear(GL_COLOR_BUFFER_BIT);
        glCallList(1);
        glFinish();
        check("glNewList/glCallList: a green square", near(pixel(SIZE / 2, SIZE / 2), 0x00ff00) && near(pixel(2, 2), 0x0000ff));

        // GLU: projection, a quadric, the tessellator.
        let ident = [1.0f64, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let view = [0i32, 0, SIZE, SIZE];
        let (mut wx, mut wy, mut wz) = (0.0f64, 0.0f64, 0.0f64);
        let ok = gluProject(0.5, -0.5, 0.0, ident.as_ptr(), ident.as_ptr(), view.as_ptr(), &mut wx, &mut wy, &mut wz);
        check("gluProject", ok != 0 && wx == 48.0 && wy == 16.0 && wz == 0.5);
        check("gluErrorString", !cstr(gluErrorString(GLU_INVALID_ENUM)).is_empty());

        let q = gluNewQuadric();
        glClear(GL_COLOR_BUFFER_BIT);
        glColor3f(1.0, 1.0, 1.0);
        gluDisk(q, 0.0, 0.6, 24, 1);
        glFinish();
        check("gluNewQuadric/gluDisk: a white disc", q != 0 && near(pixel(SIZE / 2, SIZE / 2), 0xffffff) && near(pixel(2, 2), 0x0000ff));
        gluDeleteQuadric(q);

        // A concave polygon (an arrow pointing up): GLU calls back into
        // this program, which calls GL.
        let t = gluNewTess();
        gluTessCallback(t, GLU_BEGIN, glBegin as *const () as usize);
        gluTessCallback(t, GLU_VERTEX, tess_vertex as *const () as usize);
        gluTessCallback(t, GLU_END, glEnd as *const () as usize);
        let pts: [[f64; 3]; 7] =
            [[-0.2, -0.9, 0.0], [0.2, -0.9, 0.0], [0.2, 0.1, 0.0], [0.7, 0.1, 0.0], [0.0, 0.9, 0.0], [-0.7, 0.1, 0.0], [-0.2, 0.1, 0.0]];
        glClear(GL_COLOR_BUFFER_BIT);
        glColor3f(1.0, 1.0, 0.0);
        gluBeginPolygon(t);
        for p in &pts {
            gluTessVertex(t, p.as_ptr(), p.as_ptr());
        }
        gluEndPolygon(t);
        glFinish();
        gluDeleteTess(t);
        let s = SIZE / 2;
        // The shaft, the head, and beside the shaft (outside).
        let inside = near(pixel(s, s / 4), 0xffff00) && near(pixel(s, s + s / 2), 0xffff00);
        check("gluTessCallback: GLU calls the program, which calls GL", VERTICES.load(Ordering::Relaxed) >= 9 && inside);
        check("gluTessellator: a concave polygon", near(pixel(s / 4, s / 4), 0x0000ff));

        // Another thread uses the current context (PGL's is the process's).
        let mut tid = 0;
        DosCreateThread(&mut tid, other_thread, 0, 0, 0x10000);
        DosWaitThread(&mut tid, 0);
        let p = THREAD_PIXEL.load(Ordering::Acquire);
        check("another thread draws with the current context", p != 0 && near(p & 0xffffff, 0x00ff00));
        check("and the context comes back to thread 1", near(pixel(SIZE / 2, SIZE / 2), 0x00ff00));

        // pglUseFont: a PM font's glyphs as display lists.
        let mut fat = [0u8; 56];
        fat[0] = 56;
        fat[8..12].copy_from_slice(b"Helv");
        let base = glGenLists(96);
        check("pglUseFont", base != 0 && pglUseFont(hab, 0, fat.as_ptr(), 5, 32, 96, base as i32) != 0);
        check("pglUseFont: a list for each glyph", glIsList(base) != 0 && glIsList(base + 95) != 0);
        glClearColor(0.0, 0.0, 0.0, 1.0);
        glClear(GL_COLOR_BUFFER_BIT);
        glColor3f(1.0, 1.0, 1.0);
        let (mut p0, mut p1) = ([0f32; 4], [0f32; 4]);
        glRasterPos2f(-0.95, -0.3);
        glGetFloatv(GL_CURRENT_RASTER_POSITION, p0.as_mut_ptr());
        glListBase(base - 32);
        glCallLists(3, GL_UNSIGNED_BYTE, b"WMg".as_ptr());
        glGetFloatv(GL_CURRENT_RASTER_POSITION, p1.as_mut_ptr());
        glFinish();
        let mut img = [0u8; (SIZE * SIZE * 4) as usize];
        glReadPixels(0, 0, SIZE, SIZE, GL_RGBA, GL_UNSIGNED_BYTE, img.as_mut_ptr());
        let lit = img.chunks(4).filter(|p| p[0] > 128).count();
        check("pglUseFont: the text is drawn and the raster position moves on", p1[0] - p0[0] > 15.0 && lit > 20 && lit < 2000);
        let base2 = glGenLists(1);
        check("pglUsePMBitmapFont: the same font by its id", pglUsePMBitmapFont(hab, 5, 65, 1, base2 as i32) != 0 && glIsList(base2) != 0);
        glDeleteLists(base2, 1);

        // pglGrabFrontBitmap: what the window shows, as a bitmap.
        glClearColor(1.0, 0.0, 0.0, 1.0);
        glClear(GL_COLOR_BUFFER_BIT);
        pglSwapBuffers(hab, client);
        check("pglSwapBuffers", glGetError() == 0);
        let (mut hps, mut hbm) = (0u32, 0u32);
        let grabbed = pglGrabFrontBitmap(hab, &mut hps, &mut hbm) != 0;
        // BITMAPINFOHEADER: cbFix (12), then cx and cy as words.
        let mut bp = [0u16; 6];
        bp[0] = 12;
        let ok = grabbed && hps != 0 && hbm != 0 && GpiQueryBitmapParameters(hbm, bp.as_mut_ptr()) != 0;
        check("pglGrabFrontBitmap: the window's size", ok && bp[2] == SIZE as u16 && bp[3] == SIZE as u16);
        let pel = if ok { GpiQueryPel(hps, &[10, 10]) } else { -1 };
        if !near(pel as u32, 0xff0000) {
            println!("pglGrabFrontBitmap: pel {pel:#x}");
        }
        check("pglGrabFrontBitmap: what it shows", near(pel as u32, 0xff0000));
        check("pglReleaseFrontBitmap", pglReleaseFrontBitmap(hab) != 0);
        if hbm != 0 {
            GpiDeleteBitmap(hbm);
        }

        // A single-buffered window: drawing is shown at glFlush.
        let (frame1, client1) = window(hab, b"PGL single\0", 200);
        let hgc1 = pglCreateContext(hab, vc1, 0, 1);
        check("pglMakeCurrent: another window, single-buffered", hgc1 != 0 && pglMakeCurrent(hab, hgc1, client1) != 0);
        square_view();
        glClearColor(1.0, 0.0, 1.0, 1.0);
        glClear(GL_COLOR_BUFFER_BIT);
        glFlush();
        check("single-buffered: what was drawn stays after glFlush", near(pixel(SIZE / 2, SIZE / 2), 0xff00ff));
        glColor3f(0.0, 1.0, 1.0);
        glBegin(GL_TRIANGLES);
        glVertex2f(-0.8, -0.8);
        glVertex2f(0.8, -0.8);
        glVertex2f(0.0, 0.8);
        glEnd();
        glFlush();
        check("single-buffered: drawing adds to it", near(pixel(SIZE / 2, SIZE / 2), 0x00ffff) && near(pixel(1, SIZE - 2), 0xff00ff));

        check("pglMakeCurrent back to the first window", pglMakeCurrent(hab, hgc, client) != 0 && pglGetCurrentWindow(hab) == client);
        check("pglDestroyContext", pglDestroyContext(hab, hgc1) != 0);
        check("pglMakeCurrent(0) releases the context", pglMakeCurrent(hab, 0, 0) != 0 && pglGetCurrentContext(hab) == 0);
        check("pglDestroyContext", pglDestroyContext(hab, hgc) != 0);
        WinDestroyWindow(frame1);
        if !vci.is_null() {
            color_index(hab, vci);
        }
        let _ = frame;
        FRAME.store(frame, Ordering::Relaxed);
    }
}

/// The index at (x, y) of a color index window.
fn index_at(x: i32, y: i32) -> u8 {
    let mut p = [0u8; 4];
    unsafe { glReadPixels(x, y, 1, 1, GL_COLOR_INDEX, GL_UNSIGNED_BYTE, p.as_mut_ptr()) };
    p[0]
}

/// A color index window: its palette, glIndex and glClearIndex, fog and
/// lighting by index ramps, and what the window shows.
fn color_index(hab: u32, vci: *const VisualConfig) {
    unsafe {
        let (frame, client) = window(hab, b"PGL index\0", 300);
        let hgc = pglCreateContext(hab, vci, 0, 1);
        check("color index: pglCreateContext, pglMakeCurrent", hgc != 0 && pglMakeCurrent(hab, hgc, client) != 0);
        let mut pal = [0u32; 256];
        pal[3] = 0x0000ff;
        pal[5] = 0xff0000;
        for (i, p) in pal.iter_mut().enumerate().skip(16).take(16) {
            *p = ((i as u32 - 16) * 16) * 0x010101;
        }
        // LCOLF_CONSECRGB
        let hpal = GpiCreatePalette(hab, 0, 2, 256, pal.as_ptr());
        check("pglSelectColorIndexPalette", hpal != 0 && pglSelectColorIndexPalette(hab, hpal, hgc) != 0);
        let (mut mode, mut bits) = (0, 0);
        glGetIntegerv(GL_INDEX_MODE, &mut mode);
        glGetIntegerv(GL_INDEX_BITS, &mut bits);
        check("glGetIntegerv: GL_INDEX_MODE, 8 GL_INDEX_BITS", mode == 1 && bits == 8);

        square_view();
        glClearIndex(3.0);
        glClear(GL_COLOR_BUFFER_BIT);
        glIndexi(5);
        glBegin(GL_TRIANGLES);
        glVertex2f(-0.8, -0.8);
        glVertex2f(0.8, -0.8);
        glVertex2f(0.0, 0.8);
        glEnd();
        glFlush();
        let mut cur = 0;
        glGetIntegerv(GL_CURRENT_INDEX, &mut cur);
        check("glIndexi, glClearIndex: index 5 on 3", index_at(SIZE / 2, SIZE / 2) == 5 && index_at(1, SIZE - 2) == 3 && cur == 5);
        let hps = WinGetPS(client);
        GpiCreateLogColorTable(hps, 0, 3, 0, 0, core::ptr::null());
        let (a, b) = (GpiQueryPel(hps, &[SIZE / 2, SIZE / 2]), GpiQueryPel(hps, &[1, SIZE - 2]));
        WinReleasePS(hps);
        if !near(a as u32, 0xff0000) || !near(b as u32, 0x0000ff) {
            println!("color index window: {a:#x} {b:#x}");
        }
        check("color index: the window shows the palette's colors", near(a as u32, 0xff0000) && near(b as u32, 0x0000ff));

        // Linear fog, half way: 5 + (1 - 0.5) * 20.
        glEnable(GL_FOG);
        glFogi(GL_FOG_MODE, GL_LINEAR);
        glFogf(GL_FOG_START, 0.0);
        glFogf(GL_FOG_END, 2.0);
        glFogi(GL_FOG_INDEX, 20);
        glBegin(GL_QUADS);
        glVertex3f(-0.5, -0.5, 1.0);
        glVertex3f(0.5, -0.5, 1.0);
        glVertex3f(0.5, 0.5, 1.0);
        glVertex3f(-0.5, 0.5, 1.0);
        glEnd();
        glDisable(GL_FOG);
        let f = index_at(SIZE / 2, SIZE / 2);
        if f.abs_diff(15) > 1 {
            println!("fog: index {f}");
        }
        check("glFog: GL_FOG_INDEX moves the index along its ramp", f.abs_diff(15) <= 1);

        // Lit head-on: ambient 16 + diffuse (24 - 16) + specular (31 - 16),
        // no more than the specular index.
        let cix = [16.0f32, 24.0, 31.0];
        glMaterialfv(GL_FRONT, GL_COLOR_INDEXES, cix.as_ptr());
        glEnable(GL_LIGHTING);
        glEnable(GL_LIGHT0);
        glBegin(GL_QUADS);
        glVertex2f(-0.5, -0.5);
        glVertex2f(0.5, -0.5);
        glVertex2f(0.5, 0.5);
        glVertex2f(-0.5, 0.5);
        glEnd();
        glDisable(GL_LIGHTING);
        let l = index_at(SIZE / 2, SIZE / 2);
        if l != 31 {
            println!("lighting: index {l}");
        }
        check("lighting: GL_COLOR_INDEXES, up to the specular index", l == 31);
        check("color index: glGetError", glGetError() == 0);

        check("color index: pglDestroyContext", pglMakeCurrent(hab, 0, 0) != 0 && pglDestroyContext(hab, hgc) != 0);
        GpiDeletePalette(hpal);
        WinDestroyWindow(frame);
    }
}

static FRAME: AtomicU32 = AtomicU32::new(0);

fn main(s: &Startup) -> u32 {
    let selftest = s.args().split(|&b| b == b' ').any(|w| w.eq_ignore_ascii_case(b"/SELFTEST"));
    let hab = unsafe { WinInitialize(0) };
    let hmq = unsafe { WinCreateMsgQueue(hab, 0) };
    unsafe { WinRegisterClass(hab, c"PglTest".as_ptr().cast(), client_proc, 0, 0) };
    tests(hab);
    let f = FAILS.load(Ordering::Relaxed);
    println!("pgltest done: {f} failure(s)");
    unsafe {
        if !selftest {
            let mut q = QMsg::default();
            while WinGetMsg(hab, &mut q, 0, 0, 0) != 0 {
                WinDispatchMsg(hab, &q);
            }
        }
        let frame = FRAME.load(Ordering::Relaxed);
        if frame != 0 {
            WinDestroyWindow(frame);
        }
        WinDestroyMsgQueue(hmq);
        WinTerminate(hab);
    }
    let _ = null_mut::<u8>();
    f
}
