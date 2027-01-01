//! Computes how far the blur of rough reflections reaches, per tile of the
//! trace texture, so that later passes can skip tiles without reflections.

import package::ssr::common::SSR_TILE_SIZE;

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var destination: texture_storage_2d<rg32float, write>;

@compute
@workgroup_size(8, 8, 1)
fn tile_dilate_x(@builtin(global_invocation_id) global_id: vec3<u32>) {
    dilate(global_id, vec2(1, 0));
}

@compute
@workgroup_size(8, 8, 1)
fn tile_dilate_y(@builtin(global_invocation_id) global_id: vec3<u32>) {
    dilate(global_id, vec2(0, 1));
}

/// A hit reaches a tile `(x, y)` texels away if `reach² - x² - y² > 0`. Each pass
/// subtracts one axis's term, so the dilation is separable.
fn dilate(global_id: vec3<u32>, axis: vec2<i32>) {
    let size = vec2<i32>(textureDimensions(destination));
    let tile = vec2<i32>(global_id.xy);
    if (any(tile >= size)) {
        return;
    }
    var reach_squared = 0.0;
    var least_blur = 1e9;
    let count = dot(size, axis);
    let own = dot(tile, axis);
    for (var i = 0; i < count; i += 1) {
        let neighbor = tile + (i - own) * axis;
        let gap = f32(max(abs(i - own) - 1, 0) * SSR_TILE_SIZE);
        let hits = textureLoad(source, neighbor, 0);
        reach_squared = max(reach_squared, hits.x - gap * gap);
        if (abs(i - own) <= 1) {
            least_blur = min(least_blur, hits.y);
        }
    }
    textureStore(destination, global_id.xy, vec4(reach_squared, least_blur, 0.0, 0.0));
}
