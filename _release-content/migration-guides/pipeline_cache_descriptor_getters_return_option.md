---
title: "`PipelineCache::get_{render,compute,mesh}_pipeline_descriptor` now return `Option`"
pull_requests: [27341]
---

`PipelineCache::get_render_pipeline_descriptor`, `PipelineCache::get_compute_pipeline_descriptor`,
`PipelineCache::get_mesh_pipeline_descriptor`, and `Specializable::get_descriptor` now return
`Option<&...Descriptor>` instead of panicking with an out-of-bounds index when called with a
pipeline ID that is invalid, has a mismatched pipeline kind, or was queued on the current frame
before `PipelineCache::process_queue` has run.

This matches `PipelineCache::get_render_pipeline` and `PipelineCache::get_compute_pipeline`.

To migrate, handle the `Option` returned by these methods (for example, using `if let Some(desc) = ...`
or `.expect(...)` where the pipeline is guaranteed to have been processed):

```rust
// Before
let descriptor = pipeline_cache.get_render_pipeline_descriptor(id);

// After
let Some(descriptor) = pipeline_cache.get_render_pipeline_descriptor(id) else {
    return;
};
```
