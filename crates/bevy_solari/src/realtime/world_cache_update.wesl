import bevy_core_pipeline::tonemapping::tonemapping_luminance as luminance;
import bevy_pbr::render::utils::sample_cosine_hemisphere;
import bevy_render::maths::PI;
import package::realtime::light_candidates::{light_candidate_split, sample_light_ris};
import package::scene::bsdf::{Bsdf, LobeProbabilities, LobeStrengths};
import package::scene::light_sampling::{emissive_light_solid_angle_pdf, power_heuristic, trace_visibility, sample_environment_map_light};
import package::scene::bindings::{light_counts, trace_ray, resolve_ray_hit_full, RAY_T_MIN};
import package::realtime::world_cache_query::query_world_cache;
import package::realtime::bindings::{view, constants, world_cache};

enable wgpu_ray_query;

@if(WORLD_CACHE_FORCE_OPAQUE)
const WORLD_CACHE_RAY_FLAG = RAY_FLAG_FORCE_OPAQUE;
@else
const WORLD_CACHE_RAY_FLAG = RAY_FLAG_NONE;

@compute @workgroup_size(64, 1, 1)
fn update_world_cache(@builtin(workgroup_id) workgroup_id: vec3<u32>, @builtin(global_invocation_id) thread_id: vec3<u32>) {
    let active_cell_id = get_active_cell(thread_id.x);
    if active_cell_id == NO_ACTIVE_CELL { return; }

    let cell_index = world_cache.active_cell_indices[active_cell_id];
    let geometry_data = world_cache.geometry_data[cell_index];
    var rng = cell_index + constants.frame_rng;

    // Direct light
    var new_radiance = sample_random_light_ris(geometry_data.world_position, geometry_data.world_normal, workgroup_id.xy, &rng);

    // Indirect light
    new_radiance += trace_gi_ray(geometry_data.world_position, geometry_data.world_normal, cell_index, &rng);

    // Blend the new sample into the cell
    let old_radiance = world_cache.radiance[cell_index];
    let luminance_delta = world_cache.luminance_deltas[cell_index];

    // https://bsky.app/profile/gboisse.bsky.social/post/3m5blga3ftk2a
    let sample_count = min(old_radiance.a + 1.0, constants.world_cache_max_temporal_samples);
    let frames_between_updates = ceil(f32(world_cache.active_cells_count) / f32(constants.world_cache_max_cell_updates_per_frame));
    let trend = abs(luminance_delta) * min(16.0 / frames_between_updates, 8.0);
    let alpha = trend / max(luminance(old_radiance.rgb), 0.001);
    let max_sample_count = mix(constants.world_cache_max_temporal_samples, 1.0, pow(saturate(alpha), 1.0 / 8.0));
    let blend_amount = max(1.0 / min(sample_count, max_sample_count), saturate(frames_between_updates / constants.world_cache_max_temporal_samples));

    let blended_radiance = mix(old_radiance.rgb, new_radiance, blend_amount);
    let blended_luminance_delta = mix(luminance_delta, luminance(blended_radiance) - luminance(old_radiance.rgb), 1.0 / 8.0);

    world_cache.radiance[cell_index] = vec4(blended_radiance, sample_count);
    world_cache.luminance_deltas[cell_index] = blended_luminance_delta;
}

const NO_ACTIVE_CELL = 0xFFFFFFFFu;

fn get_active_cell(thread_id: u32) -> u32 {
    let active_cells_count = world_cache.active_cells_count;
    if thread_id >= min(active_cells_count, constants.world_cache_max_cell_updates_per_frame) { return NO_ACTIVE_CELL; }

    return (world_cache.update_window_start + thread_id) % active_cells_count;
}

fn sample_random_light_ris(world_position: vec3<f32>, world_normal: vec3<f32>, workgroup_id: vec2<u32>, rng: ptr<function, u32>) -> vec3<f32> {
    let di = sample_light_ris(world_position, cosine_bsdf(world_normal), constants.world_cache_local_light_sample_count, workgroup_id, 0u, rng);
    if di.unbiased_contribution_weight <= 0.0 { return vec3(0.0); }

    // Trace visibility
    var unbiased_contribution_weight = di.unbiased_contribution_weight;
    unbiased_contribution_weight *= trace_visibility(world_position + (world_normal * RAY_T_MIN), di.world_position, WORLD_CACHE_RAY_FLAG);

    // MIS against the BSDF strategy
    let light_distance = distance(di.world_position.xyz, world_position);
    let gi_ray_can_hit_light = di.bsdf_rays_can_hit && light_distance < constants.world_cache_max_gi_ray_distance;
    if gi_ray_can_hit_light && di.inverse_solid_angle_pdf > 0.0 {
        let p_nee_strategy = 1.0 / di.inverse_solid_angle_pdf;
        let p_bsdf_at_nee = saturate(dot(world_normal, di.wi)) / PI;
        let nee_mis_weight = power_heuristic(p_nee_strategy, p_bsdf_at_nee);
        unbiased_contribution_weight *= nee_mis_weight;
    }

    return di.bsdf_radiance * unbiased_contribution_weight;
}

/// The world cache stores incoming light before any material is applied, so only weight lights by `dot(normal, wi)`
fn cosine_bsdf(normal: vec3<f32>) -> Bsdf {
    // Only use the diffuse lobe. PI cancels out the division by PI in `evaluate_diffuse`, and a roughness of 0 makes
    // `evaluate_specular_reflection` return early.
    let lobe_strengths = LobeStrengths(vec3(PI), vec3(0.0), vec3(0.0), vec3(0.0));
    return Bsdf(normal, normal, 0.0, 1.0, lobe_strengths, LobeProbabilities(1.0, 0.0));
}

fn trace_gi_ray(world_position: vec3<f32>, world_normal: vec3<f32>, cell_index: u32, rng: ptr<function, u32>) -> vec3<f32> {
    let ray_direction = sample_cosine_hemisphere(world_normal, rng);
    let p_bsdf = saturate(dot(world_normal, ray_direction)) / PI;
    let nee_sample_count = f32(light_candidate_split(constants.world_cache_local_light_sample_count).local);

    let ray = trace_ray(world_position + (world_normal * RAY_T_MIN), ray_direction, RAY_T_MIN, constants.world_cache_max_gi_ray_distance, WORLD_CACHE_RAY_FLAG);
    if ray.kind == RAY_QUERY_INTERSECTION_NONE {
        // The ray is cut short at world_cache_max_gi_ray_distance to save on traversal costs.
        // A miss here may actually have been a surface further away if we kept tracing, and not actually have been a miss.
        // We could be leaking sky light due to this if world_cache_max_gi_ray_distance is too small.
        return PI * sample_environment_map_light(ray_direction);
    }

    let ray_hit = resolve_ray_hit_full(ray, -ray_direction, 0.0);
    var radiance = vec3(0.0);

    if any(ray_hit.material.emissive > vec3(0.0)) && ray_hit.mesh_projected_area > 0.0 {
        let p_light = emissive_light_solid_angle_pdf(ray_hit, ray.t, light_counts.local);
        let emissive_mis_weight = power_heuristic(p_bsdf, p_light * nee_sample_count);
        radiance += PI * ray_hit.material.emissive * emissive_mis_weight;
    }

    if ray.front_face || ray_hit.double_sided {
        let cell_life = atomicLoad(&world_cache.life[cell_index]);
        let cached_radiance = query_world_cache(ray_hit.world_position, ray_hit.vertex_world_normal, view.world_position, cell_life, rng);
        radiance += ray_hit.material.base_color * cached_radiance;
    }

    return radiance;
}
