//! Finds how far the blur of rough reflections reaches, per tile of the trace
//! texture, in approximate mode.
//!
//! What a ray hit takes up less and less of the lobe of pixels further from its
//! foot, so pixels that no hit reaches have next to nothing to blur, and are left
//! out. `tile_max` finds the widest reach of the hits in each tile, and
//! `tile_dilate_x` and `tile_dilate_y` which tiles the hits around them still reach,
//! as reconstruction motion blur does with velocities [1].
//!
//! [1]: McGuire et al., "A Reconstruction Filter for Plausible Motion Blur", I3D
//! 2012.

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var destination: texture_storage_2d<r32float, write>;

/// The side of a tile, in texels of the trace texture; `TILE_SIZE` in Rust and in
/// `lobe.wesl`.
const TILE_SIZE: i32 = 16;

/// The widest reach, along the plane of incidence, of the hits in a tile, in
/// texels of the trace texture, squared, from the base of the distance pyramid.
@compute
@workgroup_size(8, 8, 1)
fn tile_max(@builtin(global_invocation_id) global_id: vec3<u32>) {
    if (any(global_id.xy >= textureDimensions(destination))) {
        return;
    }
    let source_size = vec2<i32>(textureDimensions(source));
    var reach = 0.0;
    for (var i = 0; i < TILE_SIZE * TILE_SIZE; i += 1) {
        let texel = vec2<i32>(global_id.xy) * TILE_SIZE + vec2(i % TILE_SIZE, i / TILE_SIZE);
        if (any(texel >= source_size)) {
            continue;
        }
        // x holds the distance to the foot of what the ray hit, 0 where it
        // missed. 4 times that is an empirical bound, not a derived one:
        // leaving no tiles out changes the test scenes by at most 1/255. And at
        // least the two texels that level 0 blurs over.
        let distance = textureLoad(source, texel, 0);
        if (distance.x > 0.0) {
            reach = max(reach, max(4.0 * distance.x, 2.0));
        }
    }
    textureStore(destination, global_id.xy, vec4(reach * reach, 0.0, 0.0, 0.0));
}

/// How far into each tile the widest-reaching hits of the tiles around it
/// still reach, squared; 0 where none do.
///
/// A hit reaches a tile when it reaches further than the gap between them,
/// `(x, y)`: when `reach² - x² - y²` is above 0. Each axis takes its own part
/// of that off, `tile_dilate_x` along rows, then `tile_dilate_y` along columns
/// from its result, so the widest is found one axis at a time.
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

fn dilate(global_id: vec3<u32>, axis: vec2<i32>) {
    let size = vec2<i32>(textureDimensions(destination));
    let tile = vec2<i32>(global_id.xy);
    if (any(tile >= size)) {
        return;
    }
    var reach_squared = 0.0;
    let count = dot(size, axis);
    let own = dot(tile, axis);
    for (var i = 0; i < count; i += 1) {
        let neighbor = tile + (i - own) * axis;
        let gap = f32(max(abs(i - own) - 1, 0) * TILE_SIZE);
        reach_squared = max(reach_squared, textureLoad(source, neighbor, 0).x - gap * gap);
    }
    textureStore(destination, global_id.xy, vec4(reach_squared, 0.0, 0.0, 0.0));
}
