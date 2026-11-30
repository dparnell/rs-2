//! WGPUTEST.EXE: WebGPU on rs2 through wgpu (docs/GPU.md). wgpu's Vulkan
//! backend runs on VULKAN.DLL (Mesa's lavapipe). It asks for an adapter and
//! a device, runs a WGSL compute shader and renders a triangle into a
//! texture, reading both results back, then opens a PM window with a wgpu
//! surface (an OS/2 PM raw window handle, VK_RS2_pm_surface underneath)
//! and draws a spinning triangle there; the title bar counts frames per
//! second. /SELFTEST also reads the first frame in the window back and
//! closes it after a few frames; PASS/FAIL lines and "wgputest done: N
//! failure(s)" go to standard output. /V logs everything wgpu says.

use std::cell::RefCell;
use std::ffi::CStr;
use std::num::NonZeroU32;

use os2::*;
use rs2libc as _;
use std::println;

os2::app_type!(PM);

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static FAILURES: AtomicU32 = AtomicU32::new(0);

/// wgpu's messages (the log crate) on standard output: warnings and
/// errors, everything with WGPU_LOG=1.
struct Logger;

impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::max_level()
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            println!("[{} {}] {}", r.level(), r.target(), r.args());
        }
    }
    fn flush(&self) {}
}

fn check(what: &str, ok: bool) {
    println!("{}: {what}", if ok { "PASS" } else { "FAIL" });
    if !ok {
        FAILURES.fetch_add(1, Ordering::Relaxed);
    }
}

const COMPUTE: &str = r#"
@group(0) @binding(0) var<storage, read_write> data: array<u32>;

@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if (i < arrayLength(&data)) {
        data[i] = data[i] * data[i] + 1u;
    }
}
"#;

const SPIN: &str = r#"
struct Out {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec3<f32>,
};

@group(0) @binding(0) var<uniform> u: vec4<f32>; // angle, aspect

@vertex
fn vs(@builtin(vertex_index) i: u32) -> Out {
    var p = array<vec2<f32>, 3>(vec2(0.0, 0.7), vec2(0.6, -0.45), vec2(-0.6, -0.45));
    var c = array<vec3<f32>, 3>(vec3(1.0, 0.3, 0.2), vec3(0.2, 1.0, 0.3), vec3(0.3, 0.4, 1.0));
    let s = sin(u.x);
    let k = cos(u.x);
    var o: Out;
    o.pos = vec4((k * p[i].x - s * p[i].y) / u.y, s * p[i].x + k * p[i].y, 0.0, 1.0);
    o.color = c[i];
    return o;
}

@fragment
fn fs(o: Out) -> @location(0) vec4<f32> {
    return vec4(o.color, 1.0);
}
"#;

const DRAW: &str = r#"
struct Out {
    @builtin(position) pos: vec4<f32>,
    @location(0) color: vec3<f32>,
};

@vertex
fn vs(@builtin(vertex_index) i: u32) -> Out {
    var p = array<vec2<f32>, 3>(vec2(0.0, 0.8), vec2(0.8, -0.8), vec2(-0.8, -0.8));
    var c = array<vec3<f32>, 3>(vec3(1.0, 0.0, 0.0), vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 1.0));
    var o: Out;
    o.pos = vec4(p[i], 0.0, 1.0);
    o.color = c[i];
    return o;
}

@fragment
fn fs(o: Out) -> @location(0) vec4<f32> {
    return vec4(o.color, 1.0);
}
"#;

/// Waits for a buffer to map and returns its bytes.
fn read_buffer(device: &wgpu::Device, buf: &wgpu::Buffer) -> Vec<u8> {
    let slice = buf.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let ok = matches!(rx.recv(), Ok(Ok(())));
    check("buffer maps for reading", ok);
    if !ok {
        return Vec::new();
    }
    let v = match slice.get_mapped_range() {
        Ok(view) => view.to_vec(),
        Err(_) => {
            check("get_mapped_range", false);
            Vec::new()
        }
    };
    buf.unmap();
    v
}

