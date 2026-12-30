---
title: Scene-unpacking buffers are shared across batch sets
pull_requests: [26580]
---

Scene-unpacking inputs are now uploaded to three shared GPU buffers per view and render phase instead of separate buffers per batch set. This reduces the number of staging uploads. Custom code that constructs scene-unpacking jobs or bind groups must use the shared buffers and each job's byte ranges.

`SceneUnpackingJob` replaces three `Buffer` fields with `Range<u64>` fields:

| Removed `SceneUnpackingJob` field | Replacement range | Shared `ViewPhaseSceneUnpackingBuffers` field |
| --- | --- | --- |
| `render_binned_mesh_instance_buffer` | `instances_range` | `instances` |
| `bin_metadata_buffer` | `bin_metadata_range` | `bin_metadata` |
| `bin_index_to_bin_metadata_index_buffer` | `bin_indices_range` | `bin_indices` |

Obtain the corresponding `ViewPhaseSceneUnpackingBuffers` from `SceneUnpackingBuffers::view_phase_buffers`, using a `SceneUnpackingBuffersKey` with the view's `RetainedViewEntity` and the render phase item's `TypeId`.

When constructing bind groups, bind the shared GPU buffer at the job's byte offset and limit the binding size to that job's range. For example, after retrieving the view-phase buffers as `view_phase_buffers`:

```rust
use core::num::NonZeroU64;
use bevy_render::render_resource::BufferBinding;

let instances_binding = BufferBinding {
    buffer: view_phase_buffers.instances.buffer().unwrap(),
    offset: job.instances_range.start,
    size: NonZeroU64::new(job.instances_range.end - job.instances_range.start),
};
```

Apply the same pattern to `bin_metadata_range` and `bin_indices_range`. The ranges are in bytes, not element indices. Bin-to-metadata indices remain local to the job's bound metadata range; do not add the shared buffer's offset to those indices. When creating jobs, align each range's start to `RenderDevice::limits().min_storage_buffer_offset_alignment`. `SceneUnpackingJob::fan_buffer` remains a per-batch-set GPU buffer.

`ViewPhaseSceneUnpackingBuffers` now has the `instances`, `bin_metadata`, and `bin_indices` fields. Update struct literals to initialize these buffers, or use its `Default` implementation:

```rust
ViewPhaseSceneUnpackingBuffers {
    indexed_unpacking_jobs,
    non_indexed_unpacking_jobs,
    ..Default::default()
}
```

The following public fields of `RenderMultidrawableBatchSetGpuBuffers` are now CPU-only `Vec`s instead of `RawBufferVec`s:

- `render_binned_mesh_instance_buffer`: `Vec<GpuRenderBinnedMeshInstance>`
- `bin_metadata_buffer`: `Vec<GpuBinMetadata>`
- `bin_index_to_bin_metadata_index_buffer`: `Vec<u32>`

Use the vectors directly instead of calling `values()` or `values_mut()`. Replace `set(index, value)` with indexing using `usize`. `Vec::get()` also takes a `usize`, and `Vec::push()` returns `()`; obtain the insertion index with `len()` before pushing if needed. For GPU bindings, use the shared view-phase buffers described above. `RenderMultidrawableBatchSetGpuBuffers::fan_buffer` remains an `UninitBufferVec<u32>`.

`write_binned_instance_buffers` also takes a `Local<SceneUnpackingWorkList>` parameter for reusable CPU scratch storage. Bevy initializes this automatically when the function is registered as a system; update any manual invocation to provide the additional parameter.
