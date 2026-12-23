import bevy_core_pipeline::tonemapping::tonemapping_luminance as luminance;
import bevy_pbr::render::utils::{rand_f, rand_range_u};
import package::realtime::bindings::{light_tile_resolved_samples, light_tile_samples, view};
import package::scene::bindings::directional_light_count;
import package::realtime::presample_light_tiles::unpack_resolved_light_sample;
import package::scene::brdf::{BrdfEvalContext, evaluate_brdf_with_context};
import package::scene::sampling::{calculate_resolved_light_contribution, generate_directional_light_sample, local_light_count, LightSample, NULL_LIGHT_ID, ResolvedLightSample};

enable wgpu_ray_query;

struct DiSample {
    unbiased_contribution_weight: f32,
    light_sample: LightSample,
    world_position: vec4<f32>,
    wi: vec3<f32>,
    brdf_radiance: vec3<f32>,
    inverse_solid_angle_pdf: f32,
    brdf_rays_can_hit: bool,
}

/// RIS over the directional and local light candidates, see `LightCandidateSplit`.
/// Candidates are weighted by `brdf_ctx`, e.g. `cosine_eval_context` for cosine-weighted radiance.
fn sample_light_ris(ray_origin: vec3<f32>, brdf_ctx: BrdfEvalContext, candidate_count: u32, workgroup_id: vec2<u32>, bounce: u32, rng: ptr<function, u32>) -> DiSample {
    let split = light_candidate_split(candidate_count);
    var workgroup_rng = (workgroup_id.x * 5782582u) + workgroup_id.y + bounce;
    let light_tile_start = rand_range_u(128u, &workgroup_rng) * 1024u;

    var ris: RisState;

    // Directional light candidates
    for (var i = 0u; i < split.directional; i++) {
        let candidate_rng = *rng;
        let candidate = generate_directional_light_candidate(split, rng);
        let target_function = ris_target_function(candidate.resolved_light_sample, ray_origin, brdf_ctx);
        add_ris_candidate(&ris, target_function, candidate_rng, true, rng);
    }

    // Local light candidates
    let tile_offset = rand_range_u(1024u, rng);
    for (var i = 0u; i < split.local; i++) {
        let candidate = generate_local_light_candidate(split, light_tile_start, tile_offset, i);
        let target_function = ris_target_function(candidate.resolved_light_sample, ray_origin, brdf_ctx);
        add_ris_candidate(&ris, target_function, candidate.light_tile_slot, false, rng);
    }

    if ris.selected_target_function <= 0.0 {
        return DiSample(0.0, LightSample(NULL_LIGHT_ID, 0u), vec4(0.0), vec3(0.0), vec3(0.0), 0.0, false);
    }

    // Recover selected sample
    let selected = recover_selected_candidate(ris, split);

    // Calculate sample contribution
    let light_contribution = calculate_resolved_light_contribution(selected.resolved_light_sample, ray_origin, brdf_ctx.world_normal);
    let brdf_radiance = evaluate_brdf_with_context(brdf_ctx, light_contribution.wi) * light_contribution.radiance;
    let unbiased_contribution_weight = ris.weight_sum / ris.selected_target_function;
    let light_sample = candidate_light_sample(selected.light_sample, selected.light_tile_slot);

    return DiSample(unbiased_contribution_weight, light_sample, selected.resolved_light_sample.world_position, light_contribution.wi, brdf_radiance, light_contribution.inverse_solid_angle_pdf, light_contribution.brdf_rays_can_hit);
}

/// Returns x: target function, y: inverse pdf of the candidate
fn ris_target_function(resolved_light_sample: ResolvedLightSample, ray_origin: vec3<f32>, brdf_ctx: BrdfEvalContext) -> vec2<f32> {
    let light_contribution = calculate_resolved_light_contribution(resolved_light_sample, ray_origin, brdf_ctx.world_normal);
    let brdf_radiance = evaluate_brdf_with_context(brdf_ctx, light_contribution.wi) * light_contribution.radiance;
    return vec2(luminance(brdf_radiance), light_contribution.inverse_pdf);
}

