use super::{
    pipeline::{CompositePipelineIds, DepthOfFieldPipelines},
    resources::{
        DepthOfFieldHistory, DepthOfFieldLights, DepthOfFieldTextures, LayerTextures, TILE_SIZE,
    },
    settings::DepthOfFieldUniform,
};
use bevy_core_pipeline::prepass::ViewPrepassTextures;
use bevy_ecs::system::Res;
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    extract_component::{ComponentUniforms, DynamicUniformIndex},
    render_resource::{
        BindGroupEntries, ComputePassDescriptor, PipelineCache, RenderPassColorAttachment,
        RenderPassDescriptor, TextureView,
    },
    renderer::{RenderContext, ViewQuery},
    view::{Msaa, ViewDepthStencilTexture, ViewTarget},
};
use bevy_utils::default;

fn attachment(view: &TextureView) -> Option<RenderPassColorAttachment<'_>> {
    Some(RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: default(),
    })
}

fn layer_attachments(layers: &LayerTextures) -> [Option<RenderPassColorAttachment<'_>>; 3] {
    [&layers.background, &layers.foreground, &layers.guessed]
        .map(|texture| attachment(&texture.default_view))
}

/// Renders the depth of field effect for a view, in [`Core3dSystems::EarlyPostProcess`].
///
/// [`Core3dSystems::EarlyPostProcess`]: bevy_core_pipeline::schedule::Core3dSystems::EarlyPostProcess
pub fn depth_of_field(
    view: ViewQuery<(
        &ExtractedCamera,
        &ViewTarget,
        &ViewDepthStencilTexture,
        &Msaa,
        &DepthOfFieldUniform,
        &DynamicUniformIndex<DepthOfFieldUniform>,
        &DepthOfFieldTextures,
        &DepthOfFieldLights,
        &CompositePipelineIds,
        Option<(&DepthOfFieldHistory, &ViewPrepassTextures)>,
    )>,
    pipelines: Res<DepthOfFieldPipelines>,
    pipeline_cache: Res<PipelineCache>,
    uniforms: Res<ComponentUniforms<DepthOfFieldUniform>>,
    mut ctx: RenderContext,
) {
    let (
        camera,
        target,
        depth,
        msaa,
        uniform,
        uniform_index,
        textures,
        lights,
        composite_ids,
        history,
    ) = view.into_inner();
    let multisampled = *msaa != Msaa::Off;
    let temporal =
        history.and_then(|(history, prepass)| Some((history, prepass.motion_vectors_view()?)));
    let (downsample_layout, downsample_id) = pipelines.downsample(multisampled);
    let (
        Some(downsample),
        Some(dilate),
        Some(temporal_filter),
        Some(find_lights),
        Some(gather),
        Some(smooth_layers),
        Some(draw_lights),
        Some(composite),
        Some(depth),
        Some(settings),
    ) = (
        pipeline_cache.get_compute_pipeline(*downsample_id),
        pipeline_cache.get_compute_pipeline(pipelines.dilate),
        pipeline_cache.get_compute_pipeline(pipelines.temporal_filter),
        pipeline_cache.get_compute_pipeline(pipelines.find_lights),
        pipeline_cache.get_render_pipeline(pipelines.gather),
        pipeline_cache.get_render_pipeline(pipelines.smooth_layers),
        pipeline_cache.get_render_pipeline(composite_ids.draw_lights),
        pipeline_cache.get_render_pipeline(composite_ids.composite),
        depth.attachment.depth_stencil_views().depth_only_view(),
        uniforms.uniforms().binding(),
    )
    else {
        return;
    };

    let device = ctx.render_device();
    let layout = |descriptor| pipeline_cache.get_bind_group_layout(descriptor);
    let settings_offset = [uniform_index.index()];
    let post_process = target.post_process_write();
    let downsampled_image = &textures.downsampled_image.default_view;
    let image_without_lights = &textures.image_without_lights.default_view;
    let tiles = &textures.tiles.default_view;
    let dilated_tiles = &textures.dilated_tiles.default_view;
    let layers = &textures.layers;
    let smoothed_layers = &textures.smoothed_layers;

    let downsample_group = device.create_bind_group(
        "dof_downsample",
        &layout(downsample_layout),
        &BindGroupEntries::sequential((
            settings.clone(),
            post_process.source,
            depth,
            downsampled_image,
            tiles,
            &pipelines.linear_sampler,
            &pipelines.nearest_sampler,
        )),
    );
    let dilate_group = device.create_bind_group(
        "dof_dilate",
        &layout(&pipelines.dilate_layout),
        &BindGroupEntries::sequential((settings.clone(), tiles, dilated_tiles)),
    );
    let filtered = temporal.map(|(history, motion_vectors)| {
        let group = device.create_bind_group(
            "dof_temporal_filter",
            &layout(&pipelines.temporal_filter_layout),
            &BindGroupEntries::sequential((
                settings.clone(),
                motion_vectors,
                downsampled_image,
                history.last(),
                &pipelines.linear_sampler,
                &history.filtered_image,
                history.current(),
            )),
        );
        (group, &history.filtered_image)
    });
    let filtered_image = filtered
        .as_ref()
        .map_or(downsampled_image, |(_, image)| *image);
    let find_lights_group = device.create_bind_group(
        "dof_find_lights",
        &layout(&pipelines.find_lights_layout),
        &BindGroupEntries::sequential((
            filtered_image,
            image_without_lights,
            lights.lights.as_entire_binding(),
            lights.draw_arguments.as_entire_binding(),
            settings.clone(),
        )),
    );
    let gather_group = device.create_bind_group(
        "dof_gather",
        &layout(&pipelines.gather_layout),
        &BindGroupEntries::sequential((settings.clone(), image_without_lights, dilated_tiles)),
    );
    let smooth_layers_group = device.create_bind_group(
        "dof_smooth_layers",
        &layout(&pipelines.smooth_layers_layout),
        &BindGroupEntries::sequential((
            dilated_tiles,
            &layers.background.default_view,
            &layers.foreground.default_view,
            &layers.guessed.default_view,
        )),
    );
    let draw_lights_group = device.create_bind_group(
        "dof_draw_lights",
        &layout(pipelines.draw_lights_layout(multisampled)),
        &BindGroupEntries::sequential((
            settings.clone(),
            depth,
            &smoothed_layers.foreground.default_view,
            &pipelines.linear_sampler,
            lights.lights.as_entire_binding(),
        )),
    );
    let composite_group = device.create_bind_group(
        "dof_composite",
        &layout(pipelines.composite_layout(multisampled)),
        &BindGroupEntries::sequential((
            settings,
            post_process.source,
            depth,
            dilated_tiles,
            &smoothed_layers.background.default_view,
            &smoothed_layers.foreground.default_view,
            &smoothed_layers.guessed.default_view,
            &pipelines.linear_sampler,
            &pipelines.nearest_sampler,
        )),
    );

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();
    let time_span = diagnostics.time_span(ctx.command_encoder(), "depth_of_field");

    {
        let tile_count = uniform.tile_count();
        let dilate_count = tile_count.map(|n| n.div_ceil(TILE_SIZE));
        let mut pass = ctx
            .command_encoder()
            .begin_compute_pass(&ComputePassDescriptor {
                label: Some("dof_compute"),
                timestamp_writes: None,
            });
        pass.set_pipeline(downsample);
        pass.set_bind_group(0, &downsample_group, &settings_offset);
        pass.dispatch_workgroups(tile_count.x, tile_count.y, 1);
        pass.set_pipeline(dilate);
        pass.set_bind_group(0, &dilate_group, &settings_offset);
        pass.dispatch_workgroups(dilate_count.x, dilate_count.y, 1);
        if let Some((group, _)) = &filtered {
            pass.set_pipeline(temporal_filter);
            pass.set_bind_group(0, group, &settings_offset);
            pass.dispatch_workgroups(tile_count.x, tile_count.y, 1);
        }
        pass.set_pipeline(find_lights);
        pass.set_bind_group(0, &find_lights_group, &settings_offset);
        pass.dispatch_workgroups(tile_count.x, tile_count.y, 1);
    }

    {
        let targets = layer_attachments(layers);
        let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("dof_gather"),
            color_attachments: &targets,
            ..default()
        });
        pass.set_render_pipeline(gather);
        pass.set_bind_group(0, &gather_group, &settings_offset);
        pass.draw(0..3, 0..1);
    }

    {
        let targets = layer_attachments(smoothed_layers);
        let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("dof_smooth_layers"),
            color_attachments: &targets,
            ..default()
        });
        pass.set_render_pipeline(smooth_layers);
        pass.set_bind_group(0, &smooth_layers_group, &[]);
        pass.draw(0..3, 0..1);
    }

    {
        let targets = [attachment(post_process.destination)];
        let mut pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("dof_composite"),
            color_attachments: &targets,
            ..default()
        });
        if let Some(viewport) = &camera.viewport {
            pass.set_camera_viewport(viewport);
        }
        pass.set_render_pipeline(composite);
        pass.set_bind_group(0, &composite_group, &settings_offset);
        pass.draw(0..3, 0..1);
        pass.set_render_pipeline(draw_lights);
        pass.set_bind_group(0, &draw_lights_group, &settings_offset);
        pass.draw_indirect(&lights.draw_arguments, 0);
    }

    time_span.end(ctx.command_encoder());
}
