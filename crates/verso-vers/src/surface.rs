//! Gets what is drawn on the graphics card to the screen.
//!
//! GPUI cannot show a texture of ours on Linux and Windows yet, and does not
//! lend us its graphics card. So this has its own connection to the card, and
//! copies every picture back, for GPUI to show like any other image. Nothing
//! else here knows about that: `Painter` wants a device and a texture, no
//! matter whose they are. Once GPUI can take a texture, this file goes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

pub struct Surface {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// The card can go away, such as when its driver is updated.
    is_lost: Arc<AtomicBool>,
    /// Kept for the next picture, as it will be as large.
    last: Mutex<Option<Target>>,
}

struct Target {
    texture: wgpu::Texture,
    /// Where the processor can read the picture.
    copy: wgpu::Buffer,
}

impl Surface {
    /// What pictures are made of: blue, green, red and how much they cover.
    pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Bgra8Unorm;

    /// Takes a moment.
    pub fn new() -> Result<Self, String> {
        pollster::block_on(async {
            let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
                backends: wgpu::Backends::PRIMARY,
                flags: wgpu::InstanceFlags::default(),
                backend_options: wgpu::BackendOptions::default(),
                memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
                display: None,
            });
            // Laptops often have two. The one that needs less power will do.
            let options = wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                ..Default::default()
            };
            let adapter = instance.request_adapter(&options).await;
            let adapter = adapter.map_err(|error| error.to_string())?;
            let limits = adapter.limits();
            let mut wanted = wgpu::Limits::default().using_resolution(limits);
            // The light is written into five at once. All but very old cards
            // can do that.
            wanted.max_storage_textures_per_shader_stage = 5;
            let descriptor = wgpu::DeviceDescriptor {
                label: Some("vers"),
                required_limits: wanted,
                memory_hints: wgpu::MemoryHints::MemoryUsage,
                ..Default::default()
            };
            let device = adapter.request_device(&descriptor).await;
            let (device, queue) = device.map_err(|error| error.to_string())?;
            let is_lost = Arc::new(AtomicBool::new(false));
            let lost = is_lost.clone();
            device.set_device_lost_callback(move |_, _| lost.store(true, Ordering::Relaxed));
            // Otherwise an error would end Verso.
            let lost = is_lost.clone();
            device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
                if !lost.swap(true, Ordering::Relaxed) {
                    eprintln!("The graphics card reports: {error}");
                }
            }));
            Ok(Self {
                device,
                queue,
                is_lost,
                last: Mutex::new(None),
            })
        })
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Calls `draw` with a texture and returns what is on it then, line by
    /// line. Waits for the graphics card. None if that fails, and then it
    /// needs a new surface.
    pub fn picture(
        &self,
        [width, height]: [usize; 2],
        draw: impl FnOnce(&mut wgpu::CommandEncoder, &wgpu::TextureView),
    ) -> Option<Vec<u8>> {
        let size = wgpu::Extent3d {
            width: width as u32,
            height: height as u32,
            depth_or_array_layers: 1,
        };
        let line = width * 4;
        let step = line.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize);
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let target = last.take().filter(|last| last.texture.size() == size);
        let target = target.unwrap_or_else(|| Target {
            texture: self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("picture"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: Self::FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
                texture_binding_view_dimension: None,
            }),
            copy: self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("copy of the picture"),
                size: (step * height) as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let view = target.texture.create_view(&Default::default());
        draw(&mut encoder, &view);
        encoder.copy_texture_to_buffer(
            target.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &target.copy,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(step as u32),
                    rows_per_image: None,
                },
            },
            size,
        );
        self.queue.submit([encoder.finish()]);
        // Whether it worked is known from reading it.
        target.copy.map_async(wgpu::MapMode::Read, .., |_| {});
        let waited = self.device.poll(wgpu::PollType::wait_indefinitely());
        if waited.is_err() || self.is_lost.load(Ordering::Relaxed) {
            return None;
        }
        let mut pixels = Vec::with_capacity(line * height);
        {
            let copy = target.copy.get_mapped_range(..).ok()?;
            for row in copy.chunks_exact(step) {
                pixels.extend_from_slice(&row[..line]);
            }
        }
        target.copy.unmap();
        *last = Some(target);
        Some(pixels)
    }
}
