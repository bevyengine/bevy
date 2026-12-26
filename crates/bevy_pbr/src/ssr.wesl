//! The composite pass of screen space reflections, which replaces the environment
//! map's specular light with what rays hit.
//!
//! With `SSR_READ_TRACE`, the rays are from the trace pass; see `trace.wesl`.
//! `SSR_APPROXIMATE` then takes their blur from the blur passes; see `blur.wesl`.
//! Without `SSR_READ_TRACE`, this traces a ray for each pixel itself.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::{
    render::{
        pbr_lighting as lighting,
        mesh_view_bindings::{
            view,
            deferred_prepass_texture,
        },
        pbr_functions,
        pbr_types,
        view_transformations::{
            frag_coord_to_ndc,
            ndc_to_uv,
        },
    },
    deferred::functions::pbr_input_from_deferred_gbuffer,
    prepass::utils as prepass_utils,
};
import package::ssr::common::{
    color_sampler,
    color_texture,
    ssr_fade,
    ssr_has_gbuffer,
    ssr_is_mirror,
    ssr_sample_color,
    ssr_trace_coord,
    ssr_trace_texture,
    SSR_MIRROR_END,
};
import package::ssr::lobe::{
    SSR_SHARPEN_MIN_PART,
    ssr_reflects_alike,
    lobe_share,
    ssr_flat_lobe,
    ssr_footprint,
    ssr_footprints_match,
    ssr_long_axis,
    ssr_on_same_surface,
    ssr_unpack_lobe,
    SsrBlurLevel,
    SsrFootprint,
    SsrLobe,
    SSR_OTHER_FOOTPRINT_WEIGHT,
    SSR_OTHER_SURFACE_WEIGHT,
};
import package::ssr::ray::{ssr_raymarch, ssr_sample_ray};
import package::ssr::upsample::{
    ssr_resolve_mirror,
    ssr_upsample_mirror,
    ssr_upsample_stochastic,
};
@if(ENVIRONMENT_MAP) import package::ssr::common::ssr_environment_radiance;
@if(SCREEN_SPACE_AMBIENT_OCCLUSION)
import package::{
    render::mesh_view_bindings::screen_space_ambient_occlusion_texture,
    ssao::utils::ssao_specular_occlusion,
};

/// In approximate mode, the output of the final blur pass; see `SsrBlurOutput` in
/// `blur.wesl`.
@group(2) @binding(11) var ssr_blur_near: texture_2d<f32>;
@group(2) @binding(12) var ssr_blur_all: texture_2d<f32>;
@group(2) @binding(13) var ssr_blur_width: texture_2d<f32>;
@group(2) @binding(15) var ssr_blur_environment: texture_2d<f32>;

/// Pixels are skipped if less than this fraction of their lobe hit something, and
/// if the light from it is less than this fraction of what's already there. Both
/// are too faint to see, except that a clearcoat can reflect more than the base
/// layer does.
const SSR_FAINT_HIT: f32 = 0.001;
const SSR_FAINT_LIGHT: f32 = 0.002;

