import bevy_pbr::atmosphere::functions::directional_light_transmittance;
import bevy_pbr::render::pbr_lighting::D_GGX;
import bevy_pbr::render::utils::{rand_vec2f, rand_u, rand_range_u, sample_uniform_sphere};
import bevy_render::maths::{PI_2, orthonormalize};
import package::scene::atmosphere::{atmosphere, atmosphere_transmittance_lut, atmosphere_transmittance_sampler};
import package::scene::bindings::{trace_ray, trace_ray_previous_frame, RAY_T_MIN, RAY_T_MAX, light_sources, directional_light_count, directional_lights, point_lights, rect_lights, environment_map, environment_map_sampler, environment_map_light, LightSource, light_source_kind, emissive_mesh_triangle_count, LIGHT_SOURCE_KIND_EMISSIVE_MESH, LIGHT_SOURCE_KIND_DIRECTIONAL, LIGHT_SOURCE_KIND_POINT, LIGHT_SOURCE_KIND_RECT, resolve_triangle_data_full, ResolvedRayHitFull, MIRROR_ROUGHNESS_THRESHOLD};

enable wgpu_ray_query;

fn power_heuristic(f: f32, g: f32) -> f32 {
    return balance_heuristic(f * f, g * g);
}

fn balance_heuristic(f: f32, g: f32) -> f32 {
    // Need to guard against NaNs since ReSTIR reservoirs can have UCW=0
    if f == 0.0 {
        return 0.0;
    }
    // When NaN, fall back to even weights of 0.5 : 0.5
    let weight = 1.0 / (1.0 + (g / f));
    return select(weight, 0.5, isnan(weight));
}

/// https://gpuopen.com/download/Bounded_VNDF_Sampling_for_Smith-GGX_Reflections.pdf (Listing 1)
/// Result is invalid when output.z <= 0.0, and must be discarded
fn sample_ggx_vndf(wi_tangent: vec3<f32>, roughness: f32, rng: ptr<function, u32>) -> vec3<f32> {
    // Mirror BRDF case
    if roughness <= MIRROR_ROUGHNESS_THRESHOLD {
        return vec3(-wi_tangent.xy, wi_tangent.z);
    }

    let i = wi_tangent;
    let rand = rand_vec2f(rng);
    let i_std = normalize(vec3(i.xy * roughness, i.z));
    let phi = PI_2 * rand.x;
    let a = roughness;
    let s = 1.0 + length(vec2(i.xy));
    let a2 = a * a;
    let s2 = s * s;
    let k = (1.0 - a2) * s2 / (s2 + a2 * i.z * i.z);
    let b = select(i_std.z, k * i_std.z, i.z > 0.0);
    let z = fma(1.0 - rand.y, 1.0 + b, -b);
    let sin_theta = sqrt(saturate(1.0 - z * z));
    let o_std = vec3(sin_theta * cos(phi), sin_theta * sin(phi), z);
    let m_std = i_std + o_std;
    let m = normalize(vec3(m_std.xy * roughness, m_std.z));
    return 2.0 * dot(i, m) * m - i;
}

fn ggx_vndf_sample_invalid(ray_tangent: vec3<f32>) -> bool {
    return !(ray_tangent.z > 0.0);
}

/// https://gpuopen.com/download/Bounded_VNDF_Sampling_for_Smith-GGX_Reflections.pdf (Listing 2)
fn ggx_vndf_pdf(wi_tangent: vec3<f32>, wo_tangent: vec3<f32>, roughness: f32) -> f32 {
    // Mirror BRDF case
    if roughness <= MIRROR_ROUGHNESS_THRESHOLD {
        let mirror_wo = vec3(-wi_tangent.xy, wi_tangent.z);
        if distance(mirror_wo, wo_tangent) < 0.0001 {
            return bitcast<f32>(0x7F800000u); // INF
        } else {
            return 0.0;
        }
    }

    let i = wi_tangent;
    let o = wo_tangent;
    let m = normalize(i + o);
    let ndf = D_GGX(roughness, saturate(m.z), vec3(m.xy, 0.0));
    let ai = roughness * i.xy;
    let len2 = dot(ai, ai);
    let t = sqrt(len2 + i.z * i.z);
    var pdf: f32;
    if i.z >= 0.0 {
        let a = roughness;
        let s = 1.0 + length(i.xy);
        let a2 = a * a;
        let s2 = s * s;
        let k = (1.0 - a2) * s2 / (s2 + a2 * i.z * i.z);
        pdf = ndf / (2.0 * (k * i.z + t));
    } else {
        pdf = ndf * (t - i.z) / (2.0 * len2);
    }

    return select(pdf, 0.0, isnan(pdf));
}

fn isinf(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7fffffffu) == 0x7f800000u;
}

