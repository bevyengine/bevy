use core::{
    f32::consts::{FRAC_PI_2, TAU},
    hash::Hash,
    ops::Range,
};

use super::shader_flags::BORDER_ALL;
use crate::clipping::clip_polygon;
use crate::*;
use bevy_asset::*;
use bevy_color::{ColorToComponents, Hsla, Hsva, LinearRgba, Okhsla, Oklaba, Oklcha, Srgba};
use bevy_ecs::{
    prelude::Component,
    system::{
        lifetimeless::{Read, SRes},
        *,
    },
};
use bevy_math::{
    ops::{cos, sin},
    FloatOrd, Rect, Vec2,
};
use bevy_math::{Affine2, Vec2Swizzles};
use bevy_mesh::VertexBufferLayout;
use bevy_render::{
    render_phase::*,
    render_resource::{binding_types::uniform_buffer, *},
    renderer::{RenderDevice, RenderQueue},
    view::*,
    Extract, ExtractSchedule, Render, RenderSystems,
};
use bevy_render::{GpuResourceAppExt, RenderStartup};
use bevy_shader::Shader;
use bevy_ui::{
    BackgroundGradient, BorderGradient, ColorStop, ComputedUiRenderTargetInfo, ConicGradient,
    Gradient, InterpolationColorSpace, LinearGradient, RadialGradient, Val, ValContext,
};
use bevy_utils::default;
use bytemuck::{Pod, Zeroable};

pub struct GradientPlugin;

impl Plugin for GradientPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "gradient.wesl");

        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app
                .add_render_command::<TransparentUi, DrawGradientFns>()
                .init_resource::<ExtractedGradients>()
                .init_gpu_resource::<GradientMeta>()
                .init_gpu_resource::<SpecializedRenderPipelines<GradientPipeline>>()
                .add_systems(RenderStartup, init_gradient_pipeline)
                .add_systems(
                    ExtractSchedule,
                    extract_gradients
                        .in_set(RenderUiSystems::ExtractGradient)
                        .after(extract_uinode_styles),
                )
                .add_systems(
                    Render,
                    (
                        queue_gradient.in_set(RenderSystems::Queue),
                        prepare_gradient.in_set(RenderSystems::PrepareBindGroups),
                    ),
                );
        }
    }
}

#[derive(Component)]
pub struct GradientBatch {
    pub range: Range<u32>,
}

#[derive(Resource)]
pub struct GradientMeta {
    vertices: RawBufferVec<UiGradientVertex>,
    indices: RawBufferVec<u32>,
    view_bind_group: Option<BindGroup>,
}

impl Default for GradientMeta {
    fn default() -> Self {
        Self {
            vertices: RawBufferVec::new(BufferUsages::VERTEX),
            indices: RawBufferVec::new(BufferUsages::INDEX),
            view_bind_group: None,
        }
    }
}

#[derive(Resource)]
pub struct GradientPipeline {
    pub view_layout: BindGroupLayoutDescriptor,
    pub shader: Handle<Shader>,
}

pub fn init_gradient_pipeline(mut commands: Commands, asset_server: Res<AssetServer>) {
    let view_layout = BindGroupLayoutDescriptor::new(
        "ui_gradient_view_layout",
        &BindGroupLayoutEntries::single(
            ShaderStages::VERTEX_FRAGMENT,
            uniform_buffer::<ViewUniform>(true),
        ),
    );

    commands.insert_resource(GradientPipeline {
        view_layout,
        shader: load_embedded_asset!(asset_server.as_ref(), "gradient.wesl"),
    });
}