/// `ssr_sharpen` skips pixels where the blur leaves less than this part of the
/// mirror reflection.
const SSR_SHARPEN_MIN_VISIBLE: f32 = 0.1;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    // Copy pixels outside this viewport because the texture swap replaces the full target.
    let fragment = textureLoad(color_texture, vec2<i32>(in.position.xy), 0);
    if any(in.position.xy < view.main_pass_viewport.xy) ||
        any(in.position.xy >= view.main_pass_viewport.xy + view.main_pass_viewport.zw) {
        return fragment;
    }

    // Skip pixels where the reflection is too faint to see.
    @if(SSR_READ_TRACE && SSR_APPROXIMATE)
    let blur_uv = (ssr_trace_coord(in.position.xy) + 0.5) / vec2<f32>(textureDimensions(ssr_blur_all));
    @if(SSR_READ_TRACE && SSR_APPROXIMATE)
    let blurred = textureSampleLevel(ssr_blur_all, color_sampler, blur_uv, 0.0);
    @if(SSR_READ_TRACE && SSR_APPROXIMATE) {
        if (blurred.a < SSR_FAINT_HIT && all(blurred.rgb <= SSR_FAINT_LIGHT * fragment.rgb)
            && all(textureGather(3, ssr_blur_all, color_sampler, blur_uv) < vec4(SSR_FAINT_HIT))) {
            return fragment;
        }
    }

    // Sample the depth.
    var frag_coord = in.position;
    frag_coord.z = prepass_utils::prepass_depth(in.position, 0u);
    // Nothing was drawn here.
    if (frag_coord.z <= 0.0) {
        return fragment;
    }

    // Load the G-buffer data.
    let gbuffer = textureLoad(deferred_prepass_texture, vec2<i32>(frag_coord.xy), 0);
    if (!ssr_has_gbuffer(gbuffer)) {
        return fragment;
    }
    let pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);

    // Unlit surfaces don't reflect anything.
    if ((pbr_input.material.flags & pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT) != 0u) {
        return fragment;
    }

    // Fade out by roughness and near the edges of the screen. Where that leaves
    // nothing, the environment map's specular light stays.
    let perceptual_roughness = pbr_input.material.perceptual_roughness;
    let ndc_position = frag_coord_to_ndc(vec4(in.position.xy, frag_coord.z, 1.0));
    let fade = ssr_fade(perceptual_roughness, ndc_to_uv(ndc_position.xy));
    if (fade == 0.0) {
        return fragment;
    }

    // Apply the same specular occlusion as the deferred lighting pass, so that
    // this pass removes the light that that pass added.
    var specular_occlusion = pbr_input.specular_occlusion;
    @if(SCREEN_SPACE_AMBIENT_OCCLUSION) {
        let ssao = textureLoad(
            screen_space_ambient_occlusion_texture,
            vec2<i32>(in.position.xy - view.main_pass_viewport.xy),
            0i
        ).r;
        specular_occlusion = ssao_specular_occlusion(
            ssao,
            clamp(dot(pbr_input.N, pbr_input.V), 0.0001, 1.0),
            lighting::perceptualRoughnessToRoughness(perceptual_roughness),
        );
    }

    let material = pbr_input.material;
    let F0 = pbr_functions::calculate_F0(material.base_color.rgb, material.metallic, material.reflectance);
    let F_ab = lighting::F_AB(perceptual_roughness, clamp(dot(pbr_input.N, pbr_input.V), 0.0001, 1.0));
    let albedo = lighting::EnvBRDFApprox(F0, F_ab);

    // The reflected light, and the fraction of rays that hit something in alpha.
    var reflection: vec4<f32>;
    // The light from the environment map that it replaces, before the albedo.
    var environment = vec3(0.0);
    var has_environment = false;
    @if(!SSR_READ_TRACE) { reflection = trace_ssr(pbr_input, in.position.xy); }
    @if(SSR_READ_TRACE && !SSR_APPROXIMATE) {
        if (ssr_is_mirror(perceptual_roughness)) {
            reflection = ssr_upsample_mirror(frag_coord, pbr_input);
        } else {
            reflection = ssr_upsample_stochastic(frag_coord, pbr_input);
        }
    }
    @if(SSR_READ_TRACE && SSR_APPROXIMATE) {
        // On smooth surfaces, interpolate everything. The first of the 4 nearest
        // texels says whether they match each other, and this checks that the
        // pixel matches that one.
        let near_parts = textureGather(3, ssr_blur_environment, color_sampler, blur_uv);
        let is_smooth = near_parts.w > 0.0 && ssr_first_ray_matches(frag_coord, pbr_input);
        reflection = approximate_ssr(frag_coord, pbr_input, blur_uv, blurred, near_parts, is_smooth);
        // Mirrors need the exact light, because the deferred lighting pass added
        // that, and small lights are sharp in them.
        @if(ENVIRONMENT_MAP) {
            if (is_smooth && perceptual_roughness >= SSR_MIRROR_END) {
                environment = textureSampleLevel(ssr_blur_environment, color_sampler, blur_uv, 0.0).rgb;
                has_environment = true;
            }
        }
    }
    @if(SSR_READ_TRACE) { reflection = vec4(albedo * reflection.rgb, reflection.a); }
    @if(ENVIRONMENT_MAP) {
        if (!has_environment && reflection.a > 0.0) {
            environment = ssr_environment_radiance(frag_coord, pbr_input);
        }
    }

    // `environment_map_light` darkens surfaces that reflect less than any
    // real material.
    let occlusion = specular_occlusion * saturate(dot(F0, vec3(50.0 * 0.33)));
    // The deferred lighting pass already added the environment map's light. Remove
    // the fraction that the hits replace.
    var light = reflection.rgb - reflection.a * occlusion * albedo * environment;
    @if(STANDARD_MATERIAL_CLEARCOAT) {
        if (material.clearcoat > 0.0) {
            light = ssr_add_clearcoat(light, frag_coord, pbr_input, specular_occlusion);
        }
    }
    // Clamp to zero, since the environment light removed can slightly exceed what
    // was added.
    return vec4(max(fragment.rgb + fade * light, vec3(0.0)), fragment.a);
}

