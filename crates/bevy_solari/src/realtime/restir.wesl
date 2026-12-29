//! https://intro-to-restir.cwyman.org/presentations/2023ReSTIR_Course_Notes.pdf

import bevy_core_pipeline::tonemapping::tonemapping_luminance as luminance;
import bevy_pbr::render::utils::{rand_f, rand_u, sample_disk};
import bevy_render::maths::PI;
import bevy_render::utils::{octahedral_decode, octahedral_encode};
import package::scene::brdf::{brdf_eval_context, brdf_pdf, evaluate_brdf, EvaluateAndSampleBrdfResult, F_AB};
import package::realtime::gbuffer_utils::{gpixel_resolve, permute_pixel, pixel_dissimilar};
import package::realtime::light_candidates::sample_light_ris;
import package::realtime::bindings::{depth_buffer, empty_reservoir, gbuffer, load_motion_vector, previous_depth_buffer, previous_gbuffer, previous_view, reservoirs_a, reservoirs_b, Reservoir, constants, view};
import package::realtime::initial_path::{nee_probability, PathState};
import package::scene::sampling::{area_to_solid_angle_pdf, balance_heuristic, calculate_resolved_light_contribution, isinf, isnan, LightSample, local_light_count, NULL_LIGHT_ID, power_heuristic, resolve_light_sample, ResolvedLightSample, trace_visibility, trace_visibility_previous_frame};
import package::scene::bindings::{light_sources, LIGHT_NOT_PRESENT_THIS_FRAME, previous_frame_light_id_translations, RAY_T_MAX, RAY_T_MIN, ResolvedMaterial, ResolvedRayHitFull};

enable wgpu_ray_query;

const RECONNECTION_FOOTPRINT_KAPPA = 0.02;
const RECONNECTION_ROUGHNESS_MIN = 0.6;
const RECONNECTION_RELAX_DISTANCE = 1.0;

const SPATIAL_REUSE_RADIUS_PIXELS = 30.0;

fn init_restir_path_state(path: ptr<function, PathState>) {
    (*path).x1_brdf = vec3(0.0);
    (*path).x2_position = vec3(0.0);
    (*path).x2_normal = vec3(0.0);
    (*path).x2_reusable = false;
    (*path).reservoir = empty_reservoir();
    (*path).reservoir.confidence_weight = 1.0;
    (*path).weight_sum = 0.0;
    (*path).selected_target_function = 0.0;
}

/// Bounce 0 only. Splits the throughput (brdf*cos/pdf) into two parts: brdf*cos goes in x1_brdf, and 1/pdf stays in
/// throughput_past_first_hit. That way, when another pixel reuses the path, it can replace x1_brdf with its own.
fn factor_out_x1_brdf(path: ptr<function, PathState>, next_bounce: EvaluateAndSampleBrdfResult) {
    if isinf(next_bounce.pdf) {
        // Mirrors have an infinite pdf, so we can't split the throughput. Keep all of it in x1_brdf.
        // This is ok because mirror paths never go in the reservoir, so no other pixel needs to swap in its own brdf.
        (*path).x1_brdf = next_bounce.throughput;
        (*path).throughput_past_first_hit = vec3(1.0);
    } else {
        (*path).x1_brdf = next_bounce.throughput * next_bounce.pdf;
        (*path).throughput_past_first_hit = vec3(1.0 / next_bounce.pdf);
    }
}

/// Bounce 0 only
fn capture_x2(
    path: ptr<function, PathState>,
    next_bounce: EvaluateAndSampleBrdfResult,
    ray_t: f32,
    ray_hit: ResolvedRayHitFull,
    world_position: vec3<f32>,
    x1_perceptual_roughness: f32,
    primary_NdotV: f32,
) {
    (*path).x2_position = ray_hit.world_position;
    (*path).x2_normal = ray_hit.geometric_world_normal;
    (*path).x2_reusable = reconnection_reusable(ray_t, next_bounce.pdf, next_bounce.wi, next_bounce.diffuse_selected, ray_hit, world_position, x1_perceptual_roughness, primary_NdotV);
}

