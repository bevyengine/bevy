use crate::{extract_layout::ExtractedUiLayout, TransparentUi, UiCameraMap, UiCameraView};
use bevy_app::{App, Plugin};
use bevy_asset::{embedded_asset, Asset, AssetApp, AssetId, AssetServer, Handle};
use bevy_camera::visibility::InheritedVisibility;
use bevy_color::{Color, ColorToComponents};
use bevy_core_pipeline::FullscreenShader;
use bevy_ecs::{
    prelude::*,
    query::ROQueryItem,
    system::{
        lifetimeless::{Read, SRes},
        StaticSystemParam, SystemParamItem,
    },
};
use bevy_math::{FloatOrd, Mat3, Mat4, Rect, Vec2, Vec3, Vec4};
use bevy_reflect::{prelude::ReflectDefault, Reflect, TypePath};
use bevy_render::{
    material_bind_groups::FallbackBuffer,
    render_asset::{PrepareAssetError, RenderAsset, RenderAssetPlugin, RenderAssets},
    render_phase::{
        AddRenderCommand, DrawFunctionId, DrawFunctions, PhaseItem, PhaseItemExtraIndex,
        RenderCommand, RenderCommandResult, SetItemPipeline, TrackedRenderPass,
        ViewSortedRenderPhases,
    },
    render_resource::{
        binding_types::{sampler, texture_2d, uniform_buffer},
        AsBindGroup, AsBindGroupError, AsBindGroupShaderType, BindGroup, BindGroupEntries,
        BindGroupLayoutDescriptor, BindGroupLayoutEntries, BindingResources, BlendState,
        CachedRenderPipelineId, ColorTargetState, ColorWrites, FilterMode, FragmentState,
        PipelineCache, RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor,
        ShaderStages, ShaderType, SpecializedRenderPipeline, SpecializedRenderPipelines,
        TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages,
        TextureView, UniformBuffer,
    },
    renderer::{RenderDevice, RenderQueue},
    storage::GpuShaderBuffer,
    sync_world::{MainEntity, MainEntityHashMap},
    texture::{GpuImage, TextureCache},
    view::{ExtractedView, ViewTarget},
    Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems,
};
use bevy_shader::{load_shader_library, Shader, ShaderRef};
use bevy_ui::{ComputedStackIndex, ComputedUiTargetCamera, Node, UiStack};
use bevy_utils::{default, once};
use core::{marker::PhantomData, ops::RangeInclusive};
use tracing::warn;

pub struct UiCompositePlugin;

impl Plugin for UiCompositePlugin {
    fn build(&self, app: &mut App) {
        load_shader_library!(app, "ui_composite_group.wesl");
        embedded_asset!(app, "ui_color_filter_material.wesl");

        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .init_resource::<ExtractedUiCompositeGroups>()
                .add_render_command::<TransparentUi, DrawUiCompositeBegin>()
                .add_systems(RenderStartup, init_ui_composite_group_layout)
                .add_systems(ExtractSchedule, extract_ui_composite_groups)
                .add_systems(
                    Render,
                    (
                        queue_ui_composite_groups.in_set(RenderSystems::Queue),
                        prepare_ui_composite_groups.in_set(RenderSystems::PrepareBindGroups),
                    ),
                );
        }

        app.add_plugins(UiCompositeMaterialPlugin::<UiColorFilterMaterial>::default());
    }
}

/// Marker component. Sets the node as the root of a composite group.
#[derive(Component, Debug, Copy, Clone, Default, Reflect)]
#[reflect(Component, Default, Debug, Clone)]
#[require(Node)]
pub struct UiCompositeGroup;

pub trait UiCompositeMaterial: AsBindGroup + Asset + Clone + Sized {
    /// Returns this materials fragment shader.
    ///
    /// If [`ShaderRef::Default`] is returned, nothing is draw.
    fn fragment_shader() -> ShaderRef;
}

/// Component containing the shader for a composite group.
#[derive(Component, Clone, Debug)]
#[require(UiCompositeGroup)]
pub struct UiCompositeNode<M: UiCompositeMaterial = UiColorFilterMaterial>(
    UiCompositeNodeMaterial<M>,
);

