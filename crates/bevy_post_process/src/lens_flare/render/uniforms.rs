//! Converts the settings to the uniforms that the shaders read.

use bevy_camera::MainPassResolutionOverride;
use bevy_ecs::{
    component::Component,
    system::{Query, Res},
};
use bevy_math::{UVec2, UVec4};
use bevy_render::{
    render_resource::{ShaderType, UniformBuffer},
    renderer::{RenderDevice, RenderQueue},
    view::ExtractedView,
};

use super::{kernels::ViewKernels, textures::ViewTextures, ExtractedLensFlare};
use crate::lens_flare::LensFlare;

#[derive(Component, Default)]
pub struct ViewUniforms {
    pub(super) glare: UniformBuffer<Params>,
}

/// Must match `Params` in `lens_flare.wesl`.
#[derive(ShaderType, Clone, Default)]
pub(super) struct Params {
    region: UVec2,
    glare_share: f32,
    source_is_screen: u32,
    viewport: UVec4,
}

pub(super) fn prepare_uniforms(
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    mut views: Query<(
        &ExtractedView,
        &ExtractedLensFlare,
        &ViewKernels,
        &ViewTextures,
        Option<&MainPassResolutionOverride>,
        &mut ViewUniforms,
    )>,
) {
    for (view, extracted, kernels, textures, resolution, mut uniforms) in &mut views {
        let settings = &extracted.settings;
        if !settings.is_on() {
            continue;
        }
        let glare = glare_params(
            settings,
            kernels,
            textures,
            view.main_pass_viewport(resolution),
        );
        uniforms.glare.set(glare);
        uniforms.glare.write_buffer(&render_device, &render_queue);
    }
}

fn glare_params(
    settings: &LensFlare,
    kernels: &ViewKernels,
    textures: &ViewTextures,
    viewport: UVec4,
) -> Params {
    let key = &kernels.glare.key;
    Params {
        region: key.region,
        glare_share: key.glare_share(settings.intensity),
        source_is_screen: textures.downsampled_columns.is_none() as u32,
        viewport,
    }
}
