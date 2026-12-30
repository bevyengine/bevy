//! A postprocessing shader that implements volumetric fog via raymarching and
//! sampling directional light shadow maps.
//!
//! The overall approach is a combination of the volumetric rendering in [1] and
//! the shadow map raymarching in [2]. First, we raytrace the AABB of the fog
//! volume in order to determine how long our ray is. Then we do a raymarch, with
//! physically-based calculations at each step to determine how much light was
//! absorbed, scattered out, and scattered in. To determine in-scattering, we
//! sample the shadow map for the light to determine whether the point was in
//! shadow or not.
//!
//! [1]: https://www.scratchapixel.com/lessons/3d-basic-rendering/volume-rendering-for-developers/intro-volume-rendering.html
//!
//! [2]: http://www.alexandre-pestana.com/volumetric-lights/

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::atmosphere::{
    functions::{calculate_visible_sun_ratio, clamp_to_surface},
    bruneton_functions::transmittance_lut_r_mu_to_uv,
};
import package::render::mesh_functions::{get_world_from_local, mesh_position_local_to_clip};
import package::render::mesh_view_bindings::{
    globals, lights, view, clustered_lights,
    atmosphere, atmosphere_transmittance_texture, linear_sampler
};
import package::render::mesh_view_types::{
    DIRECTIONAL_LIGHT_FLAGS_VOLUMETRIC_BIT,
    POINT_LIGHT_FLAGS_SHADOWS_ENABLED_BIT,
    POINT_LIGHT_FLAGS_VOLUMETRIC_BIT,
    POINT_LIGHT_FLAGS_SPOT_LIGHT_Y_NEGATIVE,
};
import package::render::shadow_sampling::{
    sample_shadow_cubemap_hardware,
    sample_shadow_map_hardware,
};
import package::render::shadows::{get_cascade_index, world_to_directional_light_local};
import package::render::utils::interleaved_gradient_noise;
import package::render::view_transformations::{
    direction_view_to_world,
    frag_coord_to_ndc,
    position_ndc_to_view,
    position_view_to_world
};
import bevy_render::maths::orthonormalize;
import package::render::clustered_forward as clustering;
import package::render::pbr_lighting::getDistanceAttenuation;

/// The GPU version of [`VolumetricFog`]. See the comments in
/// `volumetric_fog/mod.rs` for descriptions of the fields here.
struct VolumetricFog {
    clip_from_local: mat4x4<f32>,
    uvw_from_world: mat4x4<f32>,
    far_planes: array<vec4<f32>, 6>,
    fog_color: vec3<f32>,
    light_tint: vec3<f32>,
    ambient_color: vec3<f32>,
    ambient_intensity: f32,
    step_count: u32,
    bounding_radius: f32,
    absorption: f32,
    scattering: f32,
    density_factor: f32,
    density_texture_offset: vec3<f32>,
    scattering_asymmetry: f32,
    light_intensity: f32,
    jitter_strength: f32,
    flags: u32,
}

// NOTE: These must match `VolumetricFogFlags` in `volumetric_fog/render.rs`.
const VOLUMETRIC_FOG_FLAGS_POINT_LIGHTS_BIT: u32 = 1u << 0u;
const VOLUMETRIC_FOG_FLAGS_SPOT_LIGHTS_BIT: u32  = 1u << 1u;

@group(1) @binding(0) var<uniform> volumetric_fog: VolumetricFog;

@if(MULTISAMPLED)
@group(1) @binding(1) var depth_texture: texture_depth_multisampled_2d;
@else
@group(1) @binding(1) var depth_texture: texture_depth_2d;

@if(DENSITY_TEXTURE) {
@group(1) @binding(2) var density_texture: texture_3d<f32>;
@group(1) @binding(3) var density_sampler: sampler;
}

/// 1 / (4π)
const FRAC_4_PI: f32 = 0.07957747154594767;

struct Vertex {
    @builtin(instance_index) instance_index: u32,
    @location(0) position: vec3<f32>,
}