/// Wrapper that contains a handle to the composite group's shader or a builtin material.
#[derive(Clone, Debug)]
enum UiCompositeNodeMaterial<M: UiCompositeMaterial> {
    Handle(Handle<M>),
    Value(M),
}

impl<M: UiCompositeMaterial> UiCompositeNode<M> {
    pub fn from_handle(handle: Handle<M>) -> Self {
        Self(UiCompositeNodeMaterial::Handle(handle))
    }

    pub fn handle(&self) -> Option<&Handle<M>> {
        match &self.0 {
            UiCompositeNodeMaterial::Handle(handle) => Some(handle),
            UiCompositeNodeMaterial::Value(_) => None,
        }
    }

    pub fn get(&self) -> Option<&M> {
        match &self.0 {
            UiCompositeNodeMaterial::Handle(_) => None,
            UiCompositeNodeMaterial::Value(material) => Some(material),
        }
    }

    pub fn get_mut(&mut self) -> Option<&mut M> {
        match &mut self.0 {
            UiCompositeNodeMaterial::Handle(_) => None,
            UiCompositeNodeMaterial::Value(material) => Some(material),
        }
    }
}

impl UiCompositeNode<UiColorFilterMaterial> {
    /// Construct a composite node using the built-in `UiColorFilterMaterial` material with the
    /// given opacity, where `0.` is fully transparent, and `1.` is fully opaque.
    pub fn opacity(opacity: f32) -> Self {
        Self::from(UiColorFilterMaterial {
            opacity,
            ..default()
        })
    }

    /// Construct a composite node using the built-in `UiColorFilterMaterial` material with the
    /// given tint. The group's color is multiplied by the tint, [`Color::WHITE`] leaves it
    /// unchanged.
    pub fn tint(tint: impl Into<Color>) -> Self {
        Self::from(UiColorFilterMaterial {
            tint: tint.into(),
            ..default()
        })
    }

    /// Construct a composite node using the built-in `UiColorFilterMaterial` material with the
    /// given brightness, where `0.` is black, and `1.` is unchanged.
    pub fn brightness(brightness: f32) -> Self {
        Self::from(UiColorFilterMaterial {
            brightness,
            ..default()
        })
    }

    /// Construct a composite node using the built-in `UiColorFilterMaterial` material with the
    /// given contrast, where `0.` is uniform gray, and `1.` is unchanged.
    pub fn contrast(contrast: f32) -> Self {
        Self::from(UiColorFilterMaterial {
            contrast,
            ..default()
        })
    }

    /// Construct a composite node using the built-in `UiColorFilterMaterial` material with the
    /// given saturation, where `0.` is grayscale, and `1.` is unchanged.
    pub fn saturation(saturation: f32) -> Self {
        Self::from(UiColorFilterMaterial {
            saturation,
            ..default()
        })
    }

    /// Construct a composite node using the built-in `UiColorFilterMaterial` material with the
    /// given hue rotation in radians, where `0.` is unchanged.
    pub fn hue_rotation(hue_rotation: f32) -> Self {
        Self::from(UiColorFilterMaterial {
            hue_rotation,
            ..default()
        })
    }

    /// Set the `UiColorFilterMaterial`'s opacity.
    pub fn with_opacity(mut self, opacity: f32) -> Self {
        self.get_mut()
            .expect("`with_opacity` called on a `UiCompositeNode` holding a handle")
            .opacity = opacity;
        self
    }

    /// Set the `UiColorFilterMaterial`'s tint.
    pub fn with_tint(mut self, tint: impl Into<Color>) -> Self {
        self.get_mut()
            .expect("`with_tint` called on a `UiCompositeNode` holding a handle")
            .tint = tint.into();
        self
    }

    /// Set the `UiColorFilterMaterial`'s brightness.
    pub fn with_brightness(mut self, brightness: f32) -> Self {
        self.get_mut()
            .expect("`with_brightness` called on a `UiCompositeNode` holding a handle")
            .brightness = brightness;
        self
    }

