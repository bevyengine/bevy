use core::ops::Range;

use super::{ImageNodeBindGroups, UiMeta, UiViewTarget};

use crate::composite::{DrawUiCompositeBegin, UiCompositeTarget};
use crate::UiCameraView;
use bevy_ecs::{
    entity::EntityHash,
    prelude::*,
    system::{lifetimeless::*, SystemParamItem},
};
use bevy_math::FloatOrd;
use bevy_render::{
    camera::ExtractedCamera,
    diagnostic::RecordDiagnostics,
    render_phase::*,
    render_resource::{
        CachedRenderPipelineId, LoadOp, Operations, RenderPassColorAttachment,
        RenderPassDescriptor, StoreOp,
    },
    renderer::{RenderContext, ViewQuery},
    sync_world::MainEntity,
    view::*,
};
use indexmap::IndexMap;
use tracing::error;

pub fn ui_pass(
    world: &World,
    view: ViewQuery<&UiCameraView>,
    ui_view_query: Query<(&ExtractedView, &UiViewTarget)>,
    ui_view_target_query: Query<(&ViewTarget, &ExtractedCamera)>,
    transparent_render_phases: Res<ViewSortedRenderPhases<TransparentUi>>,
    composite_targets: Query<&UiCompositeTarget>,
    draw_functions: Res<DrawFunctions<TransparentUi>>,
    mut ctx: RenderContext,
) {
    let ui_camera_view = view.into_inner();
    let ui_view_entity = ui_camera_view.0;

    let Ok((extracted_view, ui_view_target)) = ui_view_query.get(ui_view_entity) else {
        return;
    };

    let Ok((target, camera)) = ui_view_target_query.get(ui_view_target.0) else {
        return;
    };

    let Some(transparent_phase) =
        transparent_render_phases.get(&extracted_view.retained_view_entity)
    else {
        return;
    };

    if transparent_phase.items.is_empty() {
        return;
    }

    // Find the ranges of phase items belonging to each composite group. Groups are found in order
    // of their end items, so inner groups come before the groups that contain them.
    let begin_draw_function = draw_functions.read().id::<DrawUiCompositeBegin>();
    let mut open_groups: Vec<(usize, &UiCompositeTarget)> = Vec::new();
    let mut groups = Vec::new();
    for (index, item) in transparent_phase.items.values().enumerate() {
        if item.draw_function == begin_draw_function {
            if let Ok(target) = composite_targets.get(item.entity.0) {
                open_groups.push((index, target));
            }
        } else if let Some(&(begin, target)) = open_groups.last()
            && item.entity.0 == target.end_entity
        {
            open_groups.pop();
            groups.push((begin, index, target));
        }
    }
    let mut group_ranges: Vec<Range<usize>> =
        groups.iter().map(|&(begin, end, _)| begin..end).collect();
    group_ranges.sort_by_key(|range| range.start);

    for &(begin, end, composite_target) in &groups {
        let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
            label: Some("ui_composite_group"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: &composite_target.view,
                depth_slice: None,
                resolve_target: None,
                ops: Operations {
                    load: LoadOp::Clear(Default::default()),
                    store: StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });

        if let Some(viewport) = camera.viewport.as_ref() {
            render_pass.set_camera_viewport(viewport);
        }

        if let Err(err) = render_range_excluding_groups(
            transparent_phase,
            &mut render_pass,
            world,
            ui_view_entity,
            &group_ranges,
            begin + 1..end,
        ) {
            error!("Error encountered while rendering a ui composite group {err:?}");
        }
    }

    let diagnostics = ctx.diagnostic_recorder();
    let diagnostics = diagnostics.as_deref();

    let mut render_pass = ctx.begin_tracked_render_pass(RenderPassDescriptor {
        label: Some("ui"),
        color_attachments: &[Some(target.get_unsampled_color_attachment())],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    let pass_span = diagnostics.pass_span(&mut render_pass, "ui");

    if let Some(viewport) = camera.viewport.as_ref() {
        render_pass.set_camera_viewport(viewport);
    }

    if let Err(err) = render_range_excluding_groups(
        transparent_phase,
        &mut render_pass,
        world,
        ui_view_entity,
        &group_ranges,
        0..transparent_phase.items.len(),
    ) {
        error!("Error encountered while rendering the ui phase {err:?}");
    }

    pass_span.end(&mut render_pass);
}

/// Renders the phase items in `range`, skipping the items of any composite groups inside it,
/// which are replaced by the group's end item that draws the group's texture.
fn render_range_excluding_groups<'w>(
    phase: &SortedRenderPhase<TransparentUi>,
    render_pass: &mut TrackedRenderPass<'w>,
    world: &'w World,
    view: Entity,
    group_ranges: &[Range<usize>],
    range: Range<usize>,
) -> Result<(), DrawError> {
    let mut start = range.start;
    for group_range in group_ranges {
        if group_range.start < start || range.end <= group_range.end {
            continue;
        }
        phase.render_range(render_pass, world, view, start..group_range.start)?;
        start = group_range.end;
    }
    phase.render_range(render_pass, world, view, start..range.end)
}

#[derive(Debug)]
pub struct TransparentUi {
    pub sort_key: FloatOrd,
    pub entity: (Entity, MainEntity),
    pub pipeline: CachedRenderPipelineId,
    pub draw_function: DrawFunctionId,
    pub batch_range: Range<u32>,
    pub extra_index: PhaseItemExtraIndex,
    pub indexed: bool,
    /// Index of the UI batch drawn by this item
    pub batch_index: Option<u32>,
}

impl PhaseItem for TransparentUi {
    #[inline]
    fn entity(&self) -> Entity {
        self.entity.0
    }

    fn main_entity(&self) -> MainEntity {
        self.entity.1
    }

    #[inline]
    fn draw_function(&self) -> DrawFunctionId {
        self.draw_function
    }

    #[inline]
    fn batch_range(&self) -> &Range<u32> {
        &self.batch_range
    }

    #[inline]
    fn batch_range_mut(&mut self) -> &mut Range<u32> {
        &mut self.batch_range
    }

    #[inline]
    fn extra_index(&self) -> PhaseItemExtraIndex {
        self.extra_index.clone()
    }

    #[inline]
    fn batch_range_and_extra_index_mut(&mut self) -> (&mut Range<u32>, &mut PhaseItemExtraIndex) {
        (&mut self.batch_range, &mut self.extra_index)
    }
}

impl SortedPhaseItem for TransparentUi {
    type SortKey = FloatOrd;

    #[inline]
    fn sort_key(&self) -> Self::SortKey {
        self.sort_key
    }

    #[inline]
    fn sort(items: &mut IndexMap<(Entity, MainEntity), TransparentUi, EntityHash>) {
        items.sort_by_key(|_, value| value.sort_key());
    }

    fn recalculate_sort_keys(
        _: &mut IndexMap<(Entity, MainEntity), Self, EntityHash>,
        _: &ExtractedView,
    ) {
        // Sort keys are precalculated for UI phase items.
    }

    #[inline]
    fn indexed(&self) -> bool {
        self.indexed
    }
}

impl CachedRenderPipelinePhaseItem for TransparentUi {
    #[inline]
    fn cached_pipeline(&self) -> CachedRenderPipelineId {
        self.pipeline
    }
}

pub type DrawUi = (SetItemPipeline, SetUiViewBindGroup<0>, DrawUiNode);

pub struct SetUiViewBindGroup<const I: usize>;
impl<P: PhaseItem, const I: usize> RenderCommand<P> for SetUiViewBindGroup<I> {
    type Param = SRes<UiMeta>;
    type ViewQuery = Read<ViewUniformOffset>;
    type ItemQuery = ();

    fn render<'w>(
        _item: &P,
        view_uniform: &'w ViewUniformOffset,
        _entity: Option<()>,
        ui_meta: SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(view_bind_group) = ui_meta
            .into_inner()
            .view_bind_group
            .as_ref()
            .map(|(_, bind_group)| bind_group)
        else {
            return RenderCommandResult::Failure("view_bind_group not available");
        };
        pass.set_bind_group(I, view_bind_group, &[view_uniform.offset]);
        RenderCommandResult::Success
    }
}

