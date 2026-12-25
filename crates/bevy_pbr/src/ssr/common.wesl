//! What the passes of screen space reflections share: the bindings that
//! more than one of them reads, coordinates, and constants.
//!
//! The bindings of group 2 are spread over the files that use them. Their
//! numbers are the same in every pass; see `SsrBindings` in `pipeline.rs`.

import package::render::{
    mesh_view_bindings::{
        view,
        globals,
        depth_prepass_texture,
        ssr_settings,
    },
    view_transformations::{
        depth_ndc_to_view_z,
        position_ndc_to_world,
        uv_to_ndc,
    },
};
import package::ssr::raymarch::{clamp_depth_uv, is_orthographic};
@if(ENVIRONMENT_MAP) import package::{
    light_probe::environment_map,
    render::{clustered_forward, pbr_lighting as lighting, pbr_types},
};

/// The texture representing the color framebuffer.
@group(2) @binding(0) var color_texture: texture_2d<f32>;

/// The sampler that lets us sample from the color framebuffer.
@group(2) @binding(1) var color_sampler: sampler;

/// Spatio-temporal blue noise, or a 1x1 placeholder.
@group(2) @binding(4) var stbn_texture: texture_2d_array<f32>;

/// The rays from the trace pass. See the fragment shader in `trace.wesl` for the
/// layout.
@group(2) @binding(6) var ssr_trace_texture: texture_2d<u32>;

/// In approximate mode, how far the blur reaches into each tile of the trace
/// texture, in texels, squared; see `tiles.wesl`.
@group(2) @binding(10) var ssr_tile_reach: texture_2d<f32>;

/// The size of a tile of `ssr_tile_reach`, in texels of the trace texture. Must
/// match `SSR_TILE_SIZE` in `prepare.rs`.
const SSR_TILE_SIZE: i32 = 16;

/// The most mip levels that the reflection and distance pyramids have. Must match
/// `SSR_REFLECTION_PYRAMID_MIPS` in `prepare.rs`.
const SSR_MAX_PYRAMID_LEVELS: u32 = 8u;

/// The largest value of a half float. Rendering can overflow it to infinity, which
/// a weighted average would turn into NaN.
const MAX_HALF_FLOAT: f32 = 65504.0;

/// The least NDC depth to convert to a distance. The background's is 0, which is
/// infinitely far away in a perspective view.
const SSR_MIN_DEPTH: f32 = 1e-7;

/// The least depth difference, relative to the depth, that tells surfaces apart:
/// about twice the largest relative step between half floats, 2^-10.
const SSR_DEPTH_PRECISION: f32 = 2e-3;

/// Surfaces smoother than `SSR_MIRROR_START` are traced as perfect mirrors,
/// which are free of noise. The GGX lobe widens smoothly to its full width at
/// `SSR_MIRROR_END`, to hide the transition.
const SSR_MIRROR_START: f32 = 0.1;
const SSR_MIRROR_END: f32 = 0.2;

/// The weight of a color in an average, by inverse brightness, so that a single
/// bright pixel doesn't outshine the rest.
fn ssr_brightness_weight(color: vec3<f32>) -> f32 {
    return 1.0 / (1.0 + max(max(color.r, color.g), color.b));
}

/// Converts NDC depth to view-space Z, which is finite for the background too.
fn ssr_view_z(ndc_depth: f32) -> f32 {
    return depth_ndc_to_view_z(max(ndc_depth, SSR_MIN_DEPTH));
}

/// The nearest pixel inside the viewport. Those outside it can belong to another
/// view.
fn ssr_clamp_to_viewport(pixel: vec2<i32>) -> vec2<i32> {
    let first = vec2<i32>(view.main_pass_viewport.xy);
    let last = first + vec2<i32>(view.main_pass_viewport.zw) - 1;
    return clamp(pixel, first, last);
}

/// Samples the current frame at a UV.
fn ssr_sample_color(uv: vec2<f32>) -> vec3<f32> {
    // Stay half a pixel inside the viewport, so that bilinear filtering doesn't
    // blend in another view.
    let clamped = clamp_depth_uv(uv, vec2<f32>(textureDimensions(color_texture)));
    // Rendering can overflow half floats to infinity.
    return min(textureSampleLevel(color_texture, color_sampler, clamped, 0.0).rgb, vec3(MAX_HALF_FLOAT));
}

/// The texel of the depth texture at a UV, which can be exactly on the far edge
/// of the viewport.
fn ssr_uv_to_depth_texel(uv: vec2<f32>) -> vec2<i32> {
    let size = vec2<f32>(textureDimensions(depth_prepass_texture));
    return ssr_clamp_to_viewport(vec2<i32>(uv * size));
}