@vertex
fn vertex(vertex: Vertex) -> @builtin(position) vec4<f32> {
    return volumetric_fog.clip_from_local * vec4<f32>(vertex.position, 1.0);
}

/// The common Henyey-Greenstein asymmetric phase function [1] [2].
///
/// This determines how much light goes toward the viewer as opposed to away from
/// the viewer. From a visual point of view, it controls how the light shafts
/// appear and disappear as the camera looks at the light source.
///
/// [1]: https://www.scratchapixel.com/lessons/3d-basic-rendering/volume-rendering-for-developers/ray-marching-get-it-right.html
///
/// [2]: https://www.pbr-book.org/4ed/Volume_Scattering/Phase_Functions#TheHenyeyndashGreensteinPhaseFunction
fn henyey_greenstein(neg_LdotV: f32) -> f32 {
    let g = volumetric_fog.scattering_asymmetry;
    let denom = 1.0 + g * g - 2.0 * g * neg_LdotV;
    return FRAC_4_PI * (1.0 - g * g) / (denom * sqrt(denom));
}

/// The steps each ray is cut into. Each step looks the lights up several times,
/// as `VolumetricFog::step_count` sets.
const STEP_COUNT: u32 = 8u;
/// The extra lookups that find a light shaft's edge between two lookups that
/// disagree.
const EDGE_LOOKUPS: u32 = 2u;

/// For a stretch of fog with this optical depth, returns the share of light
/// that the fog absorbs or scatters there, `1 - exp(-depth)` (`x`), and the
/// share that passes through, `exp(-depth)` (`y`).
fn fog_attenuation(optical_depth: f32) -> vec2<f32> {
    let transmittance = exp(-optical_depth);
    // `1.0 - exp(-x)` loses precision for a small `x`: its series instead.
    let taken = optical_depth * (1.0 - optical_depth * (0.5 - optical_depth / 6.0));
    return vec2(select(1.0 - transmittance, taken, optical_depth < 0.03), transmittance);
}

@if(DENSITY_TEXTURE)
struct DensityRay {
    origin_uvw: vec3<f32>,
    direction_uvw: vec3<f32>,
    lookup_optical_depth: f32,
    light_optical_depth: f32,
}

@if(DENSITY_TEXTURE)
fn density_at(ray: DensityRay, distance: f32) -> f32 {
    // The uvs should never go outside the (0, 0, 0) to (1, 1, 1) box,
    // but sometimes due to floating point error they can. Handle this
    // case.
    let P_uvw = ray.origin_uvw + ray.direction_uvw * distance;
    if (any(P_uvw < vec3(0.0)) || any(P_uvw > vec3(1.0))) {
        return 0.0;
    }
    return volumetric_fog.density_factor * textureSampleLevel(
        density_texture,
        density_sampler,
        P_uvw + volumetric_fog.density_texture_offset,
        0.0,
    ).r;
}

/// `fog_attenuation` for the stretch of the ray around a lookup, with the
/// density read from the texture there, and the share of a light that reaches
/// the lookup through the fog, across the volume's bounding radius (`z`).
@if(DENSITY_TEXTURE)
fn fog_at(ray: DensityRay, distance: f32) -> vec3<f32> {
    let density = density_at(ray, distance);
    return vec3(
        fog_attenuation(density * ray.lookup_optical_depth),
        exp(-density * ray.light_optical_depth),
    );
}

fn directional_light_visibility(light_index: u32, P_world: vec3<f32>, view_z: f32) -> f32 {
    let light = &lights.directional_lights[light_index];
    let cascade_index = get_cascade_index(light_index, view_z);
    // Past the last cascade there is no shadow map: the point is fully lit.
    if (cascade_index >= (*light).num_cascades + 0u) {
        return 1.0;
    }
    let light_local = world_to_directional_light_local(light_index, cascade_index, vec4(P_world, 1.0));
    if (light_local.w == 0.0) {
        return 0.0;
    }
    let array_index = i32((*light).depth_texture_base_index + cascade_index);
    return sample_shadow_map_hardware(light_local.xy, light_local.z, array_index);
}

