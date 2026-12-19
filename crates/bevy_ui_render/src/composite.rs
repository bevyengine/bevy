use crate::{TransparentUi, UiCameraMap, UiCameraView};
use bevy_app::{App, Plugin};
use bevy_asset::{embedded_asset, load_embedded_asset, AssetServer, Handle};
use bevy_camera::visibility::InheritedVisibility;
use bevy_core_pipeline::FullscreenShader;
use bevy_ecs::{
    prelude::*,
    system::{lifetimeless::Read, SystemParamItem},
};
use bevy_math::{FloatOrd, Vec4};
use bevy_reflect::{prelude::ReflectDefault, Reflect};
use bevy_render::{
    render_phase::{
        AddRenderCommand, DrawFunctions, PhaseItem, PhaseItemExtraIndex, RenderCommand,
        RenderCommandResult, SetItemPipeline, TrackedRenderPass, ViewSortedRenderPhases,
    },
    render_resource::{
        binding_types::{texture_2d, uniform_buffer},
        BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, BlendState,
        ColorTargetState, ColorWrites, FragmentState, PipelineCache, RenderPipelineDescriptor,
        ShaderStages, SpecializedRenderPipeline, SpecializedRenderPipelines, TextureDescriptor,
        TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
        UniformBuffer,
    },
    renderer::{RenderDevice, RenderQueue},
    sync_world::MainEntity,
    texture::TextureCache,
    view::{ExtractedView, ViewTarget},
    Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_shader::Shader;
use bevy_ui::{ComputedStackIndex, ComputedUiTargetCamera, Node, UiStack};
use bevy_utils::default;

pub struct UiCompositePlugin;

#[derive(Component, Debug, Copy, Clone, Reflect)]
#[reflect(Component, Default, Debug, Clone)]
#[require(Node)]
pub struct UiCompositeGroup {
    pub opacity: f32,
}

impl Default for UiCompositeGroup {
    fn default() -> Self {
        Self { opacity: 1. }
    }
}

impl Plugin for UiCompositePlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "ui_composite.wesl");

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        render_app
            .init_resource::<ExtractedUiCompositeGroups>()
            .init_resource::<SpecializedRenderPipelines<UiCompositePipeline>>()
            .add_render_command::<TransparentUi, DrawUiComposite>()
            .add_systems(RenderStartup, init_ui_composite_pipeline)
            .add_systems(ExtractSchedule, extract_ui_composite_groups)
            .add_systems(
                Render,
                (
                    queue_ui_composite_groups.in_set(RenderSystems::Queue),
                    prepare_ui_composite_groups.in_set(RenderSystems::PrepareBindGroups),
                ),
            );
    }
}

pub struct ExtractedUiCompositeGroup {
    begin_entity: Entity,
    end_entity: Entity,
    main_entity: MainEntity,
    extracted_camera: Entity,
    start: u32,
    end: u32,
    opacity: f32,
}

#[derive(Resource, Default)]
pub struct ExtractedUiCompositeGroups(Vec<ExtractedUiCompositeGroup>);

#[derive(Component)]
pub struct UiCompositeTarget {
    pub view: TextureView,
    bind_group: BindGroup,
}

fn extract_ui_composite_groups(
    mut commands: Commands,
    mut extracted_groups: ResMut<ExtractedUiCompositeGroups>,
    camera_map: Extract<UiCameraMap>,
    group_query: Extract<
        Query<(
            Entity,
            &UiCompositeGroup,
            &ComputedStackIndex,
            &ComputedUiTargetCamera,
            &InheritedVisibility,
        )>,
    >,
    ui_stack: Extract<Res<UiStack>>,
) {
    for group in extracted_groups.0.drain(..) {
        commands.entity(group.begin_entity).despawn();
        commands.entity(group.end_entity).despawn();
    }

    let mut camera_mapper = camera_map.get_mapper();

    for (entity, group, stack_index, target, visibility) in &group_query {
        let (Some(start), Some(extracted_camera), true) = (
            stack_index.get(),
            camera_mapper.map(target),
            visibility.get(),
        ) else {
            continue;
        };

        // The group's descendants directly follow it in the stack. Descendants stacked elsewhere
        // by a `GlobalZIndex` are not part of the group.
        let end = start + ui_stack.descendants(start as usize).len() as u32;

        extracted_groups.0.push(ExtractedUiCompositeGroup {
            begin_entity: commands.spawn_empty().id(),
            end_entity: commands.spawn_empty().id(),
            main_entity: entity.into(),
            extracted_camera,
            start,
            end,
            opacity: group.opacity,
        });
    }

    // Queue inner groups first, so that with a stable sort an inner group's end item is ordered
    // before the end item of an outer group that ends at the same stack index.
    extracted_groups
        .0
        .sort_by_key(|group| core::cmp::Reverse(group.start));
}

#[derive(Resource)]
pub struct UiCompositePipeline {
    layout: BindGroupLayoutDescriptor,
    fullscreen_shader: FullscreenShader,
    shader: Handle<Shader>,
}

