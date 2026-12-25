//! Shrinks the image to the small one with each pixel's blur radius in alpha, and finds the largest
//! blur radii in each tile.

import package::dof::utils::{DepthOfField, TILE_SIZE, blur_radius, finite, full_size_pixel};

@group(0) @binding(0) var<uniform> settings: DepthOfField;
@group(0) @binding(1) var source: texture_2d<f32>;
@if(MULTISAMPLED)
@group(0) @binding(2) var depth: texture_depth_multisampled_2d;
@else
@group(0) @binding(2) var depth: texture_depth_2d;
@group(0) @binding(3) var small_image: texture_storage_2d<rgba16float, write>;
/// The largest blur radii of the foreground (x) and the background (y), both positive, and the
/// smallest, signed (z).
@group(0) @binding(4) var tiles: texture_storage_2d<rgba16float, write>;
@group(0) @binding(7) var linear_sampler: sampler;
@if(!MULTISAMPLED)
@group(0) @binding(8) var nearest_sampler: sampler;
@if(MOTION_VECTORS)
@group(0) @binding(5) var motion_vectors: texture_2d<f32>;
/// The motion of the nearest of the pixels in each texel, packed into half the bytes of a color.
@if(MOTION_VECTORS)
@group(0) @binding(6) var small_motion: texture_storage_2d<r32uint, write>;

var<workgroup> radii: array<f32, constants::TILE_SIZE * constants::TILE_SIZE>;

/// Each workgroup is a tile.
@compute @workgroup_size(constants::TILE_SIZE, constants::TILE_SIZE, 1)
fn downsample(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_index) index: u32,
    @builtin(workgroup_id) tile: vec3<u32>,
) {
    let texel = vec2<i32>(id.xy);
    var colors: array<vec3<f32>, 4>;
    var blurs: array<f32, 4>;
    var nearest_depth = -1.0;
    var nearest_pixel = vec2(0);
    for (var i = 0; i < 4; i++) {
        let corner = vec2(i & 1, i >> 1);
        var pixel = full_size_pixel(settings, texel * 2 + corner);
        var d: f32;
        if settings.scale == 4u {
            // Each of the four is a block of two by two pixels, at the depth of the nearest of them.
            let block = texel * 4 + corner * 2;
            let last = vec2<i32>(settings.viewport.zw) - 1;
            let middle = vec2<i32>(settings.viewport.xy) + min(block + 1, last);
            let uv = vec2<f32>(middle) / vec2<f32>(textureDimensions(source));
            @if(MULTISAMPLED) {
                d = -1.0;
                for (var j = 0; j < 4; j++) {
                    let at = full_size_pixel(settings, block + vec2(j & 1, j >> 1));
                    let other = textureLoad(depth, at, 0);
                    if other > d {
                        d = other;
                        pixel = at;
                    }
                }
            }
            @if(!MULTISAMPLED) {
                // Counterclockwise from the bottom left.
                let depths = textureGather(depth, nearest_sampler, uv);
                d = max(max(depths.x, depths.y), max(depths.z, depths.w));
                let x = select(0, 1, max(depths.y, depths.z) == d);
                let y = select(0, 1, select(depths.x, depths.y, x == 1) == d);
                pixel = max(middle - 1, vec2(0)) + vec2(x, y);
            }
            colors[i] = finite(textureSampleLevel(source, linear_sampler, uv, 0.0).rgb);
        } else {
            colors[i] = finite(textureLoad(source, pixel, 0).rgb);
            d = textureLoad(depth, pixel, 0);
        }
        blurs[i] = blur_radius(settings, d);
        if d > nearest_depth {
            nearest_depth = d;
            nearest_pixel = pixel;
        }
    }
    // Of the four pixels, keep the nearest and those blurred like it, so that a texel at an
    // object's edge isn't a mix of the object and what is behind it. The more they are blurred, the
    // less alike they need to be.
    let nearest = min(min(blurs[0], blurs[1]), min(blurs[2], blurs[3]));
    var sum = vec4(0.0);
    for (var i = 0; i < 4; i++) {
        sum += vec4(colors[i], 1.0) * saturate(1.5 - abs(blurs[i] - nearest) / max(abs(nearest), 1.0));
    }
    if all(texel < vec2<i32>(textureDimensions(small_image))) {
        // Something brighter than what is behind it would gain light by not being averaged with it.
        let average = (colors[0] + colors[1] + colors[2] + colors[3]) / 4.0;
        textureStore(small_image, texel, vec4(min(sum.rgb / sum.a, average), nearest));
        @if(MOTION_VECTORS) {
            let motion = textureLoad(motion_vectors, nearest_pixel, 0).xy;
            textureStore(small_motion, texel, vec4(pack2x16float(motion), 0u, 0u, 0u));
        }
    }

    radii[index] = nearest;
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
