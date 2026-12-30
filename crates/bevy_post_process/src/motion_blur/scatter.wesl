//! Finds the largest velocities whose blur reaches each tile. The 3x3 "NeighborMax" of McGuire et
//! al. 2012 would limit blurs to the length of a tile.

import package::motion_blur::{
    bindings::{neighbor_max_velocity, tile_max_velocity},
    common::{MIN_BLUR_RADIUS, TILE_SIZE, cross_2d, velocity_at, perpendicular},
};

/// In pixels. With 1.5, velocities that sampling along the dominant one already finds took the
/// place of ones that it misses, which made a spinning wheel worse.
const CROSS_MIN_OFFSET: f32 = 8.0;

struct ScatterOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) velocity: vec2<f32>,
    @location(1) @interpolate(flat) curvature: f32,
    @location(2) @interpolate(flat) source_tile_center: vec2<f32>,
}

@vertex
fn scatter_vertex(@builtin(vertex_index) vertex_index: u32) -> ScatterOutput {
    let tile_count = vec2<u32>(textureDimensions(tile_max_velocity));
    let tile_index = vertex_index / 6u;
    let tile = vec2(tile_index % tile_count.x, tile_index / tile_count.x);
    let tile_data = textureLoad(tile_max_velocity, tile, 0);
    let velocity = tile_data.xy;

    var out: ScatterOutput;
    out.velocity = velocity;
    out.curvature = tile_data.w;
    out.source_tile_center = vec2<f32>(tile) + 0.5;

    let speed = length(velocity);
    if speed < MIN_BLUR_RADIUS {
        out.position = vec4(2.0, 2.0, 0.0, 1.0);
        return out;
    }

    // Without conservative rasterization, the quad needs padding to cover the center of every tile
    // that this one touches when swept in a straight line. One more tile, because `jittered_tile`
    // can read a neighbor.
    let axis = velocity / speed;
    let padding = abs(axis.x) + abs(axis.y) + 1.0;
    let extent = vec2(speed / f32(TILE_SIZE) + padding, padding);

    var corners = array<vec2<f32>, 6>(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
        vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0),
    );
    let corner = corners[vertex_index % 6u] * extent;
    let position = out.source_tile_center + axis * corner.x + perpendicular(axis) * corner.y;
    let uv = position / vec2<f32>(tile_count);

    let speed_as_depth = speed / (speed + 1.0);
    out.position = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, speed_as_depth, 1.0);
    return out;
}

fn scattered_velocity(in: ScatterOutput) -> vec4<f32> {
    let offset = (in.position.xy - in.source_tile_center) * f32(TILE_SIZE);
    let there = velocity_at(in.velocity, in.curvature, offset);
    return vec4(there.velocity, there.curvature, 1.0);
}

@fragment
fn scatter_fragment(in: ScatterOutput) -> @location(0) vec4<f32> {
    return scattered_velocity(in);
}

/// With only one velocity per tile, like Guertin et al. 2014, the blur of anything that a faster
/// object passes is cut off at a hard edge.
@fragment
fn cross_scatter_fragment(in: ScatterOutput) -> @location(0) vec4<f32> {
    let velocity = scattered_velocity(in);
    let dominant = textureLoad(neighbor_max_velocity, vec2<i32>(in.position.xy), 0).xy;
    let dominant_length = length(dominant);
    let distance_from_dominant =
        abs(cross_2d(dominant, velocity.xy)) / max(dominant_length, 1e-6);
    if dominant_length >= MIN_BLUR_RADIUS && distance_from_dominant < CROSS_MIN_OFFSET {
        discard;
    }
    return velocity;
}
