use crate::FullscreenShader;
use bevy_app::{App, Plugin};
use bevy_asset::{embedded_asset, load_embedded_asset, AssetServer, Handle};
use bevy_camera::CompositingSpace;
use bevy_ecs::prelude::*;
use bevy_math::Mat3;
use bevy_render::{
    extract_component::UniformComponentPlugin,
    render_resource::{
        binding_types::{sampler, texture_2d, uniform_buffer},
        *,
    },
    renderer::RenderDevice,
    GpuResourceAppExt, RenderApp, RenderStartup,
};
use bevy_shader::Shader;
use bevy_utils::default;
use bevy_window::{SurfaceColorSpace, TransferFunction};

/// Adds support for specialized "blit pipelines", which can be used to write one texture to another.
pub struct BlitPlugin;

impl Plugin for BlitPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "blit.wesl");
        app.add_plugins(UniformComponentPlugin::<DisplayTargetUniform>::default());

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        render_app
            .allow_ambiguous_resource::<SpecializedRenderPipelines<BlitPipeline>>()
            .init_gpu_resource::<SpecializedRenderPipelines<BlitPipeline>>()
            .add_systems(RenderStartup, init_blit_pipeline);
    }
}

#[derive(Resource)]
pub struct BlitPipeline {
    pub layout: BindGroupLayoutDescriptor,
    pub sampler: Sampler,
    pub fullscreen_shader: FullscreenShader,
    pub fragment_shader: Handle<Shader>,
    pub display_target_layout: BindGroupLayoutDescriptor,
}

/// The gamut matrix and paper white used to encode a view's HDR output.
#[derive(Component, ShaderType, Clone, Copy, PartialEq)]
pub struct DisplayTargetUniform {
    pub gamut: Mat3,
    pub paper_white_nits: f32,
}

pub fn init_blit_pipeline(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    fullscreen_shader: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "blit_bind_group_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: false }),
                sampler(SamplerBindingType::NonFiltering),
            ),
        ),
    );

    let display_target_layout = BindGroupLayoutDescriptor::new(
        "blit_display_target_bind_group_layout",
        &BindGroupLayoutEntries::single(
            ShaderStages::FRAGMENT,
            uniform_buffer::<DisplayTargetUniform>(true),
        ),
    );

    let sampler = render_device.create_sampler(&SamplerDescriptor::default());

    commands.insert_resource(BlitPipeline {
        layout,
        sampler,
        fullscreen_shader: fullscreen_shader.clone(),
        fragment_shader: load_embedded_asset!(asset_server.as_ref(), "blit.wesl"),
        display_target_layout,
    });
}

impl BlitPipeline {
    pub fn create_bind_group(
        &self,
        render_device: &RenderDevice,
        src_texture: &TextureView,
        pipeline_cache: &PipelineCache,
    ) -> BindGroup {
        render_device.create_bind_group(
            None,
            &pipeline_cache.get_bind_group_layout(&self.layout),
            &BindGroupEntries::sequential((src_texture, &self.sampler)),
        )
    }
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
pub struct BlitPipelineKey {
    pub target_format: TextureFormat,
    pub blend_state: Option<BlendState>,
    pub samples: u32,
    /// Color space of the source texture. When `Some(Srgb)` or `Some(Oklab)`, the blit converts
    /// to linear RGB before writing to the output target.
    pub source_space: Option<CompositingSpace>,
    /// The color space of the display that the blit encodes for. With an HDR color space, the
    /// blit applies the gamut conversion and transfer function of that color space. With `None`
    /// or an SDR color space, the blit writes linear color, and an sRGB target format applies
    /// the sRGB curve.
    pub display_color_space: Option<SurfaceColorSpace>,
}

impl SpecializedRenderPipeline for BlitPipeline {
    type Key = BlitPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let mut shader_defs = Vec::new();
        match key.source_space {
            Some(CompositingSpace::Srgb) => shader_defs.push("SRGB_TO_LINEAR".into()),
            Some(CompositingSpace::Oklab) => shader_defs.push("OKLAB_TO_LINEAR".into()),
            Some(CompositingSpace::Linear) | None => {}
        }

        let mut layout = vec![self.layout.clone()];
        if let Some(color_space) = key.display_color_space.filter(SurfaceColorSpace::is_hdr) {
            shader_defs.push("DISPLAY_ENCODE".into());
            match color_space.transfer_function() {
                TransferFunction::Pq => shader_defs.push("DISPLAY_TRANSFER_PQ".into()),
                TransferFunction::ExtendedSrgb => {
                    shader_defs.push("DISPLAY_TRANSFER_EXTENDED_SRGB".into());
                }
                TransferFunction::Linear | TransferFunction::Srgb => {}
            }
            layout.push(self.display_target_layout.clone());
        }

        RenderPipelineDescriptor {
            label: Some("blit pipeline".into()),
            layout,
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.fragment_shader.clone(),
                shader_defs,
                targets: vec![Some(ColorTargetState {
                    format: key.target_format,
                    blend: key.blend_state,
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            multisample: MultisampleState {
                count: key.samples,
                ..default()
            },
            ..default()
        }
    }
}
