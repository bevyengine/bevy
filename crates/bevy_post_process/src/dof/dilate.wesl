//! Finds the range of blur radii that can reach each tile from the tiles around it, as in
//! [Jimenez14].
//!
//! [Jimenez14]: http://www.iryoku.com/next-generation-post-processing-in-call-of-duty-advanced-warfare

import package::dof::utils::{DepthOfField, TILE_SIZE};

@group(0) @binding(0) var<uniform> settings: DepthOfField;
/// See `tiles` in `downsample.wesl` for the channels of both textures.
@group(0) @binding(1) var tiles: texture_2d<f32>;
@group(0) @binding(2) var dilated_tiles: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(constants::TILE_SIZE, constants::TILE_SIZE, 1)
fn dilate(@builtin(global_invocation_id) id: vec3<u32>) {
    let count = vec2<i32>(textureDimensions(tiles));
    let tile = vec2<i32>(id.xy);
    if any(tile >= count) {
        return;
    }
    let max_reach = settings.max_radius * settings.aperture_reach;
    let tiles_away = i32(ceil(max_reach / f32(TILE_SIZE)));
    var largest = vec2(0.0);
    var smallest = settings.max_radius;
    for (var y = -tiles_away; y <= tiles_away; y++) {
        for (var x = -tiles_away; x <= tiles_away; x++) {
            let radii = textureLoad(tiles, clamp(tile + vec2(x, y), vec2(0), count - 1), 0).xyz;
            let gap = f32((max(abs(x), abs(y)) - 1) * TILE_SIZE);
            let reach = radii.xy * settings.aperture_reach;
            largest = select(largest, max(largest, radii.xy), reach > vec2(gap));
            // `composite` filters across tile edges.
            if gap <= 0.0 {
                smallest = min(smallest, radii.z);
            }
        }
    }
    textureStore(dilated_tiles, tile, vec4(largest, smallest, 0.0));
}
