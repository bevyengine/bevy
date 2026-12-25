//! Dilates the tile velocities by rasterizing, for every tile, a quad swept along its velocity.
//! Depth testing keeps the largest velocity that reaches each tile. Unlike the classic 3x3
//! "NeighborMax" pass, this lets blur travel further than a single tile, and only dilates in the
//! direction that something moves. Unreal Engine 5 does the same.

import package::motion_blur::{
    bindings::{neighbor_max_velocity, tile_max_velocity},
    common::{MIN_BLUR_RADIUS, TILE_SIZE, cross_2d, velocity_at, perpendicular},
};

/// How far, in pixels, a velocity's blur must stray from the line of the dominant velocity for
/// samples along that line to miss it.
const CROSS_MIN_OFFSET: f32 = 8.0;

struct ScatterOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) @interpolate(flat) velocity: vec2<f32>,
    @location(1) @interpolate(flat) curvature: f32,
    /// The center of the source tile, in tiles.
    @location(2) @interpolate(flat) source: vec2<f32>,
}

/// Draws six vertices (two triangles) per tile.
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
    out.source = vec2<f32>(tile) + 0.5;

    let speed = length(velocity);
    if speed < MIN_BLUR_RADIUS {
        // A degenerate triangle. The target is cleared to zero velocity.
        out.position = vec4(2.0, 2.0, 0.0, 1.0);
        return out;
    }

    // The blur is symmetric, so the tile is swept by `±velocity`. The quad is padded so that every
    // tile that the swept area touches has its center covered, as there is no conservative
    // rasterization. And by one more tile, because near a border, the gather sometimes reads the
    // neighboring tile instead (`jittered_tile`).
    let axis = velocity / speed;
    let padding = abs(axis.x) + abs(axis.y) + 1.0;
    let extent = vec2(speed / f32(TILE_SIZE) + padding, padding);

    var corners = array<vec2<f32>, 6>(
        vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(1.0, 1.0),
        vec2(-1.0, -1.0), vec2(1.0, 1.0), vec2(-1.0, 1.0),
    );
    let corner = corners[vertex_index % 6u] * extent;
    let position = out.source + axis * corner.x + perpendicular(axis) * corner.y;
    let uv = position / vec2<f32>(tile_count);

    // Any monotonic mapping of speed into (0, 1) works.
    let depth = speed / (speed + 1.0);
    out.position = vec4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, depth, 1.0);
    return out;
}

/// The velocity that a scattered tile carries to the tile it covers.
fn scattered_velocity(in: ScatterOutput) -> vec3<f32> {
    return velocity_at(in.velocity, in.curvature, (in.position.xy - in.source) * f32(TILE_SIZE));
}

@fragment
fn scatter_fragment(in: ScatterOutput) -> @location(0) vec4<f32> {
    return vec4(scattered_velocity(in), 1.0);
}

/// Keeps the largest velocity that samples along the dominant one would miss, because its blur
/// strays from that line. Static pixels use it as their second sampling direction.
@fragment
fn cross_scatter_fragment(in: ScatterOutput) -> @location(0) vec4<f32> {
    let velocity = scattered_velocity(in);
    let dominant = textureLoad(neighbor_max_velocity, vec2<i32>(in.position.xy), 0).xy;
    let dominant_length = length(dominant);
    let offset = abs(cross_2d(dominant, velocity.xy)) / max(dominant_length, 1e-6);
    if dominant_length >= MIN_BLUR_RADIUS && offset < CROSS_MIN_OFFSET {
        discard;
    }
    return vec4(velocity, 1.0);
}