/// What `lit_share` carries along a ray: the last lookup's visibility and
/// distance, and the last edge found and which way the light changed there.
struct ShaftEdge {
    last_visibility: f32,
    last_distance: f32,
    edge_distance: f32,
    edge_change: f32,
}

/// Where the shadow visibility of two lookups in a row differs by more than
/// 0.1, `EDGE_LOOKUPS` more lookups bisect the ray between them to find the
/// light shaft's edge. Returns the current lookup's visibility, corrected so
/// that the light changes at that edge instead of at the border between the
/// two lookups' stretches.
fn lit_share(
    edge: ptr<function, ShaftEdge>,
    visibility: f32,
    step_start: f32,
    stretch_start: f32,
    stretch_length: f32,
    lookup_distance: f32,
    map_start: vec3<f32>,
    map_rate: vec3<f32>,
    array_index: i32,
) -> f32 {
    var lit = visibility;
    if ((*edge).last_visibility >= 0.0 && abs(visibility - (*edge).last_visibility) > 0.1) {
        var near = (*edge).last_distance - step_start;
        var far = lookup_distance;
        for (var i = 0u; i < EDGE_LOOKUPS; i += 1u) {
            let middle = 0.5 * (near + far);
            let map_middle = map_start + map_rate * middle;
            let visibility_middle = sample_shadow_map_hardware(map_middle.xy, map_middle.z, array_index);
            if (abs(visibility_middle - (*edge).last_visibility) < abs(visibility_middle - visibility)) {
                near = middle;
            } else {
                far = middle;
            }
        }

        let edge_in_step = 0.5 * (near + far);
        let change = visibility - (*edge).last_visibility;
        var moved = edge_in_step - stretch_start;
        // Two edges in opposite directions less than a stretch apart: a shaft
        // (or a shadow) thinner than a stretch. Some pixels' lookups hit it and
        // their neighbors' miss it, so a hit counts as one whole stretch, which
        // gives the right light on average.
        if (change * (*edge).edge_change < 0.0) {
            moved += max(stretch_length - (step_start + edge_in_step - (*edge).edge_distance), 0.0);
        }
        lit -= change * moved / stretch_length;

        (*edge).edge_distance = step_start + edge_in_step;
        (*edge).edge_change = change;
    }
    (*edge).last_visibility = visibility;
    (*edge).last_distance = step_start + lookup_distance;
    return lit;
}

/// For a point or spot light, what each lookup of a step needs, at the step's
/// start and with how fast it changes along the ray: a lookup moves these
/// values instead of computing them again.
struct RayToLight {
    light_id: u32,
    is_spot: bool,
    from_light: vec3<f32>,
    distance_square: f32,
    distance_square_rate: f32,
    axis_distance: f32,
    axis_rate: f32,
    map_start: vec3<f32>,
    map_rate: vec3<f32>,
    map_near_z: f32,
    light_custom_data: vec4<f32>,
    inverse_square_range: f32,
    shadow_depth_bias: f32,
}

fn ray_to_light(light_id: u32, is_spot: bool, P_start: vec3<f32>, Rd_world: vec3<f32>) -> RayToLight {
    let light = &clustered_lights.data[light_id];
    var ray: RayToLight;
    ray.light_id = light_id;
    ray.is_spot = is_spot;
    ray.from_light = P_start - (*light).position_radius.xyz;
    ray.distance_square = dot(ray.from_light, ray.from_light);
    ray.distance_square_rate = 2.0 * dot(ray.from_light, Rd_world);
    ray.light_custom_data = (*light).light_custom_data;
    ray.inverse_square_range = (*light).color_inverse_square_range.w;
    ray.shadow_depth_bias = (*light).shadow_depth_bias;
    if (is_spot) {
        // reconstruct spot dir from x/z and y-direction flag
        var spot_dir = vec3<f32>((*light).light_custom_data.x, 0.0, (*light).light_custom_data.y);
        spot_dir.y = sqrt(max(0.0, 1.0 - spot_dir.x * spot_dir.x - spot_dir.z * spot_dir.z));
        if (((*light).flags & POINT_LIGHT_FLAGS_SPOT_LIGHT_Y_NEGATIVE) != 0u) {
            spot_dir.y = -spot_dir.y;
        }
        ray.axis_distance = dot(spot_dir, ray.from_light);
        ray.axis_rate = dot(spot_dir, Rd_world);

        // view matrix z_axis is the reverse of transform.forward()
        let light_inv_rot = orthonormalize(-spot_dir);

        // because the matrix is a pure rotation matrix, the inverse is just the transpose, and to calculate
        // the product of the transpose with a vector we can just post-multiply instead of pre-multiplying.
        // this allows us to keep the matrix construction code identical between CPU and GPU.
        let uv_scale = vec3(vec2(0.5, -0.5) / (*light).spot_light_tan_angle, 1.0);
        ray.map_start = (ray.from_light * light_inv_rot) * uv_scale;
        ray.map_rate = (Rd_world * light_inv_rot) * uv_scale;
        ray.map_near_z = (*light).shadow_map_near_z;
    }
    return ray;
}