fn compute(device: &wgpu::Device, queue: &wgpu::Queue) {
    let input: Vec<u32> = (0..256).collect();
    let bytes: Vec<u8> = input.iter().flat_map(|v| v.to_le_bytes()).collect();
    let storage = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("data"),
        size: bytes.len() as u64,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&storage, 0, &bytes);
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: bytes.len() as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("compute"),
        source: wgpu::ShaderSource::Wgsl(COMPUTE.into()),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("compute"),
        layout: None,
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: storage.as_entire_binding() }],
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(input.len().div_ceil(64) as u32, 1, 1);
    }
    enc.copy_buffer_to_buffer(&storage, 0, &readback, 0, bytes.len() as u64);
    queue.submit([enc.finish()]);
    let out = read_buffer(device, &readback);
    let got: Vec<u32> = out.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    let want: Vec<u32> = input.iter().map(|v| v * v + 1).collect();
    check("WGSL compute shader: data[i] = i*i + 1 for 256 values", got == want);
}

fn render(device: &wgpu::Device, queue: &wgpu::Queue) {
    const W: u32 = 64;
    const H: u32 = 64;
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("target"),
        size: wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("draw"),
        source: wgpu::ShaderSource::Wgsl(DRAW.into()),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("draw"),
        layout: None,
        vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let row = W * 4; // 256 bytes: COPY_BYTES_PER_ROW_ALIGNMENT
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pixels"),
        size: (row * H) as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.0, g: 0.0, b: 0.25, a: 1.0 }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_pipeline(&pipeline);
        pass.draw(0..3, 0..1);
    }
    enc.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(H) },
        },
        wgpu::Extent3d { width: W, height: H, depth_or_array_layers: 1 },
    );
    queue.submit([enc.finish()]);
    let px = read_buffer(device, &readback);
    if px.len() < (row * H) as usize {
        return;
    }
    let at = |x: u32, y: u32| {
        let i = (y * row + x * 4) as usize;
        [px[i], px[i + 1], px[i + 2]]
    };
    let mid = at(W / 2, H / 2);
    let corner = at(0, 0);
    println!("middle pixel RGB {mid:?}, corner {corner:?}");
    check("the triangle is drawn", mid.iter().map(|&v| v as u32).sum::<u32>() > 150);
    check("the clear colour is around it", corner == [0, 0, 64]);
}

// ---- The window ----

const CLASS: &CStr = c"WgpuTest";

/// What the window procedure draws with (PM calls it on the thread that
/// made the window).
struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    frame: HWND,
    start: std::time::Instant,
    frames: u32,
    fps_at: std::time::Instant,
    fps_frames: u32,
}

thread_local! {
    static GPU: RefCell<Option<Gpu>> = const { RefCell::new(None) };
}

static SELFTEST: AtomicBool = AtomicBool::new(false);

fn client_size(hwnd: HWND) -> (u32, u32) {
    let mut r = RECTL::default();
    unsafe { WinQueryWindowRect(hwnd, &mut r) };
    ((r.xRight - r.xLeft).max(1) as u32, (r.yTop - r.yBottom).max(1) as u32)
}