fn init_ui_composite_pipeline(
    mut commands: Commands,
    fullscreen_shader: Res<FullscreenShader>,
    asset_server: Res<AssetServer>,
) {
    commands.insert_resource(UiCompositePipeline {
        layout: BindGroupLayoutDescriptor::new(
            "ui_composite_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    uniform_buffer::<Vec4>(false),
                ),
            ),
        ),
        fullscreen_shader: fullscreen_shader.clone(),
        shader: load_embedded_asset!(asset_server.as_ref(), "ui_composite.wesl"),
    });
}

impl SpecializedRenderPipeline for UiCompositePipeline {
    type Key = TextureFormat;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("ui_composite_pipeline".into()),
            layout: vec![self.layout.clone()],
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                targets: vec![Some(ColorTargetState {
                    format: key,
                    // The group's texture holds premultiplied color.
                    blend: Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            ..default()
        }
    }
}

fn queue_ui_composite_groups(
    extracted_groups: Res<ExtractedUiCompositeGroups>,
    composite_pipeline: Res<UiCompositePipeline>,
    mut pipelines: ResMut<SpecializedRenderPipelines<UiCompositePipeline>>,
    pipeline_cache: Res<PipelineCache>,
    mut transparent_render_phases: ResMut<ViewSortedRenderPhases<TransparentUi>>,
    render_views: Query<&UiCameraView>,
    camera_views: Query<&ExtractedView>,
    draw_functions: Res<DrawFunctions<TransparentUi>>,
) {
    let draw_function = draw_functions.read().id::<DrawUiComposite>();

    for group in &extracted_groups.0 {
        let Ok(view) = render_views
            .get(group.extracted_camera)
            .and_then(|ui_camera_view| camera_views.get(ui_camera_view.0))
        else {
            continue;
        };
        let Some(phase) = transparent_render_phases.get_mut(&view.retained_view_entity) else {
            continue;
        };
        let pipeline =
            pipelines.specialize(&pipeline_cache, &composite_pipeline, view.target_format);

        // Marks the start of the group's phase items. Its batch range is empty so it is never drawn.
        phase.add_transient(TransparentUi {
            draw_function,
            pipeline,
            entity: (group.begin_entity, group.main_entity),
            sort_key: FloatOrd(group.start as f32 - 0.3),
            batch_range: 0..0,
            extra_index: PhaseItemExtraIndex::None,
            indexed: false,
        });
        // Marks the end of the group's phase items and draws the group's texture.
        phase.add_transient(TransparentUi {
            draw_function,
            pipeline,
            entity: (group.end_entity, group.main_entity),
            sort_key: FloatOrd(group.end as f32 + 0.3),
            batch_range: 0..1,
            extra_index: PhaseItemExtraIndex::None,
            indexed: false,
        });
    }
}

fn prepare_ui_composite_groups(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    pipeline_cache: Res<PipelineCache>,
    composite_pipeline: Res<UiCompositePipeline>,
    mut texture_cache: ResMut<TextureCache>,
    extracted_groups: Res<ExtractedUiCompositeGroups>,
    render_views: Query<(&UiCameraView, &ViewTarget)>,
    camera_views: Query<&ExtractedView>,
) {
    for group in &extracted_groups.0 {
        let Ok((ui_camera_view, view_target)) = render_views.get(group.extracted_camera) else {
            continue;
        };
        let Ok(view) = camera_views.get(ui_camera_view.0) else {
            continue;
        };

        let texture = texture_cache.get(
            &render_device,
            TextureDescriptor {
                label: Some("ui_composite_group_texture"),
                size: view_target.main_texture().size(),
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: view.target_format,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        );

        let mut opacity = UniformBuffer::from(Vec4::splat(group.opacity));
        opacity.write_buffer(&render_device, &render_queue);

        let bind_group = render_device.create_bind_group(
            "ui_composite_bind_group",
            &pipeline_cache.get_bind_group_layout(&composite_pipeline.layout),
            &BindGroupEntries::sequential((&texture.default_view, &opacity)),
        );

        commands.entity(group.end_entity).insert(UiCompositeTarget {
            view: texture.default_view,
            bind_group,
        });
    }
}

pub type DrawUiComposite = (SetItemPipeline, DrawUiCompositeGroup);

pub struct DrawUiCompositeGroup;
impl<P: PhaseItem> RenderCommand<P> for DrawUiCompositeGroup {
    type Param = ();
    type ViewQuery = ();
    type ItemQuery = Read<UiCompositeTarget>;

    #[inline]
    fn render<'w>(
        _item: &P,
        _view: (),
        target: Option<&'w UiCompositeTarget>,
        _param: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(target) = target else {
            return RenderCommandResult::Skip;
        };
        pass.set_bind_group(0, &target.bind_group, &[]);
        pass.draw(0..3, 0..1);
        RenderCommandResult::Success
    }
}
