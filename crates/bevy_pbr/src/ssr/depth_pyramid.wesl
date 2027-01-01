//! Builds a mip chain of the nearest depth in each block of pixels, which reflection rays
//! skip empty space with.
//!
//! Level 0 is the depth prepass itself, so mip 0 of the texture holds level 1. The texture
//! is padded so that every level is exactly half the size of the previous one, because the
//! traversal finds cells by shifting pixel coordinates. The padding holds a depth of 0, the
//! furthest.
//!
//! Each dispatch builds 4 levels, the most that the default limit on storage textures per
//! shader stage allows. More dispatches would each have to wait for the one before.

@if(FIRST_LEVELS)
@group(0) @binding(0) var source_depth: texture_depth_2d;
@if(!FIRST_LEVELS)
@group(0) @binding(0) var source_depth: texture_2d<f32>;

@group(0) @binding(1) var destination_0: texture_storage_2d<r32float, write>;
@group(0) @binding(2) var destination_1: texture_storage_2d<r32float, write>;
@group(0) @binding(3) var destination_2: texture_storage_2d<r32float, write>;
@group(0) @binding(4) var destination_3: texture_storage_2d<r32float, write>;

var<workgroup> shared_depths: array<array<f32, 8>, 8>;

@compute
@workgroup_size(8, 8, 1)
fn downsample_depth(
    @builtin(global_invocation_id) global_id: vec3<u32>,
    @builtin(local_invocation_id) local_id: vec3<u32>,
) {
    let texel = global_id.xy;
    let local = local_id.xy;

    let source = texel * 2u;
    let nearest = max(
        max(load_depth(source), load_depth(source + vec2(1u, 0u))),
        max(load_depth(source + vec2(0u, 1u)), load_depth(source + vec2(1u, 1u))),
    );
    textureStore(destination_0, texel, vec4(nearest, 0.0, 0.0, 0.0));
    shared_depths[local.y][local.x] = nearest;

    workgroupBarrier();
    if (all(local % 2u == vec2(0u))) {
        textureStore(destination_1, texel / 2u, vec4(downsample_shared(local, 1u), 0.0, 0.0, 0.0));
    }
    workgroupBarrier();
    if (all(local % 4u == vec2(0u))) {
        textureStore(destination_2, texel / 4u, vec4(downsample_shared(local, 2u), 0.0, 0.0, 0.0));
    }
    workgroupBarrier();
    if (all(local == vec2(0u))) {
        textureStore(destination_3, texel / 8u, vec4(downsample_shared(local, 4u), 0.0, 0.0, 0.0));
    }
}

fn downsample_shared(local: vec2<u32>, stride: u32) -> f32 {
    let nearest = max(
        max(shared_depths[local.y][local.x], shared_depths[local.y][local.x + stride]),
        max(shared_depths[local.y + stride][local.x], shared_depths[local.y + stride][local.x + stride]),
    );
    shared_depths[local.y][local.x] = nearest;
    return nearest;
}

fn load_depth(texel: vec2<u32>) -> f32 {
    if (any(texel >= textureDimensions(source_depth))) {
        return 0.0;
    }
    @if(FIRST_LEVELS)
    { return textureLoad(source_depth, texel, 0); }
    @if(!FIRST_LEVELS)
    { return textureLoad(source_depth, texel, 0).r; }
}
