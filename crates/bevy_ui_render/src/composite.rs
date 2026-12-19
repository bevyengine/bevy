use crate::{
    init_ui_pipeline, SetUiViewBindGroup, TransparentUi, UiCameraMap, UiCameraView, UiPipeline,
    UI_CAMERA_FAR,
};
use bevy_app::{App, Plugin};
use bevy_asset::{embedded_asset, load_embedded_asset, AssetServer, Handle};
use bevy_camera::visibility::InheritedVisibility;
use bevy_ecs::{
    prelude::*,
    system::{lifetimeless::Read, SystemParamItem},
};
use bevy_math::{proj, FloatOrd, Rect, UVec4, Vec2, Vec4};
use bevy_render::{
    render_phase::{
        AddRenderCommand, DrawFunctions, PhaseItem, PhaseItemExtraIndex, RenderCommand,
        RenderCommandResult, SetItemPipeline, TrackedRenderPass, ViewSortedRenderPhases,
    },
    render_resource::{
        binding_types::{texture_2d, uniform_buffer},
        BindGroup, BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, BlendState,
        ColorTargetState, ColorWrites, Extent3d, FragmentState, PipelineCache, PrimitiveState,
        PrimitiveTopology, RenderPipelineDescriptor, ShaderStages, ShaderType,
        SpecializedRenderPipeline, SpecializedRenderPipelines, TextureDescriptor, TextureDimension,
        TextureFormat, TextureSampleType, TextureUsages, TextureView, UniformBuffer, VertexState,
    },
    renderer::{RenderDevice, RenderQueue},
    sync_world::MainEntity,
    texture::TextureCache,
    view::{ExtractedView, RetainedViewEntity},
    Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_shader::Shader;
use bevy_ui::{
    BoxShadow, ComputedNode, ComputedStackIndex, ComputedUiRenderTargetInfo,
    ComputedUiTargetCamera, UiCompositeGroup, UiGlobalTransform, Val, ValContext,
};
use bevy_utils::default;

pub struct UiCompositePlugin;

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
            .add_systems(
                RenderStartup,
                init_ui_composite_pipeline.after(init_ui_pipeline),
            )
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
    bounds: Rect,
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
            &ComputedUiRenderTargetInfo,
            &InheritedVisibility,
        )>,
    >,
    children_query: Extract<Query<&Children>>,
    node_query: Extract<
        Query<(
            &ComputedNode,
            &UiGlobalTransform,
            &ComputedStackIndex,
            Option<&BoxShadow>,
        )>,
    >,
    mut stack_indices: Local<Vec<u32>>,
) {
    for group in extracted_groups.0.drain(..) {
        commands.entity(group.begin_entity).despawn();
        commands.entity(group.end_entity).despawn();
    }

    let mut camera_mapper = camera_map.get_mapper();

    for (entity, group, stack_index, target, target_info, visibility) in &group_query {
        let (Some(start), Some(extracted_camera), true) = (
            stack_index.get(),
            camera_mapper.map(target),
            visibility.get(),
        ) else {
            continue;
        };

        // The group is the contiguous run of the stack starting at the group node that only
        // contains its descendants. Descendants stacked elsewhere by a `GlobalZIndex` are not
        // part of the group.
        stack_indices.clear();
        stack_indices.extend(
            children_query
                .iter_descendants(entity)
                .filter_map(|descendant| node_query.get(descendant).ok()?.2.get()),
        );
        stack_indices.sort_unstable();
        let mut end = start;
        for &index in stack_indices.iter() {
            if index == end + 1 {
                end = index;
            }
        }

        // Find the bounds of the group's nodes.
        let mut bounds = Rect::EMPTY;
        for (node, transform, stack_index, box_shadow) in core::iter::once(entity)
            .chain(children_query.iter_descendants(entity))
            .filter_map(|node_entity| node_query.get(node_entity).ok())
        {
            if !stack_index
                .get()
                .is_some_and(|index| (start..=end).contains(&index))
            {
                continue;
            }
            let mut add_rect = |offset: Vec2, half_size: Vec2| {
                for corner in [
                    Vec2::new(-1., -1.),
                    Vec2::new(1., -1.),
                    Vec2::new(1., 1.),
                    Vec2::new(-1., 1.),
                ] {
                    bounds = bounds.union_point(*transform * (offset + corner * half_size));
                }
            };
            add_rect(Vec2::ZERO, 0.5 * node.outlined_node_size());

            // Shadows are drawn outside of the node's rect, this should match the geometry in `box_shadow`.
            if node.is_empty() {
                continue;
            }
            let context = ValContext {
                scale_factor: target_info.scale_factor(),
                physical_size: target_info.physical_size().as_vec2(),
                em_size: node.em_size.0,
                rem_size: node.rem_size.0,
            };
            let resolve_val = |val: Val, base| val.resolve(&context, base).unwrap_or(0.);
            for shadow in box_shadow.iter().flat_map(|box_shadow| box_shadow.iter()) {
                let spread_x = resolve_val(shadow.spread_radius, node.size.x);
                let spread = Vec2::new(spread_x, node.size.y * spread_x / node.size.x);
                let blur_radius = resolve_val(shadow.blur_radius, node.size.x);
                let offset = Vec2::new(
                    resolve_val(shadow.x_offset, node.size.x),
                    resolve_val(shadow.y_offset, node.size.y),
                );
                add_rect(offset, 0.5 * (node.size + spread) + 3. * blur_radius);
            }
        }
        let bounds = bounds.intersect(Rect::from_corners(
            Vec2::ZERO,
            target_info.physical_size().as_vec2(),
        ));
        let min = bounds.min.floor();
        let bounds = Rect {
            min,
            max: bounds.max.ceil().max(min + 1.),
        };

        extracted_groups.0.push(ExtractedUiCompositeGroup {
            begin_entity: commands.spawn_empty().id(),
            end_entity: commands.spawn_empty().id(),
            main_entity: entity.into(),
            extracted_camera,
            start,
            end,
            bounds,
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
    view_layout: BindGroupLayoutDescriptor,
    layout: BindGroupLayoutDescriptor,
    shader: Handle<Shader>,
}

#[derive(ShaderType)]
struct UiCompositeGroupUniform {
    bounds: Vec4,
    opacity: f32,
}

fn init_ui_composite_pipeline(
    mut commands: Commands,
    ui_pipeline: Res<UiPipeline>,
    asset_server: Res<AssetServer>,
) {
    commands.insert_resource(UiCompositePipeline {
        view_layout: ui_pipeline.view_layout.clone(),
        layout: BindGroupLayoutDescriptor::new(
            "ui_composite_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::VERTEX_FRAGMENT,
                (
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    uniform_buffer::<UiCompositeGroupUniform>(false),
                ),
            ),
        ),
        shader: load_embedded_asset!(asset_server.as_ref(), "ui_composite.wesl"),
    });
}

impl SpecializedRenderPipeline for UiCompositePipeline {
    type Key = TextureFormat;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("ui_composite_pipeline".into()),
            layout: vec![self.view_layout.clone(), self.layout.clone()],
            vertex: VertexState {
                shader: self.shader.clone(),
                ..default()
            },
            primitive: PrimitiveState {
                topology: PrimitiveTopology::TriangleStrip,
                ..default()
            },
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
    mut commands: Commands,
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

        // The group's items are drawn to its texture using a view of the group's bounds.
        commands.entity(group.end_entity).insert(ExtractedView {
            retained_view_entity: RetainedViewEntity::new(group.main_entity, None, 0),
            clip_from_view: proj::orthographic(
                group.bounds.min.x,
                group.bounds.max.x,
                group.bounds.max.y,
                group.bounds.min.y,
                0.0,
                UI_CAMERA_FAR,
            ),
            world_from_view: view.world_from_view,
            clip_from_world: None,
            target_format: view.target_format,
            viewport: UVec4::new(
                0,
                0,
                group.bounds.width() as u32,
                group.bounds.height() as u32,
            ),
            color_grading: view.color_grading.clone(),
            invert_culling: false,
        });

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
    render_views: Query<&UiCameraView>,
    camera_views: Query<&ExtractedView>,
) {
    for group in &extracted_groups.0 {
        let Ok(ui_camera_view) = render_views.get(group.extracted_camera) else {
            continue;
        };
        let Ok(view) = camera_views.get(ui_camera_view.0) else {
            continue;
        };

        let texture = texture_cache.get(
            &render_device,
            TextureDescriptor {
                label: Some("ui_composite_group_texture"),
                size: Extent3d {
                    width: group.bounds.width() as u32,
                    height: group.bounds.height() as u32,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: view.target_format,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        );

        let mut uniform = UniformBuffer::from(UiCompositeGroupUniform {
            bounds: Vec4::from((group.bounds.min, group.bounds.max)),
            opacity: group.opacity,
        });
        uniform.write_buffer(&render_device, &render_queue);

        let bind_group = render_device.create_bind_group(
            "ui_composite_bind_group",
            &pipeline_cache.get_bind_group_layout(&composite_pipeline.layout),
            &BindGroupEntries::sequential((&texture.default_view, &uniform)),
        );

        commands.entity(group.end_entity).insert(UiCompositeTarget {
            view: texture.default_view,
            bind_group,
        });
    }
}

pub type DrawUiComposite = (SetItemPipeline, SetUiViewBindGroup<0>, DrawUiCompositeGroup);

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
        pass.set_bind_group(1, &target.bind_group, &[]);
        pass.draw(0..4, 0..1);
        RenderCommandResult::Success
    }
}
