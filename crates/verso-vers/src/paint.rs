//! Draws a scene with the shaders, into any texture on any device.

use crate::light::{Eye, SUN, Stage};
use crate::model::{Face, meshes};
use crate::scene::{Body, Scene};
use crate::space::V;
use half::f16;
use half::slice::HalfFloatSliceExt;
use std::ops::Range;
use wgpu::util::{BufferInitDescriptor, DeviceExt, TextureDataOrder};
use wgpu::{
    BindGroup, BindGroupLayout, BindingType, Buffer, BufferUsages, CompareFunction, Device, Queue,
    RenderPipeline, ShaderStages, TextureFormat, TextureView, vertex_attr_array,
};

/// Samples for each pixel. The shaders count on four.
const SAMPLES: u32 = 4;
const DEPTH: TextureFormat = TextureFormat::Depth32Float;
/// How many times its own size a ball keeps the light of the sky away.
/// `still.wgsl` has the same.
const REACH: f32 = 2.4;

/// What is the same for all sizes.
pub struct Painter {
    device: Device,
    queue: Queue,
    format: TextureFormat,
    layouts: [BindGroupLayout; 3],
    still: RenderPipeline,
    nears: RenderPipeline,
    parts: RenderPipeline,
    /// The corners of all models, and which are those of each.
    corners: Buffer,
    meshes: Vec<Range<u32>>,
}

/// What is drawn on, as large as the picture, and with the light in it.
pub struct Canvas {
    light: BindGroup,
    color: TextureView,
    depth: TextureView,
}

/// One of the steps in which a picture is drawn.
struct Step<'a> {
    shader: &'a str,
    vertex: &'a str,
    fragment: &'a str,
    layouts: &'a [Option<&'a BindGroupLayout>],
    buffers: &'a [Option<wgpu::VertexBufferLayout<'a>>],
    writes: wgpu::ColorWrites,
    /// When something is in front of what is there.
    compare: CompareFunction,
    keeps_depth: bool,
}

impl Step<'_> {
    fn pipeline(&self, device: &Device, format: TextureFormat) -> RenderPipeline {
        let source = [include_str!("../shaders/common.wgsl"), self.shader].concat();
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some(self.fragment),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: self.layouts,
            immediate_size: 0,
        });
        let target = wgpu::ColorTargetState {
            format,
            blend: None,
            write_mask: self.writes,
        };
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(self.fragment),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some(self.vertex),
                compilation_options: Default::default(),
                buffers: self.buffers,
            },
            primitive: Default::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: Some(self.keeps_depth),
                depth_compare: Some(self.compare),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: SAMPLES,
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some(self.fragment),
                compilation_options: Default::default(),
                targets: &[Some(target)],
            }),
            multiview_mask: None,
            cache: None,
        })
    }
}

/// What a shader is given, one after the other.
fn layout(device: &Device, label: &str, types: &[BindingType]) -> BindGroupLayout {
    let entries: Vec<_> = (0..)
        .zip(types)
        .map(|(binding, ty)| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::VERTEX_FRAGMENT,
            ty: *ty,
            count: None,
        })
        .collect();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    })
}

fn group(device: &Device, layout: &BindGroupLayout, all: &[wgpu::BindingResource]) -> BindGroup {
    let entries: Vec<_> = (0..)
        .zip(all)
        .map(|(binding, resource)| wgpu::BindGroupEntry {
            binding,
            resource: resource.clone(),
        })
        .collect();
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout,
        entries: &entries,
    })
}