/// Converts a UV of the depth texture, which can be larger than the viewport,
/// to NDC. The inverse of `ndc_to_depth_uv`.
fn ssr_depth_uv_to_ndc(uv: vec2<f32>) -> vec2<f32> {
    let pixel = uv * vec2<f32>(textureDimensions(depth_prepass_texture));
    return uv_to_ndc((pixel - view.main_pass_viewport.xy) / view.main_pass_viewport.zw);
}

/// The world position of the surface visible at a UV of the depth texture.
fn ssr_world_position(uv: vec2<f32>) -> vec3<f32> {
    let depth = max(textureLoad(depth_prepass_texture, ssr_uv_to_depth_texel(uv), 0), SSR_MIN_DEPTH);
    return position_ndc_to_world(vec3(ssr_depth_uv_to_ndc(uv), depth));
}

/// The height of the viewport in texels of the trace texture.
fn ssr_trace_height() -> f32 {
    return view.main_pass_viewport.w / f32(ssr_settings.resolution_scale);
}

/// The number of trace texels that a world unit covers, at a given distance
/// from the camera.
fn ssr_texels_per_unit(view_distance: f32) -> f32 {
    let at_1 = view.clip_from_view[1][1] * 0.5 * ssr_trace_height();
    if (is_orthographic()) {
        return at_1;
    }
    return at_1 / view_distance;
}

/// The depth stored in the distance pyramid.
///
/// Across a plane, NDC depth is linear in screen space, so it can be
/// interpolated. In orthographic views it's near 1 close to the camera, where
/// half floats are imprecise, so this subtracts the depth at the camera.
fn ssr_plane_depth(ndc_depth: f32) -> f32 {
    if (is_orthographic()) {
        return ndc_depth - view.clip_from_view[3][2];
    }
    return ndc_depth;
}

/// Returns which pixel of each block traces reflections this frame, relative
/// to the block's corner.
///
/// This cycles through every pixel of the block over `scale²` frames, so that
/// temporal antialiasing accumulates a full-resolution result.
fn ssr_trace_offset() -> vec2<i32> {
    let scale = i32(ssr_settings.resolution_scale);
    // Approximate mode doesn't rely on temporal accumulation, so tracing a
    // different pixel each frame would only cause flicker.
    @if(SSR_APPROXIMATE)
    { return vec2(scale / 2); }
    let index = i32(globals.frame_count % u32(scale * scale));
    // Step diagonally, so that consecutive frames trace far-apart pixels.
    let x = index % scale;
    return vec2(x, (index / scale + x) % scale);
}

/// Returns the full-resolution pixel that traces the ray of a trace texel this
/// frame.
fn ssr_trace_texel_to_pixel(texel: vec2<i32>) -> vec2<i32> {
    return texel * i32(ssr_settings.resolution_scale) + ssr_trace_offset();
}

/// A pixel's position in the trace texture, in texels, where integers are the
/// traced pixels.
fn ssr_trace_coord(position: vec2<f32>) -> vec2<f32> {
    return (position - 0.5 - vec2<f32>(ssr_trace_offset())) / f32(ssr_settings.resolution_scale);
}

/// The fragment coordinates of the pixel that traced the ray of a trace texel, at
/// the given NDC depth.
fn ssr_traced_frag_coord(texel: vec2<i32>, ndc_depth: f32) -> vec4<f32> {
    return vec4(vec2<f32>(ssr_trace_texel_to_pixel(texel)) + 0.5, ndc_depth, 1.0);
}

/// Whether the blur of any hit reaches the tile of a trace texel.
fn ssr_blur_reaches(texel: vec2<i32>) -> bool {
    return textureLoad(ssr_tile_reach, texel / SSR_TILE_SIZE, 0).x > 0.0;
}

/// The number of mip levels in the pyramids. Must match `SsrPyramid::new`
/// in `prepare.rs`.
fn ssr_pyramid_levels() -> u32 {
    let size = textureDimensions(ssr_trace_texture);
    return min(firstLeadingBit(max(size.x, size.y)) + 1u, SSR_MAX_PYRAMID_LEVELS);
}

/// Whether a pixel has G-buffer data to reflect with.
///
/// Forward-rendered pixels have only the clear color, which is 0 in RGB. Deferred
/// ones normally aren't, because it includes the occlusion.
fn ssr_has_gbuffer(gbuffer: vec4<u32>) -> bool {
    return any(gbuffer.rgb != vec3(0u));
}