fn isnan(x: f32) -> bool {
    return (bitcast<u32>(x) & 0x7fffffffu) > 0x7f800000u;
}

const NULL_LIGHT_ID = 0xFFFFFFFFu;

struct LightSample {
    light_id: u32,
    seed: u32,
}

/// A point on (or direction to) a light, resolved independently of any shading point.
///
/// Every kind of light is described by the same data, and shaded by the same formula in
/// `calculate_resolved_light_contribution`.
struct ResolvedLightSample {
    /// If w = 1, the sample is a point on a light. If w = 0, it's a direction towards a light.
    world_position: vec4<f32>,
    /// The emitting surface's normal. Unused when `emission_cosine_exponent` is 0.
    world_normal: vec3<f32>,
    radiance: vec3<f32>,
    /// inverse_pdf may not be in solid angle measure (e.g. area measure)
    inverse_pdf: f32,
    /// Axis of the emission cone, see `emission_cone_attenuation`.
    emission_axis: vec3<f32>,
    /// Cosines of the emission cone's inner and outer angles. `cos_outer <= -1` means no cone.
    cone_cos_inner: f32,
    cone_cos_outer: f32,
    /// 1 if emission falls off with the cosine of the angle to `world_normal`, e.g. emissive triangles, rect lights, and sphere lights.
    /// 0 if emission is the same in every direction, e.g. point and spot lights with no radius.
    emission_cosine_exponent: f32,
    /// Whether rays can hit this light, needed for MIS between NEE and BRDF sampling.
    /// Only emissive meshes can be hit. Analytic lights (directional, point, spot, rect) can only be found via NEE.
    brdf_rays_can_hit: bool,
    /// Whether this is a sample of a directional light.
    is_directional_light: bool,
}

struct LightContribution {
    radiance: vec3<f32>,
    inverse_pdf: f32,
    /// inverse_pdf may not be in solid angle measure (e.g. area measure)
    /// but inverse_solid_angle_pdf is always in solid angle measure
    /// for cases where it's required, e.g. MIS between light sampling techniques.
    /// Only meaningful when `brdf_rays_can_hit` is true.
    inverse_solid_angle_pdf: f32,
    wi: vec3<f32>,
    brdf_rays_can_hit: bool,
}

struct GenerateRandomLightSampleResult {
    light_sample: LightSample,
    resolved_light_sample: ResolvedLightSample,
}

fn sample_random_light(ray_origin: vec3<f32>, origin_world_normal: vec3<f32>, rng: ptr<function, u32>) -> LightContribution {
    let sample = generate_random_light_sample(rng);
    var light_contribution = calculate_resolved_light_contribution(sample.resolved_light_sample, ray_origin, origin_world_normal);
    light_contribution.radiance *= trace_visibility(ray_origin, sample.resolved_light_sample.world_position, RAY_FLAG_NONE);
    return light_contribution;
}

fn emissive_light_area_pdf(hit: ResolvedRayHitFull, light_count: u32) -> f32 {
    return 1.0 / (f32(light_count) * f32(hit.mesh_triangle_count) * hit.triangle_area);
}

fn area_to_solid_angle_pdf(area_pdf: f32, light_distance: f32, cos_theta_light: f32) -> f32 {
    return area_pdf * (light_distance * light_distance) / cos_theta_light;
}

fn sample_environment_map_light(world_direction: vec3<f32>) -> vec3<f32> {
    if environment_map_light.intensity == 0.0 { return vec3(0.0); }

    var sample_direction = environment_map_light.light_from_world * world_direction;
    sample_direction.z = -sample_direction.z;

    // Hardcoded to sample mip 0 (unfiltered radiance)
    return textureSampleLevel(environment_map, environment_map_sampler, sample_direction, 0.0).rgb * environment_map_light.intensity;
}

/// The number of local (point, spot, rect, and emissive mesh) lights in the scene.
fn local_light_count() -> u32 {
    return arrayLength(&light_sources) - directional_light_count;
}

fn generate_directional_light_sample(light_id: u32, rng: ptr<function, u32>) -> GenerateRandomLightSampleResult {
    let light_source = light_sources[light_id];
    let light_sample = LightSample(light_id << 16u, rand_u(rng));
    return GenerateRandomLightSampleResult(light_sample, resolve_directional_light_sample(light_sample, light_source));
}

fn generate_random_light_sample(rng: ptr<function, u32>) -> GenerateRandomLightSampleResult {
    let light_count = arrayLength(&light_sources);
    let light_id = rand_range_u(light_count, rng);

    var sample = generate_light_sample(light_id, rng);
    sample.resolved_light_sample.inverse_pdf *= f32(light_count);
    return sample;
}

