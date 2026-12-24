import bevy_core_pipeline::tonemapping::tonemapping_luminance as luminance;
import bevy_pbr::render::utils::rand_f;
import bevy_render::maths::PI;
import package::scene::brdf::{brdf_eval_context, brdf_pdf, evaluate_and_sample_brdf, F_AB, total_hemispherical_reflectance};
import package::realtime::light_candidates::sample_light_ris;
import package::realtime::bindings::{Reservoir, constants, view};
import package::scene::sampling::{area_to_solid_angle_pdf, emissive_light_area_pdf, isinf, local_light_count, power_heuristic, trace_visibility, sample_environment_map_light};
import package::scene::bindings::{MIRROR_ROUGHNESS_THRESHOLD, RAY_T_MAX, RAY_T_MIN, resolve_ray_hit_full, ResolvedMaterial, ResolvedRayHitFull, trace_ray};
import package::realtime::world_cache_query::{get_cell_size, query_world_cache, WORLD_CACHE_CELL_LIFETIME};
import package::scene::ray_cone::{RayCone, ray_cone_apply_curvature, ray_cone_apply_roughness, ray_cone_from_camera, ray_cone_propagate};

@if(RESTIR)
import package::realtime::restir::{capture_x2, factor_out_x1_brdf, finish_initial_reservoir, generate_emissive_candidate, generate_environment_map_light_candidate, generate_nee_candidate, init_restir_path_state, resample_reconnection_candidate};
@if(DENOISER_GUIDE_BUFFERS)
import package::realtime::resolve_denoiser_guides::{is_delta_mirror, psr_bounce_reflectance, psr_chain_mirror, psr_chain_throughput, psr_record_environment_miss, psr_init, psr_record_hit};

enable wgpu_ray_query;

const CACHE_TERMINATION_MIN_SOLID_ANGLE = PI;

/// What tracing one path produced.
///
/// `radiance` is shaded straight into the pixel. With ReSTIR the reservoir additionally carries the
/// candidate chosen for reuse, and `radiance` holds the radiance that can not be reused.
/// Without ReSTIR there is no reservoir and `radiance` is the entire estimate.
struct InitialSamplingResult {
    @if(RESTIR) reservoir: Reservoir,
    radiance: vec3<f32>,
}

/// Path vertices use the following convention: x0 = camera, x1 = primary ray hit (the G-buffer
/// surface), x2 = first BRDF-sampled hit (the reconnection vertex).
struct PathState {
    ray_origin: vec3<f32>,
    normal: vec3<f32>,
    wo: vec3<f32>,
    material: ResolvedMaterial,
    /// Ray cone at the current vertex, used to filter textures.
    ray_cone: RayCone,
    /// Throughput past x1. With ReSTIR the brdf*cos at x1 is factored out of it, see x1_brdf.
    throughput_past_first_hit: vec3<f32>,
    /// Reconnection vertex x2, the first BRDF-sampled hit shared by every length >= 2 candidate
    @if(RESTIR) x2_position: vec3<f32>,
    @if(RESTIR) x2_normal: vec3<f32>,
    /// If false, candidates built on x2 are shaded directly into radiance instead of
    /// published to the reservoir
    @if(RESTIR) x2_reusable: bool,
    /// brdf*cos at x1 for the direction toward x2, applied at shade time
    @if(RESTIR) x1_brdf: vec3<f32>,
    /// Radiance shaded directly at this pixel
    radiance: vec3<f32>,
    @if(RESTIR) reservoir: Reservoir,
    @if(RESTIR) weight_sum: f32,
    @if(RESTIR) selected_target_function: f32,
}

fn new_path_state(world_position: vec3<f32>, world_normal: vec3<f32>, wo: vec3<f32>, material: ResolvedMaterial, ray_cone: RayCone) -> PathState {
    var path: PathState;
    path.ray_origin = world_position + (world_normal * RAY_T_MIN);
    path.normal = world_normal;
    path.wo = wo;
    path.material = material;
    path.ray_cone = ray_cone;
    path.throughput_past_first_hit = vec3(1.0);
    path.radiance = vec3(0.0);
    @if(RESTIR)
    init_restir_path_state(&path);
    return path;
}

