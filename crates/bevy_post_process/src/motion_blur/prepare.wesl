//! Packs each pixel's motion for the later passes, and reduces it to tiles.

import package::motion_blur::{
    bindings::{history, motion_vectors, prepared, prepared_output, tile_max_output, turns},
    common::{TILE_SIZE, complex_mul, encode_depth, half_exposure, same_surface_tolerance},
    motion::{PixelMotion, pack_motion, pixel_motion},
};

const F32_MAX: f32 = 3.4e38;

/// The bits of the largest squared speed, with the index of its pixel in place of the lowest 8. One
/// atomic maximum is faster than comparing pairs of pixels in rounds, which takes a barrier for
/// each.
@if(COMPUTE_PREPARE)
var<workgroup> tile_fastest: atomic<u32>;
/// The complement of the smallest squared speed's bits, because workgroup memory starts at zero.
@if(COMPUTE_PREPARE)
var<workgroup> tile_slowest: atomic<u32>;

fn prepared_texel(coords: vec2<i32>) -> vec4<f32> {
    let motion = pixel_motion(coords);
    var velocity = motion.with_scaled_camera * half_exposure();
    var curvature = 0.0;
    @if(VELOCITY_HISTORY) {
        let turn = nearest_turn_on_surface(coords, motion);
        velocity = complex_mul(turn.xy, velocity);
        curvature = turn.z;
    }
    return pack_motion(velocity, motion.linear_depth, curvature);
}

/// Along a silhouette, the corner pixel of a block is often on something else. Without also looking
/// at the next blocks, a dark line shows around the rim of a fast disc.
@if(VELOCITY_HISTORY)
fn nearest_turn_on_surface(coords: vec2<i32>, motion: PixelMotion) -> vec3<f32> {
    let size = vec2<i32>(textureDimensions(turns));
    let block = coords / 2;
    let depth = encode_depth(motion.linear_depth);
    let depth_tolerance = encode_depth(same_surface_tolerance(motion.linear_depth));
    // Pixels in one block move within a pixel of each other when turning by up to 40 degrees a
    // frame. Beyond that, all but those near the center move far enough for the other term.
    let motion_tolerance = 0.1 * length(motion.on_screen) + 1.0;
    let toward_nearest_corner = select(vec2(-1), vec2(1), (coords & vec2(1)) == vec2(1));
    var turn = vec3(1.0, 0.0, 0.0);
    for (var i = 0; i < 4; i++) {
        let offset = vec2(i & 1, i >> 1u) * toward_nearest_corner;
        let texel = clamp(block + offset, vec2(0), size - 1);
        // Loading both at once is up to 0.06 ms faster than loading the turn only when it is used.
        let candidate = textureLoad(turns, texel, 0).xyz;
        let corner = textureLoad(history, texel, 0);
        if abs(depth - corner.z) < depth_tolerance
            && length(motion.on_screen - corner.xy) < motion_tolerance {
            turn = candidate;
            break;
        }
    }
    return turn;
}

/// Reducing the tiles in a separate pass took longer than all of the other passes together.
@if(COMPUTE_PREPARE)
@compute @workgroup_size(TILE_SIZE, TILE_SIZE, 1)
fn prepare(
    @builtin(global_invocation_id) global_id: vec3<u32>,
    @builtin(local_invocation_index) local_index: u32,
    @builtin(workgroup_id) workgroup_id: vec3<u32>,
) {
    let coords = vec2<i32>(global_id.xy);
    var velocity = vec2(0.0);
    var curvature = 0.0;
    var min_length_squared = F32_MAX;
    if all(global_id.xy < textureDimensions(motion_vectors)) {
        let texel = prepared_texel(coords);
        textureStore(prepared_output, coords, texel);
        velocity = texel.xy;
        curvature = texel.w;
        min_length_squared = dot(velocity, velocity);
    }
    let length_bits = bitcast<u32>(dot(velocity, velocity));
    let key = (length_bits & 0xffffff00u) | local_index;
    atomicMax(&tile_fastest, key);
    atomicMax(&tile_slowest, ~bitcast<u32>(min_length_squared));
    workgroupBarrier();

    if atomicLoad(&tile_fastest) == key {
        let slowest = sqrt(bitcast<f32>(~atomicLoad(&tile_slowest)));
        let tile = vec2<i32>(workgroup_id.xy);
        textureStore(tile_max_output, tile, vec4(velocity, slowest, curvature));
    }
}

@fragment
fn prepare_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return prepared_texel(vec2<i32>(position.xy));
}

@fragment
fn tile_max(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<i32>(textureDimensions(prepared));
    let origin = vec2<i32>(position.xy) * TILE_SIZE;
    var max_velocity = vec2(0.0);
    var max_length_squared = 0.0;
    var min_length_squared = F32_MAX;
    for (var y = 0; y < TILE_SIZE; y++) {
        for (var x = 0; x < TILE_SIZE; x++) {
            let coords = origin + vec2(x, y);
            if any(coords >= size) {
                continue;
            }
            let velocity = textureLoad(prepared, coords, 0).xy;
            let length_squared = dot(velocity, velocity);
            if length_squared > max_length_squared {
                max_velocity = velocity;
                max_length_squared = length_squared;
            }
            min_length_squared = min(min_length_squared, length_squared);
        }
    }
    // Without compute shaders, there is no velocity history, so no curvature.
    return vec4(max_velocity, sqrt(min_length_squared), 0.0);
}
