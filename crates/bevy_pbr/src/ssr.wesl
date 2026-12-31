//! The composite pass of screen space reflections, which replaces the environment
//! map's specular light with what rays hit.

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
    light_probe::environment_map::environment_specular_albedo,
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
    SSR_OWN_RAY_FLAG,
};
import package::ssr::lobe::{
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
    ssr_trace_mirror,
    ssr_upsample_mirror,
    ssr_upsample_stochastic,
};
@if(ENVIRONMENT_MAP) import package::ssr::common::ssr_environment_radiance;
@if(SCREEN_SPACE_AMBIENT_OCCLUSION)
import package::{
    render::mesh_view_bindings::screen_space_ambient_occlusion_texture,
    ssao::utils::ssao_specular_occlusion,
};

/// See `SsrBlurOutput` in `blur.wesl`.
@group(2) @binding(11) var ssr_blur_near: texture_2d<f32>;
@group(2) @binding(12) var ssr_blur_all: texture_2d<f32>;
@group(2) @binding(13) var ssr_blur_width: texture_2d<f32>;
@group(2) @binding(15) var ssr_blur_environment: texture_2d<f32>;

/// Restoring smaller parts too takes longer, and was no more accurate on average.
const SSR_DETAIL_MIN_PART: f32 = 0.25;
const SSR_DETAIL_MIN_VISIBLE: f32 = 0.1;

/// Tracing rays for rubber and plastic too made SSR take about 30% longer in a test scene, and
/// only flickered slightly less.
const SSR_OWN_RAY_MIN_ALBEDO: f32 = 0.1;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    // Copy pixels outside this viewport because the texture swap replaces the full target.
    let fragment = textureLoad(color_texture, vec2<i32>(in.position.xy), 0);
    if any(in.position.xy < view.main_pass_viewport.xy) ||
        any(in.position.xy >= view.main_pass_viewport.xy + view.main_pass_viewport.zw) {
        return fragment;
    }

    // Sample the depth.
    var frag_coord = in.position;
    frag_coord.z = prepass_utils::prepass_depth(in.position, 0u);
    if (frag_coord.z <= 0.0) {
        return fragment;
    }

    // Load the G-buffer data.
    let gbuffer = textureLoad(deferred_prepass_texture, vec2<i32>(frag_coord.xy), 0);
    if (!ssr_has_gbuffer(gbuffer)) {
        return fragment;
    }
    let pbr_input = pbr_input_from_deferred_gbuffer(frag_coord, gbuffer);

    if ((pbr_input.material.flags & pbr_types::STANDARD_MATERIAL_FLAGS_UNLIT_BIT) != 0u) {
        return fragment;
    }

    let perceptual_roughness = pbr_input.material.perceptual_roughness;
    let ndc_position = frag_coord_to_ndc(vec4(in.position.xy, frag_coord.z, 1.0));
    let fade = ssr_fade(perceptual_roughness, ndc_to_uv(ndc_position.xy));
    if (fade == 0.0) {
        return fragment;
    }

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

    var reflection: vec4<f32>;
    var environment = vec3(0.0);
    var has_environment = false;
    @if(!SSR_READ_TRACE) {
        let ray = ssr_sample_ray(pbr_input, in.position.xy);
        reflection = trace_ssr(ray.R, pbr_input.world_position.xyz, pbr_input.N, ray.jitter);
        reflection = vec4(reflection.rgb * ray.value_over_pdf, reflection.a);
    }
    @if(SSR_READ_TRACE && !SSR_APPROXIMATE) {
        if (ssr_is_mirror(perceptual_roughness)) {
            reflection = ssr_upsample_mirror(frag_coord, pbr_input);
        } else {
            reflection = ssr_upsample_stochastic(frag_coord, pbr_input);
        }
    }
    @if(SSR_READ_TRACE && SSR_APPROXIMATE) {
        let blur_uv =
            (ssr_trace_coord(frag_coord.xy) + 0.5) / vec2<f32>(textureDimensions(ssr_blur_all));
        let blurred = textureSampleLevel(ssr_blur_all, color_sampler, blur_uv, 0.0);
        let packed_near_parts = textureGather(3, ssr_blur_environment, color_sampler, blur_uv);
        let is_smooth = packed_near_parts.w > 0.0 && ssr_first_ray_matches(frag_coord, pbr_input);
        let is_reflective = any(albedo >= vec3(SSR_OWN_RAY_MIN_ALBEDO));
        reflection = approximate_ssr(
            frag_coord, pbr_input, blur_uv, blurred, packed_near_parts, is_smooth, is_reflective);
        // Small lights are too sharp to interpolate on nearly mirror-like surfaces.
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

    let environment_light = specular_occlusion * environment_specular_albedo(F0, F_ab) * environment;
    var light = reflection.rgb - reflection.a * environment_light;
    @if(STANDARD_MATERIAL_CLEARCOAT) {
        if (material.clearcoat > 0.0) {
            light = ssr_add_clearcoat(light, frag_coord, pbr_input, specular_occlusion);
        }
    }
    // With distance fog, or an interpolated `environment`, this can remove more light than was
    // added.
    return vec4(max(fragment.rgb + fade * light, vec3(0.0)), fragment.a);
}

