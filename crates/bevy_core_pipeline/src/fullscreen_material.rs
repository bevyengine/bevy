//! This is mostly a pluginified version of the [`custom_post_processing` example](https://github.com/bevyengine/bevy/blob/latest/examples/shader_advanced/custom_post_processing.rs)
//!
//! The plugin will create a new system that runs a fullscreen triangle.
//!
//! Users need to use the [`FullscreenMaterial`] trait to define the parameters like ordering.

use core::any::type_name;
use core::marker::PhantomData;

use crate::{schedule::Core3d, tonemapping::tonemapping, Core3dSystems, FullscreenShader};
use bevy_app::{App, Plugin};
use bevy_asset::AssetServer;
use bevy_ecs::{
    component::Component,
    entity::Entity,
    error::BevyError,
    query::With,
    resource::Resource,
    schedule::{IntoScheduleConfigs, ScheduleConfigs, ScheduleLabel, SystemSet},
    system::{BoxedSystem, Commands, Local, Query, Res, ResMut},
};
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    extract_component::{
        ComponentUniforms, DynamicUniformIndex, ExtractComponent, ExtractComponentPlugin,
        UniformComponentPlugin,
    },
    render_resource::{
        binding_types::{sampler, texture_2d, uniform_buffer},
        encase::internal::WriteInto,
        BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries,
        CachedRenderPipelineId, Canonical, ColorTargetState, ColorWrites, FragmentState,
        Operations, PipelineCache, RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline,
        RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages,
        ShaderType, Specializer, SpecializerKey, TextureFormat, TextureSampleType, TextureView,
        Variants,
    },
    renderer::{RenderContext, RenderDevice, ViewQuery},
    view::{
        ExtractedView, PostProcessBindGroupCache, PostProcessBindGroupCacheBuilder, ViewTarget,
    },
    Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_shader::ShaderRef;
use bevy_utils::default;

/// System set for [`FullscreenMaterial`] systems using the default schedule configuration.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct DefaultFullscreenMaterialSystems;

#[derive(Default)]
pub struct FullscreenMaterialPlugin<T: FullscreenMaterial> {
    _marker: PhantomData<T>,
}

impl<T: FullscreenMaterial> Plugin for FullscreenMaterialPlugin<T> {
    fn build(&self, app: &mut App) {
        app.add_plugins((
            ExtractComponentPlugin::<T>::default(),
            UniformComponentPlugin::<T>::default(),
        ));

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        render_app
            .add_systems(RenderStartup, init_pipeline::<T>)
            .add_systems(
                Render,
                (
                    prepare_fullscreen_material_pipelines::<T>.in_set(RenderSystems::Prepare),
                    prepare_bind_groups::<T>.in_set(RenderSystems::PrepareBindGroups),
                ),
            );

        let system = T::schedule_configs(fullscreen_material_system::<T>.into_configs());
        render_app.add_systems(T::schedule(), system);
    }
}

/// A trait to define a material that will render to the entire screen using a fullscreen triangle.
pub trait FullscreenMaterial:
    Component + ExtractComponent<RenderApp> + Clone + Copy + ShaderType + WriteInto + Default
{
    /// The shader that will run on the entire screen using a fullscreen triangle.
    fn fragment_shader() -> ShaderRef;

    /// The schedule this effect runs in.
    ///
    /// Defaults to [`Core3d`] for 3D post-processing effects.
    fn schedule() -> impl ScheduleLabel + Clone {
        Core3d
    }

    /// Configures this effect's system set and system order.
    ///
    /// By default it's in [`Core3dSystems::PostProcess`] and before [`tonemapping`].
    fn schedule_configs(system: ScheduleConfigs<BoxedSystem>) -> ScheduleConfigs<BoxedSystem> {
        system
            .in_set(Core3dSystems::PostProcess)
            .in_set(DefaultFullscreenMaterialSystems)
            .before(tonemapping)
    }
}

#[derive(Resource)]
pub struct FullscreenMaterialPipeline<T: FullscreenMaterial> {
    layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    variants: Variants<RenderPipeline, FullscreenMaterialPipelineSpecializer>,
    _marker: PhantomData<T>,
}

struct FullscreenMaterialPipelineSpecializer;

#[derive(PartialEq, Eq, Hash, Clone, Copy, SpecializerKey)]
struct FullscreenMaterialPipelineKey {
    target_format: TextureFormat,
}

impl Specializer<RenderPipeline> for FullscreenMaterialPipelineSpecializer {
    type Key = FullscreenMaterialPipelineKey;

    fn specialize(
        &self,
        key: Self::Key,
        descriptor: &mut RenderPipelineDescriptor,
    ) -> Result<Canonical<Self::Key>, BevyError> {
        let fragment = descriptor.fragment_mut()?;
        let color_target_state = ColorTargetState {
            format: key.target_format,
            blend: None,
            write_mask: ColorWrites::ALL,
        };
        fragment.set_target(0, color_target_state);
        Ok(key)
    }
}

