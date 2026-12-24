//! Builds the hierarchical depth buffer (Hi-Z) used to accelerate screen space
//! reflection raymarching.
//!
//! Each texel of mip level `L` stores the depth of the *nearest* surface within
//! the `2^L × 2^L` block of full-resolution pixels it covers. Bevy uses reversed
//! Z, so the nearest surface has the *largest* depth value: in reversed-Z terms
//! this is a max filter, which is a min filter on view-space distance.
//!
//! A ray that stays in front of a cell's nearest depth can't intersect anything
//! inside that cell, so the raymarcher can skip the whole cell in one step.
//!
//! Mip level 0 is a full-resolution copy of the depth prepass. Each subsequent
//! level is half the size of the previous one, rounded down, as per the usual
//! mip chain rules. For non-power-of-two sizes, the last row and column of each
//! level also absorb the trailing texels of the level above, so every pixel of
//! the depth buffer is covered conservatively at every level.

@if(COPY_DEPTH)
@group(0) @binding(0) var source_depth: texture_depth_2d;
@if(!COPY_DEPTH)
@group(0) @binding(0) var source_depth: texture_2d<f32>;

@group(0) @binding(1) var destination: texture_storage_2d<r32float, write>;

@compute
@workgroup_size(8, 8, 1)
fn downsample_depth(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let destination_size = textureDimensions(destination);
    if (any(global_id.xy >= destination_size)) {
        return;
    }

    textureStore(destination, global_id.xy, vec4(nearest_depth(global_id.xy, destination_size), 0.0, 0.0, 0.0));
}

@if(COPY_DEPTH)
fn nearest_depth(texel: vec2<u32>, destination_size: vec2<u32>) -> f32 {
    return textureLoad(source_depth, texel, 0);
}

@if(!COPY_DEPTH)
fn nearest_depth(texel: vec2<u32>, destination_size: vec2<u32>) -> f32 {
    let source_size = textureDimensions(source_depth);
    let first = texel * 2u;
    // The last row and column take every remaining source texel, so odd sizes
    // stay conservative.
    let last = select(
        min(first + 1u, source_size - 1u),
        source_size - 1u,
        texel == destination_size - 1u,
    );

    var depth = 0.0;
    for (var y = first.y; y <= last.y; y += 1u) {
        for (var x = first.x; x <= last.x; x += 1u) {
            depth = max(depth, textureLoad(source_depth, vec2(x, y), 0).r);
        }
    }
    return depth;
}
