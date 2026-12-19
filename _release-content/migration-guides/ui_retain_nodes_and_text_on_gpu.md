---
title: Retained UI nodes, text, debug overlays on GPU
pull_requests: [25191]
---

- `TransparentUi` has a new pub field `batch_index: Option<u32>`. Set it to `None` when constructing a `TransparentUi`.
- `UiBatch` is no longer a `Component`.
- The system `bevy_ui_render::clear_batches` was removed.
- `DrawUiNode` now implements `RenderCommand<TransparentUi>` instead of `RenderCommand<P>` for any `P: PhaseItem`.
- `bevy_ui_render::debug_overlay::push_debug_overlay_vertices` is no longer public.