    /// Set the `UiColorFilterMaterial`'s contrast.
    pub fn with_contrast(mut self, contrast: f32) -> Self {
        self.get_mut()
            .expect("`with_contrast` called on a `UiCompositeNode` holding a handle")
            .contrast = contrast;
        self
    }

    /// Set the `UiColorFilterMaterial`'s saturation.
    pub fn with_saturation(mut self, saturation: f32) -> Self {
        self.get_mut()
            .expect("`with_saturation` called on a `UiCompositeNode` holding a handle")
            .saturation = saturation;
        self
    }

    /// Set the `UiColorFilterMaterial`'s hue rotation.
    pub fn with_hue_rotation(mut self, hue_rotation: f32) -> Self {
        self.get_mut()
            .expect("`with_hue_rotation` called on a `UiCompositeNode` holding a handle")
            .hue_rotation = hue_rotation;
        self
    }
}

impl From<UiColorFilterMaterial> for UiCompositeNode<UiColorFilterMaterial> {
    fn from(color_filter: UiColorFilterMaterial) -> Self {
        Self(UiCompositeNodeMaterial::Value(color_filter))
    }
}

/// Data for the builtin shader.
#[derive(Asset, TypePath, AsBindGroup, Debug, Clone)]
#[uniform(0, UiColorFilterUniform)]
pub struct UiColorFilterMaterial {
    /// Opacity applied to the group, where `0.` is fully transparent, and `1.` is fully opaque.
    pub opacity: f32,
    /// Tint color applied to the group, where [`Color::WHITE`] is unchanged.
    pub tint: Color,
    /// Brightness applied to the group, where `0.` is black, and `1.` is unchanged.
    pub brightness: f32,
    /// Contrast applied to the group, where `0.` is uniform gray, and `1.` is unchanged.
    pub contrast: f32,
    /// Saturation applied to the group, where `0.` is grayscale, and `1.` is unchanged.
    pub saturation: f32,
    /// Hue rotation in radians applied to the group, where `0.` is unchanged.
    pub hue_rotation: f32,
}

impl Default for UiColorFilterMaterial {
    fn default() -> Self {
        Self {
            opacity: 1.,
            tint: Color::WHITE,
            brightness: 1.,
            contrast: 1.,
            saturation: 1.,
            hue_rotation: 0.,
        }
    }
}

/// Uniform for the builtin shader.
#[derive(Clone, Default, ShaderType)]
pub struct UiColorFilterUniform {
    pub matrix: Mat4,
    pub offset: Vec4,
}

impl AsBindGroupShaderType<UiColorFilterUniform> for UiColorFilterMaterial {
    fn as_bind_group_shader_type(&self, _images: &RenderAssets<GpuImage>) -> UiColorFilterUniform {
        // The filters are applied in the order: tint and brightness, contrast, saturation, hue
        // rotation, opacity.
        let tint = self.tint.to_linear().to_vec4();
        let scale = Mat4::from_diagonal((tint.truncate() * self.brightness).extend(tint.w));

        let contrast = Mat4::from_diagonal(Vec3::splat(self.contrast).extend(1.));
        let contrast_offset = Vec3::splat(0.5 * (1. - self.contrast)).extend(0.);

        let luminance = Vec3::new(0.2126, 0.7152, 0.0722) * (1. - self.saturation);
        let saturation = Mat4::from_mat3(
            Mat3::from_cols(
                Vec3::splat(luminance.x),
                Vec3::splat(luminance.y),
                Vec3::splat(luminance.z),
            ) + Mat3::from_diagonal(Vec3::splat(self.saturation)),
        );

        let hue_rotation = Mat4::from_axis_angle(Vec3::ONE.normalize(), self.hue_rotation);

        let opacity = Mat4::from_diagonal(Vec4::new(1., 1., 1., self.opacity));

        let after_contrast = opacity * hue_rotation * saturation;
        UiColorFilterUniform {
            matrix: after_contrast * contrast * scale,
            offset: after_contrast * contrast_offset,
        }
    }
}

impl UiCompositeMaterial for UiColorFilterMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://bevy_ui_render/ui_color_filter_material.wesl".into()
    }
}

