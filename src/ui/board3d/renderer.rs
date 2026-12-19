use super::{
    mesh::{Mesh, Vertex},
    Scene,
};
use iced::{
    wgpu::{self, util::DeviceExt},
    widget::shader,
    Rectangle,
};
use std::ops::Range;

const SAMPLES: u32 = 4;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth24Plus;
const COLOR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

pub(super) struct Pipeline {
    scene_pipeline: wgpu::RenderPipeline,
    display_pipeline: wgpu::RenderPipeline,
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
    ranges: [Range<u32>; 7],
    uniforms: wgpu::Buffer,
    group: wgpu::BindGroup,
    frame: Option<Frame>,
}

struct Frame {
    size: wgpu::Extent3d,
    color: wgpu::TextureView,
    depth: wgpu::TextureView,
    resolved: wgpu::TextureView,
    display: wgpu::BindGroup,
    scene: Option<Scene>,
}

impl Frame {
    fn new(device: &wgpu::Device, size: wgpu::Extent3d, display: &wgpu::RenderPipeline) -> Self {
        let texture = |format, sample_count, usage| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: None,
                    size,
                    mip_level_count: 1,
                    sample_count,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | usage,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let resolved = texture(COLOR, 1, wgpu::TextureUsages::TEXTURE_BINDING);
        let display = bind(
            device,
            display,
            wgpu::BindingResource::TextureView(&resolved),
        );
        Self {
            size,
            resolved,
            display,
            scene: None,
            color: texture(COLOR, SAMPLES, wgpu::TextureUsages::empty()),
            depth: texture(DEPTH, SAMPLES, wgpu::TextureUsages::empty()),
        }
    }
}

fn bind(
    device: &wgpu::Device,
    pipeline: &wgpu::RenderPipeline,
    resource: wgpu::BindingResource<'_>,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource,
        }],
    })
}

impl shader::Pipeline for Pipeline {
    fn new(device: &wgpu::Device, _: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("board.wgsl"));
        let pipeline = |vertex,
                        fragment,
                        format: wgpu::TextureFormat,
                        buffers: &[wgpu::VertexBufferLayout<'_>],
                        depth: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(vertex),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    buffers,
                    compilation_options: Default::default(),
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    targets: &[Some(format.into())],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: depth.then_some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: true,
                    depth_compare: wgpu::CompareFunction::Less,
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState {
                    count: if depth { SAMPLES } else { 1 },
                    ..Default::default()
                },
                multiview: None,
                cache: None,
            })
        };
        let scene_pipeline = pipeline(
            "project",
            "shade",
            COLOR,
            &[wgpu::VertexBufferLayout {
                array_stride: size_of::<Vertex>() as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &wgpu::vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Uint32],
            }],
            true,
        );
        let display_pipeline = pipeline(
            "screen",
            if format.is_srgb() {
                "display"
            } else {
                "display_web"
            },
            format,
            &[],
            false,
        );
        let buffer = |contents, usage| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: None,
                contents,
                usage,
            })
        };
        let (mesh, ranges) = Mesh::build();
        let uniforms = buffer(
            &[0; size_of::<Scene>()],
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let group = bind(device, &scene_pipeline, uniforms.as_entire_binding());
        Self {
            vertices: buffer(
                bytemuck::cast_slice(&mesh.vertices),
                wgpu::BufferUsages::VERTEX,
            ),
            indices: buffer(
                bytemuck::cast_slice(&mesh.indices),
                wgpu::BufferUsages::INDEX,
            ),
            ranges,
            uniforms,
            group,
            scene_pipeline,
            display_pipeline,
            frame: None,
        }
    }
}

impl shader::Primitive for Scene {
    type Pipeline = Pipeline;

    fn prepare(
        &self,
        pipeline: &mut Pipeline,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &shader::Viewport,
    ) {
        let scale = viewport.scale_factor();
        let size = wgpu::Extent3d {
            width: (bounds.width * scale).round().max(1.) as u32,
            height: (bounds.height * scale).round().max(1.) as u32,
            depth_or_array_layers: 1,
        };
        if pipeline.frame.as_ref().is_none_or(|f| f.size != size) {
            pipeline.frame = Some(Frame::new(device, size, &pipeline.display_pipeline));
        }
        let frame = pipeline.frame.as_mut().unwrap();
        // Clock ticks, menu interactions and history scrolling only need the resolved image.
        if frame.scene == Some(*self) {
            return;
        }
        frame.scene = Some(*self);
        queue.write_buffer(&pipeline.uniforms, 0, bytemuck::bytes_of(self));
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Chess board"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &frame.color,
                    resolve_target: Some(&frame.resolved),
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Discard,
                    },
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &frame.depth,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
            pass.set_pipeline(&pipeline.scene_pipeline);
            pass.set_bind_group(0, &pipeline.group, &[]);
            pass.set_vertex_buffer(0, pipeline.vertices.slice(..));
            pass.set_index_buffer(pipeline.indices.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(pipeline.ranges[0].clone(), 0, 0..1);
            for (i, &[piece, ..]) in self.squares.iter().enumerate() {
                if piece != 0 {
                    // Draw each piece and its mirror image together.
                    let instance = 2 * i as u32 + 1;
                    pass.draw_indexed(
                        pipeline.ranges[1 + (piece as usize - 1) % 6].clone(),
                        0,
                        instance..instance + 2,
                    );
                }
            }
        }
        queue.submit([encoder.finish()]);
    }

    fn draw(&self, pipeline: &Pipeline, pass: &mut wgpu::RenderPass<'_>) -> bool {
        pass.set_pipeline(&pipeline.display_pipeline);
        pass.set_bind_group(0, &pipeline.frame.as_ref().unwrap().display, &[]);
        pass.draw(0..3, 0..1);
        true
    }
}