/// RIS over light candidates. Only enough to generate the winner again is kept, and that's done
/// afterwards with `recover_selected_candidate`.
struct RisState {
    weight_sum: f32,
    selected_target_function: f32,
    /// The RNG state a directional candidate was generated from, or a local candidate's light tile slot
    selected: u32,
    selected_is_directional: bool,
}

/// `target_function` is x: target function, y: inverse pdf of the candidate
fn add_ris_candidate(ris: ptr<function, RisState>, target_function: vec2<f32>, selected: u32, is_directional: bool, rng: ptr<function, u32>) {
    let resampling_weight = target_function.x * target_function.y;
    (*ris).weight_sum += resampling_weight;
    if rand_f(rng) * (*ris).weight_sum < resampling_weight {
        (*ris).selected_target_function = target_function.x;
        (*ris).selected = selected;
        (*ris).selected_is_directional = is_directional;
    }
}

/// Only call this when `ris.selected_target_function > 0`
fn recover_selected_candidate(ris: RisState, split: LightCandidateSplit) -> LightCandidate {
    if ris.selected_is_directional {
        var directional_rng = ris.selected;
        return generate_directional_light_candidate(split, &directional_rng);
    }
    return local_light_candidate(split, ris.selected);
}

/// Directional light candidates per RIS loop, on top of the local light candidates
const DIRECTIONAL_CANDIDATES: u32 = 1u;

struct LightCandidateSplit {
    directional: u32,
    local: u32,
}

fn light_candidate_split(candidate_count: u32) -> LightCandidateSplit {
    let directional = select(DIRECTIONAL_CANDIDATES, 0u, directional_light_count == 0u);
    let local = select(candidate_count, 0u, local_light_count() == 0u);
    return LightCandidateSplit(directional, local);
}

/// Light tile slot of directional light candidates, which don't come from the light tiles
const NO_LIGHT_TILE_SLOT: u32 = 0xFFFFFFFFu;

struct LightCandidate {
    /// Only set for directional lights, local lights get it from their light tile slot via `candidate_light_sample`
    light_sample: LightSample,
    light_tile_slot: u32,
    resolved_light_sample: ResolvedLightSample,
}

/// A directional light candidate, picked uniformly. Only call this when `split.directional > 0`.
fn generate_directional_light_candidate(split: LightCandidateSplit, rng: ptr<function, u32>) -> LightCandidate {
    let light_id = rand_range_u(directional_light_count, rng);
    var sample = generate_directional_light_sample(light_id, rng);
    sample.resolved_light_sample.inverse_pdf *= f32(directional_light_count) / f32(split.directional);
    return LightCandidate(sample.light_sample, NO_LIGHT_TILE_SLOT, sample.resolved_light_sample);
}

/// A local light candidate, from the light tiles. Only call this when `split.local > 0`.
fn generate_local_light_candidate(split: LightCandidateSplit, light_tile_start: u32, tile_offset: u32, i: u32) -> LightCandidate {
    let tile_sample = light_tile_start + ((tile_offset + i) & 1023u);
    return local_light_candidate(split, tile_sample);
}

/// The local light candidate in a given light tile slot
fn local_light_candidate(split: LightCandidateSplit, tile_sample: u32) -> LightCandidate {
    var resolved_light_sample = unpack_resolved_light_sample(light_tile_resolved_samples[tile_sample], view.exposure);
    resolved_light_sample.inverse_pdf *= f32(local_light_count()) / f32(split.local);
    return LightCandidate(LightSample(NULL_LIGHT_ID, 0u), tile_sample, resolved_light_sample);
}

fn candidate_light_sample(light_sample: LightSample, light_tile_slot: u32) -> LightSample {
    if light_tile_slot == NO_LIGHT_TILE_SLOT { return light_sample; }
    return light_tile_samples[light_tile_slot];
}