/// Returns how strongly SSR applies to a surface with the given roughness, at
/// the given UV within the viewport, from 0 (not at all) to 1 (fully).
fn ssr_fade(perceptual_roughness: f32, uv: vec2<f32>) -> f32 {
    // Don't do anything if the surface is too rough or too smooth.
    if (perceptual_roughness > ssr_settings.max_perceptual_roughness
        || perceptual_roughness < ssr_settings.min_perceptual_roughness) {
        return 0.0;
    }

    var min_fade: f32;
    if (ssr_settings.min_perceptual_roughness >= ssr_settings.min_perceptual_roughness_fully_active) {
        min_fade = step(ssr_settings.min_perceptual_roughness, perceptual_roughness);
    } else {
        min_fade = smoothstep(
            ssr_settings.min_perceptual_roughness,
            ssr_settings.min_perceptual_roughness_fully_active,
            perceptual_roughness
        );
    }

    var max_fade: f32;
    if (ssr_settings.max_perceptual_roughness_starts_to_fade >= ssr_settings.max_perceptual_roughness) {
        max_fade = step(perceptual_roughness, ssr_settings.max_perceptual_roughness);
    } else {
        max_fade = 1.0 - smoothstep(
            ssr_settings.max_perceptual_roughness_starts_to_fade,
            ssr_settings.max_perceptual_roughness,
            perceptual_roughness
        );
    }

    var fade = saturate(min_fade) * saturate(max_fade);

    // Fade out towards the edges of the screen.
    let dist = min(uv, vec2(1.0) - uv);
    var fade_xy: vec2<f32>;
    if (ssr_settings.edge_fadeout_no_longer_active >= ssr_settings.edge_fadeout_fully_active) {
        fade_xy = step(vec2(ssr_settings.edge_fadeout_no_longer_active), dist);
    } else {
        fade_xy = smoothstep(
            vec2(ssr_settings.edge_fadeout_no_longer_active),
            vec2(ssr_settings.edge_fadeout_fully_active),
            dist
        );
    }
    return fade * fade_xy.x * fade_xy.y;
}

fn ssr_is_mirror(perceptual_roughness: f32) -> bool {
    return perceptual_roughness < SSR_MIRROR_START;
}

/// Returns the roughness (perceptual roughness squared) that rays are sampled
/// with, unless they're mirror rays; see `SSR_MIRROR_START`.
fn ssr_ray_roughness(perceptual_roughness: f32) -> f32 {
    let ramped = saturate(perceptual_roughness) *
        smoothstep(SSR_MIRROR_START, SSR_MIRROR_END, perceptual_roughness);
    // Keep the GGX distribution finite.
    return max(ramped * ramped, 1e-3);
}

/// Whether `ssr_blue_noise` is available, rather than the 1x1 placeholder.
fn ssr_has_blue_noise() -> bool {
    return all(textureDimensions(stbn_texture) > vec2(1u));
}

/// The spatio-temporal blue noise of a pixel in this frame.
fn ssr_blue_noise(pixel: vec2<f32>) -> vec4<f32> {
    return textureLoad(
        stbn_texture,
        vec2<u32>(pixel) % textureDimensions(stbn_texture),
        i32(globals.frame_count % textureNumLayers(stbn_texture)),
        0
    );
}

/// The seed of a pixel's PCG-based procedural noise in this frame.
///
/// This is a XOR-sum of products with large primes, to decorrelate the seed from
/// the screen-space coordinates and frame count, avoiding visible "crawling"
/// artifacts.
fn ssr_noise_seed(pixel: vec2<f32>) -> u32 {
    return (u32(pixel.x) * 2131358057u) ^
        (u32(pixel.y) * 3416869721u) ^
        (globals.frame_count * 1199786941u);
}

/// The light of the environment map along a surface's mirror direction, exposed.
/// Without the exposure, it could overflow a half float.
@if(ENVIRONMENT_MAP)
fn ssr_environment_radiance(frag_coord: vec4<f32>, pbr_input: pbr_types::PbrInput) -> vec3<f32> {
    var layer: lighting::LayerLightingInput;
    layer.N = pbr_input.N;
    layer.R = reflect(-pbr_input.V, pbr_input.N);
    layer.NdotV = clamp(dot(pbr_input.N, pbr_input.V), 0.0001, 1.0);
    layer.perceptual_roughness = pbr_input.material.perceptual_roughness;
    layer.roughness = lighting::perceptualRoughnessToRoughness(layer.perceptual_roughness);
    let cluster_index = clustered_forward::view_fragment_cluster_index(
        frag_coord.xy, depth_ndc_to_view_z(frag_coord.z), is_orthographic());
    var ranges = clustered_forward::unpack_clusterable_object_index_ranges(cluster_index);
    // `true` leaves out the diffuse light.
    return view.exposure
        * environment_map::compute_radiances(layer, &ranges, pbr_input.world_position.xyz, true).radiance;
}