pub struct ExtractedUiCompositeGroup {
    start: Entity,
    end: Entity,
    main_entity: MainEntity,
    extracted_camera: Entity,
    stack_range: RangeInclusive<u32>,
    draw: Option<(DrawFunctionId, CachedRenderPipelineId)>,
}

#[derive(Resource, Default)]
pub struct ExtractedUiCompositeGroups(Vec<ExtractedUiCompositeGroup>);

#[derive(Component)]
pub struct UiCompositeTarget {
    pub view: TextureView,
    pub end_entity: Entity,
}

#[derive(Component)]
pub struct UiCompositeGroupBindGroup(BindGroup);

fn extract_ui_composite_groups(
    mut commands: Commands,
    mut extracted_groups: ResMut<ExtractedUiCompositeGroups>,
    camera_map: Extract<UiCameraMap>,
    group_query: Extract<
        Query<
            (
                Entity,
                &ComputedStackIndex,
                &ComputedUiTargetCamera,
                &InheritedVisibility,
            ),
            With<UiCompositeGroup>,
        >,
    >,
    ui_stack: Extract<Res<UiStack>>,
) {
    for group in extracted_groups.0.drain(..) {
        commands.entity(group.start).despawn();
        commands.entity(group.end).despawn();
    }

    let mut camera_mapper = camera_map.get_mapper();

    for (entity, stack_index, target, visibility) in &group_query {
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
            start: commands.spawn_empty().id(),
            end: commands.spawn_empty().id(),
            main_entity: entity.into(),
            extracted_camera,
            stack_range: start..=end,
            draw: None,
        });
    }

    // Queue inner groups first, so that with a stable sort an inner group's end item is ordered
    // before the end item of an outer group that ends at the same stack index.
    extracted_groups
        .0
        .sort_by_key(|group| core::cmp::Reverse(*group.stack_range.start()));
}

#[derive(Resource)]
pub struct UiCompositeGroupLayout {
    layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
}

#[derive(ShaderType)]
struct UiCompositeGroupUniform {
    node_rect: Vec4,
}

fn init_ui_composite_group_layout(mut commands: Commands, render_device: Res<RenderDevice>) {
    commands.insert_resource(UiCompositeGroupLayout {
        layout: BindGroupLayoutDescriptor::new(
            "ui_composite_group_layout",
            &BindGroupLayoutEntries::sequential(
                ShaderStages::FRAGMENT,
                (
                    texture_2d(TextureSampleType::Float { filterable: true }),
                    sampler(SamplerBindingType::Filtering),
                    uniform_buffer::<UiCompositeGroupUniform>(false),
                ),
            ),
        ),
        sampler: render_device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..default()
        }),
    });
}