/// Traces one stochastic reflection ray for the given surface.
///
/// Returns the reflected color, weighted by the BRDF over the PDF of the
/// sampled direction, in RGB, and 1 for a hit or 0 for a miss in alpha.
@if(!SSR_READ_TRACE)
fn trace_ssr(pbr_input: pbr_types::PbrInput, pixel: vec2<f32>) -> vec4<f32> {
    let ray = ssr_sample_ray(pbr_input, pixel);
    let result = ssr_raymarch(ray.R, pbr_input.world_position.xyz, ray.jitter);
    if (!result.hit) {
        return vec4(0.0);
    }
    return vec4(ssr_sample_color(result.hit_uv) * ray.value_over_pdf, 1.0);
}

/// The 4 rays nearest to a pixel, interpolated.
struct SsrInterpolatedRays {
    hit_distance: f32,
    hit_fraction: f32,
    lobe: SsrLobe,
    /// The weight of each ray's texel in the blur's output, and their sum. That's
    /// 1 if all of the texels match the pixel.
    weights: vec4<f32>,
    total_weight: f32,
}

/// Bilinearly interpolates the 4 nearest rays, starting from the texel `first`, by
/// whether they were traced and hit, how far, and how their surface blurs.
@if(SSR_READ_TRACE && SSR_APPROXIMATE)
fn ssr_interpolate_rays(
    first: vec2<i32>,
    blend: vec2<f32>,
    pbr_input: pbr_types::PbrInput,
    is_smooth: bool,
) -> SsrInterpolatedRays {
    let last = vec2<i32>(textureDimensions(ssr_trace_texture)) - 1;
    let long_axis = ssr_long_axis(pbr_input.N, pbr_input.V);
    var rays: SsrInterpolatedRays;
    rays.lobe = ssr_flat_lobe(long_axis);
    var traced_weight = 0.0;
    var hit_weight = 0.0;
    // The width and length scales.
    var scales = vec2(0.0);
    for (var i = 0; i < 4; i += 1) {
        let offset = vec2(i & 1, i >> 1u);
        let texel = clamp(first + offset, vec2(0), last);
        let ray = textureLoad(ssr_trace_texture, texel, 0);
        let bilinear = mix(1.0 - blend, blend, vec2<f32>(offset));
        var weight = bilinear.x * bilinear.y;
        if (weight == 0.0 || ray.w == 0u) {
            continue;
        }
        // Only use rays from other surfaces if there are no others.
        weight *= select(SSR_OTHER_SURFACE_WEIGHT, 1.0, is_smooth || ssr_on_same_surface(texel, ray, pbr_input));
        traced_weight += weight;
        let hit_distance = bitcast<f32>(ray.y);
        if (hit_distance >= 0.0) {
            hit_weight += weight;
            rays.hit_distance += weight * hit_distance;
            let lobe = ssr_unpack_lobe(ray.z, long_axis);
            scales += weight * vec2(lobe.width_scale, lobe.length_scale);
        }
        // Likewise for blurs with a different footprint.
        rays.weights[i] = weight
            * select(SSR_OTHER_FOOTPRINT_WEIGHT, 1.0, is_smooth || ssr_footprints_match(ray, pbr_input));
        rays.total_weight += rays.weights[i];
    }
    if (hit_weight > 0.0) {
        rays.hit_distance /= hit_weight;
        rays.hit_fraction = hit_weight / traced_weight;
        rays.lobe.width_scale = scales.x / hit_weight;
        rays.lobe.length_scale = scales.y / hit_weight;
    }
    return rays;
}

