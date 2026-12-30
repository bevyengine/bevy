use bevy_camera::{visibility::RenderLayers, MainPassResolutionOverride, Viewport};
use bevy_ecs::{
    entity::Entity,
    system::{Query, Res},
};
use bevy_math::{UVec2, Vec3Swizzles};
use bevy_platform::hash::FixedHasher;
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    extract_component::DynamicUniformIndex,
    render_asset::RenderAssets,
    render_resource::{
        ComputePass, ComputePassDescriptor, ComputePipeline, PipelineCache, RenderPassDescriptor,
    },
    renderer::{RenderContext, ViewQuery},
    view::{ExtractedView, ViewTarget, ViewUniformOffset},
};
use core::hash::{BuildHasher, Hash};
use smallvec::SmallVec;

use crate::{
    resources::GpuAtmosphere, ExtractedDirectionalLight, GpuScatteringMedium,
    ViewLightsUniformOffset, MAX_DIRECTIONAL_LIGHTS,
};

use super::{
    resources::{
        atmosphere_lut_keys, AtmosphereBindGroups, AtmosphereLutCache, AtmosphereLutPipelines,
        AtmosphereTextures, AtmosphereTransformsOffset, DirectionalLightKey, RenderSkyPipelineId,
    },
    ExtractedAtmosphere, GpuAtmosphereSettings,
};

pub fn atmosphere_luts(
    view: ViewQuery<(
        &GpuAtmosphereSettings,
        &AtmosphereBindGroups,
        &DynamicUniformIndex<GpuAtmosphere>,
        &DynamicUniformIndex<GpuAtmosphereSettings>,
        &AtmosphereTransformsOffset,
        &ViewUniformOffset,
        &ViewLightsUniformOffset,
        &ExtractedView,
        &ExtractedAtmosphere,
        &AtmosphereTextures,
        &mut AtmosphereLutCache,
        Option<&RenderLayers>,
    )>,
    directional_lights: Query<(Entity, &ExtractedDirectionalLight, Option<&RenderLayers>)>,
    gpu_media: Res<RenderAssets<GpuScatteringMedium>>,
    pipelines: Res<AtmosphereLutPipelines>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (
        settings,
        bind_groups,
        atmosphere_uniforms_offset,
        settings_uniforms_offset,
        atmosphere_transforms_offset,
        view_uniforms_offset,
        lights_uniforms_offset,
        extracted_view,
        extracted_atmosphere,
        textures,
        mut lut_cache,
        view_layers,
    ) = view.into_inner();

    let Some(transmittance_lut_pipeline) =
        pipeline_cache.get_compute_pipeline(pipelines.transmittance_lut)
    else {
        return;
    };
    let Some(multiscattering_lut_pipeline) =
        pipeline_cache.get_compute_pipeline(pipelines.multiscattering_lut)
    else {
        return;
    };
    let sky_view_lut_pipeline = pipeline_cache.get_compute_pipeline(pipelines.sky_view_lut);
    let aerial_view_lut_pipeline = pipeline_cache.get_compute_pipeline(pipelines.aerial_view_lut);

    // The keys of everything the sky-view and aerial-view LUTs are computed from,
    // so that they can be skipped when nothing changed.
    let default_layers = RenderLayers::default();
    let view_layers = view_layers.unwrap_or(&default_layers);
    let mut lights: SmallVec<[(Entity, &ExtractedDirectionalLight); 4]> = directional_lights
        .iter()
        .filter(|(_, _, light_layers)| {
            view_layers.intersects(light_layers.unwrap_or(&default_layers))
        })
        .map(|(entity, light, _)| (entity, light))
        .collect();
    // Match `prepare_lights`'s sort key and directional light limit.
    lights.sort_unstable_by_key(|(entity, light)| {
        (light.volumetric, light.shadow_maps_enabled, *entity)
    });
    lights.truncate(MAX_DIRECTIONAL_LIGHTS);
    let lights: SmallVec<[DirectionalLightKey; 4]> = lights
        .iter()
        .map(|(_, light)| DirectionalLightKey::new(light))
        .collect();

    let medium = gpu_media.get(extracted_atmosphere.medium).map(|medium| {
        (
            medium.density_lut_view.id(),
            medium.scattering_lut_view.id(),
        )
    });
    let (sky_view_key, aerial_view_key) = atmosphere_lut_keys(
        extracted_atmosphere,
        settings,
        extracted_view,
        medium,
        &lights,
        textures.sky_view_lut.texture.id(),
        textures.aerial_view_lut.texture.id(),
    );
    // Recompiled pipelines (shader hot reload) invalidate the LUTs.
    let upstream_pipelines = (
        transmittance_lut_pipeline.id(),
        multiscattering_lut_pipeline.id(),
    );
    let sky_view_key = hash_extra(
        sky_view_key,
        (
            upstream_pipelines,
            sky_view_lut_pipeline.map(ComputePipeline::id),
        ),
    );
    let aerial_view_key = hash_extra(
        aerial_view_key,
        (
            upstream_pipelines,
            aerial_view_lut_pipeline.map(ComputePipeline::id),
        ),
    );
    let compute_sky_view = lut_cache.sky_view_needs_update(sky_view_key);
    let compute_aerial_view = lut_cache.aerial_view_needs_update(aerial_view_key);

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let command_encoder = ctx.command_encoder();

    let mut luts_pass = command_encoder.begin_compute_pass(&ComputePassDescriptor {
        label: Some("atmosphere_luts"),
        timestamp_writes: None,
    });
    let pass_span = diagnostics.pass_span(&mut luts_pass, "atmosphere_luts");

    fn dispatch_2d(compute_pass: &mut ComputePass, size: UVec2) {
        const WORKGROUP_SIZE: u32 = 16;
        let workgroups_x = size.x.div_ceil(WORKGROUP_SIZE);
        let workgroups_y = size.y.div_ceil(WORKGROUP_SIZE);
        compute_pass.dispatch_workgroups(workgroups_x, workgroups_y, 1);
    }

    // Transmittance LUT

    luts_pass.set_pipeline(transmittance_lut_pipeline);
    luts_pass.set_bind_group(
        0,
        &bind_groups.transmittance_lut,
        &[
            atmosphere_uniforms_offset.index(),
            settings_uniforms_offset.index(),
        ],
    );

    dispatch_2d(&mut luts_pass, settings.transmittance_lut_size);

    // Multiscattering LUT

    luts_pass.set_pipeline(multiscattering_lut_pipeline);
    luts_pass.set_bind_group(
        0,
        &bind_groups.multiscattering_lut,
        &[
            atmosphere_uniforms_offset.index(),
            settings_uniforms_offset.index(),
        ],
    );

    luts_pass.dispatch_workgroups(
        settings.multiscattering_lut_size.x,
        settings.multiscattering_lut_size.y,
        1,
    );

    // Sky View LUT

    if compute_sky_view && let Some(sky_view_lut_pipeline) = sky_view_lut_pipeline {
        luts_pass.set_pipeline(sky_view_lut_pipeline);
        luts_pass.set_bind_group(
            0,
            &bind_groups.sky_view_lut,
            &[
                atmosphere_uniforms_offset.index(),
                settings_uniforms_offset.index(),
                atmosphere_transforms_offset.index(),
                view_uniforms_offset.offset,
                lights_uniforms_offset.offset,
            ],
        );

        dispatch_2d(&mut luts_pass, settings.sky_view_lut_size);
        lut_cache.set_sky_view(sky_view_key);
    }

    // Aerial View LUT

    if compute_aerial_view && let Some(aerial_view_lut_pipeline) = aerial_view_lut_pipeline {
        luts_pass.set_pipeline(aerial_view_lut_pipeline);
        luts_pass.set_bind_group(
            0,
            &bind_groups.aerial_view_lut,
            &[
                atmosphere_uniforms_offset.index(),
                settings_uniforms_offset.index(),
                view_uniforms_offset.offset,
                lights_uniforms_offset.offset,
            ],
        );

        dispatch_2d(&mut luts_pass, settings.aerial_view_lut_size.xy());
        lut_cache.set_aerial_view(aerial_view_key);
    }
    pass_span.end(&mut luts_pass);
}

