//! Builds the pyramids that screen space reflections blur rough reflections with,
//! in approximate mode, one level per dispatch; see `lobe.wesl`.
//!
//! The trace pass writes to level 0 of both. Each texel of the reflection pyramid
//! holds the color of the hits it covers, premultiplied by the fraction that hit,
//! in RGB, and that fraction in alpha. The distance pyramid holds:
//!
//! * In X, the distance on screen to the foot of what was hit, in texels of level
//!   0, premultiplied likewise.
//!
//! * In Y, the fraction of the texel that was traced, hit or miss.
//!
//! * In Z, the log2 of the scale of the hits' blur, in texels of level 0, for a lobe
//!   with a spread of 1, premultiplied by the fraction that hit.
//!
//! * In W, the depth of what was traced, as `plane_depth` gives it, premultiplied
//!   by Y.

@group(0) @binding(0) var reflection_source: texture_2d<f32>;
@group(0) @binding(1) var reflection_destination: texture_storage_2d<rgba16float, write>;
@group(0) @binding(2) var distance_source: texture_2d<f32>;
@group(0) @binding(3) var distance_destination: texture_storage_2d<rgba16float, write>;
@group(0) @binding(4) var linear_sampler: sampler;

@compute
@workgroup_size(8, 8, 1)
fn downsample_reflection(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let destination_size = textureDimensions(reflection_destination);
    if (any(global_id.xy >= destination_size)) {
        return;
    }
    let source_size = vec2<f32>(textureDimensions(reflection_source));

    // A 4x4 tent filter rather than a 2x2 box, so that blurry levels sampled
    // bilinearly don't show the blocks they're made of. Along each axis its
    // weights are 1, 3, 3 and 1 eighths, which two bilinear taps, each over a
    // pair of texels and three times as close to the inner one, add up to.
    //
    // The levels' sizes round down, so a texel isn't always over the two
    // below it: its center is mapped through UV, as `blur.wesl` reads it.
    let center = (vec2<f32>(global_id.xy) + 0.5) * source_size / vec2<f32>(destination_size);
    let first_texel = floor(center - 1.5);
    var reflection = vec4(0.0);
    var distance = vec4(0.0);
    for (var i = 0u; i < 4u; i += 1u) {
        // The first pair is texels 0 and 1, the second 2 and 3, from the center
        // of the first.
        let tap = vec2(select(0.75, 2.25, (i & 1u) == 1u), select(0.75, 2.25, i >= 2u));
        let uv = (first_texel + 0.5 + tap) / source_size;
        reflection += 0.25 * textureSampleLevel(reflection_source, linear_sampler, uv, 0.0);
        distance += 0.25 * textureSampleLevel(distance_source, linear_sampler, uv, 0.0);
    }
    textureStore(reflection_destination, global_id.xy, reflection);
    textureStore(distance_destination, global_id.xy, distance);
}
