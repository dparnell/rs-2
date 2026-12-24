//! An OpenGL context for Servo to draw with, in a PM window or without one:
//! a framebuffer object in a context of rs2's EGL.DLL (Mesa), which keeps
//! the last picture for when the window is uncovered. Servo's own
//! SoftwareRenderingContext cannot draw in a window. WebGL's contexts are
//! surfman's (patches/surfman-0.14.0.patch), on the same EGL display; their
//! pictures become textures of this context through EGLImages.

use std::cell::{Cell, RefCell};
use std::ffi::{CStr, CString, c_char, c_void};
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::Arc;

use dpi::PhysicalSize;
use gleam::gl;
use image::RgbaImage;
use servo::{DeviceIntRect, RenderingContext};
use surfman::mesa_surfaceless::context::NativeContext;
use surfman::{Adapter, Connection, Device, Error, Surface, SurfaceTexture, WindowingApiError};

type Handle = *mut c_void;

/// EGL.DLL's functions that are used here.
struct Egl {
    module: Handle,
    get_proc_address: unsafe extern "C" fn(*const c_char) -> *const c_void,
    get_display: unsafe extern "C" fn(Handle) -> Handle,
    initialize: unsafe extern "C" fn(Handle, *mut i32, *mut i32) -> u32,
    bind_api: unsafe extern "C" fn(u32) -> u32,
    choose_config: unsafe extern "C" fn(Handle, *const i32, *mut Handle, i32, *mut i32) -> u32,
    create_context: unsafe extern "C" fn(Handle, Handle, Handle, *const i32) -> Handle,
    destroy_context: unsafe extern "C" fn(Handle, Handle) -> u32,
    make_current: unsafe extern "C" fn(Handle, Handle, Handle, Handle) -> u32,
    create_window_surface: unsafe extern "C" fn(Handle, Handle, usize, *const i32) -> Handle,
    destroy_surface: unsafe extern "C" fn(Handle, Handle) -> u32,
    swap_interval: unsafe extern "C" fn(Handle, i32) -> u32,
    swap_buffers: unsafe extern "C" fn(Handle, Handle) -> u32,
    get_error: unsafe extern "C" fn() -> i32,
}

const EGL_OPENGL_API: u32 = 0x30a2;
const EGL_NONE: i32 = 0x3038;

impl Egl {
    fn load() -> Result<Egl, String> {
        unsafe {
            let module = libc::dlopen(c"EGL".as_ptr(), libc::RTLD_NOW);
            if module.is_null() {
                return Err("EGL.DLL is not there".into());
            }
            let f = |name: &CStr| match libc::dlsym(module, name.as_ptr()) {
                p if p.is_null() => Err(format!("EGL.DLL has no {name:?}")),
                p => Ok(p),
            };
            use std::mem::transmute;
            Ok(Egl {
                module,
                get_proc_address: transmute(f(c"eglGetProcAddress")?),
                get_display: transmute(f(c"eglGetDisplay")?),
                initialize: transmute(f(c"eglInitialize")?),
                bind_api: transmute(f(c"eglBindAPI")?),
                choose_config: transmute(f(c"eglChooseConfig")?),
                create_context: transmute(f(c"eglCreateContext")?),
                destroy_context: transmute(f(c"eglDestroyContext")?),
                make_current: transmute(f(c"eglMakeCurrent")?),
                create_window_surface: transmute(f(c"eglCreateWindowSurface")?),
                destroy_surface: transmute(f(c"eglDestroySurface")?),
                swap_interval: transmute(f(c"eglSwapInterval")?),
                swap_buffers: transmute(f(c"eglSwapBuffers")?),
                get_error: transmute(f(c"eglGetError")?),
            })
        }
    }

    fn address(&self, name: &str) -> *const c_void {
        let Ok(name) = CString::new(name) else { return null_mut() };
        unsafe {
            match (self.get_proc_address)(name.as_ptr()) {
                p if p.is_null() => libc::dlsym(self.module, name.as_ptr()),
                p => p,
            }
        }
    }

    fn check(&self, what: &str, ok: bool) -> Result<(), String> {
        if ok { Ok(()) } else { Err(format!("{what}: EGL error {:#x}", unsafe { (self.get_error)() })) }
    }
}

/// A framebuffer object: color texture, depth and stencil.
struct Target {
    framebuffer: u32,
    texture: u32,
    depth: u32,
}