impl Painter {
    /// Draws into textures of this device and format. Takes a moment.
    pub fn new(device: &Device, queue: &Queue, format: TextureFormat) -> Result<Self, String> {
        let list = |ty| BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let texture = BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: false },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        };
        let storage = list(wgpu::BufferBindingType::Storage { read_only: true });
        let layouts = [
            layout(device, "view", &[list(wgpu::BufferBindingType::Uniform)]),
            layout(device, "light", &[texture; 5]),
            layout(device, "bodies", &[storage; 2]),
        ];
        let all = layouts.each_ref().map(Some);
        let still = Step {
            shader: include_str!("../shaders/still.wgsl"),
            vertex: "everywhere",
            fragment: "color",
            layouts: &all,
            buffers: &[],
            writes: wgpu::ColorWrites::ALL,
            compare: CompareFunction::Always,
            keeps_depth: false,
        };
        let nears = Step {
            fragment: "near",
            writes: wgpu::ColorWrites::empty(),
            keeps_depth: true,
            ..still
        };
        let corner =
            vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x3, 3 => Float32];
        let part = vertex_attr_array![
            4 => Float32x3, 5 => Float32, 6 => Float32x3, 7 => Float32, 8 => Float32x3,
            9 => Float32x2, 10 => Float32x3, 11 => Float32x3
        ];
        let each = |attributes, floats: u64, step_mode| {
            Some(wgpu::VertexBufferLayout {
                array_stride: floats * 4,
                step_mode,
                attributes,
            })
        };
        let parts = Step {
            shader: include_str!("../shaders/parts.wgsl"),
            vertex: "place",
            fragment: "color",
            layouts: &all[..1],
            buffers: &[
                each(&corner, 10, wgpu::VertexStepMode::Vertex),
                each(&part, PART as u64, wgpu::VertexStepMode::Instance),
            ],
            writes: wgpu::ColorWrites::ALL,
            compare: CompareFunction::Greater,
            keeps_depth: true,
        };
        let mut corners: Vec<[f32; 10]> = Vec::new();
        let mut meshes_at = Vec::new();
        for faces in meshes()? {
            let from = corners.len() as u32;
            corners.extend(faces.iter().flat_map(corners_of));
            meshes_at.push(from..corners.len() as u32);
        }
        Ok(Self {
            still: still.pipeline(device, format),
            nears: nears.pipeline(device, format),
            parts: parts.pipeline(device, format),
            corners: device.create_buffer_init(&BufferInitDescriptor {
                label: Some("corners"),
                contents: bytemuck::cast_slice(&corners),
                usage: BufferUsages::VERTEX,
            }),
            meshes: meshes_at,
            layouts,
            format,
            device: device.clone(),
            queue: queue.clone(),
        })
    }

    /// Gives the light to the graphics card.
    pub fn canvas(&self, stage: &Stage) -> Canvas {
        let texture =
            |label, [width, height]: [usize; 2], format, samples, usage| wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: width as u32,
                    height: height as u32,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
                texture_binding_view_dimension: None,
            };
        let filled = |label, size, format, bytes: &[u8]| {
            let usage = wgpu::TextureUsages::TEXTURE_BINDING;
            let descriptor = texture(label, size, format, 1, usage);
            let order = TextureDataOrder::LayerMajor;
            let made = self
                .device
                .create_texture_with_data(&self.queue, &descriptor, order, bytes);
            made.create_view(&Default::default())
        };
        let empty = |label, format| {
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
            let descriptor = texture(label, stage.eye.size, format, SAMPLES, usage);
            let made = self.device.create_texture(&descriptor);
            made.create_view(&Default::default())
        };
        let light = |label, value: &dyn Fn(&crate::light::Pixel) -> (V, f32)| {
            let pixels = stage.pixels.iter();
            let values: Vec<f16> = pixels
                .flat_map(|pixel| {
                    let (V(x, y, z), w) = value(pixel);
                    [x, y, z, w].map(f16::from_f32)
                })
                .collect();
            let bytes = bytemuck::cast_slice(values.reinterpret_cast());
            filled(label, stage.eye.size, TextureFormat::Rgba16Float, bytes)
        };
        let [_, _, towards] = Eye::axes();
        let near = |at: V| (at - stage.eye.center).dot(towards);
        let fine = stage.eye.size.map(|length| length * stage.fine);
        let nears = bytemuck::cast_slice(&stage.nears);
        let views = [
            light("skies", &|pixel| (pixel.sky, pixel.cover)),
            light("suns", &|pixel| (pixel.sun, 0.)),
            light("fires", &|pixel| (pixel.fire, 0.)),
            light("normals", &|pixel| (pixel.normal, near(pixel.at))),
            filled("nears", fine, TextureFormat::R32Float, nears),
        ];
        let views = views.each_ref().map(wgpu::BindingResource::TextureView);
        Canvas {
            light: group(&self.device, &self.layouts[1], &views),
            color: empty("color", self.format),
            depth: empty("depth", DEPTH),
        }
    }

    /// Draws what never moves and everything in the scene. `flame` is how
    /// bright the fire is, and `under` the red, green and blue behind it all.
    pub fn paint(
        &self,
        canvas: &Canvas,
        stage: &Stage,
        scene: &Scene,
        [flame, under @ ..]: [f32; 4],
        encoder: &mut wgpu::CommandEncoder,
        into: &TextureView,
    ) {
        let buffer = |label, contents: &[u8], usage| {
            self.device.create_buffer_init(&BufferInitDescriptor {
                label: Some(label),
                contents,
                usage,
            })
        };
        let view = view(stage, flame, under);
        let view = buffer("view", bytemuck::cast_slice(&view), BufferUsages::UNIFORM);
        let view = group(&self.device, &self.layouts[0], &[view.as_entire_binding()]);
        let (bodies, balls) = shadows(stage, &scene.bodies);
        let bodies = buffer(
            "bodies",
            bytemuck::cast_slice(&bodies),
            BufferUsages::STORAGE,
        );
        let balls = buffer("balls", bytemuck::cast_slice(&balls), BufferUsages::STORAGE);
        let bodies = [bodies.as_entire_binding(), balls.as_entire_binding()];
        let bodies = group(&self.device, &self.layouts[2], &bodies);

        // Those with the same model are drawn at once.
        let mut order: Vec<_> = scene.parts.iter().collect();
        order.sort_by_key(|part| part.mesh);
        let light: Vec<_> = scene
            .bodies
            .iter()
            .map(|body| reached(stage, body))
            .collect();
        let parts: Vec<_> = order
            .iter()
            .map(|part| part_of(part, part.body.map_or(OUTSIDE, |body| light[body])))
            .collect();
        let parts = buffer("parts", bytemuck::cast_slice(&parts), BufferUsages::VERTEX);

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("vers"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &canvas.color,
                depth_slice: None,
                resolve_target: Some(into),
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Discard,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &canvas.depth,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(0.),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        for (index, group) in [&view, &canvas.light, &bodies].into_iter().enumerate() {
            pass.set_bind_group(index as u32, group, &[]);
        }
        pass.set_pipeline(&self.still);
        pass.draw(0..3, 0..1);
        pass.set_pipeline(&self.nears);
        pass.draw(0..3, 0..1);
        pass.set_pipeline(&self.parts);
        pass.set_vertex_buffer(0, self.corners.slice(..));
        pass.set_vertex_buffer(1, parts.slice(..));
        let mut from = 0;
        for same in order.chunk_by(|a, b| a.mesh == b.mesh) {
            let end = from + same.len() as u32;
            let corners = self.meshes[same[0].mesh as usize].clone();
            pass.draw(corners, from..end);
            from = end;
        }
    }
}