@if(!SSR_READ_TRACE)
fn trace_ssr(R: vec3<f32>, P: vec3<f32>, N: vec3<f32>, jitter: f32) -> vec4<f32> {
    let result = ssr_raymarch(R, P, N, jitter, 0.0);
    if (!result.hit) {
        return vec4(0.0);
    }
    return vec4(ssr_sample_color(result.hit_uv), 1.0);
}

struct SsrInterpolatedRays {
    hit_distance: f32,
    hit_fraction: f32,
    lobe: SsrLobe,
    weights: vec4<f32>,
    total_weight: f32,
}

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
    var width_scale = 0.0;
    for (var i = 0; i < 4; i += 1) {
        let offset = vec2(i & 1, i >> 1u);
        let texel = clamp(first + offset, vec2(0), last);
        let ray = textureLoad(ssr_trace_texture, texel, 0);
        let bilinear = mix(1.0 - blend, blend, vec2<f32>(offset));
        var weight = bilinear.x * bilinear.y;
        if (weight == 0.0 || ray.w == 0u) {
            continue;
        }
        weight *= select(SSR_OTHER_SURFACE_WEIGHT, 1.0, is_smooth || ssr_on_same_surface(texel, ray, pbr_input));
        traced_weight += weight;
        let hit_distance = bitcast<f32>(ray.y);
        if (hit_distance >= 0.0) {
            hit_weight += weight;
            rays.hit_distance += weight * hit_distance;
            width_scale += weight * ssr_unpack_lobe(ray.z, long_axis).width_scale;
        }
        rays.weights[i] = weight
            * select(SSR_OTHER_FOOTPRINT_WEIGHT, 1.0, is_smooth || ssr_footprints_match(ray, pbr_input));
        rays.total_weight += rays.weights[i];
    }
    if (hit_weight > 0.0) {
        rays.hit_distance /= hit_weight;
        rays.hit_fraction = hit_weight / traced_weight;
        rays.lobe.width_scale = width_scale / hit_weight;
    }
    return rays;
}

@if(SSR_READ_TRACE && SSR_APPROXIMATE)
fn approximate_ssr(
    frag_coord: vec4<f32>,
    pbr_input: pbr_types::PbrInput,
    blur_uv: vec2<f32>,
    blurred: vec4<f32>,
    packed_near_parts: vec4<f32>,
    is_smooth: bool,
    is_reflective: bool,
) -> vec4<f32> {
    let needs_own_ray = abs(packed_near_parts) >= vec4(SSR_OWN_RAY_FLAG);
    var own_weight = 0.0;
    if (is_reflective) {
        // Switching between the pixel's own ray and the blur would leave blocky edges that
        // flicker in motion.
        let blend = fract(ssr_trace_coord(frag_coord.xy));
        let own = select(vec4(0.0), vec4(1.0), needs_own_ray);
        own_weight = mix(mix(own.w, own.z, blend.x), mix(own.x, own.y, blend.x), blend.y);
    }
    if (own_weight >= 0.999) {
        return ssr_trace_mirror(pbr_input, 0.0);
    }
    let near_parts = abs(packed_near_parts) - select(vec4(0.0), vec4(SSR_OWN_RAY_FLAG), needs_own_ray);
    let interpolated = ssr_interpolate_blur(frag_coord, pbr_input, blur_uv, blurred, near_parts, is_smooth);
    if (own_weight <= 0.001) {
        return interpolated;
    }
    return mix(interpolated, ssr_trace_mirror(pbr_input, 0.0), own_weight);
}

