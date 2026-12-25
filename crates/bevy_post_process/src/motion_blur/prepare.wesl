//! Packs each pixel's blur path and depth into one texture, so that later passes need a single load
//! to know how a pixel moves and how far away it is, and reduces each tile to its largest velocity
//! and smallest speed.

import package::motion_blur::{
    bindings::{history, motion_vectors, prepared, prepared_output, tile_max_output, turns},
    common::{SAME_SURFACE_DEPTH, TILE_SIZE, complex_mul, decode_depth, half_exposure, perpendicular},
    motion::{Path, pack_path, pixel_motion, unscaled_motion},
};

const F32_MAX: f32 = 3.4e38;

/// The largest squared speed in the tile, as the bits of the float, which sort like the float does,
/// with the index of its pixel in place of the lowest 8 bits.
@if(COMPUTE_PREPARE)
var<workgroup> tile_fastest: atomic<u32>;
/// The complement of the bits of the smallest squared speed, so that it too is a maximum.
@if(COMPUTE_PREPARE)
var<workgroup> tile_slowest: atomic<u32>;

/// The path of a pixel with `motion` (xy) and linear depth (z).
fn prepared_path(coords: vec2<i32>, motion: vec3<f32>) -> Path {
    @if(VELOCITY_HISTORY) {
        return block_path(coords, motion);
    }
    @if(!VELOCITY_HISTORY) {
        return Path(motion.xy * half_exposure(), vec2(0.0));
    }
}

/// The path of a pixel from the turn of a 2x2 block's corner pixel: of its own block, or else of the
/// nearest other one that is on the same surface and moves alike. Straight if there is none.
@if(VELOCITY_HISTORY)
fn block_path(coords: vec2<i32>, motion: vec3<f32>) -> Path {
    var unscaled = motion.xy;
    @if(SCALE_CAMERA_MOTION) {
        // The history is of motion before scaling.
        unscaled = unscaled_motion(coords).xy;
    }
    let size = vec2<i32>(textureDimensions(turns));
    let block = coords / 2;
    // Toward the blocks nearest this pixel: those whose corners are a pixel away.
    let step = select(vec2(-1), vec2(1), (coords & vec2(1)) == vec2(1));
    var turn = vec3(1.0, 0.0, 0.0);
    for (var i = 0; i < 4; i++) {
        let offset = vec2(i & 1, i >> 1u) * step;
        let texel = clamp(block + offset, vec2(0), size - 1);
        let block_turn = textureLoad(turns, texel, 0).xyz;
        let corner = textureLoad(history, texel, 0);
        // Across a block of anything turning less than half a turn a frame, motion differs by less
        // than this.
        if abs(motion.z - decode_depth(corner.z)) < SAME_SURFACE_DEPTH * abs(motion.z)
            && length(unscaled - corner.xy) < 0.1 * length(unscaled) + 1.0 {
            turn = block_turn;
            break;
        }
    }
    // Scaled motion is like a shorter exposure, which has the same curvature.
    let a = complex_mul(turn.xy, motion.xy) * half_exposure();
    return Path(a, perpendicular(a) * (turn.z * length(a)));
}

/// Each workgroup covers one tile, and also reduces it. That avoids reading the full resolution
/// texture a second time.
@if(COMPUTE_PREPARE)
@compute @workgroup_size(16, 16, 1)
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
        let motion = pixel_motion(coords);
        let packed = pack_path(prepared_path(coords, motion), motion.z);
        textureStore(prepared_output, coords, packed);
        velocity = packed.xy;
        curvature = packed.w;
        min_length_squared = dot(velocity, velocity);
    }
    // The pipeline doesn't clear workgroup memory.
    if local_index == 0u {
        atomicStore(&tile_fastest, 0u);
        atomicStore(&tile_slowest, 0u);
    }
    workgroupBarrier();
    let length_bits = bitcast<u32>(dot(velocity, velocity));
    let key = (length_bits & 0xffffff00u) | local_index;
    atomicMax(&tile_fastest, key);
    atomicMax(&tile_slowest, ~bitcast<u32>(min_length_squared));
    workgroupBarrier();

    // The pixel with the largest velocity writes the tile's.
    if atomicLoad(&tile_fastest) == key {
        let slowest = sqrt(bitcast<f32>(~atomicLoad(&tile_slowest)));
        textureStore(tile_max_output, vec2<i32>(workgroup_id.xy), vec4(velocity, slowest, curvature));
    }
}

/// `prepare` without compute shaders. `tile_max` then reduces the tiles.
@fragment
fn prepare_fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let coords = vec2<i32>(position.xy);
    let motion = pixel_motion(coords);
    return pack_path(prepared_path(coords, motion), motion.z);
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