fn generate_random_local_light_sample(rng: ptr<function, u32>) -> GenerateRandomLightSampleResult {
    let light_id = directional_light_count + rand_range_u(local_light_count(), rng);
    return generate_light_sample(light_id, rng);
}

/// Picks a random point on a light
fn generate_light_sample(light_id: u32, rng: ptr<function, u32>) -> GenerateRandomLightSampleResult {
    let light_source = light_sources[light_id];

    var triangle_id = 0u;
    if light_source_kind(light_source) == LIGHT_SOURCE_KIND_EMISSIVE_MESH {
        triangle_id = rand_range_u(emissive_mesh_triangle_count(light_source), rng);
    }

    let seed = rand_u(rng);
    let light_sample = LightSample((light_id << 16u) | triangle_id, seed);

    return GenerateRandomLightSampleResult(light_sample, resolve_light_sample(light_sample, light_source));
}

fn resolve_directional_light_sample(light_sample: LightSample, light_source: LightSource) -> ResolvedLightSample {
    let directional_light = directional_lights[light_source.id];

    var direction_to_light: vec3<f32>;
@if(!NO_DIRECTIONAL_LIGHT_SOFT_SHADOWS) {
    // Sample a random direction within a cone whose base is the sun approximated as a disk
    // https://www.realtimerendering.com/raytracinggems/unofficial_RayTracingGems_v1.9.pdf#0004286901.INDD%3ASec30%3A305
    var rng = light_sample.seed;
    let random = rand_vec2f(&rng);
    let cos_theta = (1.0 - random.x) + random.x * directional_light.cos_theta_max;
    let sin_theta = sqrt(1.0 - cos_theta * cos_theta);
    let phi = random.y * PI_2;
    let x = cos(phi) * sin_theta;
    let y = sin(phi) * sin_theta;
    direction_to_light = vec3(x, y, cos_theta);

    // Rotate the ray so that the cone it was sampled from is aligned with the light direction
    direction_to_light = orthonormalize(directional_light.direction_to_light) * direction_to_light;
} @else {
    direction_to_light = directional_light.direction_to_light;
}

    return ResolvedLightSample(
        vec4(direction_to_light, 0.0),
        -direction_to_light,
        directional_light.luminance,
        directional_light.inverse_pdf,
        -direction_to_light,
        NO_EMISSION_CONE,
        NO_EMISSION_CONE,
        1.0,
        false,
        true,
    );
}

fn resolve_light_sample(light_sample: LightSample, light_source: LightSource) -> ResolvedLightSample {
    let kind = light_source_kind(light_source);
    if kind == LIGHT_SOURCE_KIND_DIRECTIONAL {
        return resolve_directional_light_sample(light_sample, light_source);
    } else if kind == LIGHT_SOURCE_KIND_POINT {
        let point_light = point_lights[light_source.id];

        if point_light.radius == 0.0 {
            return ResolvedLightSample(
                vec4(point_light.position, 1.0),
                point_light.axis,
                point_light.intensity,
                1.0,
                point_light.axis,
                point_light.cos_inner,
                point_light.cos_outer,
                0.0,
                false,
                false,
            );
        }

        var rng = light_sample.seed;
        let sphere_normal = sample_uniform_sphere(&rng);
        return ResolvedLightSample(
            vec4(point_light.position + point_light.radius * sphere_normal, 1.0),
            sphere_normal,
            4.0 * point_light.intensity,
            1.0,
            point_light.axis,
            point_light.cos_inner,
            point_light.cos_outer,
            1.0,
            false,
            false,
        );
    } else if kind == LIGHT_SOURCE_KIND_RECT {
        let rect_light = rect_lights[light_source.id];

        var rng = light_sample.seed;
        let uv = rand_vec2f(&rng) - 0.5;
        let world_normal = normalize(cross(rect_light.edge_y, rect_light.edge_x));

        return ResolvedLightSample(
            vec4(rect_light.center + uv.x * rect_light.edge_x + uv.y * rect_light.edge_y, 1.0),
            world_normal,
            rect_light.radiance,
            rect_light.area,
            world_normal,
            NO_EMISSION_CONE,
            NO_EMISSION_CONE,
            1.0,
            false,
            false,
        );
    } else {
        let triangle_count = emissive_mesh_triangle_count(light_source);
        let triangle_id = light_sample.light_id & 0xFFFFu;
        let barycentrics = triangle_barycentrics(light_sample.seed);
        let triangle_data = resolve_triangle_data_full(light_source.id, triangle_id, barycentrics, vec3(0.0), 0.0);

        return ResolvedLightSample(
            vec4(triangle_data.world_position, 1.0),
            triangle_data.geometric_world_normal,
            select(triangle_data.material.emissive, vec3(0.0), triangle_data.material.alpha_masked_out),
            f32(triangle_count) * triangle_data.triangle_area,
            triangle_data.geometric_world_normal,
            NO_EMISSION_CONE,
            NO_EMISSION_CONE,
            1.0,
            true,
            false,
        );
    }
}