@if(SSR_READ_TRACE && SSR_APPROXIMATE)
fn ssr_interpolate_blur(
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
        let near_part = mix(
            mix(near_parts.w, near_parts.z, blend.x),
            mix(near_parts.x, near_parts.y, blend.x),
            blend.y,
        );
        if (near_part <= SSR_DETAIL_MIN_PART) {
            return blurred;
        }
    }

    let rays = ssr_interpolate_rays(first, blend, pbr_input, is_smooth);
    if (rays.total_weight == 0.0) {
        return vec4(0.0);
    }
    var near = vec4(0.0);
    var all = vec4(0.0);
    var width = vec4(0.0);
    if (rays.total_weight >= 0.999) {
        near = textureSampleLevel(ssr_blur_near, color_sampler, blur_uv, 0.0);
        all = blurred;
        width = textureSampleLevel(ssr_blur_width, color_sampler, blur_uv, 0.0);
    } else {
        let last = vec2<i32>(textureDimensions(ssr_trace_texture)) - 1;
        for (var i = 0; i < 4; i += 1) {
            let weight = rays.weights[i] / rays.total_weight;
            if (weight > 0.0) {
                let texel = clamp(first + vec2(i & 1, i >> 1u), vec2(0), last);
                near += weight * textureLoad(ssr_blur_near, texel, 0);
                all += weight * textureLoad(ssr_blur_all, texel, 0);
                width += weight * textureLoad(ssr_blur_width, texel, 0);
            }
        }
    }
    let total = width.w;
    let near_part = near.a + width.z * width.y;
    if (near_part <= SSR_DETAIL_MIN_PART * total) {
        return all;
    }
    let footprint = ssr_footprint(frag_coord, pbr_input, rays.hit_distance, rays.hit_fraction, rays.lobe);
    // Without this, more pixels would have to restore detail that is hardly visible.
    let fade = saturate(near_part / (SSR_DETAIL_MIN_PART * total) - 1.0);
    let sharp = ssr_restore_detail(pbr_input, footprint, SsrBlurLevel(near, width.x, width.y, 1.0), fade);
    let hit = max(all * total - near, vec4(0.0)) + sharp.hit;
    if (hit.a <= 1e-6) {
        return vec4(0.0);
    }
    // The hits can slightly exceed the total, because they're interpolated separately.
    return hit / max(total - near_part + sharp.hit.a + width.z * sharp.miss, hit.a);
}

@if(SSR_READ_TRACE && SSR_APPROXIMATE)
fn ssr_restore_detail(
    pbr_input: pbr_types::PbrInput,
    footprint: SsrFootprint,
    level: SsrBlurLevel,
    fade: f32,
) -> SsrBlurLevel {
    // The share of the lobe that is narrower than about 2/3 of a trace texel (one standard
    // deviation), which is too sharp to interpolate.
    let visible = fade * exp(-1.5 * footprint.own_width_scale * footprint.own_width_scale);
    let sharp = saturate((visible - SSR_DETAIL_MIN_VISIBLE) / (1.0 - SSR_DETAIL_MIN_VISIBLE));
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
    let own_blur = log2(max(footprint.own_width_scale, 1e-3));
    let blur = select(own_blur, level.blur / max(level.hit.a, 1e-5), level.hit.a > 1e-5);
    var part = mix(level.hit.a, own_hit_fraction * lobe_share(own_blur, 0u, footprint.level_count), sharp);
    if (own.a == 0.0 && level.hit.a <= 1e-5) {
        part = 0.0;
    }
    return SsrBlurLevel(vec4(color * part, part), blur * part, mix(level.miss, 1.0 - own_hit_fraction, sharp), 1.0);
}

@if(SSR_READ_TRACE && SSR_APPROXIMATE)
fn ssr_first_ray_matches(frag_coord: vec4<f32>, pbr_input: pbr_types::PbrInput) -> bool {
    let last = vec2<i32>(textureDimensions(ssr_trace_texture)) - 1;
    let texel = clamp(vec2<i32>(floor(ssr_trace_coord(frag_coord.xy))), vec2(0), last);
    return ssr_reflects_alike(texel, textureLoad(ssr_trace_texture, texel, 0), pbr_input);
}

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
    let Fc = lighting::clearcoat_fresnel(NdotV, pbr_input.material.clearcoat);
    var reflection: vec4<f32>;
    @if(SSR_READ_TRACE) { reflection = ssr_upsample_mirror(frag_coord, clearcoat); }
    @if(!SSR_READ_TRACE) {
        reflection = trace_ssr(reflect(-clearcoat.V, clearcoat.N), clearcoat.world_position.xyz, clearcoat.N, 1.0);
    }
    var light = reflection.rgb;
    @if(ENVIRONMENT_MAP) {
        if (reflection.a > 0.0) {
            light -= specular_occlusion * reflection.a * ssr_environment_radiance(frag_coord, clearcoat);
        }
    }
    return lighting::composite_clearcoat_specular(base, light, Fc);
}
