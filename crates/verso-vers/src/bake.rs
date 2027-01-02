//! Works out the light on what never moves, for every pixel of the picture.
//! `light.wgsl` does it, and this hands out the work.

use crate::light::Stage;
use crate::paint::{group, layout, texture};
use crate::space::V;
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use wgpu::{
    BindGroup, BindGroupLayout, BindingType, BufferUsages, ComputePipeline, Device, Queue,
    ShaderStages, TextureFormat, TextureUsages, TextureView,
};

/// Samples along each side of a tile, how many of them belong to the next
/// one, and how many there are in each pixel. `light.wgsl` has the same.
const SIDE: usize = 544;
const EDGE: usize = 16;
const FINE: usize = 2;
/// Pixels along each side of a tile.
const PIXELS: usize = (SIDE - 2 * EDGE) / FINE;
/// Samples along each side of what is worked out together.
const GROUP: usize = 8;

/// What `Spot` and `Light` need in the shader, in bytes.
const SPOT: usize = 48;
const LIGHT: usize = 32;

/// The light from the sky, the sun and the fire, where surfaces face, and how
/// near they are.
const LIGHTS: [(&str, TextureFormat); 5] = [
    ("skies", TextureFormat::Rgba16Float),
    ("suns", TextureFormat::Rgba16Float),
    ("fires", TextureFormat::Rgba16Float),
    ("normals", TextureFormat::Rgba16Float),
    ("nears", TextureFormat::Rgba32Float),
];

pub struct Bake {
    layouts: [BindGroupLayout; 3],
    look: ComputePipeline,
    shine: ComputePipeline,
    fill: ComputePipeline,
    /// Each takes more of the surroundings into account.
    calm: [ComputePipeline; 3],
    gather: ComputePipeline,
}