fn draw_frame(hwnd: HWND) {
    GPU.with_borrow_mut(|g| {
        let Some(g) = g else { return };
        let (w, h) = client_size(hwnd);
        if (w, h) != (g.config.width, g.config.height) {
            g.config.width = w;
            g.config.height = h;
            g.surface.configure(&g.device, &g.config);
        }
        let frame = match g.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(t) | wgpu::CurrentSurfaceTexture::Suboptimal(t) => t,
            _ => {
                g.surface.configure(&g.device, &g.config);
                return;
            }
        };
        let first = g.frames == 0 && SELFTEST.load(Ordering::Relaxed);
        let angle = if first { 0.0 } else { g.start.elapsed().as_secs_f32() };
        let u = [angle, w as f32 / h as f32, 0.0, 0.0];
        g.queue.write_buffer(&g.uniform, 0, &u.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        let view = frame.texture.create_view(&Default::default());
        let mut enc = g.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.03, g: 0.05, b: 0.12, a: 1.0 }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&g.pipeline);
            pass.set_bind_group(0, &g.bind, &[]);
            pass.draw(0..3, 0..1);
        }
        // The selftest reads the first frame back before it is shown.
        let row = (w * 4).div_ceil(256) * 256;
        let readback = first.then(|| {
            let b = g.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("frame"),
                size: (row * h) as u64,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            enc.copy_texture_to_buffer(
                frame.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer: &b,
                    layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
                },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            b
        });
        g.queue.submit([enc.finish()]);
        if let Some(b) = readback {
            let px = read_buffer(&g.device, &b);
            if px.len() >= (row * h) as usize {
                // The middle is the triangle, the top left corner the
                // clear colour.
                let i = ((h / 2) * row + (w / 2) * 4) as usize;
                let mid = &px[i..i + 3];
                let corner = &px[0..3];
                println!("window frame: middle {mid:?}, corner {corner:?} ({:?})", g.config.format);
                check("the window frame has the triangle", mid.iter().map(|&v| v as u32).sum::<u32>() > 150);
                // The clear colour as stored: sRGB-encoded for an sRGB
                // format, blue first for BGRA.
                let enc = |c: f32| {
                    let c = if g.config.format.is_srgb() {
                        if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
                    } else {
                        c
                    };
                    (c * 255.0).round() as i32
                };
                let (r, gr, b) = (enc(0.03), enc(0.05), enc(0.12));
                let want = match g.config.format {
                    wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb => [b, gr, r],
                    _ => [r, gr, b],
                };
                let close = corner.iter().zip(want).all(|(&v, w)| (v as i32 - w).abs() <= 2);
                check("and the clear colour around it", close);
            }
        }
        g.queue.present(frame);
        if first {
            check("get_current_texture, render, present", true);
        }
        g.frames += 1;
        g.fps_frames += 1;
        if g.fps_at.elapsed().as_millis() >= 1000 {
            let fps = g.fps_frames as f32 / g.fps_at.elapsed().as_secs_f32();
            let title = std::ffi::CString::new(format!("WebGPU on rs2 - {fps:.0} fps")).unwrap();
            unsafe { WinSetWindowText(g.frame, title.as_ptr() as PCSZ) };
            g.fps_at = std::time::Instant::now();
            g.fps_frames = 0;
        }
        if SELFTEST.load(Ordering::Relaxed) && g.frames == 10 {
            println!("10 frames in {} ms", g.start.elapsed().as_millis());
            unsafe { WinPostMsg(hwnd, WM_CLOSE, MPVOID, MPVOID) };
        }
    });
}

unsafe extern "C" fn client_proc(hwnd: HWND, msg: ULONG, mp1: MPARAM, mp2: MPARAM) -> MRESULT {
    match msg {
        WM_PAINT => {
            unsafe { WinEndPaint(WinBeginPaint(hwnd, 0, std::ptr::null_mut())) };
            draw_frame(hwnd);
            MRVOID
        }
        WM_TIMER => {
            draw_frame(hwnd);
            MRVOID
        }
        WM_ERASEBACKGROUND => 0 as MRESULT,
        _ => unsafe { WinDefWindowProc(hwnd, msg, mp1, mp2) },
    }
}

