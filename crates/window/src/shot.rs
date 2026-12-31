//! A picture of what egui draws, without a window: for `--shot`, the gallery and the tests.
//!
//! Drawn by the same wgpu as in the window, but into memory. Nothing in here knows `eframe` or `winit`, so no window can come up. A processor's own
//! drawing (WARP on Windows, lavapipe on Linux) goes before a graphics card: more alike between computers, and it takes nothing from what the user is doing.
//!
//! One device for the whole program, and one picture drawn at a time: with a device for each picture, tests side by side crashed inside WARP (6 of 25 runs).
//!
//! The caller brings the `Context`, with its fonts and style. What a frame asks of the system (copy, open a link) is dropped.

use anyhow::{Context as _, Result, anyhow, ensure};
use egui_wgpu::{RenderState, Renderer, RendererOptions, ScreenDescriptor, WgpuConfiguration, WgpuSetup, WgpuSetupCreateNew, wgpu};
use image::{ImageFormat, RgbaImage};
use std::{path::Path, sync::{Arc, Mutex, PoisonError, mpsc}, time::Duration};

/// So long for the drawing; a processor may need a while for a big picture.
const PATIENCE: Duration = Duration::from_secs(30);
/// Frames before the picture is taken: egui places some things only after it has seen their size, and fades others in.
const FRAMES: u32 = 4;

/// What picture to take. Sizes are in points.
#[derive(Clone, Debug, PartialEq)]
pub struct Shot {
    pub width: u32,
    pub height: u32,
    /// Pixels for each point, before the zoom of the `Context`.
    pub scale: f32,
    /// The clock of the picture in seconds, what `ctx.input(|i| i.time)` says. The frames before it are a second apart.
    pub time: f64,
}

impl Default for Shot {
    fn default() -> Self { Self { width: 1280, height: 800, scale: 1.0, time: 0.0 } }
}

/// Takes the picture and saves it as a PNG, over an older one.
pub fn save(shot: &Shot, ctx: &egui::Context, file: &Path, draw: impl FnMut(&egui::Context)) -> Result<()> {
    take(shot, ctx, draw)?.save_with_format(file, ImageFormat::Png).with_context(|| format!("the picture can't be saved as {}", file.display()))
}

/// Takes the picture. `ctx` must be a fresh one, that hasn't drawn yet.
pub fn take(shot: &Shot, ctx: &egui::Context, mut draw: impl FnMut(&egui::Context)) -> Result<RgbaImage> {
    ensure!(shot.scale.is_finite() && shot.scale > 0.0, "the scale of a picture must be more than 0");
    let most = with_gpu(|gpu| Ok(gpu.device.limits().max_texture_dimension_2d))?;
    let [width, height] = [shot.width, shot.height].map(|n| (n as f32 * shot.scale).round() as u32);
    ensure!((1..=most).contains(&width) && (1..=most).contains(&height), "a picture of {width} x {height} pixels can't be drawn: 1 to {most} each way");

    // Not under the lock: `draw` is the caller's, and may take its time or a picture of its own.
    let mut textures = Vec::new();
    let mut shapes = Vec::new();
    for left in (0..FRAMES).rev() {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width as f32, height as f32) / (shot.scale * ctx.zoom_factor()))),
            max_texture_side: Some(most as usize),
            time: Some(shot.time - f64::from(left)),
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(shot.scale);
        let out = ctx.run(input, &mut draw);
        textures.push(out.textures_delta);
        shapes = out.shapes;
    }
    let scale = ctx.pixels_per_point();
    let shapes = ctx.tessellate(shapes, scale);
    let screen = ScreenDescriptor { size_in_pixels: [width, height], pixels_per_point: scale };
    with_gpu(|gpu| paint(gpu, &textures, &shapes, &screen))
}

fn paint(gpu: &RenderState, textures: &[egui::TexturesDelta], shapes: &[egui::ClippedPrimitive], screen: &ScreenDescriptor) -> Result<RgbaImage> {
    let [width, height] = screen.size_in_pixels;
    // Of its own: the names of textures are the caller's `Context`'s.
    let mut renderer = Renderer::new(&gpu.device, gpu.target_format, RendererOptions::PREDICTABLE);
    for (n, delta) in textures.iter().enumerate() {
        for (id, image) in &delta.set { renderer.update_texture(&gpu.device, &gpu.queue, *id, image); }
        // The last frame still shows what it lets go.
        if n + 1 < textures.len() { for id in &delta.free { renderer.free_texture(id); } }
    }

    let size = wgpu::Extent3d { width, height, depth_or_array_layers: 1 };
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shot"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: gpu.target_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    // Rows in a buffer begin at a multiple of 256 bytes.
    let row = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("shot"),
        size: u64::from(row) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    let first = renderer.update_buffers(&gpu.device, &gpu.queue, &mut encoder, shapes, screen);
    {
        let view = texture.create_view(&Default::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("shot"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                depth_slice: None,
            })],
            ..Default::default()
        }).forget_lifetime();
        renderer.render(&mut pass, shapes, screen);
    }
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } },
        size,
    );
    let sent = gpu.queue.submit(first.into_iter().chain([encoder.finish()]));

    let (tell, told) = mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| drop(tell.send(r)));
    gpu.device.poll(wgpu::PollType::Wait { submission_index: Some(sent), timeout: Some(PATIENCE) }).context("the picture wasn't drawn")?;
    told.recv_timeout(PATIENCE).context("the picture wasn't drawn")?.context("the picture can't be read back")?;
    let bytes = buffer.slice(..).get_mapped_range();
    let pixels = bytes.chunks_exact(row as usize).flat_map(|r| &r[..width as usize * 4]).copied().collect();
    RgbaImage::from_raw(width, height, pixels).ok_or_else(|| anyhow!("the picture came back in the wrong size"))
}

/// Runs `work` with the program's one device, alone. After a failure the next picture gets a new device.
fn with_gpu<T>(work: impl FnOnce(&RenderState) -> Result<T>) -> Result<T> {
    static GPU: Mutex<Option<RenderState>> = Mutex::new(None);
    let mut held = GPU.lock().unwrap_or_else(PoisonError::into_inner);
    // Out of its place while it works, so a panic doesn't leave a broken one behind.
    let gpu = held.take().map_or_else(open_gpu, Ok)?;
    let done = work(&gpu)?;
    *held = Some(gpu);
    Ok(done)
}

fn open_gpu() -> Result<RenderState> {
    let mut setup = WgpuSetupCreateNew::default();
    // Every Windows can draw with DX12, also without a graphics card. The others there only take longer to start, and OpenGL makes a hidden window.
    setup.instance_descriptor.backends = if cfg!(windows) { wgpu::Backends::DX12 } else { wgpu::Backends::VULKAN | wgpu::Backends::METAL | wgpu::Backends::GL };
    setup.native_adapter_selector = Some(Arc::new(|all, _| {
        all.iter().min_by_key(|a| a.get_info().device_type != wgpu::DeviceType::Cpu).cloned().ok_or_else(|| if cfg!(target_os = "linux") { "nothing on this computer can draw it; the package mesa-vulkan-drivers can" } else { "nothing on this computer can draw it" }.into())
    }));
    let setup = WgpuSetup::CreateNew(setup);
    let instance = pollster::block_on(setup.new_instance());
    let config = WgpuConfiguration { wgpu_setup: setup, ..Default::default() };
    pollster::block_on(RenderState::create(&config, &instance, None, RendererOptions::PREDICTABLE)).context("no picture without something to draw with")
}