impl Target {
    fn new(gl: &dyn gl::Gl, size: PhysicalSize<u32>) -> Target {
        let (w, h) = (size.width as i32, size.height as i32);
        let t = Target { framebuffer: gl.gen_framebuffers(1)[0], texture: gl.gen_textures(1)[0], depth: gl.gen_renderbuffers(1)[0] };
        gl.bind_framebuffer(gl::FRAMEBUFFER, t.framebuffer);
        gl.bind_texture(gl::TEXTURE_2D, t.texture);
        gl.tex_image_2d(gl::TEXTURE_2D, 0, gl::RGBA8 as i32, w, h, 0, gl::RGBA, gl::UNSIGNED_BYTE, None);
        gl.tex_parameter_i(gl::TEXTURE_2D, gl::TEXTURE_MIN_FILTER, gl::NEAREST as i32);
        gl.tex_parameter_i(gl::TEXTURE_2D, gl::TEXTURE_MAG_FILTER, gl::NEAREST as i32);
        gl.framebuffer_texture_2d(gl::FRAMEBUFFER, gl::COLOR_ATTACHMENT0, gl::TEXTURE_2D, t.texture, 0);
        gl.bind_texture(gl::TEXTURE_2D, 0);
        gl.bind_renderbuffer(gl::RENDERBUFFER, t.depth);
        gl.renderbuffer_storage(gl::RENDERBUFFER, gl::DEPTH24_STENCIL8, w, h);
        gl.framebuffer_renderbuffer(gl::FRAMEBUFFER, gl::DEPTH_STENCIL_ATTACHMENT, gl::RENDERBUFFER, t.depth);
        gl.bind_renderbuffer(gl::RENDERBUFFER, 0);
        gl.disable(gl::SCISSOR_TEST);
        gl.clear_color(1.0, 1.0, 1.0, 1.0);
        gl.clear(gl::COLOR_BUFFER_BIT);
        t
    }

    fn delete(&self, gl: &dyn gl::Gl) {
        gl.delete_framebuffers(&[self.framebuffer]);
        gl.delete_textures(&[self.texture]);
        gl.delete_renderbuffers(&[self.depth]);
    }
}

pub struct Context {
    egl: Egl,
    display: Handle,
    context: Handle,
    /// The window's, or null.
    surface: Handle,
    gleam: Rc<dyn gl::Gl>,
    glow: Arc<glow::Context>,
    size: Cell<PhysicalSize<u32>>,
    target: RefCell<Target>,
    overlay: RefCell<Vec<Patch>>,
    webgl: Option<Webgl>,
}

/// What surfman needs to make WebGL's pictures textures of this context.
struct Webgl {
    device: Device,
    /// This context, as surfman sees it.
    context: RefCell<surfman::Context>,
}

impl Webgl {
    fn new(context: Handle, surface: Handle) -> Result<Webgl, Error> {
        let connection = Connection::new()?;
        let device = connection.create_device(&connection.create_adapter()?)?;
        let native = NativeContext { egl_context: context, egl_read_surface: surface, egl_draw_surface: surface };
        let context = unsafe { device.create_context_from_native_context(native)? };
        Ok(Webgl { device, context: RefCell::new(context) })
    }
}

/// A rectangle drawn over the picture when it is shown (not into it): x and
/// y of its top left corner, width and height, in pixels from the top left,
/// and its colour, 0xRRGGBB.
pub type Patch = [i32; 5];

impl Context {
    /// `window`: the PM window that `present` draws in, if any.
    pub fn new(size: PhysicalSize<u32>, window: Option<u32>) -> Result<Context, String> {
        let egl = Egl::load()?;
        unsafe {
            let display = (egl.get_display)(null_mut());
            let (mut major, mut minor) = (0, 0);
            egl.check("eglInitialize", !display.is_null() && (egl.initialize)(display, &mut major, &mut minor) != 0)?;
            egl.check("eglBindAPI", (egl.bind_api)(EGL_OPENGL_API) != 0)?;
            // EGL_SURFACE_TYPE: window or pbuffer, EGL_RENDERABLE_TYPE: OpenGL, 8 bits each.
            let wanted = [0x3033, if window.is_some() { 4 } else { 1 }, 0x3040, 8, 0x3024, 8, 0x3023, 8, 0x3022, 8, 0x3021, 8, EGL_NONE];
            let (mut config, mut n) = (null_mut(), 0);
            egl.check("eglChooseConfig", (egl.choose_config)(display, wanted.as_ptr(), &mut config, 1, &mut n) != 0 && n > 0)?;
            // OpenGL 3.2 core.
            let version = [0x3098, 3, 0x30fb, 2, 0x30fd, 1, EGL_NONE];
            let context = (egl.create_context)(display, config, null_mut(), version.as_ptr());
            egl.check("eglCreateContext", !context.is_null())?;
            let mut surface = null_mut();
            if let Some(w) = window {
                surface = (egl.create_window_surface)(display, config, w as usize, null_mut());
                egl.check("eglCreateWindowSurface", !surface.is_null())?;
            }
            egl.check("eglMakeCurrent", (egl.make_current)(display, surface, surface, context) != 0)?;
            (egl.swap_interval)(display, 0);
            let gleam = gl::GlFns::load_with(|name| egl.address(name));
            let glow = Arc::new(glow::Context::from_loader_function(|name| egl.address(name)));
            let target = Target::new(&*gleam, size);
            let status = gleam.check_frame_buffer_status(gl::FRAMEBUFFER);
            if status != gl::FRAMEBUFFER_COMPLETE {
                return Err(format!("incomplete framebuffer: {status:#x}"));
            }
            let webgl = match Webgl::new(context, surface) {
                Ok(w) => Some(w),
                Err(e) => {
                    log::warn!("no WebGL: {e:?}");
                    None
                }
            };
            let (size, target) = (Cell::new(size), RefCell::new(target));
            Ok(Context { egl, display, context, surface, gleam, glow, size, target, overlay: RefCell::default(), webgl })
        }
    }