impl Bake {
    pub fn new(device: &Device, view: &BindGroupLayout) -> Self {
        let buffer = |ty| BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let read = buffer(wgpu::BufferBindingType::Storage { read_only: true });
        let write = buffer(wgpu::BufferBindingType::Storage { read_only: false });
        let uniform = buffer(wgpu::BufferBindingType::Uniform);
        let textures = LIGHTS.map(|(_, format)| BindingType::StorageTexture {
            access: wgpu::StorageTextureAccess::WriteOnly,
            format,
            view_dimension: wgpu::TextureViewDimension::D2,
        });
        let layout = |label, types: &[_]| layout(device, label, ShaderStages::COMPUTE, types);
        let layouts = [
            layout("world", &[uniform, read, read, read]),
            layout("samples", &[write; 3]),
            layout("lights", &textures),
        ];
        let source = [
            include_str!("../shaders/common.wgsl"),
            include_str!("../shaders/light.wgsl"),
        ];
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("light"),
            source: wgpu::ShaderSource::Wgsl(source.concat().into()),
        });
        let [world, samples, lights] = layouts.each_ref().map(Some);
        let whole = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(view), world, samples, lights],
            immediate_size: 0,
        });
        let step = |entry, step: f64| {
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(entry),
                layout: Some(&whole),
                module: &module,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: &[("STEP", step)],
                    ..Default::default()
                },
                cache: None,
            })
        };
        Self {
            look: step("look", 1.),
            shine: step("shine", 1.),
            fill: step("fill", 1.),
            calm: [1., 2., 4.].map(|apart| step("calm", apart)),
            gather: step("gather", 1.),
            layouts,
        }
    }

    /// Returns what `still.wgsl` needs. The graphics card may still be busy
    /// with it then.
    pub fn light(
        &self,
        device: &Device,
        queue: &Queue,
        view: &BindGroup,
        stage: &Stage,
    ) -> [TextureView; 5] {
        let usage = TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING;
        let lights =
            LIGHTS.map(|(label, format)| texture(device, label, stage.eye.size, format, 1, usage));
        let views = lights.each_ref().map(wgpu::BindingResource::TextureView);
        let lights_group = group(device, &self.layouts[2], &views);

        let filled = |label, contents: &[u8], usage| {
            device.create_buffer_init(&BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let (nodes, faces, lamps) = world(stage);
        let nodes = filled("nodes", bytemuck::cast_slice(&nodes), BufferUsages::STORAGE);
        let faces = filled("faces", bytemuck::cast_slice(&faces), BufferUsages::STORAGE);
        let lamps = filled("lamps", bytemuck::cast_slice(&lamps), BufferUsages::STORAGE);
        let [spots, one, other] = [SPOT, LIGHT, LIGHT].map(|size| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("samples"),
                size: (SIDE * SIDE * size) as u64,
                usage: BufferUsages::STORAGE,
                mapped_at_creation: false,
            })
        });
        // What one step writes is what the next one reads.
        let samples = [[&one, &other], [&other, &one]].map(|[before, after]| {
            let all = [&spots, before, after].map(|buffer| buffer.as_entire_binding());
            group(device, &self.layouts[1], &all)
        });
        let steps = [
            (&self.look, 0, SIDE),
            (&self.shine, 0, SIDE),
            (&self.fill, 0, SIDE),
            (&self.calm[0], 1, SIDE),
            (&self.calm[1], 0, SIDE),
            (&self.calm[2], 1, SIDE),
            (&self.gather, 1, PIXELS),
        ];
        let [width, height] = stage.eye.size;
        for top in (0..height).step_by(PIXELS) {
            for left in (0..width).step_by(PIXELS) {
                let from = [left, top].map(|edge| (edge * FINE) as i32 - EDGE as i32);
                let tile = [from[0], from[1], 0, 0];
                let tile = filled("tile", bytemuck::cast_slice(&tile), BufferUsages::UNIFORM);
                let world = [&tile, &nodes, &faces, &lamps].map(|b| b.as_entire_binding());
                let world = group(device, &self.layouts[0], &world);
                let mut encoder = device.create_command_encoder(&Default::default());
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_bind_group(0, view, &[]);
                pass.set_bind_group(1, &world, &[]);
                pass.set_bind_group(3, &lights_group, &[]);
                for (pipeline, own, side) in steps {
                    pass.set_pipeline(pipeline);
                    pass.set_bind_group(2, &samples[own], &[]);
                    let groups = side.div_ceil(GROUP) as u32;
                    pass.dispatch_workgroups(groups, groups, 1);
                }
                drop(pass);
                // One by one, so that others can draw in between.
                queue.submit([encoder.finish()]);
            }
        }
        lights
    }
}

type Row = [f32; 4];

fn row(V(x, y, z): V, last: f32) -> Row {
    [x, y, z, last]
}

type Lists = (Vec<[Row; 2]>, Vec<[Row; 6]>, Vec<[Row; 2]>);

/// `nodes`, `faces` and `lamps` in the shader. None may be empty.
fn world(stage: &Stage) -> Lists {
    let bits = f32::from_bits;
    let nodes = stage.rays.nodes.iter();
    let mut nodes: Vec<_> = nodes
        .map(|node| {
            [
                row(node.low, bits(node.next)),
                row(node.high, bits(node.count)),
            ]
        })
        .collect();
    let faces = stage.rays.faces.iter();
    let mut faces: Vec<_> = faces
        .map(|face| {
            let ([a, b, c], [normal, one, two]) = (face.corners, face.normals);
            let V(red, green, blue) = face.color;
            [
                row(a, face.glow),
                row(b - a, red),
                row(c - a, green),
                row(normal, blue),
                row(one - normal, 0.),
                row(two - normal, 0.),
            ]
        })
        .collect();
    let lamps = stage.lamps.iter();
    let mut lamps: Vec<_> = lamps
        .map(|lamp| [row(lamp.at, 0.), row(lamp.light, 0.)])
        .collect();
    if nodes.is_empty() {
        // A box around nothing with one face that has no size.
        nodes.push([[0.; 4], [0., 0., 0., bits(1)]]);
        faces.push([[0.; 4]; 6]);
    }
    if lamps.is_empty() {
        lamps.push([[0., 0., -1e6, 0.], [0.; 4]]);
    }
    (nodes, faces, lamps)
}
