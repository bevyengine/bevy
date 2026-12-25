//! Finds the largest blur radii that reach each tile, of the foreground (x) and the background (y),
//! the smallest in it and beside it (z), and the largest of the foreground that still reaches it
//! once smoothed (w).

import package::dof::utils::{DepthOfField, TILE_SIZE};

@group(0) @binding(0) var<uniform> settings: DepthOfField;
@group(0) @binding(1) var tiles: texture_2d<f32>;
@group(0) @binding(2) var dilated_tiles: texture_storage_2d<rgba16float, write>;

/// How far past what the gather writes the foreground gets, in pixels of the half size image, as it
/// is smoothed and then interpolated.
const SMOOTHING_REACH: f32 = 2.0;

@compute @workgroup_size(8, 8, 1)
fn dilate(@builtin(global_invocation_id) id: vec3<u32>) {
    let count = vec2<i32>(textureDimensions(tiles));
    let tile = vec2<i32>(id.xy);
    if any(tile >= count) {
        return;
    }
    let max_reach = settings.max_radius * settings.aperture_reach + SMOOTHING_REACH;
    let tiles_away = i32(ceil(max_reach / f32(TILE_SIZE)));
    var largest = vec2(0.0);
    var smoothed_foreground = 0.0;
    // Only of the tiles around, as this is for what reads a few pixels past the tile's edge.
    var smallest = settings.max_radius;
    for (var y = -tiles_away; y <= tiles_away; y++) {
        for (var x = -tiles_away; x <= tiles_away; x++) {
            let radii = textureLoad(tiles, clamp(tile + vec2(x, y), vec2(0), count - 1), 0).xyz;
            let gap = f32((max(abs(x), abs(y)) - 1) * TILE_SIZE);
            let reach = radii.xy * settings.aperture_reach;
            largest = select(largest, max(largest, radii.xy), reach > vec2(gap));
            if reach.x + SMOOTHING_REACH > gap {
                smoothed_foreground = max(smoothed_foreground, radii.x);
            }
            if gap <= 0.0 {
                smallest = min(smallest, radii.z);
            }
        }
    }
    textureStore(dilated_tiles, tile, vec4(largest, smallest, smoothed_foreground));
}
