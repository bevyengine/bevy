---
title: Skinning storage buffers are now wrapped in a struct
pull_requests: [26831]
---

To work around a driver bug on Adreno GPUs, `joint_matrices` and `prev_joint_matrices` now use a `Joints` struct when skins use storage buffers.

If a custom shader indexes these bindings directly, add `.data`:

```wgsl
// Before
joint_matrices[i]

// After
joint_matrices.data[i]
```