/// The window, a wgpu surface on it, and the message loop.
fn window(instance: &wgpu::Instance, adapter: &wgpu::Adapter, device: wgpu::Device, queue: wgpu::Queue) {
    unsafe {
        let hab = WinInitialize(0);
        let hmq = WinCreateMsgQueue(hab, 0);
        WinRegisterClass(hab, CLASS.as_ptr().cast(), Some(client_proc), CS_SIZEREDRAW, 0);
        let mut fl = FCF_TITLEBAR | FCF_SYSMENU | FCF_SIZEBORDER | FCF_MINMAX | FCF_TASKLIST;
        let mut client = 0;
        let frame = WinCreateStdWindow(HWND_DESKTOP, 0, &mut fl, CLASS.as_ptr().cast(), c"WebGPU on rs2".as_ptr().cast(), 0, 0, 1, &mut client);
        check("a PM window", frame != 0 && client != 0);
        WinSetWindowPos(frame, HWND_TOP, 300, 220, 420, 360, SWP_SIZE | SWP_MOVE | SWP_SHOW | SWP_ACTIVATE | SWP_ZORDER);

        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(raw_window_handle::Os2PmDisplayHandle::new().into()),
            raw_window_handle: raw_window_handle::Os2PmWindowHandle::new(NonZeroU32::new(client).unwrap()).into(),
        };
        let surface = instance.create_surface_unsafe(target);
        check("create_surface on the PM window", surface.is_ok());
        let Ok(surface) = surface else { return };
        let (w, h) = client_size(client);
        let config = surface.get_default_config(adapter, w, h);
        check("the surface supports the adapter", config.is_some());
        let Some(mut config) = config else { return };
        config.usage |= wgpu::TextureUsages::COPY_SRC;
        config.present_mode = wgpu::PresentMode::Fifo;
        surface.configure(&device, &config);

        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("spin"),
            source: wgpu::ShaderSource::Wgsl(SPIN.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spin"),
            layout: None,
            vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(config.format.into())],
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("angle"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() }],
        });
        let now = std::time::Instant::now();
        GPU.set(Some(Gpu {
            device,
            queue,
            surface,
            config,
            pipeline,
            uniform,
            bind,
            frame,
            start: now,
            frames: 0,
            fps_at: now,
            fps_frames: 0,
        }));
        WinStartTimer(hab, client, 1, 15);
        let mut q = QMSG::default();
        while WinGetMsg(hab, &mut q, 0, 0, 0) != 0 {
            WinDispatchMsg(hab, &mut q);
        }
        let frames = GPU.with_borrow(|g| g.as_ref().map_or(0, |g| g.frames));
        check("frames drawn in the window", frames >= 10 || !SELFTEST.load(Ordering::Relaxed));
        GPU.set(None);
        WinDestroyWindow(frame);
        WinDestroyMsgQueue(hmq);
        WinTerminate(hab);
    }
}

fn main() {
    SELFTEST.store(std::env::args().any(|a| a.eq_ignore_ascii_case("/selftest")), Ordering::Relaxed);
    let _ = log::set_logger(&Logger);
    log::set_max_level(if std::env::var_os("WGPU_LOG").is_some() || std::env::args().any(|a| a.eq_ignore_ascii_case("/v")) { log::LevelFilter::Trace } else { log::LevelFilter::Warn });
    let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
    desc.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(desc);
    let adapters = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
    check("an adapter (Vulkan backend)", !adapters.is_empty());
    for a in &adapters {
        let i = a.get_info();
        println!("adapter: {} ({:?}, {:?}, driver {} {})", i.name, i.backend, i.device_type, i.driver, i.driver_info);
    }
    let Some(adapter) = adapters.into_iter().next() else {
        println!("wgputest done: {} failure(s)", FAILURES.load(Ordering::Relaxed));
        std::process::exit(1);
    };
    let got = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()));
    check("request_device", got.is_ok());
    if let Ok((device, queue)) = got {
        compute(&device, &queue);
        render(&device, &queue);
        window(&instance, &adapter, device, queue);
    }
    let n = FAILURES.load(Ordering::Relaxed);
    println!("wgputest done: {n} failure(s)");
    std::process::exit((n != 0) as i32);
}