fn init_pipeline<T: FullscreenMaterial>(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    asset_server: Res<AssetServer>,
    fullscreen_shader: Res<FullscreenShader>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "fullscreen_material_bind_group_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<T>(true),
            ),
        ),
    );
    let sampler = render_device.create_sampler(&SamplerDescriptor::default());
    let shader = match T::fragment_shader() {
        ShaderRef::Default => {
            unimplemented!(
                "FullscreenMaterial::fragment_shader() must not return ShaderRef::Default"
            )
        }
        ShaderRef::Handle(handle) => handle,
        ShaderRef::Path(path) => asset_server.load(path),
    };

    let vertex_state = fullscreen_shader.to_vertex_state();
    let desc = RenderPipelineDescriptor {
        label: Some(format!("fullscreen_material_pipeline<{}>", type_name::<T>()).into()),
        layout: vec![layout.clone()],
        vertex: vertex_state,
        fragment: Some(FragmentState {
            shader,
            targets: vec![Some(ColorTargetState {
                format: TextureFormat::Rgba8UnormSrgb,
                blend: None,
                write_mask: ColorWrites::ALL,
            })],
            ..default()
        }),
        ..default()
    };

    commands.insert_resource(FullscreenMaterialPipeline::<T> {
        layout,
        sampler,
        variants: Variants::new(FullscreenMaterialPipelineSpecializer, desc),
        _marker: PhantomData,
    });
}

#[derive(Component)]
pub struct FullscreenMaterialPipelineId<T: FullscreenMaterial>(
    pub CachedRenderPipelineId,
    PhantomData<T>,
);

fn prepare_fullscreen_material_pipelines<T: FullscreenMaterial>(
    mut commands: Commands,
    pipeline_cache: Res<PipelineCache>,
    mut pipeline: ResMut<FullscreenMaterialPipeline<T>>,
    views: Query<(Entity, &ExtractedView, Option<&T>), With<ExtractedCamera>>,
) -> Result<(), BevyError> {
    for (entity, view, material) in &views {
        if material.is_none() {
            commands
                .entity(entity)
                .remove::<FullscreenMaterialPipelineId<T>>();
            continue;
        }

        let pipeline_key = FullscreenMaterialPipelineKey {
            target_format: view.target_format,
        };
        let pipeline_id = pipeline
            .variants
            .specialize(&pipeline_cache, pipeline_key)?;

        commands
            .entity(entity)
            .insert(FullscreenMaterialPipelineId::<T>(pipeline_id, PhantomData));
    }

    Ok(())
}

/// Holds the bind groups for both main textures
///
/// We can't know ahead of time which one is the source or destination so we create a bind group
/// for both
#[derive(Component)]
pub struct FullscreenMaterialBindGroup<T: FullscreenMaterial> {
    cache: PostProcessBindGroupCache,
    // This is in case someone wants multiple `FullscreenMaterial` per camera
    _marker: PhantomData<T>,
}

/// Prepare the bind groups for both main textures for all views that have a [`FullscreenMaterial`]
fn prepare_bind_groups<T: FullscreenMaterial>(
    mut commands: Commands,
    mut view: Query<(
        Entity,
        &ViewTarget,
        Option<&mut FullscreenMaterialBindGroup<T>>,
        Option<&T>,
    )>,
    fullscreen_pipeline: Option<Res<FullscreenMaterialPipeline<T>>>,
    pipeline_cache: Res<PipelineCache>,
    data_uniforms: Res<ComponentUniforms<T>>,
    render_device: Res<RenderDevice>,
) {
    let Some(fullscreen_pipeline) = fullscreen_pipeline else {
        return;
    };
    let Some(settings_binding) = data_uniforms.uniforms().binding() else {
        return;
    };

    for (entity, view_target, mut maybe_bind_groups, material) in &mut view {
        if material.is_none() {
            commands
                .entity(entity)
                .remove::<FullscreenMaterialBindGroup<T>>();
            continue;
        }

        let builder = PostProcessBindGroupCacheBuilder::new(|texture: &TextureView| {
            (
                texture.id(),
                render_device.create_bind_group(
                    "fullscreen_material_bind_group",
                    &pipeline_cache.get_bind_group_layout(&fullscreen_pipeline.layout),
                    &BindGroupEntries::sequential((
                        texture,
                        &fullscreen_pipeline.sampler,
                        settings_binding.clone(),
                    )),
                ),
            )
        });

        if let Some(bind_groups) = &mut maybe_bind_groups {
            if bind_groups.cache.should_update(view_target) {
                bind_groups.cache.update(view_target, builder);
            }
        } else {
            commands.entity(entity).insert(FullscreenMaterialBindGroup {
                cache: builder.generate_bind_groups(view_target),
                _marker: PhantomData::<T>,
            });
        }
    }
}

pub fn fullscreen_material_system<T: FullscreenMaterial>(
    view: ViewQuery<(
        &ViewTarget,
        &DynamicUniformIndex<T>,
        &FullscreenMaterialBindGroup<T>,
        &FullscreenMaterialPipelineId<T>,
    )>,
    pipeline_cache: Res<PipelineCache>,
    mut ctx: RenderContext,
    mut pass_label: Local<String>,
) {
    let (view_target, settings_index, bind_groups, pipeline_id) = view.into_inner();

    let Some(pipeline) = pipeline_cache.get_render_pipeline(pipeline_id.0) else {
        return;
    };

    let post_process = view_target.post_process_write();
    let source = post_process.source;
    let destination = post_process.destination;

    let bind_group = bind_groups.cache.get_current_bind_group(source);

    if pass_label.is_empty() {
        *pass_label = format!("fullscreen_material_pass<{}>", type_name::<T>());
    }
    let pass_descriptor = RenderPassDescriptor {
        label: Some(&pass_label),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations::default(),
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    };

    {
        let diagnostics = ctx.diagnostic_recorder();
        let diagnostics = diagnostics.as_deref();

        let mut render_pass = ctx.command_encoder().begin_render_pass(&pass_descriptor);
        let pass_span = diagnostics.pass_span(&mut render_pass, pass_label.clone());

        render_pass.set_pipeline(pipeline);
        render_pass.set_bind_group(0, bind_group, &[settings_index.index()]);
        render_pass.draw(0..3, 0..1);
        pass_span.end(&mut render_pass);
    }
}