/// Reconstructs the reflection at a full-resolution pixel in approximate mode.
///
/// The blur passes run once per trace texel, and this interpolates between
/// them. For a Gaussian blur, linear interpolation is off by at most 0.03 / σ²
/// of an edge's height. The narrowest interpolated is level 1, whose σ is about
/// 0.65 texels of the wide blur pass, so that's about 7%.
///
/// Level 0 is too sharp for that, so `ssr_sharpen` replaces its narrow part
/// with this pixel's own mirror reflection, unless level 0 is less than a
/// quarter of the result.
///
/// Texels on other surfaces, or with a different footprint, are only used if
/// there are no better ones. If `is_smooth`, there are none.
///
/// `blur_uv` is the pixel's position in the blur's output, `blurred` is
/// `ssr_blur_all` interpolated there, and `near_parts` is the
/// alpha of `ssr_blur_environment` at the 4 nearest texels, in the order of
/// `textureGather`.
@if(SSR_READ_TRACE && SSR_APPROXIMATE)
fn approximate_ssr(
    frag_coord: vec4<f32>,
    pbr_input: pbr_types::PbrInput,
    blur_uv: vec2<f32>,
    blurred: vec4<f32>,
    near_parts: vec4<f32>,
    is_smooth: bool,
) -> vec4<f32> {
    let trace_coord = ssr_trace_coord(frag_coord.xy);
    let first = vec2<i32>(floor(trace_coord));
    let blend = fract(trace_coord);
    if (is_smooth) {
        let parts = abs(near_parts);
        let near_part = mix(mix(parts.w, parts.z, blend.x), mix(parts.x, parts.y, blend.x), blend.y);
        if (near_part <= SSR_SHARPEN_MIN_PART) {
            return blurred;
        }
    }

    let rays = ssr_interpolate_rays(first, blend, pbr_input, is_smooth);
    if (rays.total_weight == 0.0) {
        return vec4(0.0);
    }
    var near = vec4(0.0);
    var all = vec4(0.0);
    // See `SsrBlurOutput::width`.
    var parts = vec4(0.0);
    if (rays.total_weight >= 0.999) {
        near = textureSampleLevel(ssr_blur_near, color_sampler, blur_uv, 0.0);
        all = blurred;
        parts = textureSampleLevel(ssr_blur_width, color_sampler, blur_uv, 0.0);
    } else {
        let last = vec2<i32>(textureDimensions(ssr_trace_texture)) - 1;
        for (var i = 0; i < 4; i += 1) {
            let weight = rays.weights[i] / rays.total_weight;
            if (weight > 0.0) {
                let texel = clamp(first + vec2(i & 1, i >> 1u), vec2(0), last);
                near += weight * textureLoad(ssr_blur_near, texel, 0);
                all += weight * textureLoad(ssr_blur_all, texel, 0);
                parts += weight * textureLoad(ssr_blur_width, texel, 0);
            }
        }
    }
    let total = parts.w;
    let near_part = near.a + parts.z * parts.y;
    if (near_part <= SSR_SHARPEN_MIN_PART * total) {
        return all;
    }
    let footprint = ssr_footprint(frag_coord, pbr_input, rays.hit_distance, rays.hit_fraction, rays.lobe);
    let fade = saturate(near_part / (SSR_SHARPEN_MIN_PART * total) - 1.0);
    let sharp = ssr_sharpen(pbr_input, footprint, SsrBlurLevel(near, parts.x, parts.y), fade);
    // Replace level 0.
    let hit = max(all * total - near, vec4(0.0)) + sharp.hit;
    if (hit.a <= 1e-6) {
        return vec4(0.0);
    }
    // The parts are interpolated separately, so the hits can slightly exceed the
    // total.
    return hit / max(total - near_part + sharp.hit.a + parts.z * sharp.miss, hit.a);
}