    /// What is drawn over the picture from the next `present` on.
    pub fn set_overlay(&self, patches: Vec<Patch>) {
        *self.overlay.borrow_mut() = patches;
    }

    /// "OpenGL version on renderer".
    pub fn describe(&self) -> String {
        format!("OpenGL {} on {}", self.gleam.get_string(gl::VERSION), self.gleam.get_string(gl::RENDERER))
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        if self.make_current().is_ok() {
            self.target.borrow().delete(&*self.gleam);
        }
        if let Some(w) = &self.webgl {
            let _ = w.device.destroy_context(&mut w.context.borrow_mut());
        }
        unsafe {
            (self.egl.make_current)(self.display, null_mut(), null_mut(), null_mut());
            if !self.surface.is_null() {
                (self.egl.destroy_surface)(self.display, self.surface);
            }
            (self.egl.destroy_context)(self.display, self.context);
        }
    }
}

impl RenderingContext for Context {
    fn prepare_for_rendering(&self) {
        self.gleam.bind_framebuffer(gl::FRAMEBUFFER, self.target.borrow().framebuffer);
    }

    fn read_to_image(&self, r: DeviceIntRect) -> Option<RgbaImage> {
        let gl = &self.gleam;
        self.prepare_for_rendering();
        let mut pixels = gl.read_pixels(r.min.x, r.min.y, r.width(), r.height(), gl::RGBA, gl::UNSIGNED_BYTE);
        // OpenGL's first row is the lowest.
        let (stride, h) = (r.width() as usize * 4, r.height() as usize);
        for y in 0..h / 2 {
            let (top, bottom) = pixels.split_at_mut((h - y - 1) * stride);
            top[y * stride..(y + 1) * stride].swap_with_slice(&mut bottom[..stride]);
        }
        RgbaImage::from_raw(r.width() as u32, r.height() as u32, pixels)
    }

    fn size(&self) -> PhysicalSize<u32> {
        self.size.get()
    }

    fn resize(&self, size: PhysicalSize<u32>) {
        if self.size.replace(size) != size && self.make_current().is_ok() {
            let old = self.target.replace(Target::new(&*self.gleam, size));
            old.delete(&*self.gleam);
        }
    }

    fn present(&self) {
        if self.surface.is_null() || self.make_current().is_err() {
            return;
        }
        let gl = &self.gleam;
        let (w, h) = (self.size.get().width as i32, self.size.get().height as i32);
        gl.disable(gl::SCISSOR_TEST);
        gl.bind_framebuffer(gl::READ_FRAMEBUFFER, self.target.borrow().framebuffer);
        gl.bind_framebuffer(gl::DRAW_FRAMEBUFFER, 0);
        gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, gl::COLOR_BUFFER_BIT, gl::NEAREST);
        let overlay = self.overlay.borrow();
        if !overlay.is_empty() {
            gl.enable(gl::SCISSOR_TEST);
            for &[x, y, pw, ph, c] in overlay.iter() {
                if pw > 0 && ph > 0 {
                    // (OpenGL counts rows from the bottom.)
                    gl.scissor(x, h - y - ph, pw, ph);
                    gl.clear_color(((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0, 1.0);
                    gl.clear(gl::COLOR_BUFFER_BIT);
                }
            }
            gl.disable(gl::SCISSOR_TEST);
        }
        unsafe { (self.egl.swap_buffers)(self.display, self.surface) };
        self.prepare_for_rendering();
    }

    fn make_current(&self) -> Result<(), Error> {
        match unsafe { (self.egl.make_current)(self.display, self.surface, self.surface, self.context) } {
            0 => Err(Error::MakeCurrentFailed(WindowingApiError::Failed)),
            _ => Ok(()),
        }
    }

    fn gleam_gl_api(&self) -> Rc<dyn gl::Gl> {
        self.gleam.clone()
    }

    fn glow_gl_api(&self) -> Arc<glow::Context> {
        self.glow.clone()
    }

    fn create_texture(&self, surface: Surface) -> Option<(SurfaceTexture, u32, euclid::default::Size2D<i32>)> {
        let w = self.webgl.as_ref()?;
        let size = w.device.surface_info(&surface).size;
        let texture = w.device.create_surface_texture(&mut w.context.borrow_mut(), surface).ok()?;
        let name = w.device.surface_texture_object(&texture).map_or(0, |t| t.0.get());
        Some((texture, name, size))
    }

    fn destroy_texture(&self, texture: SurfaceTexture) -> Option<Surface> {
        let w = self.webgl.as_ref()?;
        w.device.destroy_surface_texture(&mut w.context.borrow_mut(), texture).map_err(|(e, _)| e).ok()
    }

    fn connection(&self) -> Option<Connection> {
        self.webgl.as_ref().map(|w| w.device.connection())
    }

    fn adapter(&self) -> Option<Adapter> {
        self.webgl.as_ref().map(|w| w.device.adapter())
    }
}