fn generate_initial_path(world_position: vec3<f32>, world_normal: vec3<f32>, material: ResolvedMaterial, workgroup_id: vec2<u32>, pixel_id: vec2<u32>, rng: ptr<function, u32>) -> InitialSamplingResult {
    let wo = normalize(view.world_position - world_position);
    let primary_NdotV = max(dot(world_normal, wo), 0.0001);

    // The G-buffer holds no curvature, so the cone leaves x1 as if it were flat
    let camera_ray_cone = ray_cone_from_camera(view.clip_from_view, view.main_pass_viewport.w, view.mip_bias);
    let primary_ray_cone = ray_cone_propagate(camera_ray_cone, distance(view.world_position, world_position));

    var path = new_path_state(world_position, world_normal, wo, material, primary_ray_cone);

    @if(DENOISER_GUIDE_BUFFERS)
    var psr = psr_init(material);

    for (var bounce = 0u; bounce < constants.max_bounces; bounce++) {
        let NdotV = max(dot(path.normal, path.wo), 0.0001);
        let F_ab = F_AB(path.material.perceptual_roughness, NdotV);

        // Sample lights via NEE
        let di_samples = select(constants.secondary_local_light_samples, constants.primary_local_light_samples, bounce == 0u);
        @if(RESTIR)
        generate_nee_candidate(&path, F_ab, di_samples, workgroup_id, bounce, rng);
        @else
        let nee = sample_nee(&path, F_ab, di_samples, workgroup_id, bounce, rng);

        // Sample the BRDF and trace the next ray
        let next_bounce = evaluate_and_sample_brdf(path.wo, path.normal, path.material, F_ab, rng);
        let ray_cone = ray_cone_apply_roughness(path.ray_cone, path.material.roughness, next_bounce.diffuse_selected, bounce == 0u);

        // Do everything that needs the current path vertex before tracing the next bounce, so it doesn't have to be
        // kept in registers during traversal
        let p_nee = nee_probability(path.material);
        @if(DENOISER_GUIDE_BUFFERS)
        if psr.chained && !psr.finished && !next_bounce.diffuse_selected {
            psr_chain_throughput(pixel_id, psr_bounce_reflectance(path.wo, next_bounce.wi, path.normal, path.material, F_ab, isinf(next_bounce.pdf)));
        }
        @if(!RESTIR)
        path.radiance += trace_nee_shadow_ray(path.ray_origin, nee);
        if next_bounce.pdf == 0.0 { break; }

        path.throughput_past_first_hit *= next_bounce.throughput;
        @if(RESTIR)
        if bounce == 0u { factor_out_x1_brdf(&path, next_bounce.wi, F_ab); }

        // Trace the next bounce
        let ray = trace_ray(path.ray_origin, next_bounce.wi, RAY_T_MIN, RAY_T_MAX, RAY_FLAG_NONE);

        // Handle hitting the skybox
        if ray.kind == RAY_QUERY_INTERSECTION_NONE {
            @if(DENOISER_GUIDE_BUFFERS)
            if !psr.finished && !next_bounce.diffuse_selected {
                psr_record_environment_miss(pixel_id);
            }

            let environment_map_light_radiance = sample_environment_map_light(next_bounce.wi);
            @if(RESTIR)
            generate_environment_map_light_candidate(&path, next_bounce, environment_map_light_radiance, bounce, rng);
            @else
            path.radiance += path.throughput_past_first_hit * environment_map_light_radiance;

            break;
        }

        let ray_cone_at_hit = ray_cone_propagate(ray_cone, ray.t);
        let ray_hit = resolve_ray_hit_full(ray, -next_bounce.wi, ray_cone_at_hit.width);
        let p_brdf = next_bounce.pdf;

        // Update PSR state
        @if(DENOISER_GUIDE_BUFFERS)
        if !psr.finished {
            if next_bounce.diffuse_selected {
                // Took the non-specular lobe, so not a mirror reflection. Keep the guide-buffer defaults.
                psr.finished = true;
            } else {
                psr.reflection_length += ray.t;

                if psr.primary_has_delta_specular && is_delta_mirror(ray_hit.material) {
                    // Still in the mirror chain, fold this mirror's reflection into the chain.
                    psr = psr_chain_mirror(pixel_id, psr, ray_hit.world_normal);
                } else {
                    psr.finished = true;
                    psr_record_hit(pixel_id, psr, ray.instance_custom_data, ray.primitive_index, ray.barycentrics, ray_hit.world_normal, ray_hit.material);
                }
            }
        }

        // With ReSTIR, capture x2 (the first BRDF-sampled hit)
        @if(RESTIR)
        if bounce == 0u { capture_x2(&path, next_bounce, ray.t, ray_hit, world_position, material.perceptual_roughness, primary_NdotV); }

        // Emissive hits, MIS weighted against NEE
        if any(ray_hit.material.emissive > vec3(0.0)) && dot(ray_hit.world_normal, -next_bounce.wi) > 0.0 {
            let area_pdf = emissive_light_area_pdf(ray_hit, local_light_count());
            let emissive_mis_weight = emissive_hit_mis_weight(ray_hit, area_pdf, next_bounce.wi, p_brdf, p_nee, ray.t, di_samples);
            @if(RESTIR)
            generate_emissive_candidate(&path, ray_hit, area_pdf, emissive_mis_weight, bounce, rng);
            @else
            path.radiance += path.throughput_past_first_hit * ray_hit.material.emissive * emissive_mis_weight;
        }

        // Try terminating into the world cache
        if terminate_into_cache(&path, ray, ray_hit, -next_bounce.wi, p_brdf, bounce, rng) {
            break;
        }

        // Advance to the next vertex
        path.ray_origin = ray_hit.world_position + (ray_hit.geometric_world_normal * RAY_T_MIN);
        path.normal = ray_hit.world_normal;
        path.wo = -next_bounce.wi;
        path.material = ray_hit.material;
        path.ray_cone = ray_cone_apply_curvature(ray_cone_at_hit, next_bounce.wi, ray_hit.geometric_world_normal, ray_hit.curvature);

        // Russian roulette for early termination
        if bounce > 0u {
            // With ReSTIR, throughput_past_first_hit has the primary brdf*cos divided out (so it can be
            // re-applied at shade time), which inflates it. Multiply x1_brdf back in to get the true
            // energy-bounded path throughput, which is the correct quantity for the RR survival
            // probability. Without ReSTIR it already is that quantity.
            var full_throughput = path.throughput_past_first_hit;
            @if(RESTIR)
            full_throughput *= max(path.x1_brdf, vec3(0.0001));
            let rr = saturate(luminance(full_throughput));
            if rand_f(rng) >= rr { break; }
            path.throughput_past_first_hit /= rr;
        }
    }

    var result: InitialSamplingResult;
    result.radiance = path.radiance;
    @if(RESTIR)
    result.reservoir = finish_initial_reservoir(path);
    return result;
}