fn finish_initial_reservoir(path: PathState) -> Reservoir {
    var reservoir = path.reservoir;
    if path.selected_target_function > 0.0 {
        reservoir.unbiased_contribution_weight = path.weight_sum / path.selected_target_function;
    }
    return reservoir;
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
        // Bounce 0: Candidate is the light sample, stored by reference and re-resolved each frame
        // nee_mis_weight goes into the target function since it gets recomputed per-pixel during reuse
        let target_function = di_target_function * nee_mis_weight;
        let resampling_weight = target_function * di.unbiased_contribution_weight / p_keep;

        (*path).weight_sum += resampling_weight;
        if rand_f(rng) * (*path).weight_sum < resampling_weight {
            (*path).reservoir.light_sample = di.light_sample;
            (*path).selected_target_function = target_function;
        }
    } else {
        // Deeper bounces: Candidate is the reconnection radiance at x2
        let L_at_reconnection = (*path).throughput_past_first_hit * di.brdf_radiance * di.unbiased_contribution_weight * nee_mis_weight / p_keep;
        resample_reconnection_candidate(path, L_at_reconnection, rng);
    }
}

fn generate_environment_map_light_candidate(
    path: ptr<function, PathState>,
    next_bounce: EvaluateAndSampleBrdfResult,
    environment_map_light_radiance: vec3<f32>,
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
        let target_function = luminance((*path).x1_brdf * environment_map_light_radiance);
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
        let L_at_reconnection = (*path).throughput_past_first_hit * environment_map_light_radiance;
        resample_reconnection_candidate(path, L_at_reconnection, rng);
    }
}

fn generate_emissive_candidate(
    path: ptr<function, PathState>,
    ray_hit: ResolvedRayHitFull,
    area_pdf: f32,
    emissive_mis_weight: f32,
    bounce: u32,
    rng: ptr<function, u32>,
) {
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
}