/// Shades every kind of light with the same formula:
///
/// `radiance * saturate(dot(-wi, world_normal))^emission_cosine_exponent * cone(dot(-wi, emission_axis)) / d^2`
fn calculate_resolved_light_contribution(resolved_light_sample: ResolvedLightSample, ray_origin: vec3<f32>, origin_world_normal: vec3<f32>) -> LightContribution {
    let ray = resolved_light_sample.world_position.xyz - (resolved_light_sample.world_position.w * ray_origin);
    let light_distance = length(ray);
    let wi = ray / light_distance;

    let cos_theta_light = saturate(dot(-wi, resolved_light_sample.world_normal));
    let light_distance_squared = light_distance * light_distance;

    var emission = select(1.0, cos_theta_light, resolved_light_sample.emission_cosine_exponent == 1.0);
    emission *= emission_cone_attenuation(dot(-wi, resolved_light_sample.emission_axis), resolved_light_sample.cone_cos_inner, resolved_light_sample.cone_cos_outer);

    var radiance = resolved_light_sample.radiance * (emission / light_distance_squared);

    // Attenuate directional lights by the view's atmosphere, if it has one.
    // Skips lights behind the surface being shaded, where the BRDF is zero.
    if resolved_light_sample.is_directional_light && atmosphere.outer_radius > 0.0 && dot(wi, origin_world_normal) > 0.0 {
        // Light samples are already spread across the sun, so they average to how much of it is above the horizon.
        // We pass the sun's size as 0 here, since passing its real size would count that twice.
        radiance *= directional_light_transmittance(atmosphere, atmosphere_transmittance_lut, atmosphere_transmittance_sampler, ray_origin, wi, 0.0);
    }

    let inverse_solid_angle_pdf = resolved_light_sample.inverse_pdf * (cos_theta_light / light_distance_squared);

    return LightContribution(radiance, resolved_light_sample.inverse_pdf, inverse_solid_angle_pdf, wi, resolved_light_sample.brdf_rays_can_hit);
}

const NO_EMISSION_CONE = -1.0;

fn emission_cone_attenuation(cos_theta: f32, cos_inner: f32, cos_outer: f32) -> f32 {
    if cos_outer <= NO_EMISSION_CONE { return 1.0; }

    let scale = 1.0 / max(cos_inner - cos_outer, 1e-4);
    let attenuation = saturate((cos_theta - cos_outer) * scale);
    return attenuation * attenuation;
}

fn trace_visibility(ray_origin: vec3<f32>, point: vec4<f32>, ray_flag: u32) -> f32 {
    var ray_direction = point.xyz;
    var ray_t_max = RAY_T_MAX;

    if point.w == 1.0 {
        let ray = ray_direction - ray_origin;
        let dist = length(ray);
        ray_direction = ray / dist;
        ray_t_max = dist - RAY_T_MIN;
    }

    if ray_t_max < RAY_T_MIN { return 0.0; }

    let ray_hit = trace_ray(ray_origin, ray_direction, RAY_T_MIN, ray_t_max, ray_flag | RAY_FLAG_TERMINATE_ON_FIRST_HIT);
    return f32(ray_hit.kind == RAY_QUERY_INTERSECTION_NONE);
}

fn trace_visibility_previous_frame(ray_origin: vec3<f32>, point: vec4<f32>) -> f32 {
    var ray_direction = point.xyz;
    var ray_t_max = RAY_T_MAX;

    if point.w == 1.0 {
        let ray = ray_direction - ray_origin;
        let dist = length(ray);
        ray_direction = ray / dist;
        ray_t_max = dist - RAY_T_MIN;
    }

    if ray_t_max < RAY_T_MIN { return 0.0; }

    let ray_hit = trace_ray_previous_frame(ray_origin, ray_direction, RAY_T_MIN, ray_t_max, RAY_FLAG_TERMINATE_ON_FIRST_HIT);
    return f32(ray_hit.kind == RAY_QUERY_INTERSECTION_NONE);
}

/// https://www.realtimerendering.com/raytracinggems/unofficial_RayTracingGems_v1.9.pdf#0004286901.INDD%3ASec22%3A297
fn triangle_barycentrics(seed: u32) -> vec3<f32> {
    var rng = seed;
    var barycentrics = rand_vec2f(&rng);
    if barycentrics.x + barycentrics.y > 1.0 { barycentrics = 1.0 - barycentrics; }
    return vec3(1.0 - barycentrics.x - barycentrics.y, barycentrics);
}