pub fn render_sky(
    view: ViewQuery<(
        &ExtractedCamera,
        &AtmosphereBindGroups,
        &ViewTarget,
        &DynamicUniformIndex<GpuAtmosphere>,
        &DynamicUniformIndex<GpuAtmosphereSettings>,
        &AtmosphereTransformsOffset,
        &ViewUniformOffset,
        &ViewLightsUniformOffset,
        &RenderSkyPipelineId,
        Option<&MainPassResolutionOverride>,
    )>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
) {
    let (
        camera,
        atmosphere_bind_groups,
        view_target,
        atmosphere_uniforms_offset,
        settings_uniforms_offset,
        atmosphere_transforms_offset,
        view_uniforms_offset,
        lights_uniforms_offset,
        render_sky_pipeline_id,
        resolution_override,
    ) = view.into_inner();

    let Some(render_sky_pipeline) = pipeline_cache.get_render_pipeline(render_sky_pipeline_id.0)
    else {
        return;
    }; //TODO: warning

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let command_encoder = ctx.command_encoder();

    let mut render_sky_pass = command_encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("render_sky"),
        color_attachments: &[Some(view_target.get_color_attachment())],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let pass_span = diagnostics.pass_span(&mut render_sky_pass, "render_sky");

    if let Some(viewport) =
        Viewport::from_viewport_and_override(camera.viewport.as_ref(), resolution_override)
    {
        render_sky_pass.set_viewport(
            viewport.physical_position.x as f32,
            viewport.physical_position.y as f32,
            viewport.physical_size.x as f32,
            viewport.physical_size.y as f32,
            viewport.depth.start,
            viewport.depth.end,
        );
    }

    render_sky_pass.set_pipeline(render_sky_pipeline);
    render_sky_pass.set_bind_group(
        0,
        &atmosphere_bind_groups.render_sky,
        &[
            atmosphere_uniforms_offset.index(),
            settings_uniforms_offset.index(),
            atmosphere_transforms_offset.index(),
            view_uniforms_offset.offset,
            lights_uniforms_offset.offset,
        ],
    );
    render_sky_pass.draw(0..3, 0..1);
    pass_span.end(&mut render_sky_pass);
}

fn hash_extra(key: u64, extra: impl Hash) -> u64 {
    FixedHasher.hash_one((key, extra))
}
