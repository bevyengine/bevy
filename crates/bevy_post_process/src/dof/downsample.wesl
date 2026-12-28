//! Downsamples the image, and finds the range of blur radii in each tile.

import package::dof::utils::{DepthOfField, TILE_SIZE, blur_radius, finite, viewport_to_texel};

@group(0) @binding(0) var<uniform> settings: DepthOfField;
@group(0) @binding(1) var source: texture_2d<f32>;
@if(MULTISAMPLED)
@group(0) @binding(2) var depth: texture_depth_multisampled_2d;
@else
@group(0) @binding(2) var depth: texture_depth_2d;
@group(0) @binding(3) var downsampled_image: texture_storage_2d<rgba16float, write>;
/// The largest foreground (x) and background (y) blur radii of the tile, both as positive numbers,
/// and the smallest signed blur radius (z).
@group(0) @binding(4) var tiles: texture_storage_2d<rgba16float, write>;
@group(0) @binding(5) var linear_sampler: sampler;
@group(0) @binding(6) var nearest_sampler: sampler;

var<workgroup> radii: array<f32, constants::TILE_SIZE * constants::TILE_SIZE>;

@compute @workgroup_size(constants::TILE_SIZE, constants::TILE_SIZE, 1)
fn downsample(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_index) index: u32,
    @builtin(workgroup_id) tile: vec3<u32>,
) {
    let texel = vec2<i32>(id.xy);
    var color = vec3(0.0);
    // With the depth of a single pixel, small lights flicker, because they get the blur of the
    // background whenever that pixel misses them.
    var closest_depth = 0.0;
    for (var i = 0; i < 4; i++) {
        let corner = vec2(i & 1, i >> 1);
        if settings.downsampling == 4u {
            let block = texel * 4 + corner * 2;
            let last = vec2<i32>(settings.viewport.zw) - 1;
            let middle = vec2<i32>(settings.viewport.xy) + min(block + 1, last);
            let uv = vec2<f32>(middle) / vec2<f32>(textureDimensions(source));
            color += finite(textureSampleLevel(source, linear_sampler, uv, 0.0).rgb) / 4.0;
            @if(MULTISAMPLED)
            for (var j = 0; j < 4; j++) {
                let pixel = viewport_to_texel(settings, block + vec2(j & 1, j >> 1));
                closest_depth = max(closest_depth, textureLoad(depth, pixel, 0));
            }
            @if(!MULTISAMPLED) {
                // Compared to four loads, this makes the pass about a third faster on an Apple M5.
                let depths = textureGather(depth, nearest_sampler, uv);
                let closest = max(max(depths.x, depths.y), max(depths.z, depths.w));
                closest_depth = max(closest_depth, closest);
            }
        } else {
            let pixel = viewport_to_texel(settings, texel * 2 + corner);
            color += finite(textureLoad(source, pixel, 0).rgb) / 4.0;
            closest_depth = max(closest_depth, textureLoad(depth, pixel, 0));
        }
    }
    let radius = blur_radius(settings, closest_depth);
    if all(texel < vec2<i32>(textureDimensions(downsampled_image))) {
        textureStore(downsampled_image, texel, vec4(color, radius));
    }

    radii[index] = radius;
    workgroupBarrier();
    if index == 0u {
        var largest = vec2(0.0);
        var smallest = radii[0];
        for (var i = 0; i < TILE_SIZE * TILE_SIZE; i++) {
            largest = max(largest, vec2(-radii[i], radii[i]));
            smallest = min(smallest, radii[i]);
        }
        textureStore(tiles, vec2<i32>(tile.xy), vec4(largest, smallest, 0.0));
    }
}
