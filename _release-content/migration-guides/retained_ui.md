- `TransparentUi` has a new pub field `batch_index` so using it without that could break things
- `UiBatch` is no longer `Component`  
- `clear_batches` was removed
- `prepare_uinodes`  switched from `pub` to `pub(crate)` 
- `SetUiTextureBindGroup`  and `DrawUiNode` now only work with `TransparentUi`   

