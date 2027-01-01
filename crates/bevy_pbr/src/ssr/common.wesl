import package::render::{
    mesh_view_bindings::{
        view,
        globals,
        depth_prepass_texture,
        ssr_settings,
    },
    utils,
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

@group(2) @binding(4) var stbn_texture: texture_2d_array<f32>;

/// See the fragment shader in `trace.wesl` for the layout.
@group(2) @binding(6) var ssr_trace_texture: texture_2d<u32>;

/// X is the squared distance that hits still reach at the tile, in trace texels. Y is the
/// log2 of the least blur width of the hits in it and the adjacent tiles, relative to level
/// 0's, before scaling by roughness and N·V.
@group(2) @binding(10) var ssr_tile_reach: texture_2d<f32>;

/// In trace texels. Must match `SSR_TILE_SIZE` in `prepare.rs`.
const SSR_TILE_SIZE: i32 = 16;

/// Must match `SSR_REFLECTION_PYRAMID_MIPS` in `prepare.rs`.
const SSR_MAX_PYRAMID_LEVELS: u32 = 8u;

/// Infinities would turn weighted averages into NaN.
const MAX_HALF_FLOAT: f32 = 65504.0;

/// Keeps the background's distance finite.
const SSR_MIN_DEPTH: f32 = 1e-7;

/// About twice the largest relative step between half floats, 2^-10.
const SSR_DEPTH_PRECISION: f32 = 2e-3;

/// In stochastic mode, smoother surfaces are mirrors, because random rays make them
/// sparkle.
const SSR_MIRROR_START: f32 = 0.1;
/// The lobe gradually widens up to here, to hide the transition.
const SSR_MIRROR_END: f32 = 0.2;

/// Larger than the part of a lobe that it's added to; see `SsrBlurOutput`.
const SSR_OWN_RAY_FLAG: f32 = 2.0;

fn ssr_brightness_weight(color: vec3<f32>) -> f32 {
    return 1.0 / (1.0 + max(max(color.r, color.g), color.b));
}

fn ssr_view_z(ndc_depth: f32) -> f32 {
    return depth_ndc_to_view_z(max(ndc_depth, SSR_MIN_DEPTH));
}

fn ssr_clamp_to_viewport(pixel: vec2<i32>) -> vec2<i32> {
    let first = vec2<i32>(view.main_pass_viewport.xy);
    let last = first + vec2<i32>(view.main_pass_viewport.zw) - 1;
    return clamp(pixel, first, last);
}

fn ssr_sample_color(uv: vec2<f32>) -> vec3<f32> {
    let clamped = clamp_depth_uv(uv, vec2<f32>(textureDimensions(color_texture)));
    return min(textureSampleLevel(color_texture, color_sampler, clamped, 0.0).rgb, vec3(MAX_HALF_FLOAT));
}

fn ssr_uv_to_depth_texel(uv: vec2<f32>) -> vec2<i32> {
    let size = vec2<f32>(textureDimensions(depth_prepass_texture));
    return ssr_clamp_to_viewport(vec2<i32>(uv * size));
}

fn ssr_depth_uv_to_ndc(uv: vec2<f32>) -> vec2<f32> {
    let pixel = uv * vec2<f32>(textureDimensions(depth_prepass_texture));
    return uv_to_ndc((pixel - view.main_pass_viewport.xy) / view.main_pass_viewport.zw);
}

fn ssr_world_position(uv: vec2<f32>) -> vec3<f32> {
    let depth = max(textureLoad(depth_prepass_texture, ssr_uv_to_depth_texel(uv), 0), SSR_MIN_DEPTH);
    return position_ndc_to_world(vec3(ssr_depth_uv_to_ndc(uv), depth));
}

fn ssr_trace_height() -> f32 {
    return view.main_pass_viewport.w / f32(ssr_settings.trace_block_size);
}

fn ssr_texels_per_unit(view_distance: f32) -> f32 {
    let at_1 = view.clip_from_view[1][1] * 0.5 * ssr_trace_height();
    if (is_orthographic()) {
        return at_1;
    }
    return at_1 / view_distance;
}

/// NDC depth is linear in screen space across a plane. Orthographic depth is near 1
/// close to the camera, where half floats are imprecise, so start from 0 there.
fn ssr_plane_depth(ndc_depth: f32) -> f32 {
    if (is_orthographic()) {
        return ndc_depth - view.clip_from_view[3][2];
    }
    return ndc_depth;
}

/// Stochastic mode cycles through the pixels of each block, so that temporal
/// antialiasing accumulates a full-resolution result.
fn ssr_trace_offset() -> vec2<i32> {
    let scale = i32(ssr_settings.trace_block_size);
    // Approximate mode works without accumulation, where this would flicker.
    @if(SSR_APPROXIMATE)
    { return vec2(scale / 2); }
    let index = i32(globals.frame_count % u32(scale * scale));
    return vec2(index % scale, index / scale);
}

fn ssr_trace_texel_to_pixel(texel: vec2<i32>) -> vec2<i32> {
    return texel * i32(ssr_settings.trace_block_size) + ssr_trace_offset();
}

/// Integers are the centers of traced pixels.
fn ssr_trace_coord(position: vec2<f32>) -> vec2<f32> {
    return (position - 0.5 - vec2<f32>(ssr_trace_offset())) / f32(ssr_settings.trace_block_size);
}

fn ssr_traced_frag_coord(texel: vec2<i32>, ndc_depth: f32) -> vec4<f32> {
    return vec4(vec2<f32>(ssr_trace_texel_to_pixel(texel)) + 0.5, ndc_depth, 1.0);
}

fn ssr_blur_reaches(texel: vec2<i32>) -> bool {
    return textureLoad(ssr_tile_reach, texel / SSR_TILE_SIZE, 0).x > 0.0;
}

/// Must match `SsrPyramid::new` in `prepare.rs`.
fn ssr_pyramid_levels() -> u32 {
    let size = textureDimensions(ssr_trace_texture);
    return min(firstLeadingBit(max(size.x, size.y)) + 1u, SSR_MAX_PYRAMID_LEVELS);
}

const SSR_GBUFFER_CLEAR_VALUE: vec4<u32> = vec4(0u, 0u, 0u, 1u);

fn ssr_has_gbuffer(gbuffer: vec4<u32>) -> bool {
    return any(gbuffer != SSR_GBUFFER_CLEAR_VALUE);
}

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

fn ssr_ray_roughness(perceptual_roughness: f32) -> f32 {
    let ramped = saturate(perceptual_roughness) *
        smoothstep(SSR_MIRROR_START, SSR_MIRROR_END, perceptual_roughness);
    // Keep the GGX distribution finite.
    return max(ramped * ramped, 1e-3);
}

fn ssr_noise(pixel: vec2<f32>) -> vec3<f32> {
    let size = textureDimensions(stbn_texture);
    // Without the `bluenoise_texture` feature, this is a 1x1 placeholder.
    if (all(size > vec2(1u))) {
        let layer = globals.frame_count % textureNumLayers(stbn_texture);
        return textureLoad(stbn_texture, vec2<u32>(pixel) % size, layer, 0).xyz;
    }
    // We use a XOR-sum of products with large primes to decorrelate the
    // seed from the screen-space coordinates and frame count, avoiding
    // visible "crawling" artifacts.
    var state = (u32(pixel.x) * 2131358057u) ^
        (u32(pixel.y) * 3416869721u) ^
        (globals.frame_count * 1199786941u);
    return vec3(utils::rand_vec2f(&state), utils::rand_f(&state));
}

/// Exposed, because the radiance alone can overflow a half float.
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
