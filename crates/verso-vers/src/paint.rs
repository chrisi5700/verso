//! Draws a scene with the shaders, into any texture on any device.

use crate::bake::Bake;
use crate::files::Files;
use crate::library::Library;
use crate::light::{Eye, SUN, Stage};
use crate::model::Face;
use crate::scene::{Body, Scene};
use crate::space::V;
use std::ops::Range;
use wgpu::util::{BufferInitDescriptor, DeviceExt};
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
    bake: Bake,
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
    fn pipeline(
        &self,
        files: &Files,
        device: &Device,
        format: TextureFormat,
    ) -> Result<RenderPipeline, String> {
        let module = compile(files, device, self.shader)?;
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
        Ok(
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
            }),
        )
    }
}

/// Fails if the shader has a mistake, and says in which line.
pub fn compile(files: &Files, device: &Device, name: &str) -> Result<wgpu::ShaderModule, String> {
    let (code, common) = files.shader(name);
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(name),
        source: wgpu::ShaderSource::Wgsl(code.into()),
    });
    let info = pollster::block_on(module.get_compilation_info());
    let mut mistakes = info.messages.into_iter();
    let mistake = mistakes.find(|found| found.message_type == wgpu::CompilationMessageType::Error);
    let Some(mistake) = mistake else {
        return Ok(module);
    };
    let place = match mistake.location {
        Some(at) if at.line_number >= common => {
            let line = at.line_number - common + 1;
            format!("common.wgsl:{line}:{}", at.line_position)
        }
        Some(at) => format!("{name}.wgsl:{}:{}", at.line_number, at.line_position),
        None => format!("{name}.wgsl"),
    };
    Err(format!("{place}: {}", mistake.message))
}

/// What a shader is given, one after the other.
pub fn layout(
    device: &Device,
    label: &str,
    stages: ShaderStages,
    types: &[BindingType],
) -> BindGroupLayout {
    let entries: Vec<_> = (0..)
        .zip(types)
        .map(|(binding, ty)| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: stages,
            ty: *ty,
            count: None,
        })
        .collect();
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &entries,
    })
}

pub fn group(
    device: &Device,
    layout: &BindGroupLayout,
    all: &[wgpu::BindingResource],
) -> BindGroup {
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
    /// Draws into textures of this device and format. Takes a moment. Fails
    /// if there is a mistake in a shader.
    pub fn new(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        library: &Library,
    ) -> Result<Self, String> {
        let errors = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let painter = Self::build(device, queue, format, library);
        match pollster::block_on(errors.pop()) {
            // A mistake in a shader says more than what it leads to.
            Some(error) => painter.and(Err(error.to_string())),
            None => painter,
        }
    }

    fn build(
        device: &Device,
        queue: &Queue,
        format: TextureFormat,
        library: &Library,
    ) -> Result<Self, String> {
        let files = &library.files;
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
        let drawn = ShaderStages::VERTEX_FRAGMENT;
        let layouts = [
            layout(
                device,
                "view",
                drawn | ShaderStages::COMPUTE,
                &[list(wgpu::BufferBindingType::Uniform)],
            ),
            layout(device, "light", drawn, &[texture; 5]),
            layout(device, "bodies", drawn, &[storage; 2]),
        ];
        let all = layouts.each_ref().map(Some);
        let still = Step {
            shader: "still",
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
            shader: "parts",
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
        for faces in &library.meshes {
            let from = corners.len() as u32;
            corners.extend(faces.iter().flat_map(corners_of));
            meshes_at.push(from..corners.len() as u32);
        }
        Ok(Self {
            still: still.pipeline(files, device, format)?,
            nears: nears.pipeline(files, device, format)?,
            parts: parts.pipeline(files, device, format)?,
            corners: device.create_buffer_init(&BufferInitDescriptor {
                label: Some("corners"),
                contents: bytemuck::cast_slice(&corners),
                usage: BufferUsages::VERTEX,
            }),
            meshes: meshes_at,
            bake: Bake::new(files, device, &layouts[0])?,
            layouts,
            format,
            device: device.clone(),
            queue: queue.clone(),
        })
    }

    /// Works out the light for this size.
    pub fn canvas(&self, stage: &Stage) -> Canvas {
        let view = self.view(stage, 1., [0.; 3]);
        let light = self.bake.light(&self.device, &self.queue, &view, stage);
        let views = light.each_ref().map(wgpu::BindingResource::TextureView);
        let empty = |label, format| {
            let usage = wgpu::TextureUsages::RENDER_ATTACHMENT;
            texture(&self.device, label, stage.eye.size, format, SAMPLES, usage)
        };
        Canvas {
            light: group(&self.device, &self.layouts[1], &views),
            color: empty("color", self.format),
            depth: empty("depth", DEPTH),
        }
    }

    fn view(&self, stage: &Stage, flame: f32, under: [f32; 3]) -> BindGroup {
        let view = self.device.create_buffer_init(&BufferInitDescriptor {
            label: Some("view"),
            contents: bytemuck::cast_slice(&view(stage, flame, under)),
            usage: BufferUsages::UNIFORM,
        });
        group(&self.device, &self.layouts[0], &[view.as_entire_binding()])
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
        let view = self.view(stage, flame, under);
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
            let corners = self.meshes[same[0].mesh].clone();
            if !corners.is_empty() {
                pass.draw(corners, from..end);
            }
            from = end;
        }
    }
}

pub fn texture(
    device: &Device,
    label: &str,
    [width, height]: [usize; 2],
    format: TextureFormat,
    samples: u32,
    usage: wgpu::TextureUsages,
) -> TextureView {
    let made = device.create_texture(&wgpu::TextureDescriptor {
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
    });
    made.create_view(&Default::default())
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
        (up, 0.),
        (towards, flame),
        (eye.center, air.soft),
        (air.sun, air.fire),
        (air.sky, width),
        (air.horizon, height),
        (SUN, air.lamps),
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

#[cfg(test)]
mod tests {
    use crate::files::Files;
    use naga::valid::{Capabilities, ValidationFlags, Validator};

    /// Says what is wrong and where, which the graphics card does not.
    #[test]
    fn shaders_are_valid() {
        for shader in ["still", "parts", "light"] {
            let (source, _) = Files::default().shader(shader);
            let module = naga::front::wgsl::parse_str(&source);
            let module = module.unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
            let mut validator = Validator::new(ValidationFlags::all(), Capabilities::all());
            let checked = validator.validate(&module);
            checked.unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        }
    }
}
