//! Shrinks the small image, without its lights, to a coarse one that `gather` reads for
//! large blurs. Its blur radii, in alpha, are still in pixels of the small image.

@group(0) @binding(0) var image_without_lights: texture_2d<f32>;
@group(0) @binding(1) var coarse_image: texture_storage_2d<rgba16float, write>;

@compute @workgroup_size(constants::TILE_SIZE, constants::TILE_SIZE, 1)
fn coarse(@builtin(global_invocation_id) id: vec3<u32>) {
    let texel = vec2<i32>(id.xy);
    if any(texel >= vec2<i32>(textureDimensions(coarse_image))) {
        return;
    }
    let last = vec2<i32>(textureDimensions(image_without_lights)) - 1;
    var texels: array<vec4<f32>, 4>;
    var nearest = 1e9;
    for (var i = 0; i < 4; i++) {
        texels[i] = textureLoad(image_without_lights, min(texel * 2 + vec2(i & 1, i >> 1), last), 0);
        nearest = min(nearest, texels[i].a);
    }
    // As in `downsample`, only of what is blurred like the nearest.
    var sum = vec4(0.0);
    for (var i = 0; i < 4; i++) {
        let alike = saturate(1.5 - abs(texels[i].a - nearest) / max(abs(nearest), 1.0));
        sum += vec4(texels[i].rgb, 1.0) * alike;
    }
    textureStore(coarse_image, texel, vec4(sum.rgb / sum.a, nearest));
}