fn corners_of(face: &Face) -> [[f32; 10]; 3] {
    let V(red, green, blue) = face.color;
    std::array::from_fn(|i| {
        let (at, normal) = (face.corners[i], face.normals[i]);
        [
            at.0, at.1, at.2, normal.0, normal.1, normal.2, red, green, blue, face.glow,
        ]
    })
}

/// What gets to parts without a body: only the sun.
const OUTSIDE: [f32; 5] = [1., 0., 0., 0., 0.];
/// How many numbers the shader gets for each part.
const PART: usize = 19;

fn part_of(part: &crate::scene::Part, [sun, fire, lamps @ ..]: [f32; 5]) -> [f32; PART] {
    let [x, y, z] = part.place.axes();
    let at = part.place.origin();
    let [beat, bend] = part.bend;
    let [red, green, blue] = lamps;
    [
        x.0, x.1, x.2, sun, y.0, y.1, y.2, fire, z.0, z.1, z.2, beat, bend, at.0, at.1, at.2, red,
        green, blue,
    ]
}

/// How much of the sun, the fire and the lamps gets to somebody.
fn reached(stage: &Stage, body: &Body) -> [f32; 5] {
    let (sun, fire) = stage.reached(body);
    let lamps = stage.lamps_at(body);
    [sun, fire, lamps.0, lamps.1, lamps.2]
}

/// `View` in the shaders.
fn view(stage: &Stage, flame: f32, [red, green, blue]: [f32; 3]) -> [[f32; 4]; 10] {
    let [right, up, towards] = Eye::axes();
    let (eye, air) = (&stage.eye, &stage.air);
    let [width, height] = eye.size.map(|length| length as f32);
    let rows = [
        (right, eye.scale),
        (up, stage.fine as f32),
        (towards, flame),
        (eye.center, air.soft),
        (air.sun, air.fire),
        (air.sky, width),
        (air.horizon, height),
        (SUN, 0.),
        (stage.fire, 0.),
        (V(red, green, blue), 0.),
    ];
    rows.map(|(V(x, y, z), w)| [x, y, z, w])
}

/// `bodies` and `balls` in the shader. Neither may be empty.
fn shadows(stage: &Stage, all: &[Body]) -> (Vec<[u32; 8]>, Vec<[f32; 4]>) {
    let (mut bodies, mut balls) = (vec![[0; 8]], vec![[0.; 4]]);
    for body in all {
        let first = balls.len() as u32;
        balls.extend(body.iter().map(|(at, radius)| [at.0, at.1, at.2, *radius]));
        let [left, top, right, bottom] = shadow(&stage.eye, body).map(f32::to_bits);
        bodies.push([left, top, right, bottom, first, balls.len() as u32, 0, 0]);
    }
    (bodies, balls)
}

/// The part of the picture that its shadow can reach: left, top, right and
/// bottom.
fn shadow(eye: &Eye, body: &Body) -> [f32; 4] {
    let mut area = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for (at, radius) in body {
        let ground = *at - SUN * ((at.2 + 0.2) / SUN.2);
        for at in [*at, ground] {
            let (seen, wide) = (eye.see(at), radius * REACH * eye.scale);
            area = [
                area[0].min(seen.0 - wide),
                area[1].min(seen.1 - wide),
                area[2].max(seen.0 + wide),
                area[3].max(seen.1 + wide),
            ];
        }
    }
    area
}
