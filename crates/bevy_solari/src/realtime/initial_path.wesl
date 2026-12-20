import bevy_core_pipeline::tonemapping::tonemapping_luminance as luminance;
import bevy_pbr::render::utils::rand_f;
import bevy_render::maths::PI;
import bevy_render::utils::octahedral_encode;
import package::scene::brdf::{brdf_eval_context, brdf_pdf, evaluate_and_sample_brdf, evaluate_brdf, EvaluateAndSampleBrdfResult, F_AB};
import package::realtime::light_candidates::sample_light_ris;
import package::realtime::bindings::{empty_reservoir, Reservoir, constants, depth_buffer, gbuffer, view};
import package::realtime::gbuffer_utils::{gpixel_resolve, ResolvedGPixel};
import package::scene::sampling::{area_to_solid_angle_pdf, emissive_light_area_pdf, isinf, local_light_count, LightSample, NULL_LIGHT_ID, power_heuristic, trace_visibility, sample_environment_map_light};
import package::scene::bindings::{MIRROR_ROUGHNESS_THRESHOLD, RAY_T_MAX, RAY_T_MIN, resolve_ray_hit_full, ResolvedMaterial, ResolvedRayHitFull, trace_ray};
import package::realtime::world_cache_query::{get_cell_size, query_world_cache, WORLD_CACHE_CELL_LIFETIME};
import package::scene::ray_cone::{RayCone, ray_cone_apply_curvature, ray_cone_apply_roughness, ray_cone_from_camera, ray_cone_propagate};

@if(DLSS_RR_GUIDE_BUFFERS)
import package::realtime::resolve_dlss_rr_textures::{has_delta_specular_lobe, is_delta_mirror, psr_bounce_reflectance, psr_chain_mirror, psr_chain_throughput, psr_record_environment_miss, psr_init, psr_record_hit};

enable wgpu_ray_query;

const RECONNECTION_FOOTPRINT_KAPPA = 0.02;
const RECONNECTION_ROUGHNESS_MIN = 0.6;
const RECONNECTION_RELAX_DISTANCE = 1.0;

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
    @if(RESTIR) {
        path.x1_brdf = vec3(0.0);
        path.x2_position = vec3(0.0);
        path.x2_normal = vec3(0.0);
        path.x2_reusable = false;
        path.reservoir = empty_reservoir();
        path.reservoir.confidence_weight = 1.0;
        path.weight_sum = 0.0;
        path.selected_target_function = 0.0;
    }
    return path;
}

/// Reload x1 from the G-buffer, so that it isn't kept live through the path loop.
fn reload_x1(pixel_id: vec2<u32>) -> ResolvedGPixel {
    let depth = textureLoad(depth_buffer, pixel_id, 0);
    return gpixel_resolve(textureLoad(gbuffer, pixel_id, 0), depth, pixel_id, view.main_pass_viewport.zw, view.world_from_clip, view.world_position);
}

