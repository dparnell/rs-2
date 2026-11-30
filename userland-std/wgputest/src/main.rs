//! WGPUTEST.EXE: WebGPU on rs2 through wgpu (docs/GPU.md). wgpu's Vulkan
//! backend runs on VULKAN.DLL (Mesa's lavapipe). The test asks for an
//! adapter and a device, runs a WGSL compute shader and renders a triangle
//! into a texture, reading both results back, and prints PASS/FAIL lines
//! and "wgputest done: N failure(s)".

use rs2libc as _;

use std::sync::atomic::{AtomicU32, Ordering};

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

fn main() {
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
    }
    let n = FAILURES.load(Ordering::Relaxed);
    println!("wgputest done: {n} failure(s)");
    std::process::exit((n != 0) as i32);
}