pub fn compute_gradient_line_length(angle: f32, size: Vec2) -> f32 {
    let center = 0.5 * size;
    let v = Vec2::new(sin(angle), -cos(angle));

    let (pos_corner, neg_corner) = if v.x >= 0.0 && v.y <= 0.0 {
        (size.with_y(0.), size.with_x(0.))
    } else if v.x >= 0.0 && v.y > 0.0 {
        (size, Vec2::ZERO)
    } else if v.x < 0.0 && v.y <= 0.0 {
        (Vec2::ZERO, size)
    } else {
        (size.with_x(0.), size.with_y(0.))
    };

    let t_pos = (pos_corner - center).dot(v);
    let t_neg = (neg_corner - center).dot(v);

    (t_pos - t_neg).abs()
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub struct UiGradientPipelineKey {
    anti_alias: bool,
    color_space: InterpolationColorSpace,
    pub target_format: TextureFormat,
}

impl SpecializedRenderPipeline for GradientPipeline {
    type Key = UiGradientPipelineKey;

    fn specialize(&self, key: Self::Key) -> RenderPipelineDescriptor {
        let vertex_layout = UiGradientVertex::layout();
        let color_space = match key.color_space {
            InterpolationColorSpace::Oklaba => "IN_OKLAB",
            InterpolationColorSpace::Oklcha => "IN_OKLCH",
            InterpolationColorSpace::OklchaLong => "IN_OKLCH_LONG",
            InterpolationColorSpace::Okhsla => "IN_OKHSL",
            InterpolationColorSpace::OkhslaLong => "IN_OKHSL_LONG",
            InterpolationColorSpace::Srgba => "IN_SRGB",
            InterpolationColorSpace::LinearRgba => "IN_LINEAR_RGB",
            InterpolationColorSpace::Hsla => "IN_HSL",
            InterpolationColorSpace::HslaLong => "IN_HSL_LONG",
            InterpolationColorSpace::Hsva => "IN_HSV",
            InterpolationColorSpace::HsvaLong => "IN_HSV_LONG",
        };

        let shader_defs = if key.anti_alias {
            vec![color_space.into(), "ANTI_ALIAS".into()]
        } else {
            vec![color_space.into()]
        };

        RenderPipelineDescriptor {
            vertex: VertexState {
                shader: self.shader.clone(),
                shader_defs: shader_defs.clone(),
                buffers: vec![vertex_layout],
                ..default()
            },
            fragment: Some(FragmentState {
                shader: self.shader.clone(),
                shader_defs,
                targets: vec![Some(ColorTargetState {
                    format: key.target_format,
                    blend: Some(BlendState::ALPHA_BLENDING),
                    write_mask: ColorWrites::ALL,
                })],
                ..default()
            }),
            layout: vec![self.view_layout.clone()],
            label: Some("ui_gradient_pipeline".into()),
            ..default()
        }
    }
}

struct RadialPayload {
    start: Vec2,
    aspect_ratio: f32,
    focal_coefficient: f32,
    focus: Vec2,
}

// Signed squared clearance in the common scale of the ellipse. For a
// requested f32 offset and radii, each scaled component has at most 48
// significant bits. Near contact, the larger component and radius are
// comparable, so their sum and difference are exact in f64.
fn squared_clearance(radius: f64, scaled: bevy_math::DVec2) -> f64 {
    let components = scaled.abs();
    let major = components.max_element();
    let minor = components.min_element();
    let difference = radius - major;
    let sum = radius + major;
    let remaining = difference * sum;
    let minor_squared = minor * minor;
    if remaining == minor_squared {
        // Recover the two product residuals only on a rounded tie. An
        // epsilon here would also inset genuinely interior requests.
        return difference.mul_add(sum, -remaining) - minor.mul_add(minor, -minor_squared);
    }
    remaining - minor_squared
}

fn radial_payload(center: Vec2, size: Vec2, offset: Vec2, transform: Affine2) -> RadialPayload {
    let ratio = if size.y != 0. { size.x / size.y } else { 1. };
    let centered = RadialPayload {
        start: center,
        aspect_ratio: if ratio.is_finite() { ratio } else { 1. },
        focal_coefficient: 0.,
        focus: Vec2::ZERO,
    };
    if offset == Vec2::ZERO
        || !offset.is_finite()
        || !size.is_finite()
        || size.min_element() <= 0.
        || !ratio.is_finite()
    {
        return centered;
    }
    // Normalize the requested displacement against the full ellipse, before clipping.
    // Keep interior requests unchanged even within half a pixel of the rim.
    let delta = offset.as_dvec2();
    let radii = size.as_dvec2();
    // Compare in a common scale before division. Dividing each axis first
    // can round an exact rim point like (9, 40) on radius 41 inward.
    let scale = Vec2::new(size.y, size.x).as_dvec2();
    let radius = radii.x * radii.y;
    let radius_squared = radius * radius;
    let scaled = delta * scale;
    let mut start = if squared_clearance(radius, scaled) <= 0. {
        let rim = delta * (radius / scaled.length());
        let length = transform.transform_vector2(rim.as_vec2()).length();
        if !length.is_finite() || length <= 0. {
            return centered;
        }
        // Inset by half a physical pixel, or half of the ray for very small nodes.
        let inset = (0.5 / f64::from(length)).min(0.5);
        (center.as_dvec2() + rim * (1. - inset)).as_vec2()
    } else {
        center + offset
    };
    if !start.is_finite() || start == center {
        return centered;
    }
    // Rounding the absolute position can put an interior request on the rim.
    // Move one representable step toward the center in that case only.
    let coefficient = |p: Vec2| {
        let offset = p.as_dvec2() - center.as_dvec2();
        squared_clearance(radius, offset * scale) / radius_squared
    };
    let mut a = coefficient(start);
    if a <= 0. {
        for axis in 0..2 {
            if start[axis] > center[axis] {
                start[axis] = start[axis].next_down();
            } else if start[axis] < center[axis] {
                start[axis] = start[axis].next_up();
            }
        }
        a = coefficient(start);
        if a <= 0. || start == center {
            return centered;
        }
    }
    RadialPayload {
        start,
        aspect_ratio: ratio,
        focal_coefficient: a as f32,
        focus: ((start.as_dvec2() - center.as_dvec2()) / radii).as_vec2(),
    }
}

pub enum ResolvedGradient {
    Linear {
        angle: f32,
    },
    Conic {
        center: Vec2,
        start: f32,
    },
    Radial {
        center: Vec2,
        size: Vec2,
        offset: Vec2,
    },
}

pub struct ExtractedGradient {
    pub gradient: Gradient,
    pub node_type: NodeType,
    pub target: ComputedUiRenderTargetInfo,
}

/// A render-world resource that stores all gradients in the scene.
#[derive(Resource, Default)]
pub struct ExtractedGradients {
    /// The list of gradients grouped by their main-world entity.
    ///
    /// This is a two-level data structure so that we can quickly remove all
    /// gradients associated with a main-world entity when it changes.
    pub items: MainEntityHashMap<EntityIndexMap<ExtractedGradient>>,
    pub changed_this_frame: MainEntityHashSet,
}

// Interpolate implicit stops (where position is `f32::NAN`)
// If the first and last stops are implicit set them to the `min` and `max` values
// so that we always have explicit start and end points to interpolate between.
fn interpolate_color_stops(stops: &mut [(LinearRgba, f32, f32)], min: f32, max: f32) {
    if stops[0].1.is_nan() {
        stops[0].1 = min;
    }
    if stops.last().unwrap().1.is_nan() {
        stops.last_mut().unwrap().1 = max;
    }

    let mut i = 1;

    while i < stops.len() - 1 {
        let point = stops[i].1;
        if point.is_nan() {
            let start = i;
            let mut end = i + 1;
            while end < stops.len() - 1 && stops[end].1.is_nan() {
                end += 1;
            }
            let start_point = stops[start - 1].1;
            let end_point = stops[end].1;
            let steps = end - start;
            let step = (end_point - start_point) / (steps + 1) as f32;
            for j in 0..steps {
                stops[i + j].1 = start_point + step * (j + 1) as f32;
            }
            i = end;
        }
        i += 1;
    }
}

fn compute_color_stops(
    stops: &[ColorStop],
    context: &ValContext,
    length: f32,
    scratch: &mut Vec<(LinearRgba, f32, f32)>,
) -> Vec<(LinearRgba, f32, f32)> {
    let mut extracted_color_stops = vec![];

    // resolve the physical distances of explicit stops and sort them
    scratch.extend(stops.iter().filter_map(|stop| {
        stop.point
            .resolve(context, length)
            .ok()
            .map(|physical_point| (stop.color.to_linear(), physical_point, stop.hint))
    }));
    scratch.sort_by_key(|(_, point, _)| FloatOrd(*point));

    let min = scratch
        .first()
        .map(|(_, min, _)| *min)
        .unwrap_or(0.)
        .min(0.);

    // get the position of the last explicit stop and use the full length of the gradient if no explicit stops
    let max = scratch
        .last()
        .map(|(_, max, _)| *max)
        .unwrap_or(length)
        .max(length);

    let mut sorted_stops_drain = scratch.drain(..);

    // Fill the extracted color stops buffer
    extracted_color_stops.extend(stops.iter().map(|stop| {
        if stop.point == Val::Auto {
            (stop.color.to_linear(), f32::NAN, stop.hint)
        } else {
            sorted_stops_drain.next().unwrap()
        }
    }));

    interpolate_color_stops(&mut extracted_color_stops, min, max);

    extracted_color_stops
}

pub fn extract_gradients(
    mut commands: Commands,
    mut extracted_gradients: ResMut<ExtractedGradients>,
    changed_gradients_query: Extract<
        Query<
            (
                Entity,
                &ComputedUiRenderTargetInfo,
                AnyOf<(&BackgroundGradient, &BorderGradient)>,
            ),
            Or<(
                Changed<ComputedUiRenderTargetInfo>,
                Changed<BackgroundGradient>,
                Changed<BorderGradient>,
            )>,
        >,
    >,
    gradients_query: Extract<
        Query<(
            Entity,
            &ComputedUiRenderTargetInfo,
            AnyOf<(&BackgroundGradient, &BorderGradient)>,
        )>,
    >,
    (
        mut removed_computed_ui_render_target_info_query,
        mut removed_background_gradient_query,
        mut removed_border_gradient_query,
    ): (
        Extract<RemovedComponents<ComputedUiRenderTargetInfo>>,
        Extract<RemovedComponents<BackgroundGradient>>,
        Extract<RemovedComponents<BorderGradient>>,
    ),
    mut removed_gradients: Local<MainEntityHashSet>,
) {
    extracted_gradients.changed_this_frame.clear();
    removed_gradients.extend(
        removed_computed_ui_render_target_info_query
            .read()
            .chain(removed_background_gradient_query.read())
            .chain(removed_border_gradient_query.read())
            .map(MainEntity::from),
    );

    for (entity, target, (node_gradient, border_gradient)) in changed_gradients_query.iter().chain(
        gradients_query
            .iter_many(removed_gradients.iter().map(ContainsEntity::entity))
            .flatten(),
    ) {
        let main_entity = MainEntity::from(entity);

        if !extracted_gradients.changed_this_frame.insert(main_entity) {
            continue;
        }
        if node_gradient.is_none() && border_gradient.is_none() {
            if let Some(mut gradients) = extracted_gradients.items.remove(&main_entity) {
                for (render_entity, _) in gradients.drain(..) {
                    commands.entity(render_entity).despawn();
                }
            }
            continue;
        }

        let gradients_map = extracted_gradients.items.entry(main_entity).or_default();
        let mut gradient_count = 0;

        for (node_gradients, node_type) in [
            (node_gradient.map(|g| &g.0), NodeType::Rect),
            (border_gradient.map(|g| &g.0), NodeType::Border(BORDER_ALL)),
        ]
        .iter()
        .filter_map(|(gradients, node_type)| gradients.map(|gradients| (gradients, *node_type)))
        {
            for gradient in node_gradients.iter() {
                if gradient.is_empty() {
                    continue;
                }

                let extracted_gradient = ExtractedGradient {
                    gradient: gradient.clone(),
                    node_type,
                    target: *target,
                };

                if let Some((_, gradient)) = gradients_map.get_index_mut(gradient_count) {
                    *gradient = extracted_gradient;
                } else {
                    gradients_map.insert(commands.spawn_empty().id(), extracted_gradient);
                }

                gradient_count += 1;
            }
        }

        // Despawn the retained entries that no longer correspond to a gradient
        for (render_entity, _) in gradients_map.drain(gradient_count..) {
            commands.entity(render_entity).despawn();
        }

        if gradients_map.is_empty() {
            extracted_gradients.items.remove(&main_entity);
        }
    }

    for main_entity in removed_gradients.drain() {
        if gradients_query.contains(main_entity.entity()) {
            continue;
        }
        let Some(mut extracted_nodes) = extracted_gradients.items.remove(&main_entity) else {
            continue;
        };
        for (render_entity, _) in extracted_nodes.drain(..) {
            commands.entity(render_entity).despawn();
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "it's a system that needs a lot of them"
)]
pub fn queue_gradient(
    extracted_gradients: Res<ExtractedGradients>,
    extracted_layout: Res<ExtractedUiLayout>,
    gradients_pipeline: Res<GradientPipeline>,
    mut pipelines: ResMut<SpecializedRenderPipelines<GradientPipeline>>,
    mut transparent_render_phases: ResMut<ViewSortedRenderPhases<TransparentUi>>,
    render_views: Query<(&UiCameraView, Option<&UiAntiAlias>), With<ExtractedView>>,
    camera_views: Query<&ExtractedView>,
    pipeline_cache: Res<PipelineCache>,
    draw_functions: Res<DrawFunctions<TransparentUi>>,
) {
    let draw_function = draw_functions.read().id::<DrawGradientFns>();
    let mut current_camera_entity = Entity::PLACEHOLDER;
    let mut current_phase = None;

    for (main_entity, sub_gradients) in extracted_gradients.items.iter() {
        let Some(layout) = extracted_layout.layout.get(main_entity) else {
            continue;
        };

        if !layout.visible {
            continue;
        }

        if current_camera_entity != layout.extracted_camera {
            current_phase = render_views.get(layout.extracted_camera).ok().and_then(
                |(default_camera_view, ui_anti_alias)| {
                    camera_views
                        .get(default_camera_view.0)
                        .ok()
                        .and_then(|view| {
                            transparent_render_phases
                                .get_mut(&view.retained_view_entity)
                                .map(|transparent_phase| {
                                    (view.target_format, ui_anti_alias, transparent_phase)
                                })
                        })
                },
            );
            current_camera_entity = layout.extracted_camera;
        }

        let Some((target_format, ui_anti_alias, transparent_phase)) = current_phase.as_mut() else {
            continue;
        };
        for (render_entity, gradient) in sub_gradients.iter() {
            let pipeline = pipelines.specialize(
                &pipeline_cache,
                &gradients_pipeline,
                UiGradientPipelineKey {
                    anti_alias: matches!(ui_anti_alias, None | Some(UiAntiAlias::On)),
                    color_space: gradient.gradient.get_color_space(),
                    target_format: *target_format,
                },
            );

            transparent_phase.add_transient(TransparentUi {
                draw_function,
                pipeline,
                entity: (*render_entity, *main_entity),
                sort_key: FloatOrd(
                    layout.stack_index as f32
                        + match gradient.node_type {
                            NodeType::Rect | NodeType::Inverted => stack_z_offsets::GRADIENT,
                            NodeType::Border(_) => stack_z_offsets::BORDER_GRADIENT,
                        },
                ),
                batch_range: 0..0,
                extra_index: PhaseItemExtraIndex::None,
                indexed: true,
            });
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct UiGradientVertex {
    position: [f32; 3],
    focal_offset: [f32; 2],
    flags: u32,
    radius: [[f32; 4]; 2],
    border: [f32; 4],
    size: [f32; 2],
    point: [f32; 2],
    g_start: [f32; 2],
    g_dir: [f32; 2],
    start_color: [f32; 4],
    start_len: f32,
    end_len: f32,
    end_color: [f32; 4],
    hint: f32,
}

impl UiGradientVertex {
    fn layout() -> VertexBufferLayout {
        VertexBufferLayout::from_vertex_formats(
            VertexStepMode::Vertex,
            vec![
                // position
                VertexFormat::Float32x3,
                // normalized focal offset
                VertexFormat::Float32x2,
                // flags
                VertexFormat::Uint32,
                // border radius x values (top left, top right, bottom right, bottom left)
                VertexFormat::Float32x4,
                // border radius y values (top left, top right, bottom right, bottom left)
                VertexFormat::Float32x4,
                // border
                VertexFormat::Float32x4,
                // size
                VertexFormat::Float32x2,
                // point
                VertexFormat::Float32x2,
                // start_point
                VertexFormat::Float32x2,
                // dir
                VertexFormat::Float32x2,
                // start_color
                VertexFormat::Float32x4,
                // start_len
                VertexFormat::Float32,
                // end_len
                VertexFormat::Float32,
                // end color
                VertexFormat::Float32x4,
                // hint
                VertexFormat::Float32,
            ],
        )
    }
}

fn convert_color_to_space(color: LinearRgba, space: InterpolationColorSpace) -> [f32; 4] {
    match space {
        InterpolationColorSpace::Oklaba => {
            let oklaba: Oklaba = color.into();
            [oklaba.lightness, oklaba.a, oklaba.b, oklaba.alpha]
        }
        InterpolationColorSpace::Oklcha | InterpolationColorSpace::OklchaLong => {
            let oklcha: Oklcha = color.into();
            [
                oklcha.lightness,
                oklcha.chroma,
                // The shader expects normalized hues
                oklcha.hue / 360.,
                oklcha.alpha,
            ]
        }
        InterpolationColorSpace::Okhsla | InterpolationColorSpace::OkhslaLong => {
            let okhsla: Okhsla = color.into();
            [
                okhsla.hue / 360.,
                okhsla.saturation,
                okhsla.lightness,
                okhsla.alpha,
            ]
        }
        InterpolationColorSpace::Srgba => {
            let srgba: Srgba = color.into();
            [srgba.red, srgba.green, srgba.blue, srgba.alpha]
        }
        InterpolationColorSpace::LinearRgba => color.to_f32_array(),
        InterpolationColorSpace::Hsla | InterpolationColorSpace::HslaLong => {
            let hsla: Hsla = color.into();
            // The shader expects normalized hues
            [hsla.hue / 360., hsla.saturation, hsla.lightness, hsla.alpha]
        }
        InterpolationColorSpace::Hsva | InterpolationColorSpace::HsvaLong => {
            let hsva: Hsva = color.into();
            // The shader expects normalized hues
            [hsva.hue / 360., hsva.saturation, hsva.value, hsva.alpha]
        }
    }
}

pub fn prepare_gradient(
    mut commands: Commands,
    render_device: Res<RenderDevice>,
    render_queue: Res<RenderQueue>,
    pipeline_cache: Res<PipelineCache>,
    mut ui_meta: ResMut<GradientMeta>,
    extracted_gradients: Res<ExtractedGradients>,
    extracted_geometry: Res<ExtractedUiLayout>,
    view_uniforms: Res<ViewUniforms>,
    gradients_pipeline: Res<GradientPipeline>,
    mut phases: ResMut<ViewSortedRenderPhases<TransparentUi>>,
    mut previous_len: Local<usize>,
) {
    if extracted_gradients.items.is_empty() || extracted_geometry.layout.is_empty() {
        return;
    }

    if let Some(view_binding) = view_uniforms.uniforms.binding() {
        let mut batches: Vec<(Entity, GradientBatch)> = Vec::with_capacity(*previous_len);

        ui_meta.vertices.clear();
        ui_meta.indices.clear();
        ui_meta.view_bind_group = Some(render_device.create_bind_group(
            "gradient_view_bind_group",
            &pipeline_cache.get_bind_group_layout(&gradients_pipeline.view_layout),
            &BindGroupEntries::single(view_binding),
        ));

        // Buffer indexes
        let mut vertices_index = 0;
        let mut indices_index = 0;

        let mut sorted_stops = vec![];

        for ui_phase in phases.values_mut() {
            for item_index in 0..ui_phase.items.len() {
                let item = &mut ui_phase.items[item_index];
                if let Some(gradient) = extracted_gradients
                    .items
                    .get(&item.main_entity())
                    .and_then(|subgradients| subgradients.get(&item.entity()))
                {
                    let Some(geometry) = extracted_geometry.layout.get(&item.main_entity()) else {
                        continue;
                    };
                    let uinode = &geometry.uinode;
                    if uinode.is_empty() {
                        continue;
                    }

                    let context = ValContext::new(
                        gradient.target.scale_factor(),
                        gradient.target.physical_size().as_vec2(),
                        uinode.em_size,
                        uinode.rem_size,
                    );
                    let color_space = gradient.gradient.get_color_space();
                    let (stops, resolved_gradient) = if let Some(color) =
                        gradient.gradient.get_single()
                    {
                        // With a single color stop there's no gradient, fill the node with the color
                        let length = compute_gradient_line_length(0.0, uinode.size);
                        (
                            compute_color_stops(
                                &[
                                    ColorStop::new(color, Val::Percent(0.0)),
                                    ColorStop::new(color, Val::Percent(100.0)),
                                ],
                                &context,
                                length,
                                &mut sorted_stops,
                            ),
                            ResolvedGradient::Linear { angle: 0.0 },
                        )
                    } else {
                        match &gradient.gradient {
                            Gradient::Linear(LinearGradient { angle, stops, .. }) => {
                                let length = compute_gradient_line_length(*angle, uinode.size);
                                (
                                    compute_color_stops(stops, &context, length, &mut sorted_stops),
                                    ResolvedGradient::Linear { angle: *angle },
                                )
                            }
                            Gradient::Radial(RadialGradient {
                                position: center,
                                focal_offset,
                                shape,
                                stops,
                                ..
                            }) => {
                                let center = center.resolve(&context, uinode.size);
                                let offset = if *focal_offset == bevy_ui::UiPosition::CENTER {
                                    Vec2::ZERO
                                } else {
                                    focal_offset.resolve(&context, uinode.size)
                                };
                                let size = shape.resolve(&context, uinode.size, center);
                                (
                                    compute_color_stops(stops, &context, size.x, &mut sorted_stops),
                                    ResolvedGradient::Radial {
                                        center,
                                        size,
                                        offset,
                                    },
                                )
                            }
                            Gradient::Conic(ConicGradient {
                                start,
                                position: center,
                                stops,
                                ..
                            }) => {
                                let center = center.resolve(&context, uinode.size);

                                // sort the explicit stops
                                sorted_stops.extend(stops.iter().filter_map(|stop| {
                                    stop.angle.map(|angle| {
                                        (stop.color.to_linear(), angle.clamp(0., TAU), stop.hint)
                                    })
                                }));
                                sorted_stops.sort_by_key(|(_, angle, _)| FloatOrd(*angle));
                                let mut sorted_stops_drain = sorted_stops.drain(..);

                                // fill the extracted stops buffer
                                let mut extracted_color_stops: Vec<_> = stops
                                    .iter()
                                    .map(|stop| {
                                        if stop.angle.is_none() {
                                            (stop.color.to_linear(), f32::NAN, stop.hint)
                                        } else {
                                            sorted_stops_drain.next().unwrap()
                                        }
                                    })
                                    .collect();

                                interpolate_color_stops(&mut extracted_color_stops, 0., TAU);
                                (
                                    extracted_color_stops,
                                    ResolvedGradient::Conic {
                                        start: *start,
                                        center,
                                    },
                                )
                            }
                        }
                    };

                    let rect_size = uinode.size;

                    // Specify the corners of the node
                    let corner_points = QUAD_VERTEX_POSITIONS.map(|pos| pos * rect_size);
                    let positions =
                        corner_points.map(|pos| geometry.transform.transform_point2(pos));

                    let mut flags = if let NodeType::Border(borders) = gradient.node_type {
                        borders
                    } else {
                        0
                    };

                    let (g_start, g_dir, focal_offset, g_flags) = match resolved_gradient {
                        ResolvedGradient::Linear { angle } => {
                            let corner_index = (angle - FRAC_PI_2).rem_euclid(TAU) / FRAC_PI_2;
                            (
                                corner_points[corner_index as usize].into(),
                                // CSS angles increase in a clockwise direction
                                [sin(angle), -cos(angle)],
                                [0.; 2],
                                0,
                            )
                        }
                        ResolvedGradient::Conic { center, start } => {
                            (center.into(), [start, 0.], [0.; 2], shader_flags::CONIC)
                        }
                        ResolvedGradient::Radial {
                            center,
                            size,
                            offset,
                        } => {
                            let p = radial_payload(center, size, offset, geometry.transform);
                            (
                                p.start.to_array(),
                                [p.aspect_ratio, p.focal_coefficient],
                                p.focus.to_array(),
                                shader_flags::RADIAL,
                            )
                        }
                    };

                    flags |= g_flags;

                    let vertices = clip_polygon(
                        geometry.clip.as_ref(),
                        &[
                            (positions[0], corner_points[0]),
                            (positions[1], corner_points[1]),
                            (positions[2], corner_points[2]),
                            (positions[3], corner_points[3]),
                        ],
                        |a, b, t| a.lerp(b, t),
                    );
                    if vertices.is_empty() {
                        continue;
                    }
                    let segment_index_count = 3 * (vertices.len() as u32 - 2);

                    let range = 0..stops.len() - 1;
                    let mut segment_count = 0;

                    for stop_index in range {
                        let mut start_stop = stops[stop_index];
                        let end_stop = stops[stop_index + 1];
                        if start_stop.1 == end_stop.1 {
                            if stop_index == stops.len() - 2 {
                                if 0 < segment_count {
                                    start_stop.0 = LinearRgba::NONE;
                                }
                            } else {
                                continue;
                            }
                        }
                        let start_color = convert_color_to_space(start_stop.0, color_space);
                        let end_color = convert_color_to_space(end_stop.0, color_space);
                        let mut stop_flags = flags;
                        if 0. < start_stop.1 && (stop_index == 0 || segment_count == 0) {
                            stop_flags |= shader_flags::FILL_START;
                        }
                        if stop_index == stops.len() - 2 {
                            stop_flags |= shader_flags::FILL_END;
                        }

                        for &(position, point) in &vertices {
                            ui_meta.vertices.push(UiGradientVertex {
                                position: position.extend(0.).into(),
                                focal_offset,
                                flags: stop_flags,
                                radius: uinode.border_radius.into(),
                                border: [
                                    uinode.border.min_inset.x,
                                    uinode.border.min_inset.y,
                                    uinode.border.max_inset.x,
                                    uinode.border.max_inset.y,
                                ],
                                size: rect_size.xy().into(),
                                g_start,
                                g_dir,
                                point: point.into(),
                                start_color,
                                start_len: start_stop.1,
                                end_len: end_stop.1,
                                end_color,
                                hint: start_stop.2,
                            });
                        }

                        for i in 1..vertices.len() as u32 - 1 {
                            ui_meta.indices.push(indices_index);
                            ui_meta.indices.push(indices_index + i);
                            ui_meta.indices.push(indices_index + i + 1);
                        }
                        indices_index += vertices.len() as u32;
                        segment_count += 1;
                    }

                    if 0 < segment_count {
                        *item.batch_range_mut() = item_index as u32..item_index as u32 + 1;
                        let vertices_count = segment_index_count * segment_count;

                        batches.push((
                            item.entity(),
                            GradientBatch {
                                range: vertices_index..(vertices_index + vertices_count),
                            },
                        ));

                        vertices_index += vertices_count;
                    }
                }
            }
        }
        ui_meta.vertices.write_buffer(&render_device, &render_queue);
        ui_meta.indices.write_buffer(&render_device, &render_queue);
        *previous_len = batches.len();
        commands.try_insert_batch(batches);
    }
}

pub type DrawGradientFns = (SetItemPipeline, SetGradientViewBindGroup<0>, DrawGradient);

pub struct SetGradientViewBindGroup<const I: usize>;
impl<P: PhaseItem, const I: usize> RenderCommand<P> for SetGradientViewBindGroup<I> {
    type Param = SRes<GradientMeta>;
    type ViewQuery = Read<ViewUniformOffset>;
    type ItemQuery = ();

    fn render<'w>(
        _item: &P,
        view_uniform: &'w ViewUniformOffset,
        _entity: Option<()>,
        ui_meta: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(view_bind_group) = ui_meta.into_inner().view_bind_group.as_ref() else {
            return RenderCommandResult::Failure("view_bind_group not available");
        };
        pass.set_bind_group(I, view_bind_group, &[view_uniform.offset]);
        RenderCommandResult::Success
    }
}

pub struct DrawGradient;
impl<P: PhaseItem> RenderCommand<P> for DrawGradient {
    type Param = SRes<GradientMeta>;
    type ViewQuery = ();
    type ItemQuery = Read<GradientBatch>;

    #[inline]
    fn render<'w>(
        _item: &P,
        _view: (),
        batch: Option<&'w GradientBatch>,
        ui_meta: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(batch) = batch else {
            return RenderCommandResult::Skip;
        };
        let ui_meta = ui_meta.into_inner();
        let Some(vertices) = ui_meta.vertices.buffer() else {
            return RenderCommandResult::Failure("missing vertices to draw ui");
        };
        let Some(indices) = ui_meta.indices.buffer() else {
            return RenderCommandResult::Failure("missing indices to draw ui");
        };

        // Store the vertices
        pass.set_vertex_buffer(0, vertices.slice(..));
        // Define how to "connect" the vertices
        pass.set_index_buffer(indices.slice(..), IndexFormat::Uint32);
        // Draw the vertices
        pass.draw_indexed(batch.range.clone(), 0, 0..1);
        RenderCommandResult::Success
    }
}

#[cfg(test)]
mod radial_gradient_tests {
    use super::*;
    use bevy_ui::UiPosition;

    fn offset(p: UiPosition, node: Vec2, scale: f32) -> Vec2 {
        p.resolve(
            &ValContext {
                scale_factor: scale,
                ..ValContext::DEFAULT
            },
            node,
        )
    }

    #[test]
    fn circle_payload() {
        let c = Vec2::new(30., 10.);
        let delta = offset(UiPosition::CENTER.at_px(-20., -10.), Vec2::splat(240.), 1.);
        let p = radial_payload(c, Vec2::splat(60.), delta, Affine2::IDENTITY);
        assert_eq!(p.start, c + delta);
        assert_eq!(p.focus, delta / 60.);
        assert!((p.focal_coefficient - 31. / 36.).abs() < 1e-6);
        assert_eq!(p.aspect_ratio, 1.);
    }

    #[test]
    fn centered_payload_preserves_vertex_layout() {
        let node = Vec2::new(200., 120.);
        let p = radial_payload(node, Vec2::splat(60.), Vec2::ZERO, Affine2::IDENTITY);
        assert_eq!(p.start, node);
        assert_eq!(p.aspect_ratio, 1.);
        assert_eq!(p.focal_coefficient, 0.);
        assert_eq!(p.focus, Vec2::ZERO);
        assert_eq!(size_of::<UiGradientVertex>(), 148);
        let layout = UiGradientVertex::layout();
        assert_eq!((layout.attributes.len(), layout.array_stride), (15, 148));
    }

    #[test]
    fn ellipse_and_automatic_shapes() {
        use bevy_ui::RadialGradientShape::*;
        let center = Vec2::new(10., -5.);
        for shape in [
            ClosestCorner,
            FarthestCorner,
            ClosestSide,
            FarthestSide,
            Ellipse(Val::Px(80.), Val::Px(40.)),
        ] {
            let size = shape.resolve(&ValContext::DEFAULT, Vec2::new(220., 160.), center);
            let offset = Vec2::new(30., -10.);
            let p = radial_payload(center, size, offset, Affine2::IDENTITY);
            assert_eq!(p.start, center + offset, "{shape:?}");
            assert_eq!(p.focus, offset / size);
            assert_eq!(p.aspect_ratio, size.x / size.y);
            let d = Vec2::new(size.x, 0.) - offset;
            let d = d * Vec2::new(1., p.aspect_ratio);
            assert!((p.focus + d / size.x - Vec2::X).length() < 1e-5);
        }
    }

    #[test]
    fn exact_rim_and_adjacent_interior_focus() {
        for x_scale in [1., 2.] {
            let size = Vec2::new(41. * x_scale, 41.);
            let rim = Vec2::new(9. * x_scale, 40.);
            let payload = |offset| radial_payload(Vec2::ZERO, size, offset, Affine2::IDENTITY);
            let inside = Vec2::new(rim.x, rim.y.next_down());
            assert_eq!(payload(inside).start, inside);
            assert!(payload(rim)
                .start
                .abs_diff_eq(rim - rim.normalize() * 0.5, 1e-5));
        }
    }

    #[test]
    fn rounded_product_ties_preserve_the_clearance_sign() {
        // r² − 2m² is exactly ±1 here, even though (r − m)(r + m) and
        // m² round to the same f64. Neither case is exact rim contact.
        for (r, m) in [
            (318_281_039_i64, 225_058_681_i64),
            (768_398_401, 543_339_720),
        ] {
            let expected = r * r - 2 * m * m;
            assert_eq!(
                squared_clearance(r as f64, bevy_math::DVec2::splat(m as f64)),
                expected as f64
            );
        }
    }

    #[test]
    fn fractional_ellipse_distinguishes_contact_from_one_step_inside() {
        let center = Vec2::new(0.4765625, 0.34375);
        // Exactly representable inputs with normalized displacement (3/5, 4/5).
        let unit = Vec2::new(3841., 3845.) / 128.;
        let size = unit * 5.;
        let rim = unit * Vec2::new(3., 4.);
        let inside = Vec2::new(rim.x, rim.y.next_down());
        for sign in [1., -1.] {
            let payload = |offset| radial_payload(center, size, offset * sign, Affine2::IDENTITY);
            let interior = payload(inside);
            assert_eq!(interior.start, center + inside * sign);
            assert!(interior.focal_coefficient > 0.);
            let contact = payload(rim);
            assert_eq!(contact.start, payload(rim * 2.).start);
            assert!(contact
                .start
                .abs_diff_eq(center + (rim - rim.normalize() * 0.5) * sign, 1e-5));
        }
    }

    #[test]
    fn center_relative_responsive_offsets() {
        let w = Vec2::new(200., 120.);
        let position = UiPosition::CENTER.at_percent(25., -25.);
        assert_eq!(offset(position, w, 1.), Vec2::new(50., -30.));
        assert_eq!(
            offset(position, Vec2::new(160., 80.), 1.),
            Vec2::new(40., -20.)
        );
        assert_eq!(
            offset(UiPosition::RIGHT.at_px(10., 0.), w, 1.),
            Vec2::new(90., 0.)
        );
        let anchored = UiPosition::RIGHT.at_px(100., 0.);
        assert_eq!(offset(anchored, w, 1.), Vec2::ZERO);
        assert_eq!(
            offset(anchored, Vec2::new(160., 120.), 1.),
            Vec2::new(-20., 0.)
        );
        let mut g = RadialGradient::default();
        for origin in [Vec2::ZERO, Vec2::new(20., 0.)] {
            for dx in [0., -20., 0.] {
                g.focal_offset = UiPosition::CENTER.at_px(dx, 0.);
                let delta = offset(g.focal_offset, w, 2.);
                let payload = radial_payload(origin, Vec2::splat(60.), delta, Affine2::IDENTITY);
                assert_eq!(payload.start, origin + Vec2::new(dx * 2., 0.));
            }
        }
    }

    #[test]
    fn containment_and_recovery() {
        let d = Vec2::new(24., -18.);
        for radii in [Vec2::splat(30.), Vec2::new(40., 22.5)] {
            for _ in 0..2 {
                for scale in [2., 1., 0.5, 0., 2.] {
                    let p = radial_payload(Vec2::ZERO, radii * scale, d, Affine2::IDENTITY);
                    if scale == 0. {
                        assert_eq!(p.start, Vec2::ZERO);
                        continue;
                    }
                    assert!(p.focus.length() < 1. && p.focal_coefficient > 0.);
                    if scale > 1. {
                        assert_eq!(p.start, d);
                    } else {
                        assert!(
                            p.start
                                .abs_diff_eq(d.normalize() * (30. * scale - 0.5), 1e-4),
                            "{:?}",
                            p.start
                        );
                    }
                }
            }
        }
        let p = radial_payload(
            Vec2::ZERO,
            Vec2::new(80., 40.),
            Vec2::new(72., 32.),
            Affine2::IDENTITY,
        );
        assert!(p.focus.length() > 0.98 && p.focus.length() < 1.);
    }

    #[test]
    fn narrow_focus_payload() {
        let transform = Affine2::from_scale(Vec2::new(2., 0.5));
        for (r, axis) in [
            (Vec2::new(1024., 4.), Vec2::Y),
            (Vec2::new(4., 1024.), Vec2::X),
        ] {
            for d in [3.999, 4., 4.001] {
                let p = radial_payload(Vec2::ZERO, r, axis * d, transform);
                assert!(p.focal_coefficient > 0. && p.focus.length() < 1.);
                if d < 4. {
                    assert_eq!(p.start, axis * d);
                } else {
                    assert!(
                        (transform.transform_vector2(axis * 4. - p.start).length() - 0.5).abs()
                            < 1e-5
                    );
                }
                for t in [0., 0.5, 1., 1.25] {
                    let delta = (axis * 4. - p.start) * t * Vec2::new(1., p.aspect_ratio);
                    let b = delta.dot(p.focus);
                    let u = (b + (b * b + p.focal_coefficient * delta.length_squared()).sqrt())
                        / p.focal_coefficient
                        / r.x;
                    assert!((u - t).abs() < 0.001);
                }
            }
        }
        let c = Vec2::new(1000., 0.);
        let p = radial_payload(
            c,
            Vec2::splat(4.),
            Vec2::new(3.99999, 0.),
            Affine2::IDENTITY,
        );
        assert!(p.start.x < 1004. && p.start.x > 1003.999);
        assert_eq!(p.focus, (p.start - c) / 4.);
        assert!(p.focal_coefficient > 0.);
        for (r, d) in [
            (Vec2::ZERO, Vec2::X),
            (Vec2::splat(4.), Vec2::NAN),
            (Vec2::X, Vec2::Y),
        ] {
            let p = radial_payload(c, r, d, transform);
            assert!(p.aspect_ratio.is_finite());
            assert_eq!(p.focal_coefficient, 0.);
            assert_eq!((p.focus, p.start), (Vec2::ZERO, c));
        }
        let p = radial_payload(Vec2::ZERO, Vec2::splat(0.25), Vec2::X, transform);
        assert_eq!(p.start, Vec2::new(0.125, 0.));
    }
}