pub struct DrawUiNode;
impl RenderCommand<TransparentUi> for DrawUiNode {
    type Param = (SRes<UiMeta>, SRes<ImageNodeBindGroups>);
    type ViewQuery = ();
    type ItemQuery = ();

    #[inline]
    fn render<'w>(
        item: &TransparentUi,
        _view: (),
        _entity: Option<()>,
        (ui_meta, image_bind_groups): SystemParamItem<'w, '_, Self::Param>,
        pass: &mut TrackedRenderPass<'w>,
    ) -> RenderCommandResult {
        let Some(batch_index) = item.batch_index else {
            return RenderCommandResult::Skip;
        };
        let ui_meta = ui_meta.into_inner();
        let Some(batch) = ui_meta.batches.get(batch_index as usize) else {
            return RenderCommandResult::Failure("batch index out of range");
        };
        if batch.texture_changes.is_empty() {
            return RenderCommandResult::Skip;
        }
        let Some(vertices) = ui_meta.vertices.buffer() else {
            return RenderCommandResult::Failure("missing vertices to draw ui");
        };
        let Some(indices) = ui_meta.indices.buffer() else {
            return RenderCommandResult::Failure("missing indices to draw ui");
        };

        // Store the vertices
        pass.set_vertex_buffer(0, vertices.slice(..));
        // Define how to "connect" the vertices
        pass.set_index_buffer(
            indices.slice(..),
            bevy_render::render_resource::IndexFormat::Uint32,
        );
        let image_bind_groups = image_bind_groups.into_inner();
        for range_index in batch.texture_changes.clone() {
            let (texture_range, image) = &ui_meta.texture_changes[range_index as usize];
            let Some(bind_group) = image_bind_groups.values.get(image) else {
                return RenderCommandResult::Failure("missing image bind group");
            };
            pass.set_bind_group(1, bind_group, &[]);
            pass.draw_indexed(texture_range.clone(), 0, 0..1);
        }
        RenderCommandResult::Success
    }
}