/// Probability of running NEE for lights that BRDF rays can also hit, proportional to how diffuse the
/// vertex is. On smooth metals BRDF samples find those lights well, so mostly skip NEE there to
/// increase performance. Perfect mirrors skip NEE entirely, since NEE can't sample their delta lobe.
/// Pure dielectrics always run NEE.
fn nee_probability(material: ResolvedMaterial) -> f32 {
    if material.roughness <= MIRROR_ROUGHNESS_THRESHOLD && material.metallic > 0.9999 { return 0.0; }
    return mix(1.0, material.perceptual_roughness, material.metallic);
}

/// NEE contribution before its shadow ray, and the light sample position to trace the shadow ray to
struct NeeSample {
    contribution: vec3<f32>,
    light_point: vec4<f32>,
}

/// NEE without ReSTIR. The shadow ray is traced later by `trace_nee_shadow_ray`.
fn sample_nee(
    path: ptr<function, PathState>,
    F_ab: vec2<f32>,
    di_samples: u32,
    workgroup_id: vec2<u32>,
    bounce: u32,
    rng: ptr<function, u32>,
) -> NeeSample {
    var out: NeeSample;
    out.contribution = vec3(0.0);
    out.light_point = vec4(0.0);

    let p_nee = nee_probability((*path).material);
    if p_nee == 0.0 { return out; }

    let brdf_ctx = brdf_eval_context((*path).wo, (*path).normal, (*path).material, F_ab);
    let di = sample_light_ris((*path).ray_origin, brdf_ctx, di_samples, workgroup_id, bounce, rng);
    if luminance(di.brdf_radiance) <= 0.0 { return out; }

    let p_keep = select(1.0, p_nee, di.brdf_rays_can_hit);
    if rand_f(rng) >= p_keep { return out; }
    if di.unbiased_contribution_weight <= 0.0 { return out; }

    var nee_mis_weight = 1.0;
    if di.brdf_rays_can_hit && di.inverse_solid_angle_pdf > 0.0 {
        let p_nee_strategy = (1.0 / di.inverse_solid_angle_pdf) * p_nee;
        let p_brdf_at_nee = brdf_pdf((*path).wo, di.wi, (*path).normal, (*path).material, F_ab);
        nee_mis_weight = power_heuristic(p_nee_strategy, p_brdf_at_nee);
    }

    out.contribution = (*path).throughput_past_first_hit * di.brdf_radiance * di.unbiased_contribution_weight * nee_mis_weight / p_keep;
    out.light_point = di.world_position;
    return out;
}