/// Resample radiance arriving at x1 through the reconnection vertex x2. `L_at_reconnection` excludes the
/// brdf*cos at x1, which is re-applied at shade time from whichever pixel ends up reusing the candidate.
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
fn reconnection_reusable(ray_t: f32, p_brdf: f32, wi: vec3<f32>, diffuse_selected: bool, ray_hit: ResolvedRayHitFull, world_position: vec3<f32>, x1_perceptual_roughness: f32, primary_NdotV: f32) -> bool {
    // ray_footprint = t^2 / (p_brdf * cos_x2) is the area a sample represents at x2. It goes to 0 for
    // mirror lobes (p_brdf = INF) and shrinks for sharp lobes or short segments. Compared against a
    // uniform 1/(4*PI) primary footprint, so the test trades roughness against distance.
    let cos_x2 = max(dot(ray_hit.geometric_world_normal, -wi), 0.0001);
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
fn x1_lobe_reusable(p_brdf: f32, diffuse_selected: bool, x1_perceptual_roughness: f32) -> bool {
    return !isinf(p_brdf) && (diffuse_selected || x1_perceptual_roughness >= RECONNECTION_ROUGHNESS_MIN);
}

fn load_temporal_reservoir(pixel_id: vec2<u32>, depth: f32, world_position: vec3<f32>, world_normal: vec3<f32>, previous_camera_world_position: vec3<f32>) -> NeighborInfo {
    if bool(constants.reset) {
        return NeighborInfo(empty_reservoir(), vec3(0.0), vec3(0.0), empty_material());
    }

    let motion_vector = load_motion_vector(pixel_id);
    let temporal_pixel_id_float = round(vec2<f32>(pixel_id) - (motion_vector * view.main_pass_viewport.zw));

    // If reprojection lands off-screen, fall back to this pixel's own previous reservoir rather than
    // dropping history. The dissimilarity check below still validates the surface, and a same-pixel
    // guess that passes it beats restarting from a confidence-1 reservoir at the screen edge.
    var point_temporal_pixel_id = pixel_id;
    if all(temporal_pixel_id_float >= vec2(0.0)) && all(temporal_pixel_id_float < view.main_pass_viewport.zw) {
        point_temporal_pixel_id = vec2<u32>(temporal_pixel_id_float);
    }

    var permute_rng = constants.frame_rng;
    let permuted_temporal_pixel_id = permute_pixel(point_temporal_pixel_id, rand_u(&permute_rng), view.main_pass_viewport.zw);

    // Check if the pixel features have changed heavily between the current and previous frame
    let temporal_depth = textureLoad(previous_depth_buffer, permuted_temporal_pixel_id, 0);
    let temporal_surface = gpixel_resolve(textureLoad(previous_gbuffer, permuted_temporal_pixel_id, 0), temporal_depth, permuted_temporal_pixel_id, view.main_pass_viewport.zw, previous_view.world_from_clip, previous_camera_world_position);
    if pixel_dissimilar(depth, world_position, temporal_surface.world_position, world_normal, temporal_surface.world_normal, view) {
        return NeighborInfo(empty_reservoir(), vec3(0.0), vec3(0.0), empty_material());
    }

    let temporal_pixel_index = permuted_temporal_pixel_id.x + permuted_temporal_pixel_id.y * u32(view.main_pass_viewport.z);
    var temporal = NeighborInfo(reservoirs_a[temporal_pixel_index], temporal_surface.world_position, temporal_surface.world_normal, temporal_surface.material);

    // Check if the light selected in the previous frame no longer exists in the current frame (e.g. entity despawned)
    if temporal.reservoir.light_sample.light_id != NULL_LIGHT_ID {
        let previous_light_id = temporal.reservoir.light_sample.light_id >> 16u;
        let triangle_id = temporal.reservoir.light_sample.light_id & 0xFFFFu;
        let light_id = previous_frame_light_id_translations[previous_light_id];
        if light_id == LIGHT_NOT_PRESENT_THIS_FRAME {
            return NeighborInfo(empty_reservoir(), vec3(0.0), vec3(0.0), empty_material());
        }
        temporal.reservoir.light_sample.light_id = (light_id << 16u) | triangle_id;
    }

    temporal.reservoir.confidence_weight = min(temporal.reservoir.confidence_weight, constants.confidence_weight_cap);

    return temporal;
}

fn load_spatial_reservoir(pixel_id: vec2<u32>, depth: f32, world_position: vec3<f32>, world_normal: vec3<f32>, rng: ptr<function, u32>) -> NeighborInfo {
    for (var i = 0u; i < 5u; i++) {
        let spatial_pixel_id = get_neighbor_pixel_id(pixel_id, SPATIAL_REUSE_RADIUS_PIXELS, rng);

        if all(spatial_pixel_id == pixel_id) {
            continue;
        }

        let spatial_depth = textureLoad(depth_buffer, spatial_pixel_id, 0);
        let spatial_surface = gpixel_resolve(textureLoad(gbuffer, spatial_pixel_id, 0), spatial_depth, spatial_pixel_id, view.main_pass_viewport.zw, view.world_from_clip, view.world_position);
        if pixel_dissimilar(depth, world_position, spatial_surface.world_position, world_normal, spatial_surface.world_normal, view) {
            continue;
        }

        let spatial_pixel_index = spatial_pixel_id.x + spatial_pixel_id.y * u32(view.main_pass_viewport.z);
        return NeighborInfo(reservoirs_b[spatial_pixel_index], spatial_surface.world_position, spatial_surface.world_normal, spatial_surface.material);
    }

    return NeighborInfo(empty_reservoir(), world_position, world_normal, empty_material());
}

fn get_neighbor_pixel_id(center_pixel_id: vec2<u32>, search_radius: f32, rng: ptr<function, u32>) -> vec2<u32> {
    var spatial_id = vec2<f32>(center_pixel_id) + sample_disk(search_radius, rng);
    spatial_id = clamp(spatial_id, vec2(0.0), view.main_pass_viewport.zw - 1.0);
    return vec2<u32>(spatial_id);
}

struct NeighborInfo {
    reservoir: Reservoir,
    world_position: vec3<f32>,
    world_normal: vec3<f32>,
    material: ResolvedMaterial,
}

fn empty_material() -> ResolvedMaterial {
    return ResolvedMaterial(vec3(0.0), vec3(0.0), 0.0, 0.0, 0.0, 0.0, false);
}

fn jacobian(
    new_world_position: vec3<f32>,
    original_world_position: vec3<f32>,
    sample_point_world_position: vec3<f32>,
    sample_point_world_normal: vec3<f32>,
) -> f32 {
    let r = new_world_position - sample_point_world_position;
    let q = original_world_position - sample_point_world_position;
    let rl = length(r);
    let ql = length(q);
    let phi_r = saturate(dot(r / rl, sample_point_world_normal));
    let phi_q = saturate(dot(q / ql, sample_point_world_normal));
    let jacobian = (phi_r * ql * ql) / (phi_q * rl * rl);
    return select(jacobian, 0.0, isinf(jacobian) || isnan(jacobian));
}

struct ReservoirMergeResult {
    merged_reservoir: Reservoir,
    selected_sample_brdf_radiance: vec3<f32>,
}

fn merge_reservoirs(
    canonical_reservoir: Reservoir,
    canonical_world_position: vec3<f32>,
    canonical_world_normal: vec3<f32>,
    canonical_material: ResolvedMaterial,
    other_reservoir: Reservoir,
    other_world_position: vec3<f32>,
    other_world_normal: vec3<f32>,
    other_material: ResolvedMaterial,
    other_view_position: vec3<f32>,
    rng: ptr<function, u32>,
) -> ReservoirMergeResult {
    var canonical_resolved: ResolvedLightSample;
    if canonical_reservoir.light_sample.light_id != NULL_LIGHT_ID {
        canonical_resolved = resolve_light_sample(canonical_reservoir.light_sample, light_sources[canonical_reservoir.light_sample.light_id >> 16u]);
    }

    let canonical_wo = normalize(view.world_position - canonical_world_position);
    let canonical_NdotV = max(dot(canonical_world_normal, canonical_wo), 0.0001);
    let canonical_F_ab = F_AB(canonical_material.perceptual_roughness, canonical_NdotV);
    let canonical_sample_at_canonical = reservoir_contribution(canonical_reservoir, canonical_resolved, canonical_world_position, canonical_world_normal, canonical_wo, canonical_material, canonical_F_ab);

    // Skip resampling empty reservoirs
    if other_reservoir.confidence_weight == 0.0 {
        return ReservoirMergeResult(canonical_reservoir, canonical_sample_at_canonical.brdf_radiance);
    }

    var other_resolved: ResolvedLightSample;
    if other_reservoir.light_sample.light_id != NULL_LIGHT_ID {
        other_resolved = resolve_light_sample(other_reservoir.light_sample, light_sources[other_reservoir.light_sample.light_id >> 16u]);
    }
    let other_wo = normalize(other_view_position - other_world_position);
    let other_NdotV = max(dot(other_world_normal, other_wo), 0.0001);
    let other_F_ab = F_AB(other_material.perceptual_roughness, other_NdotV);

    // Contributions for resampling and MIS
    var other_sample_at_canonical = reservoir_contribution(other_reservoir, other_resolved, canonical_world_position, canonical_world_normal, canonical_wo, canonical_material, canonical_F_ab);
    var canonical_sample_at_other = reservoir_contribution(canonical_reservoir, canonical_resolved, other_world_position, other_world_normal, other_wo, other_material, other_F_ab);
    let other_sample_at_other = reservoir_contribution(other_reservoir, other_resolved, other_world_position, other_world_normal, other_wo, other_material, other_F_ab);

    // Jacobians for resampling and MIS. Light samples don't need a reprojection jacobian,
    // since calculate_resolved_light_contribution already accounts for the shading point's geometry.
    var other_sample_at_canonical_jacobian = 1.0;
    if other_reservoir.light_sample.light_id == NULL_LIGHT_ID {
        other_sample_at_canonical_jacobian = jacobian(
            canonical_world_position,
            other_world_position,
            other_reservoir.sample_point_world_position,
            octahedral_decode(other_reservoir.sample_point_world_normal)
        );
    }
    var canonical_sample_at_other_jacobian = 1.0;
    if canonical_reservoir.light_sample.light_id == NULL_LIGHT_ID {
        canonical_sample_at_other_jacobian = jacobian(
            other_world_position,
            canonical_world_position,
            canonical_reservoir.sample_point_world_position,
            octahedral_decode(canonical_reservoir.sample_point_world_normal)
        );
    }

    // Don't merge samples with huge jacobians, as it explodes the variance
    if other_sample_at_canonical_jacobian < 0.125 || other_sample_at_canonical_jacobian > 8.0 {
        other_sample_at_canonical_jacobian = 0.0;
    }
    if canonical_sample_at_other_jacobian < 0.125 || canonical_sample_at_other_jacobian > 8.0 {
        canonical_sample_at_other_jacobian = 0.0;
    }

    // Visibility for the cross-domain targets
    if other_sample_at_canonical.target_function > 0.0 && other_sample_at_canonical_jacobian > 0.0 {
        let visibility = trace_visibility(canonical_world_position + canonical_world_normal * RAY_T_MIN, other_sample_at_canonical.sample_world_position, RAY_FLAG_NONE);
        other_sample_at_canonical.target_function *= visibility;
    }
    if canonical_sample_at_other.target_function > 0.0 && canonical_sample_at_other_jacobian > 0.0 {
        @if(SPATIAL_MERGE)
        let visibility = trace_visibility(other_world_position + other_world_normal * RAY_T_MIN, canonical_sample_at_other.sample_world_position, RAY_FLAG_NONE);
        @else
        let visibility = trace_visibility_previous_frame(other_world_position + other_world_normal * RAY_T_MIN, canonical_sample_at_other.sample_world_position);
        canonical_sample_at_other.target_function *= visibility;
    }

    // Defensive balance heuristic MIS (for spatial reuse only)
    let total_confidence_weight = canonical_reservoir.confidence_weight + other_reservoir.confidence_weight;
    var defensive_t_c = 0.0;
    @if(SPATIAL_MERGE)
    defensive_t_c = select(1.0, canonical_reservoir.confidence_weight / total_confidence_weight, total_confidence_weight > 0.0);

    // Resampling weight for canonical sample
    let canonical_balance_mis_weight = balance_heuristic(
        canonical_reservoir.confidence_weight * canonical_sample_at_canonical.target_function,
        other_reservoir.confidence_weight * canonical_sample_at_other.target_function * canonical_sample_at_other_jacobian,
    );
    let canonical_sample_mis_weight = mix(canonical_balance_mis_weight, 1.0, defensive_t_c);
    let canonical_sample_resampling_weight = canonical_sample_mis_weight * canonical_sample_at_canonical.target_function * canonical_reservoir.unbiased_contribution_weight;

    // Resampling weight for other sample
    let other_balance_mis_weight = balance_heuristic(
        other_reservoir.confidence_weight * other_sample_at_other.target_function,
        canonical_reservoir.confidence_weight * other_sample_at_canonical.target_function * other_sample_at_canonical_jacobian,
    );
    let other_sample_mis_weight = mix(other_balance_mis_weight, 0.0, defensive_t_c);
    let other_sample_resampling_weight = other_sample_mis_weight * other_sample_at_canonical.target_function * other_reservoir.unbiased_contribution_weight * other_sample_at_canonical_jacobian;

    // Perform resampling
    var combined_reservoir = empty_reservoir();
    combined_reservoir.confidence_weight = canonical_reservoir.confidence_weight + other_reservoir.confidence_weight;
    let weight_sum = canonical_sample_resampling_weight + other_sample_resampling_weight;

    if rand_f(rng) * weight_sum < other_sample_resampling_weight {
        combined_reservoir.sample_point_world_position = other_reservoir.sample_point_world_position;
        combined_reservoir.sample_point_world_normal = other_reservoir.sample_point_world_normal;
        combined_reservoir.radiance = other_reservoir.radiance;
        combined_reservoir.light_sample = other_reservoir.light_sample;

        let inverse_target_function = select(0.0, 1.0 / other_sample_at_canonical.target_function, other_sample_at_canonical.target_function > 0.0);
        combined_reservoir.unbiased_contribution_weight = weight_sum * inverse_target_function;

        return ReservoirMergeResult(combined_reservoir, other_sample_at_canonical.brdf_radiance);
    } else {
        combined_reservoir.sample_point_world_position = canonical_reservoir.sample_point_world_position;
        combined_reservoir.sample_point_world_normal = canonical_reservoir.sample_point_world_normal;
        combined_reservoir.radiance = canonical_reservoir.radiance;
        combined_reservoir.light_sample = canonical_reservoir.light_sample;

        let inverse_target_function = select(0.0, 1.0 / canonical_sample_at_canonical.target_function, canonical_sample_at_canonical.target_function > 0.0);
        combined_reservoir.unbiased_contribution_weight = weight_sum * inverse_target_function;

        return ReservoirMergeResult(combined_reservoir, canonical_sample_at_canonical.brdf_radiance);
    }
}

struct ReservoirContribution {
    brdf_radiance: vec3<f32>,
    target_function: f32,
    sample_world_position: vec4<f32>,
}

fn reservoir_contribution(reservoir: Reservoir, resolved: ResolvedLightSample, world_position: vec3<f32>, world_normal: vec3<f32>, wo: vec3<f32>, material: ResolvedMaterial, F_ab: vec2<f32>) -> ReservoirContribution {
    if reservoir.light_sample.light_id != NULL_LIGHT_ID {
        let light_contribution = calculate_resolved_light_contribution(resolved, world_position, world_normal);

        // MIS weight against the bounce-0 BRDF-emissive strategy, recomputed from this surface's
        // brdf and material rather than baked into the unbiased contribution weight at generation. Mirrors the bounce-0
        // nee_mis_weight in generate_nee_candidate and generate_emissive_candidate, which puts the same factor in the target.
        var nee_mis_weight = 1.0;
        if light_contribution.brdf_rays_can_hit && light_contribution.inverse_solid_angle_pdf > 0.0 {
            let selection_pdf = f32(constants.primary_local_light_samples) / f32(local_light_count());
            let p_nee = nee_probability(material);
            let p_nee_strategy = selection_pdf * (1.0 / light_contribution.inverse_solid_angle_pdf) * p_nee;
            let p_brdf_at_nee = brdf_pdf(wo, light_contribution.wi, world_normal, material, F_ab);
            nee_mis_weight = power_heuristic(p_nee_strategy, p_brdf_at_nee);
        }

        let brdf_radiance = light_contribution.radiance * evaluate_brdf(wo, light_contribution.wi, world_normal, material, F_ab) * nee_mis_weight;
        return ReservoirContribution(brdf_radiance, luminance(brdf_radiance), resolved.world_position);
    } else if any(reservoir.radiance != vec3(0.0)) {
        let delta = reservoir.sample_point_world_position - (world_position + world_normal * RAY_T_MIN);
        let sample_distance = length(delta);
        let wi = delta / sample_distance;
        var brdf_radiance = reservoir.radiance * evaluate_brdf(wo, wi, world_normal, material, F_ab);

        // Bounce-0 BRDF-emissive sample (directly-visible light). The seed field carries the light
        // triangle's bitcast area pdf, and the stored radiance is the raw emission. Rebuild the MIS
        // weight against this surface's NEE strategy, the dual of nee_mis_weight above and a mirror
        // of `emissive_hit_mis_weight` in initial_path.wesl.
        if reservoir.light_sample.seed != 0u {
            let area_pdf = bitcast<f32>(reservoir.light_sample.seed);
            let light_normal = octahedral_decode(reservoir.sample_point_world_normal);
            let cos_theta_light = dot(-wi, light_normal);
            if cos_theta_light <= 0.0 {
                brdf_radiance = vec3(0.0);
            } else {
                let p_light = area_to_solid_angle_pdf(area_pdf, sample_distance, cos_theta_light);
                let p_nee = nee_probability(material);
                let p_brdf = brdf_pdf(wo, wi, world_normal, material, F_ab);
                brdf_radiance *= power_heuristic(p_brdf, p_light * p_nee * f32(constants.primary_local_light_samples));
            }
        }

        return ReservoirContribution(brdf_radiance, luminance(brdf_radiance), vec4(reservoir.sample_point_world_position, 1.0));
    } else {
        return ReservoirContribution(vec3(0.0), 0.0, vec4(reservoir.sample_point_world_position, 1.0));
    }
}