fn queue_ui_composite_groups(
    extracted_groups: Res<ExtractedUiCompositeGroups>,
    mut transparent_render_phases: ResMut<ViewSortedRenderPhases<TransparentUi>>,
    render_views: Query<&UiCameraView>,
    camera_views: Query<&ExtractedView>,
    draw_functions: Res<DrawFunctions<TransparentUi>>,
) {
    let begin_draw_function = draw_functions.read().id::<DrawUiCompositeBegin>();

    for group in &extracted_groups.0 {
        // Groups without a material are drawn normally.
        let Some((draw_function, pipeline)) = group.draw else {
            continue;
        };
        let Ok(view) = render_views
            .get(group.extracted_camera)
            .and_then(|ui_camera_view| camera_views.get(ui_camera_view.0))
        else {
            continue;
        };
        let Some(phase) = transparent_render_phases.get_mut(&view.retained_view_entity) else {
            continue;
        };

        // Dummy item used to indicate the start of the group's phase items, and ensure that no items in the
        // group are merged into the previous batch. Its batch range is empty so it is never drawn.
        phase.add_transient(TransparentUi {
            draw_function: begin_draw_function,
            pipeline,
            entity: (group.start, group.main_entity),
            sort_key: FloatOrd(*group.stack_range.start() as f32 - 0.3),
            batch_range: 0..0,
            extra_index: PhaseItemExtraIndex::None,
            indexed: false,
        });
        // Marks the end of the group's phase items and draws the group's texture.
        phase.add_transient(TransparentUi {
            draw_function,
            pipeline,
            entity: (group.end, group.main_entity),
            sort_key: FloatOrd(*group.stack_range.end() as f32 + 0.3),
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
    group_layout: Res<UiCompositeGroupLayout>,
    mut texture_cache: ResMut<TextureCache>,
    extracted_groups: Res<ExtractedUiCompositeGroups>,
    extracted_layout: Res<ExtractedUiLayout>,
    render_views: Query<(&UiCameraView, &ViewTarget)>,
    camera_views: Query<&ExtractedView>,
) {
    for group in &extracted_groups.0 {
        if group.draw.is_none() {
            continue;
        }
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
                texture_binding_view_dimension: None,
            },
        );

        let mut node_rect = Rect::EMPTY;
        if let Some(layout) = extracted_layout.layout.get(&group.main_entity) {
            let half_size = 0.5 * layout.uinode.size;
            for corner in [
                Vec2::new(-1., -1.),
                Vec2::new(1., -1.),
                Vec2::new(1., 1.),
                Vec2::new(-1., 1.),
            ] {
                node_rect =
                    node_rect.union_point(layout.transform.transform_point2(corner * half_size));
            }
        }
        let mut uniform = UniformBuffer::from(UiCompositeGroupUniform {
            node_rect: Vec4::from((node_rect.min, node_rect.max)),
        });
        uniform.write_buffer(&render_device, &render_queue);

        let bind_group = render_device.create_bind_group(
            "ui_composite_group_bind_group",
            &pipeline_cache.get_bind_group_layout(&group_layout.layout),
            &BindGroupEntries::sequential((&texture.default_view, &group_layout.sampler, &uniform)),
        );

        commands.entity(group.start).insert(UiCompositeTarget {
            view: texture.default_view,
            end_entity: group.end,
        });
        commands
            .entity(group.end)
            .insert(UiCompositeGroupBindGroup(bind_group));
    }
}

/// Dummy draw function used to identify the start of a composite group.
pub struct DrawUiCompositeBegin;

impl<P: PhaseItem> RenderCommand<P> for DrawUiCompositeBegin {
    type Param = ();
    type ViewQuery = ();
    type ItemQuery = ();

    fn render<'w>(
        _item: &P,
        _view: (),
        _entity: Option<()>,
        _param: SystemParamItem<'w, '_, Self::Param>,
        _pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        RenderCommandResult::Skip
    }
}

pub struct UiCompositeMaterialPlugin<M: UiCompositeMaterial>(PhantomData<M>);

impl<M: UiCompositeMaterial> Default for UiCompositeMaterialPlugin<M> {
    fn default() -> Self {
        Self(Default::default())
    }
}

impl<M: UiCompositeMaterial> Plugin for UiCompositeMaterialPlugin<M> {
    fn build(&self, app: &mut App) {
        app.init_asset::<M>().add_plugins(RenderAssetPlugin::<
            PreparedUiCompositeMaterial<M>,
            (GpuImage, GpuShaderBuffer),
        >::default());

        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .add_render_command::<TransparentUi, DrawUiCompositeMaterial<M>>()
                .init_resource::<ExtractedUiCompositeMaterials<M>>()
                .init_resource::<SpecializedRenderPipelines<UiCompositeMaterialPipeline<M>>>()
                .add_systems(
                    RenderStartup,
                    init_ui_composite_material_pipeline::<M>.after(init_ui_composite_group_layout),
                )
                .add_systems(ExtractSchedule, extract_ui_composite_materials::<M>)
                .add_systems(
                    Render,
                    queue_ui_composite_materials::<M>
                        .in_set(RenderSystems::Queue)
                        .before(queue_ui_composite_groups),
                );
        }
    }
}

#[derive(Resource)]
pub struct UiCompositeMaterialPipeline<M: UiCompositeMaterial> {
    group_layout: BindGroupLayoutDescriptor,
    material_layout: BindGroupLayoutDescriptor,
    fullscreen_shader: FullscreenShader,
    fragment_shader: Handle<Shader>,
    marker: PhantomData<M>,
}