fn trace_nee_shadow_ray(ray_origin: vec3<f32>, nee: NeeSample) -> vec3<f32> {
    if all(nee.contribution == vec3(0.0)) { return vec3(0.0); }
    return nee.contribution * trace_visibility(ray_origin, nee.light_point, RAY_FLAG_NONE);
}

/// MIS weight of a BRDF ray hitting an emissive surface, against NEE
fn emissive_hit_mis_weight(ray_hit: ResolvedRayHitFull, area_pdf: f32, wi: vec3<f32>, p_brdf: f32, p_nee: f32, ray_t: f32, di_samples: u32) -> f32 {
    let NdotV_hit = max(dot(ray_hit.world_normal, -wi), 0.0001);
    let p_light = area_to_solid_angle_pdf(area_pdf, ray_t, NdotV_hit);
    return power_heuristic(p_brdf, p_light * p_nee * f32(di_samples));
}

fn terminate_into_cache(
    path: ptr<function, PathState>,
    ray: RayIntersection,
    ray_hit: ResolvedRayHitFull,
    wo: vec3<f32>,
    p_brdf: f32,
    bounce: u32,
    rng: ptr<function, u32>,
) -> bool {
    // Terminate the path if hitting the back face of a single-sided mesh
    if !ray.front_face && !ray_hit.double_sided { return true; }

    // Only terminate into the world cache when the bounce was from a wide-enough BRDF sample
    // because the cache is less noisy than continuing the path for rough surfaces,
    // but less accurate for smooth surfaces
    let lobe_solid_angle = 1.0 / p_brdf;
    let broad_enough_to_terminate = lobe_solid_angle >= CACHE_TERMINATION_MIN_SOLID_ANGLE;
    let forced_terminate = bounce == constants.max_bounces - 1u;
    if !(broad_enough_to_terminate || forced_terminate) { return false; }

    // Only use the cache when the ray cleared the cache cell (diagonal = sqrt(3) * cell_size). Short
    // rays land in a cell that may straddle occluders and leak light through corners.
    var rng_copy = *rng;
    let world_cache_cell_size = get_cell_size(ray_hit.world_position, view.world_position, &rng_copy);
    if ray.t <= sqrt(3.0) * world_cache_cell_size { return false; }

    let NdotV = max(dot(ray_hit.world_normal, wo), 0.0001);
    let F_ab = F_AB(ray_hit.material.perceptual_roughness, NdotV);
    let hit_reflectance = total_hemispherical_reflectance(ray_hit.material, F_ab);
    let cached_radiance = query_world_cache(ray_hit.world_position, ray_hit.geometric_world_normal, view.world_position, WORLD_CACHE_CELL_LIFETIME, rng);

    let cache_outgoing = (hit_reflectance / PI) * cached_radiance;
    let cache_L_at_reconnection = (*path).throughput_past_first_hit * cache_outgoing;

    @if(RESTIR) {
        resample_reconnection_candidate(path, cache_L_at_reconnection, rng);
    } @else {
        (*path).radiance += cache_L_at_reconnection;
    }

    return true;
}