/// At `distance` along the ray from the step's start, returns the light's
/// attenuation by distance and spot cone, without its shadow (`x`), and one
/// over the distance to the light (`y`).
fn light_attenuation_at(ray: RayToLight, distance: f32) -> vec2<f32> {
    let distance_square = ray.distance_square + distance * (ray.distance_square_rate + distance);
    let inverse_distance = inverseSqrt(distance_square);
    var attenuation = getDistanceAttenuation(distance_square, ray.inverse_square_range);
    if (ray.is_spot) {
        // calculate attenuation based on filament formula https://google.github.io/filament/Filament.md.html#listing_glslpunctuallight
        // spot_scale and spot_offset have been precomputed
        // note we normalize here to get "l" from the filament listing. spot_dir is already normalized
        let cd = (ray.axis_distance + ray.axis_rate * distance) * inverse_distance;
        let spot_attenuation = saturate(cd * ray.light_custom_data.z + ray.light_custom_data.w);
        attenuation *= spot_attenuation * spot_attenuation;
    }
    return vec2(attenuation, inverse_distance);
}

fn light_shadow_at(ray: RayToLight, Rd_world: vec3<f32>, distance: f32, inverse_distance: f32) -> f32 {
    // The depth bias moves a point toward the light, which only scales its
    // distance to the light: it is applied as a scale.
    let bias_scale = abs(1.0 - ray.shadow_depth_bias * inverse_distance);
    if (ray.is_spot) {
        let map_position = ray.map_start + ray.map_rate * distance;
        let inverse_z = -1.0 / map_position.z;
        return sample_shadow_map_hardware(
            map_position.xy * inverse_z + vec2(0.5),
            ray.map_near_z * inverse_z / bias_scale,
            i32(ray.light_id) + lights.spot_light_shadowmap_offset,
        );
    }

    // because the shadow maps align with the axes and the frustum planes are at 45 degrees
    // we can get the worldspace depth by taking the largest absolute axis
    let frag_ls = ray.from_light + Rd_world * distance;
    let abs_position_ls = abs(frag_ls);
    let major_axis_magnitude = bias_scale *
        max(abs_position_ls.x, max(abs_position_ls.y, abs_position_ls.z));

    // NOTE: These simplifications come from multiplying:
    // projection * vec4(0, 0, -major_axis_magnitude, 1.0)
    // and keeping only the terms that have any impact on the depth.
    // Projection-agnostic approach:
    let zw = -major_axis_magnitude * ray.light_custom_data.xy + ray.light_custom_data.zw;
    let depth = zw.x / zw.y;

    // Do the lookup, using HW PCF and comparison. Cubemaps assume a left-handed coordinate space,
    // so we have to flip the z-axis when sampling.
    let flip_z = vec3(1.0, 1.0, -1.0);
    return sample_shadow_cubemap_hardware(frag_ls * flip_z, depth, ray.light_id);
}

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // Unpack the `volumetric_fog` settings.
    let uvw_from_world = volumetric_fog.uvw_from_world;
    let fog_color = volumetric_fog.fog_color;
    let ambient_color = volumetric_fog.ambient_color;
    let ambient_intensity = volumetric_fog.ambient_intensity;
    let bounding_radius = volumetric_fog.bounding_radius;
    let absorption = volumetric_fog.absorption;
    let scattering = volumetric_fog.scattering;
    let density_factor = volumetric_fog.density_factor;
    let light_tint = volumetric_fog.light_tint;
    let light_intensity = volumetric_fog.light_intensity;
    let jitter_strength = volumetric_fog.jitter_strength;
    let flags = volumetric_fog.flags;

    // Unpack the view.
    let exposure = view.exposure;

    // Sample the depth to put an upper bound on the length of the ray (as we
    // shouldn't trace through solid objects). If this is multisample, just use
    // sample 0; this is approximate but good enough.
    let frag_coord = position;
    let ndc_end_depth_from_buffer = textureLoad(depth_texture, vec2<i32>(frag_coord.xy), 0);
    let view_end_depth_from_buffer = -position_ndc_to_view(
        frag_coord_to_ndc(vec4(position.xy, ndc_end_depth_from_buffer, 1.0))).z;

    // Build the view ray from the near plane so this works for orthographic
    // projections too, then clip it against the six face planes.
    let ndc_xy = frag_coord_to_ndc(frag_coord).xy;
    let Ro_view = position_ndc_to_view(vec3(ndc_xy, 1.0));
    let Rd_view = normalize(position_ndc_to_view(vec3(ndc_xy, 0.5)) - Ro_view);

    var t_enter = 0.0;
    var t_exit = 3.402823e+38;
    var misses = false;
    for (var plane_index = 0; plane_index < 6; plane_index += 1) {
        let plane = volumetric_fog.far_planes[plane_index];
        let dist = dot(plane.xyz, Ro_view) + plane.w;
        let denom = dot(plane.xyz, Rd_view);
        if (abs(denom) < 1e-9) {
            if (dist < 0.0) {
                misses = true;
            }
            continue;
        }
        let t = -dist / denom;
        if (denom > 0.0) {
            t_enter = max(t_enter, t);
        } else {
            t_exit = min(t_exit, t);
        }
    }

    if (misses || t_exit <= t_enter) {
        return vec4(0.0, 0.0, 0.0, 0.0);
    }

    let start_pos_view = Ro_view + Rd_view * t_enter;

    // The ray ends where it leaves the volume or reaches the surface in the depth buffer,
    // whichever comes first. `Rd_view` is normalized, so `ray_length_view` is a length along
    // the ray: the difference of the two view depths would be short by the cosine of the
    // ray's angle to the view axis, and the fog thinner toward the edges of the screen.
    // We assume world and view have the same scale here.
    let t_depth = (view_end_depth_from_buffer + Ro_view.z) / max(-Rd_view.z, 1e-6);
    let ray_length_view = max(0.0, min(t_exit, t_depth) - t_enter);
    // If the end is behind the start of the first opaque pixel, then we know it
    // is occluded, and we don't need to render it
    if (ray_length_view == 0.0) {
        return vec4(0.0, 0.0, 0.0, 0.0);
    }
    // `step_count` sets how many times the lights are looked up along the ray:
    // `2 * step_count` times, `step_count / 4` in each of the `STEP_COUNT`
    // steps. With a density texture, which each lookup samples too,
    // `1.5 * step_count` times, `step_count * 3 / 16` in each step.
    @if(DENSITY_TEXTURE)
    let lookups_per_step = max(volumetric_fog.step_count * 3u / 16u, 1u);
    @else
    let lookups_per_step = max(volumetric_fog.step_count / 4u, 1u);
    let step_length = ray_length_view / f32(STEP_COUNT);
    let lookup_spacing = step_length / f32(lookups_per_step);

    let directional_light_count = lights.n_directional_lights;

    // Calculate the ray origin (`Ro`) and the ray direction (`Rd`) in world
    // coordinates.
    let Ro_world = position_view_to_world(start_pos_view);
    let Rd_world = normalize(direction_view_to_world(Rd_view));

    // With jitter, each lookup sits somewhere else inside its own stretch of
    // the ray for each pixel and frame, so that temporal antialiasing averages
    // the whole stretch. Without jitter, it sits in the stretch's middle.
    let lookup_offset = select(
        0.5,
        interleaved_gradient_noise(position.xy, globals.frame_count),
        jitter_strength > 0.0,
    );

    // Use Beer's law [1] [2] to calculate the maximum amount of light that each
    // directional light could contribute, and modulate that value by the light
    // tint and fog color. (The actual value will in turn be modulated by the
    // phase according to the Henyey-Greenstein formula.)
    //
    // [1]: https://www.scratchapixel.com/lessons/3d-basic-rendering/volume-rendering-for-developers/intro-volume-rendering.html
    //
    // [2]: https://en.wikipedia.org/wiki/Beer%E2%80%93Lambert_law
    let extinction = absorption + scattering;
    let albedo = select(0.0, scattering / extinction, extinction > 0.0);
    let light_factors = fog_color * light_tint * albedo * light_intensity * exposure;

    @if(DENSITY_TEXTURE)
    let density_ray = DensityRay(
        (uvw_from_world * vec4(Ro_world, 1.0)).xyz,
        mat3x3(uvw_from_world[0].xyz, uvw_from_world[1].xyz, uvw_from_world[2].xyz) * Rd_world,
        lookup_spacing * extinction,
        bounding_radius * extinction,
    );
    @if(!DENSITY_TEXTURE)
    let fog = vec3(
        fog_attenuation(density_factor * lookup_spacing * extinction),
        exp(-density_factor * bounding_radius * extinction),
    );

    var accumulated_color = vec3(0.0);

    // This is the amount of the background that shows through. We're actually
    // going to recompute this over and over again for each directional light,
    // coming up with the same values each time.
    var background_alpha = 1.0;
    var has_computed_background_alpha = false;

    for (var light_index = 0u; light_index < directional_light_count; light_index += 1u) {
        // Volumetric lights are all sorted first, so the first time we come to
        // a non-volumetric light, we know we've seen them all.
        let light = &lights.directional_lights[light_index];
        if (((*light).flags & DIRECTIONAL_LIGHT_FLAGS_VOLUMETRIC_BIT) == 0) {
            break;
        }

        has_computed_background_alpha = true;

        let L = (*light).direction_to_light.xyz;

        // Compute phase, which determines the fraction of light that's
        // scattered toward the camera instead of away from it.
        let phase = henyey_greenstein(dot(normalize(L), Rd_world));

        // Offset the depth value by the bias.
        let Ro_light = Ro_world + (*light).shadow_depth_bias * L;

        // Reset `background_alpha` for a new raymarch.
        background_alpha = 1.0;
        var light_color = vec3(0.0);
        var edge = ShaftEdge(-1.0, 0.0, -1.0e9, 0.0);

        // Start raymarching.
        for (var step = 0u; step < STEP_COUNT; step += 1u) {
            // As an optimization, break if we've gotten too dark.
            if (background_alpha < 0.001) {
                break;
            }

            let step_start = f32(step) * step_length;
            let P_start = Ro_light + Rd_world * step_start;
            let start_z = start_pos_view.z + Rd_view.z * step_start;

            // A directional light's rays are parallel, so its shadow map's
            // projection is affine and the view ray stays a straight line in
            // it. Projecting the step's two ends gives that line, and each
            // lookup is a point on it: one multiply-add instead of a matrix
            // product.
            let cascade_index = get_cascade_index(light_index, start_z + Rd_view.z * step_length);
            var map_start = vec4(0.0);
            var map_end = vec4(0.0);
            // `+ 0u` keeps FXC, DirectX 12's default compiler, from turning
            // each read of the directional lights into reads of all of them,
            // which makes the pass several times slower.
            if (cascade_index < (*light).num_cascades + 0u) {
                map_start = world_to_directional_light_local(light_index, cascade_index, vec4(P_start, 1.0));
                map_end = world_to_directional_light_local(
                    light_index,
                    cascade_index,
                    vec4(P_start + Rd_world * step_length, 1.0),
                );
            }

            var scattered = 0.0;
            if (map_start.w != 0.0 && map_end.w != 0.0) {
                let map_rate = (map_end.xyz - map_start.xyz) / step_length;
                let array_index = i32((*light).depth_texture_base_index + cascade_index);
                for (var i = 0u; i < lookups_per_step; i += 1u) {
                    let stretch_start = f32(i) * lookup_spacing;
                    let distance = stretch_start + lookup_offset * lookup_spacing;
                    @if(DENSITY_TEXTURE)
                    let fog = fog_at(density_ray, step_start + distance);
                    let map_position = map_start.xyz + map_rate * distance;
                    let visibility =
                        sample_shadow_map_hardware(map_position.xy, map_position.z, array_index);
                    let lit = lit_share(
                        &edge,
                        visibility,
                        step_start,
                        stretch_start,
                        lookup_spacing,
                        distance,
                        map_start.xyz,
                        map_rate,
                        array_index,
                    );
                    scattered += background_alpha * fog.x * fog.z * lit;
                    background_alpha *= fog.y;
                }
            } else {
                // The step's two ends are not both in the cascade (or are past
                // the last one): each lookup is projected on its own.
                for (var i = 0u; i < lookups_per_step; i += 1u) {
                    let distance = (f32(i) + lookup_offset) * lookup_spacing;
                    @if(DENSITY_TEXTURE)
                    let fog = fog_at(density_ray, step_start + distance);
                    let visibility = directional_light_visibility(
                        light_index,
                        P_start + Rd_world * distance,
                        start_z + Rd_view.z * distance,
                    );
                    scattered += background_alpha * fog.x * fog.z * visibility;
                    background_alpha *= fog.y;
                }
                edge.last_visibility = -1.0;
            }

            var step_light = vec3(scattered);
            @if(ATMOSPHERE) {
                // attenuate by atmospheric scattering
                let P_as = (atmosphere.world_to_atmosphere *
                    vec4(P_start + Rd_world * 0.5 * step_length, 1.0)).xyz;
                let P_clamped = clamp_to_surface(atmosphere, P_as);
                let r = length(P_clamped);
                let mu_light = dot(L, normalize(P_clamped));
                let transmittance = sample_transmittance_lut(r, mu_light);
                let sun_visibility = calculate_visible_sun_ratio(
                    atmosphere,
                    r,
                    mu_light,
                    (*light).sun_disk_angular_size,
                );
                step_light *= transmittance * sun_visibility;
            }
            light_color += step_light;
        }

        // Modulate the factor we calculated above by the phase, fog color,
        // light color, light tint.
        accumulated_color += (*light).color.rgb * phase * light_factors * light_color;
    }

    // Point lights, Spot lights, and transmittance fallback for ambient light
    let has_volumetric_point_lights = (flags & VOLUMETRIC_FOG_FLAGS_POINT_LIGHTS_BIT) != 0u;
    let has_volumetric_spot_lights = (flags & VOLUMETRIC_FOG_FLAGS_SPOT_LIGHTS_BIT) != 0u;
    let has_volumetric_clustered_lights = has_volumetric_point_lights || has_volumetric_spot_lights;

    if (has_volumetric_clustered_lights) {
        let is_orthographic = view.clip_from_view[3].w == 1.0;

        // Reset `background_alpha` for a new raymarch.
        background_alpha = 1.0;
        has_computed_background_alpha = true;

        // Start raymarching.
        for (var step = 0u; step < STEP_COUNT; step += 1u) {
            // As an optimization, break if we've gotten too dark.
            if (background_alpha < 0.001) {
                break;
            }

            let step_start = f32(step) * step_length;
            let P_start = Ro_world + Rd_world * step_start;

            let cluster_index = clustering::view_fragment_cluster_index(
                frag_coord.xy,
                start_pos_view.z + Rd_view.z * (step_start + 0.5 * step_length),
                is_orthographic,
            );
            var clusterable_object_index_ranges = clustering::unpack_clusterable_object_index_ranges(cluster_index);
            let start_light_index = select(
                clusterable_object_index_ranges.first_spot_light_index_offset,
                clusterable_object_index_ranges.first_point_light_index_offset,
                has_volumetric_point_lights
            );
            let end_light_index = select(
                clusterable_object_index_ranges.first_spot_light_index_offset,
                clusterable_object_index_ranges.first_rect_light_index_offset,
                has_volumetric_spot_lights
            );
            // The background alpha at the step's end. Each light that marches
            // through the step finds the same value; when none does, it is
            // computed below.
            var alpha_at_end = -1.0;
            for (var i: u32 = start_light_index;
                i < end_light_index;
                i = i + 1u)
            {
                let light_id = clustering::get_clusterable_object_id(i);
                let light = &clustered_lights.data[light_id];
                if (((*light).flags & POINT_LIGHT_FLAGS_VOLUMETRIC_BIT) == 0) {
                    continue;
                }

                let is_spot = i >= clusterable_object_index_ranges.first_spot_light_index_offset;
                let has_shadows = ((*light).flags & POINT_LIGHT_FLAGS_SHADOWS_ENABLED_BIT) != 0u;
                let ray = ray_to_light(light_id, is_spot, P_start, Rd_world);
                var alpha = background_alpha;
                var scattered = 0.0;
                for (var j = 0u; j < lookups_per_step; j += 1u) {
                    let distance = (f32(j) + lookup_offset) * lookup_spacing;
                    @if(DENSITY_TEXTURE)
                    let fog = fog_at(density_ray, step_start + distance);
                    let attenuation = light_attenuation_at(ray, distance);
                    var local_light_attenuation = attenuation.x;
                    if (has_shadows && local_light_attenuation > 0.0) {
                        local_light_attenuation *= light_shadow_at(ray, Rd_world, distance, attenuation.y);
                    }
                    scattered += alpha * fog.x * fog.z * local_light_attenuation;
                    alpha *= fog.y;
                }
                alpha_at_end = alpha;

                // Modulate the factor we calculated above by the fog color,
                // light color, light tint.
                accumulated_color += (*light).color_inverse_square_range.rgb * light_factors * scattered;
            }

            if (alpha_at_end < 0.0) {
                @if(DENSITY_TEXTURE) {
                var density_sum = 0.0;
                for (var j = 0u; j < lookups_per_step; j += 1u) {
                    density_sum += density_at(density_ray, step_start + (f32(j) + lookup_offset) * lookup_spacing);
                }
                alpha_at_end = background_alpha * exp(-density_sum * density_ray.lookup_optical_depth);
                } @else {
                alpha_at_end = background_alpha * exp(-density_factor * step_length * extinction);
                }
            }
            background_alpha = alpha_at_end;
        }
    }

    // Without a density texture, the transmittance needs no march (which may
    // also have stopped early).
    @if(DENSITY_TEXTURE) {
    if (!has_computed_background_alpha) {
        var density_sum = 0.0;
        for (var i = 0u; i < STEP_COUNT * lookups_per_step; i += 1u) {
            density_sum += density_at(density_ray, (f32(i) + lookup_offset) * lookup_spacing);
        }
        background_alpha = exp(-density_sum * density_ray.lookup_optical_depth);
    }
    } @else {
    background_alpha = exp(-density_factor * ray_length_view * extinction);
    }

    if (extinction > 0.0) {
      // Use Beer's law again to accumulate the ambient light all along the path.
      accumulated_color += ambient_color * ambient_intensity * fog_color * (scattering / extinction) * (1.0 - background_alpha);
    }

    // We're done! Return the color with alpha so it can be blended onto the
    // render target.
    return vec4(accumulated_color, 1.0 - background_alpha);
}

@if(ATMOSPHERE)
fn sample_transmittance_lut(r: f32, mu: f32) -> vec3<f32> {
    let uv = transmittance_lut_r_mu_to_uv(atmosphere, r, mu);
    return textureSampleLevel(
        atmosphere_transmittance_texture,
        linear_sampler, uv, 0.0).rgb;
}