/// Blends this pixel's own mirror reflection into mip level 0, by how much
/// narrower than a trace texel its blur is. `fade` phases this in as level 0's
/// share grows.
@if(SSR_READ_TRACE && SSR_APPROXIMATE)
fn ssr_sharpen(
    pbr_input: pbr_types::PbrInput,
    footprint: SsrFootprint,
    level: SsrBlurLevel,
    fade: f32,
) -> SsrBlurLevel {
    // Fade out completely where the blur hides most of it, to save the ray.
    let visible = fade * exp(-1.5 * footprint.own_length * footprint.own_length);
    let sharp = saturate((visible - SSR_SHARPEN_MIN_VISIBLE) / (1.0 - SSR_SHARPEN_MIN_VISIBLE));
    var own = vec4(0.0);
    var own_hit_fraction = footprint.own_hit_fraction;
    if (own_hit_fraction > 0.0 && sharp > 0.0) {
        own = ssr_resolve_mirror(pbr_input, footprint.own_distance, own_hit_fraction);
        if (own_hit_fraction < 0.999) {
            own_hit_fraction = own.a;
        }
    }
    var color = level.hit.rgb / max(level.hit.a, 1e-5);
    if (own.a > 0.0) {
        color = mix(color, own.rgb, select(sharp, 1.0, level.hit.a <= 1e-5));
    }
    let own_blur = log2(max(footprint.own_scale, 1e-3));
    let blur = select(own_blur, level.blur / max(level.hit.a, 1e-5), level.hit.a > 1e-5);
    var part = mix(level.hit.a, own_hit_fraction * lobe_share(own_blur, 0u, footprint.count), sharp);
    if (own.a == 0.0 && level.hit.a <= 1e-5) {
        part = 0.0;
    }
    return SsrBlurLevel(vec4(color * part, part), blur * part, mix(level.miss, 1.0 - own_hit_fraction, sharp));
}

/// Whether the first of the 4 nearest rays reflects like this pixel does.
@if(SSR_READ_TRACE && SSR_APPROXIMATE)
fn ssr_first_ray_matches(frag_coord: vec4<f32>, pbr_input: pbr_types::PbrInput) -> bool {
    let last = vec2<i32>(textureDimensions(ssr_trace_texture)) - 1;
    let texel = clamp(vec2<i32>(floor(ssr_trace_coord(frag_coord.xy))), vec2(0), last);
    return ssr_reflects_alike(texel, textureLoad(ssr_trace_texture, texel, 0), pbr_input);
}

/// Layers the reflection of a clearcoat over the light of the base layer, as
/// `base * (1 - Fc)^2 + clearcoat * Fc` [1].
///
/// The normal of the clearcoat is usually the base layer's, so this reuses the
/// traced hit distances. Without a trace texture, the clearcoat keeps the
/// environment map's reflection.
///
/// [1]: https://google.github.io/filament/Filament.md.html#lighting/imagebasedlights/clearcoat
@if(STANDARD_MATERIAL_CLEARCOAT)
fn ssr_add_clearcoat(
    base: vec3<f32>,
    frag_coord: vec4<f32>,
    pbr_input: pbr_types::PbrInput,
    specular_occlusion: f32,
) -> vec3<f32> {
    var clearcoat = pbr_input;
    clearcoat.N = pbr_input.clearcoat_N;
    clearcoat.material.perceptual_roughness = pbr_input.material.clearcoat_perceptual_roughness;
    let NdotV = clamp(dot(clearcoat.N, clearcoat.V), 0.0001, 1.0);
    let Fc = lighting::F_Schlick(0.04, 1.0, NdotV) * pbr_input.material.clearcoat;
    var light = vec3(0.0);
    @if(SSR_READ_TRACE) {
        let reflection = ssr_upsample_mirror(frag_coord, clearcoat);
        light = reflection.rgb;
        @if(ENVIRONMENT_MAP) {
            if (reflection.a > 0.0) {
                light -= specular_occlusion * reflection.a * ssr_environment_radiance(frag_coord, clearcoat);
            }
        }
    }
    return base * (1.0 - Fc) * (1.0 - Fc) + light * Fc;
}