fn generate_initial_path(world_position: vec3<f32>, world_normal: vec3<f32>, material: ResolvedMaterial, workgroup_id: vec2<u32>, pixel_id: vec2<u32>, rng: ptr<function, u32>) -> InitialSamplingResult {
    let wo = normalize(view.world_position - world_position);
    let primary_NdotV = max(dot(world_normal, wo), 0.0001);
    let primary_F_ab = F_AB(material.perceptual_roughness, primary_NdotV);

    // The G-buffer holds no curvature, so the cone leaves x1 as if it were flat
    let camera_ray_cone = ray_cone_from_camera(view.clip_from_view, view.main_pass_viewport.w, view.mip_bias);
    let primary_ray_cone = ray_cone_propagate(camera_ray_cone, distance(view.world_position, world_position));

    var path = new_path_state(world_position, world_normal, wo, material, primary_ray_cone);

    @if(DLSS_RR_GUIDE_BUFFERS)
    var psr = psr_init(world_normal, material);
    // The mirror chain needs this at every bounce. The rest of x1 is reloaded from the G-buffer
    // when needed, so that it isn't kept live through the loop.
    @if(DLSS_RR_GUIDE_BUFFERS)
    let primary_surface_has_delta_specular = has_delta_specular_lobe(material);

    for (var bounce = 0u; bounce < constants.max_bounces; bounce++) {
        let NdotV = max(dot(path.normal, path.wo), 0.0001);
        let F_ab = F_AB(path.material.perceptual_roughness, NdotV);

        // Sample lights via NEE
        let di_samples = select(constants.secondary_local_light_samples, constants.primary_local_light_samples, bounce == 0u);
        let nee = shade_nee(&path, F_ab, di_samples, workgroup_id, bounce, rng);

        // Sample the BRDF and trace the next ray
        let next_bounce = evaluate_and_sample_brdf(path.wo, path.normal, path.material, F_ab, rng);
        let path_continues = next_bounce.pdf != 0.0;
        let ray_cone = ray_cone_apply_roughness(path.ray_cone, path.material.roughness, next_bounce.diffuse_selected, bounce == 0u);

        // Do everything that needs the current path vertex before tracing, so it doesn't have to be
        // kept in registers during traversal
        let p_nee = nee_probability(path.material);
        @if(DLSS_RR_GUIDE_BUFFERS)
        if path_continues && !psr.finished && !next_bounce.diffuse_selected && psr.chained {
            psr_chain_throughput(pixel_id, psr_bounce_reflectance(path.wo, next_bounce.wi, path.normal, path.material, F_ab, isinf(next_bounce.pdf)));
        }
        // Without ReSTIR, the throughput can be applied before tracing
        @if(!RESTIR)
        path.throughput_past_first_hit *= next_bounce.throughput;

        // Everything at this vertex is shaded, so the material, normal and wo are dead before any ray query
        if any(nee.contribution > vec3(0.0)) {
            path.radiance += nee.contribution * trace_visibility(path.ray_origin, nee.light_point, RAY_FLAG_NONE);
        }
        if !path_continues { break; }

        let ray = trace_ray(path.ray_origin, next_bounce.wi, RAY_T_MIN, RAY_T_MAX, RAY_FLAG_NONE);

        if ray.kind == RAY_QUERY_INTERSECTION_NONE {
            @if(DLSS_RR_GUIDE_BUFFERS)
            if !psr.finished && !next_bounce.diffuse_selected {
                psr_record_environment_miss(pixel_id);
            }

            let environment_map_light_radiance = sample_environment_map_light(next_bounce.wi);
            @if(RESTIR) {
                generate_environment_map_light_candidate(&path, next_bounce, environment_map_light_radiance, primary_F_ab, bounce, rng);
            } @else {
                path.radiance += path.throughput_past_first_hit * environment_map_light_radiance;
            }

            break;
        }

        let ray_cone_at_hit = ray_cone_propagate(ray_cone, ray.t);
        let ray_hit = resolve_ray_hit_full(ray, -next_bounce.wi, ray_cone_at_hit.width);
        let p_brdf = next_bounce.pdf;

        @if(DLSS_RR_GUIDE_BUFFERS)
        if !psr.finished {
            if next_bounce.diffuse_selected {
                // Took the non-specular lobe, so not a mirror reflection. Keep the guide-buffer defaults.
                psr.finished = true;
            } else {
                psr.reflection_length += ray.t;

                if primary_surface_has_delta_specular && is_delta_mirror(ray_hit.material) {
                    // Still in the mirror chain, fold this mirror's reflection into the chain.
                    psr = psr_chain_mirror(pixel_id, psr, ray_hit.world_normal);
                } else {
                    psr.finished = true;
                    psr_record_hit(pixel_id, psr, ray.instance_custom_data, ray.primitive_index, ray.barycentrics, ray_hit.world_normal, ray_hit.material);
                }
            }
        }

        // Capture x2, the first BRDF-sampled hit
        @if(RESTIR)
        if bounce == 0u {
            path.x2_position = ray_hit.world_position;
            path.x2_normal = ray_hit.world_normal;

            path.x1_brdf = evaluate_brdf(wo, next_bounce.wi, world_normal, material, primary_F_ab);

            path.x2_reusable = reconnection_reusable(ray.t, p_brdf, next_bounce.wi, next_bounce.diffuse_selected, ray_hit, world_position, material.perceptual_roughness, primary_NdotV);

            // The primary brdf*cos is applied at shade time, so divide it out of next_bounce.throughput
            // to leave 1/pdf (or 1/specular_weight for mirrors, avoiding the 1/INF = 0 that would kill
            // mirror GI).
            path.throughput_past_first_hit *= next_bounce.throughput / max(path.x1_brdf, vec3(0.0001));
        } else {
            // Later bounces keep the full brdf*cos/pdf for L_at_reconnection.
            path.throughput_past_first_hit *= next_bounce.throughput;
        }

        // Resample emissive hits
        if any(ray_hit.material.emissive > vec3(0.0)) && dot(ray_hit.world_normal, -next_bounce.wi) > 0.0 {
            generate_emissive_candidate(&path, ray_hit, next_bounce.wi, p_brdf, p_nee, ray.t, di_samples, bounce, rng);
        }

        // Try terminating into the world cache
        if terminate_into_cache(&path, ray, ray_hit, p_brdf, bounce, rng) {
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
    @if(RESTIR) {
        if path.selected_target_function > 0.0 {
            path.reservoir.unbiased_contribution_weight = path.weight_sum / path.selected_target_function;
        }
        result.reservoir = path.reservoir;
    }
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

/// NEE at the current vertex with everything but visibility applied. Without ReSTIR the caller traces
/// visibility after the vertex is fully shaded. With ReSTIR the candidate is resampled here as before.
struct NeeShade {
    contribution: vec3<f32>,
    light_point: vec4<f32>,
}

fn shade_nee(
    path: ptr<function, PathState>,
    F_ab: vec2<f32>,
    di_samples: u32,
    workgroup_id: vec2<u32>,
    bounce: u32,
    rng: ptr<function, u32>,
) -> NeeShade {
    var out: NeeShade;
    out.contribution = vec3(0.0);
    out.light_point = vec4(0.0);
    @if(RESTIR) {
        generate_nee_candidate(path, F_ab, di_samples, workgroup_id, bounce, rng);
    } @else {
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
    }
    return out;
}

fn generate_nee_candidate(
    path: ptr<function, PathState>,
    F_ab: vec2<f32>,
    di_samples: u32,
    workgroup_id: vec2<u32>,
    bounce: u32,
    rng: ptr<function, u32>,
) {
    let p_nee = nee_probability((*path).material);
    if p_nee == 0.0 { return; }

    let brdf_ctx = brdf_eval_context((*path).wo, (*path).normal, (*path).material, F_ab);
    var di = sample_light_ris((*path).ray_origin, brdf_ctx, di_samples, workgroup_id, bounce, rng);
    let di_target_function = luminance(di.brdf_radiance);
    if di_target_function <= 0.0 { return; }

    // Only skip lights that can also be sampled by BRDF rays. NEE is the only way to find analytic lights like
    // the sun, so skipping them would add a ton of variance.
    let p_keep = select(1.0, p_nee, di.brdf_rays_can_hit);
    if rand_f(rng) >= p_keep { return; }

    // Trace visibility
    di.unbiased_contribution_weight *= trace_visibility((*path).ray_origin, di.world_position, RAY_FLAG_NONE);
    if di.unbiased_contribution_weight <= 0.0 { return; }

    // MIS against the BRDF strategy. RIS over N candidates makes the effective NEE pdf at the
    // winner roughly N * light_pdf(winner), which inverse_solid_angle_pdf already sums over the
    // candidates, so scale by p_nee for the stochastic gate.
    var nee_mis_weight = 1.0;
    if di.brdf_rays_can_hit && di.inverse_solid_angle_pdf > 0.0 {
        let p_nee_strategy = (1.0 / di.inverse_solid_angle_pdf) * p_nee;
        let p_brdf_at_nee = brdf_pdf((*path).wo, di.wi, (*path).normal, (*path).material, F_ab);
        nee_mis_weight = power_heuristic(p_nee_strategy, p_brdf_at_nee);
    }

    if bounce == 0u {
        @if(RESTIR) {
            // Bounce 0: Candidate is the light sample, stored by reference and re-resolved each frame
            // nee_mis_weight goes into the target function since it gets recomputed per-pixel during reuse
            let target_function = di_target_function * nee_mis_weight;
            let resampling_weight = target_function * di.unbiased_contribution_weight / p_keep;

            (*path).weight_sum += resampling_weight;
            if rand_f(rng) * (*path).weight_sum < resampling_weight {
                (*path).reservoir.light_sample = di.light_sample;
                (*path).selected_target_function = target_function;
            }
        } @else {
            (*path).radiance += di.brdf_radiance * di.unbiased_contribution_weight * nee_mis_weight / p_keep;
        }
    } else {
        // Deeper bounces: Candidate is the reconnection radiance at x2
        let L_at_reconnection = (*path).throughput_past_first_hit * di.brdf_radiance * di.unbiased_contribution_weight * nee_mis_weight / p_keep;

        @if(RESTIR) {
            resample_reconnection_candidate(path, L_at_reconnection, rng);
        } @else {
            (*path).radiance += L_at_reconnection;
        }
    }
}

fn generate_emissive_candidate(
    path: ptr<function, PathState>,
    ray_hit: ResolvedRayHitFull,
    wi: vec3<f32>,
    p_brdf: f32,
    p_nee: f32,
    ray_t: f32,
    di_samples: u32,
    bounce: u32,
    rng: ptr<function, u32>,
) {
    let NdotV_hit = max(dot(ray_hit.world_normal, -wi), 0.0001);
    let area_pdf = emissive_light_area_pdf(ray_hit, local_light_count());
    let p_light = area_to_solid_angle_pdf(area_pdf, ray_t, NdotV_hit);
    let emissive_mis_weight = power_heuristic(p_brdf, p_light * p_nee * f32(di_samples));

    @if(RESTIR) {
        if !(*path).x2_reusable {
            // x1 -> x2 not reuse-safe (mirror/sharp lobe or failed gate): shade directly at this pixel
            // instead of publishing, since a reuse shift would waste it or make a firefly. Mirror lobes
            // always land here (p_brdf = INF, footprint 0), where emissive_mis_weight is 1.
            (*path).radiance += (*path).x1_brdf * (*path).throughput_past_first_hit * ray_hit.material.emissive * emissive_mis_weight;
        } else if bounce == 0u {
            // Bounce 0: Candidate is the emissive hit
            let target_function = luminance((*path).x1_brdf * ray_hit.material.emissive) * emissive_mis_weight;
            let resampling_weight = luminance((*path).x1_brdf * (*path).throughput_past_first_hit * ray_hit.material.emissive) * emissive_mis_weight;

            (*path).weight_sum += resampling_weight;
            if rand_f(rng) * (*path).weight_sum < resampling_weight {
                (*path).reservoir.light_sample = LightSample(NULL_LIGHT_ID, bitcast<u32>(area_pdf));
                (*path).reservoir.sample_point_world_position = (*path).x2_position;
                (*path).reservoir.sample_point_world_normal = octahedral_encode((*path).x2_normal);
                (*path).reservoir.radiance = ray_hit.material.emissive;
                (*path).selected_target_function = target_function;
            }
        } else {
            // Deeper bounces: Candidate is the reconnection radiance at x2
            let emissive_L_at_reconnection = (*path).throughput_past_first_hit * ray_hit.material.emissive * emissive_mis_weight;
            resample_reconnection_candidate(path, emissive_L_at_reconnection, rng);
        }
    } @else {
        (*path).radiance += (*path).throughput_past_first_hit * ray_hit.material.emissive * emissive_mis_weight;
    }
}

@if(RESTIR)
fn generate_environment_map_light_candidate(
    path: ptr<function, PathState>,
    next_bounce: EvaluateAndSampleBrdfResult,
    environment_map_light_radiance: vec3<f32>,
    primary_F_ab: vec2<f32>,
    bounce: u32,
    rng: ptr<function, u32>,
) {
    if all(environment_map_light_radiance == vec3(0.0)) { return; }

    if bounce == 0u {
        // Bounce 0: Candidate is the sky direction
        if !x1_lobe_reusable(next_bounce.pdf, next_bounce.diffuse_selected, (*path).material.perceptual_roughness) {
            (*path).radiance += next_bounce.throughput * environment_map_light_radiance;
            return;
        }

        // Publish the candidate as a point RAY_T_MAX along wi.
        // Neighbors see almost the same direction, and the reconnection jacobian evaluates to ~1.
        //
        // TODO: Once the environment map light is a proper LightSource that we sample during NEE,
        // store this as a LightSample instead.
        let x1_brdf = evaluate_brdf((*path).wo, next_bounce.wi, (*path).normal, (*path).material, primary_F_ab);
        let target_function = luminance(x1_brdf * environment_map_light_radiance);
        let resampling_weight = luminance(next_bounce.throughput * environment_map_light_radiance);

        (*path).weight_sum += resampling_weight;
        if rand_f(rng) * (*path).weight_sum < resampling_weight {
            (*path).reservoir.light_sample = LightSample(NULL_LIGHT_ID, 0u);
            (*path).reservoir.sample_point_world_position = (*path).ray_origin + next_bounce.wi * RAY_T_MAX;
            (*path).reservoir.sample_point_world_normal = octahedral_encode(-next_bounce.wi);
            (*path).reservoir.radiance = environment_map_light_radiance;
            (*path).selected_target_function = target_function;
        }
    } else {
        // Deeper bounces: Candidate is the reconnection radiance at x2
        let L_at_reconnection = (*path).throughput_past_first_hit * next_bounce.throughput * environment_map_light_radiance;
        resample_reconnection_candidate(path, L_at_reconnection, rng);
    }
}

fn terminate_into_cache(
    path: ptr<function, PathState>,
    ray: RayIntersection,
    ray_hit: ResolvedRayHitFull,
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

    let cached_radiance = query_world_cache(ray_hit.world_position, ray_hit.geometric_world_normal, view.world_position, WORLD_CACHE_CELL_LIFETIME, rng);

    let cache_outgoing = (ray_hit.material.base_color / PI) * cached_radiance;
    let cache_L_at_reconnection = (*path).throughput_past_first_hit * cache_outgoing;

    @if(RESTIR) {
        resample_reconnection_candidate(path, cache_L_at_reconnection, rng);
    } @else {
        (*path).radiance += cache_L_at_reconnection;
    }

    return true;
}

/// Resample radiance arriving at x1 through the reconnection vertex x2. `L_at_reconnection` excludes the
/// brdf*cos at x1, which is re-applied at shade time from whichever pixel ends up reusing the candidate.
@if(RESTIR)
fn resample_reconnection_candidate(path: ptr<function, PathState>, L_at_reconnection: vec3<f32>, rng: ptr<function, u32>) {
    if !(*path).x2_reusable {
        // x1 -> x2 not reuse-safe: shade directly at this pixel instead of publishing.
        (*path).radiance += (*path).x1_brdf * L_at_reconnection;
        return;
    }

    let target_function = luminance((*path).x1_brdf * L_at_reconnection);
    let resampling_weight = target_function;

    (*path).weight_sum += resampling_weight;
    if rand_f(rng) * (*path).weight_sum < resampling_weight {
        (*path).reservoir.light_sample = LightSample(NULL_LIGHT_ID, 0u);
        (*path).reservoir.sample_point_world_position = (*path).x2_position;
        (*path).reservoir.sample_point_world_normal = octahedral_encode((*path).x2_normal);
        (*path).reservoir.radiance = L_at_reconnection;
        (*path).selected_target_function = target_function;
    }
}

/// ReSTIR PT Enhanced: Algorithmic Advances for Faster and More Robust ReSTIR Path Tracing
/// Section 4 (sorta)
/// https://research.nvidia.com/labs/rtr/publication/lin2026restirptenhanced/lin2026restirptenhanced.pdf
@if(RESTIR)
fn reconnection_reusable(ray_t: f32, p_brdf: f32, wi: vec3<f32>, diffuse_selected: bool, ray_hit: ResolvedRayHitFull, world_position: vec3<f32>, x1_perceptual_roughness: f32, primary_NdotV: f32) -> bool {
    // ray_footprint = t^2 / (p_brdf * cos_x2) is the area a sample represents at x2. It goes to 0 for
    // mirror lobes (p_brdf = INF) and shrinks for sharp lobes or short segments. Compared against a
    // uniform 1/(4*PI) primary footprint, so the test trades roughness against distance.
    let cos_x2 = max(dot(ray_hit.world_normal, -wi), 0.0001);
    let ray_footprint = (ray_t * ray_t) / (p_brdf * cos_x2);
    let primary_dist = length(view.world_position - world_position);
    let primary_footprint = 4.0 * PI * primary_dist * primary_dist / primary_NdotV;
    let footprint_ok = ray_footprint >= (RECONNECTION_FOOTPRINT_KAPPA / 100.0) * primary_footprint;

    let x1_lobe_ok = x1_lobe_reusable(p_brdf, diffuse_selected, x1_perceptual_roughness);

    // Guard at x2. A sharp reflector there makes the stored radiance view-dependent and wrong to
    // reuse from a neighbor's direction. The roughness floor relaxes with segment length: a distant
    // glossy x2 is seen by neighbors from nearly the same direction, so the view-dependence washes out.
    // Diffuse, rough, and emissive vertices are always reuse-safe.
    let x2_is_light = any(ray_hit.material.emissive > vec3(0.0));
    let x2_roughness = mix(1.0, ray_hit.material.perceptual_roughness, ray_hit.material.metallic);
    let x2_roughness_floor = RECONNECTION_ROUGHNESS_MIN * saturate(RECONNECTION_RELAX_DISTANCE / ray_t);
    let x2_end_ok = x2_is_light || x2_roughness >= x2_roughness_floor;

    return footprint_ok && x1_lobe_ok && x2_end_ok;
}

/// Whether the lobe sampled at x1 is wide enough for its candidates to be reused by neighbors.
@if(RESTIR)
fn x1_lobe_reusable(p_brdf: f32, diffuse_selected: bool, x1_perceptual_roughness: f32) -> bool {
    return !isinf(p_brdf) && (diffuse_selected || x1_perceptual_roughness >= RECONNECTION_ROUGHNESS_MIN);
}