fn init_ui_composite_material_pipeline<M: UiCompositeMaterial>(
    mut commands: Commands,
    asset_server: Res<AssetServer>,
    render_device: Res<RenderDevice>,
    group_layout: Res<UiCompositeGroupLayout>,
    fullscreen_shader: Res<FullscreenShader>,
) {
    commands.insert_resource(UiCompositeMaterialPipeline::<M> {
        group_layout: group_layout.layout.clone(),
        material_layout: M::bind_group_layout_descriptor(&render_device),
        fullscreen_shader: fullscreen_shader.clone(),
        fragment_shader: match M::fragment_shader() {
            ShaderRef::Default => Handle::default(),
            ShaderRef::Handle(handle) => handle,
            ShaderRef::Path(path) => asset_server.load(path),
        },
        marker: PhantomData,
    });
}

impl<M: UiCompositeMaterial> SpecializedRenderPipeline for UiCompositeMaterialPipeline<M> {
    type Key = TextureFormat;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        RenderPipelineDescriptor {
            label: Some("ui_composite_material_pipeline".into()),
            layout: vec![self.group_layout.clone(), self.material_layout.clone()],
            vertex: self.fullscreen_shader.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: self.fragment_shader.clone(),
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

pub struct PreparedUiCompositeMaterial<M: UiCompositeMaterial> {
    pub bindings: BindingResources,
    pub bind_group: BindGroup,
    marker: PhantomData<M>,
}

impl<M: UiCompositeMaterial> RenderAsset for PreparedUiCompositeMaterial<M> {
    type SourceAsset = M;

    type Param = (
        SRes<RenderDevice>,
        SRes<PipelineCache>,
        SRes<FallbackBuffer>,
        SRes<RenderAssets<GpuShaderBuffer>>,
        SRes<UiCompositeMaterialPipeline<M>>,
        M::Param,
    );

    fn prepare_asset(
        material: Self::SourceAsset,
        _: AssetId<Self::SourceAsset>,
        (
            render_device,
            pipeline_cache,
            fallback_buffer,
            shader_buffer_assets,
            pipeline,
            material_param,
        ): &mut SystemParamItem<Self::Param>,
        _: Option<&Self>,
    ) -> Result<Self, PrepareAssetError<Self::SourceAsset>> {
        match material.as_bind_group(
            &pipeline.material_layout.clone(),
            render_device,
            pipeline_cache,
            fallback_buffer,
            shader_buffer_assets,
            material_param,
        ) {
            Ok(prepared) => Ok(PreparedUiCompositeMaterial {
                bindings: prepared.bindings,
                bind_group: prepared.bind_group,
                marker: PhantomData,
            }),
            Err(AsBindGroupError::RetryNextUpdate) => {
                Err(PrepareAssetError::RetryNextUpdate(material))
            }
            Err(other) => Err(PrepareAssetError::AsBindGroupError(other)),
        }
    }
}

enum ExtractedUiCompositeMaterial<M: UiCompositeMaterial> {
    Asset(AssetId<M>),
    Value(M),
}

#[derive(Resource)]
pub struct ExtractedUiCompositeMaterials<M: UiCompositeMaterial>(
    MainEntityHashMap<ExtractedUiCompositeMaterial<M>>,
);

impl<M: UiCompositeMaterial> Default for ExtractedUiCompositeMaterials<M> {
    fn default() -> Self {
        Self(Default::default())
    }
}

fn extract_ui_composite_materials<M: UiCompositeMaterial>(
    mut extracted_materials: ResMut<ExtractedUiCompositeMaterials<M>>,
    material_query: Extract<Query<(Entity, &UiCompositeNode<M>)>>,
) {
    extracted_materials.0.clear();
    extracted_materials
        .0
        .extend(material_query.iter().map(|(entity, node)| {
            (
                MainEntity::from(entity),
                match &node.0 {
                    UiCompositeNodeMaterial::Handle(handle) => {
                        ExtractedUiCompositeMaterial::Asset(handle.id())
                    }
                    UiCompositeNodeMaterial::Value(material) => {
                        ExtractedUiCompositeMaterial::Value(material.clone())
                    }
                },
            )
        }));
}

#[derive(Component)]
pub enum UiCompositeMaterialBindGroup<T: UiCompositeMaterial> {
    Asset(AssetId<T>),
    Value {
        bindings: BindingResources,
        bind_group: BindGroup,
    },
}

fn queue_ui_composite_materials<M: UiCompositeMaterial>(
    mut commands: Commands,
    mut extracted_groups: ResMut<ExtractedUiCompositeGroups>,
    extracted_materials: Res<ExtractedUiCompositeMaterials<M>>,
    render_materials: Res<RenderAssets<PreparedUiCompositeMaterial<M>>>,
    material_pipeline: Res<UiCompositeMaterialPipeline<M>>,
    mut pipelines: ResMut<SpecializedRenderPipelines<UiCompositeMaterialPipeline<M>>>,
    pipeline_cache: Res<PipelineCache>,
    render_device: Res<RenderDevice>,
    fallback_buffer: Res<FallbackBuffer>,
    shader_buffer_assets: Res<RenderAssets<GpuShaderBuffer>>,
    material_param: StaticSystemParam<M::Param>,
    render_views: Query<&UiCameraView>,
    camera_views: Query<&ExtractedView>,
    draw_functions: Res<DrawFunctions<TransparentUi>>,
) {
    let draw_function = draw_functions.read().id::<DrawUiCompositeMaterial<M>>();
    let mut material_param = material_param.into_inner();

    for group in &mut extracted_groups.0 {
        let Some(material) = extracted_materials.0.get(&group.main_entity) else {
            continue;
        };
        if group.draw.is_some() {
            once!(warn!(
                "A UI node has more than one composite material, only one of them will be used."
            ));
            continue;
        }
        let bind_group = match material {
            ExtractedUiCompositeMaterial::Asset(material) => {
                if render_materials.get(*material).is_none() {
                    continue;
                }
                UiCompositeMaterialBindGroup::Asset(*material)
            }
            ExtractedUiCompositeMaterial::Value(material) => {
                let Ok(prepared) = material.as_bind_group(
                    &material_pipeline.material_layout,
                    &render_device,
                    &pipeline_cache,
                    &fallback_buffer,
                    &shader_buffer_assets,
                    &mut material_param,
                ) else {
                    continue;
                };
                UiCompositeMaterialBindGroup::Value {
                    bindings: prepared.bindings,
                    bind_group: prepared.bind_group,
                }
            }
        };
        let Ok(view) = render_views
            .get(group.extracted_camera)
            .and_then(|ui_camera_view| camera_views.get(ui_camera_view.0))
        else {
            continue;
        };

        group.draw = Some((
            draw_function,
            pipelines.specialize(&pipeline_cache, &material_pipeline, view.target_format),
        ));
        commands.entity(group.end).insert(bind_group);
    }
}

pub type DrawUiCompositeMaterial<M> = (SetItemPipeline, DrawUiCompositeGroup<M>);

pub struct DrawUiCompositeGroup<M: UiCompositeMaterial>(PhantomData<M>);
impl<P: PhaseItem, M: UiCompositeMaterial> RenderCommand<P> for DrawUiCompositeGroup<M> {
    type Param = SRes<RenderAssets<PreparedUiCompositeMaterial<M>>>;
    type ViewQuery = ();
    type ItemQuery = (
        Read<UiCompositeGroupBindGroup>,
        Read<UiCompositeMaterialBindGroup<M>>,
    );

    #[inline]
    fn render<'w>(
        _item: &P,
        _view: (),
        group: Option<ROQueryItem<'w, '_, Self::ItemQuery>>,
        materials: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some((group_bind_group, material)) = group else {
            return RenderCommandResult::Skip;
        };
        let material_bind_group = match material {
            UiCompositeMaterialBindGroup::Asset(material) => {
                let Some(material) = materials.into_inner().get(*material) else {
                    return RenderCommandResult::Skip;
                };
                &material.bind_group
            }
            UiCompositeMaterialBindGroup::Value { bind_group, .. } => bind_group,
        };
        pass.set_bind_group(0, &group_bind_group.0, &[]);
        pass.set_bind_group(1, material_bind_group, &[]);
        pass.draw(0..3, 0..1);
        RenderCommandResult::Success
    }
}
