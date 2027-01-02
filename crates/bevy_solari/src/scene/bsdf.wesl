//! Solari's material model, loosely based on OpenPBR v1.1.2
//! https://academysoftwarefoundation.github.io/OpenPBR
//!
//! When light hits a surface, some of it reflects off, and the rest enters the material:
//! * Reflection: Light that bounces off the surface, without entering it.
//! * Transmission: Light that enters the material, and comes back out.
//! * Absorption: Light that enters the material, and never comes out. In reality this energy turns into heat, but
//!   Solari throws it away, as we only care about modeling light.
//!
//! Reflection and transmission are both types of scattering. Scattered light leaves the surface in one of several
//! patterns called lobes, each with its own sub-BSDF:
//! * Specular reflection (`evaluate_specular_reflection`, GGX): Reflected. The rougher the surface, the blurrier it
//!   gets.
//! * Diffuse (`evaluate_diffuse`, Lambert): Transmitted, bounced around inside, exited the same side.
//!
//! Which lobes a material has depends on its type (see `bsdf_materials.svg` for a diagram):
//! * Metals (`metallic = 1`)
//!   * Reflection: Most of the light, tinted by the base color (specular reflection lobe).
//!   * Transmission: None.
//!   * Absorption: The rest of the light, which is thrown away.
//! * Opaque dielectrics, like plastic or wood (`metallic = 0`)
//!   * Reflection: Some of the light, without any tint (specular reflection lobe).
//!   * Transmission: Some of the light, tinted by the base color (diffuse lobe).
//!   * Absorption: The rest of the light, which is thrown away.
//!
//! Materials can also be a blend of these types (see https://academysoftwarefoundation.github.io/OpenPBR/index.html#formalism/mixing).
//! Think of the surface as tiny patches of each type side by side, too small for the human eye to see:
//! * Rusty iron (`metallic = 0.7`): 70% of the light hits iron (a metal), and 30% hits rust (an opaque dielectric).

import bevy_core_pipeline::tonemapping::tonemapping_luminance as luminance;
import bevy_pbr::render::pbr_lighting::{D_GGX, V_SmithGGXCorrelated};
import bevy_pbr::render::utils::{rand_f, rand_vec2f, sample_cosine_hemisphere};
import bevy_render::maths::{PI, PI_2, orthonormalize, pow5};
import package::scene::bindings::{ResolvedMaterial, PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD, brdf_dfg_lut, linear_sampler};

enable wgpu_ray_query;

// ---- BSDF ----

/// How a material scatters light, when seen from a certain direction
struct Bsdf {
    // ---- Inputs ----

    /// Direction pointing back to where the ray came from
    wo: vec3<f32>,
    /// Shading normal
    normal: vec3<f32>,
    /// GGX roughness, which is perceptual roughness squared
    roughness: f32,

    // ---- Precomputed by `new_bsdf`, so that evaluating many `wi` is cheap ----

    /// Cosine of the angle between `normal` and `wo`, negative if `wo` is behind the surface
    NdotV: f32,
    /// Percent of the incoming light that each lobe scatters
    lobe_strengths: LobeStrengths,
    /// Chance that `sample_and_evaluate_bsdf` picks each lobe
    lobe_probabilities: LobeProbabilities,
}

fn new_bsdf(wo: vec3<f32>, normal: vec3<f32>, material: ResolvedMaterial) -> Bsdf {
    let NdotV = dot(normal, wo);
    let lobe_strengths = lobe_strengths(material, NdotV);
    return Bsdf(
        wo,
        normal,
        material.roughness,
        NdotV,
        lobe_strengths,
        lobe_probabilities(lobe_strengths, material.perceptual_roughness),
    );
}

/// The next direction for a path to go in, picked by `sample_and_evaluate_bsdf`
struct NextBounce {
    /// Direction to trace the next ray in
    wi: vec3<f32>,
    /// What to multiply the path's throughput by, equal to BSDF * cos(theta) / pdf
    throughput: vec3<f32>,
    /// Probability density of picking `wi`. 0 if the sample is invalid, and infinite for specular reflections from
    /// perfectly smooth surfaces.
    pdf: f32,
    /// Which lobe was picked, `LOBE_DIFFUSE` or `LOBE_SPECULAR_REFLECTION`
    lobe: u32,
}

const LOBE_DIFFUSE: u32 = 0u;
const LOBE_SPECULAR_REFLECTION: u32 = 1u;

/// Randomly pick the next direction for a path to go in, and evaluate the BSDF for it
fn sample_and_evaluate_bsdf(bsdf: Bsdf, rng: ptr<function, u32>) -> NextBounce {
    let invalid_sample = NextBounce(vec3(0.0), vec3(0.0), 0.0, LOBE_SPECULAR_REFLECTION);
    if bsdf.NdotV <= 0.0 { return invalid_sample; }

    // Pick a lobe, and then a direction from that lobe
    var lobe: u32;
    var wi: vec3<f32>;
    let rand = rand_f(rng);
    if rand < bsdf.lobe_probabilities.diffuse {
        lobe = LOBE_DIFFUSE;
        wi = sample_diffuse(bsdf, rng);
    } else {
        lobe = LOBE_SPECULAR_REFLECTION;
        wi = sample_specular_reflection(bsdf, rng);
    }

    // Discard directions that point below the surface
    if dot(bsdf.normal, wi) <= 0.0 { return invalid_sample; }

    // Perfectly smooth surfaces only reflect in one direction, so the pdf is infinite
    let INFINITY = bitcast<f32>(0x7F800000u);
    if lobe == LOBE_SPECULAR_REFLECTION && is_specular_reflection_perfectly_smooth(bsdf) {
        return NextBounce(wi, perfectly_smooth_specular_reflection_strength(bsdf) / bsdf.lobe_probabilities.specular_reflection, INFINITY, lobe);
    }

    let pdf = bsdf_pdf(bsdf, wi);
    return NextBounce(wi, evaluate_bsdf(bsdf, wi) / pdf, pdf, lobe);
}

/// BSDF * cos(theta) for light arriving from `wi`.
///
/// Does not include specular reflections from perfectly smooth surfaces, use `sample_and_evaluate_bsdf` for those.
fn evaluate_bsdf(bsdf: Bsdf, wi: vec3<f32>) -> vec3<f32> {
    let NdotL = dot(bsdf.normal, wi);
    if NdotL <= 0.0 || bsdf.NdotV <= 0.0 { return vec3(0.0); }

    return (evaluate_diffuse(bsdf) + evaluate_specular_reflection(bsdf, wi)) * NdotL;
}

/// Probability density of `sample_and_evaluate_bsdf` picking `wi`, for use in MIS.
///
/// Does not include specular reflections from perfectly smooth surfaces, same as `evaluate_bsdf`.
fn bsdf_pdf(bsdf: Bsdf, wi: vec3<f32>) -> f32 {
    let NdotL = dot(bsdf.normal, wi);
    if NdotL <= 0.0 || bsdf.NdotV <= 0.0 { return 0.0; }

    return bsdf.lobe_probabilities.diffuse * diffuse_pdf(bsdf, wi)
        + bsdf.lobe_probabilities.specular_reflection * specular_reflection_pdf(bsdf, wi);
}

// ---- Lobe strengths ----

/// Percent of the incoming light that each lobe of a material scatters
struct LobeStrengths {
    // ---- Strength of each lobe ----

    /// Total percent of light that the diffuse lobe scatters back out.
    /// For opaque dielectrics, this is the base color times the percent of light that the specular reflection lobe
    /// didn't reflect.
    /// For metals, it's 0.
    diffuse_strength: vec3<f32>,
    /// Total percent of light that the specular reflection lobe reflects, with all microfacets combined
    specular_reflection_strength: vec3<f32>,

    // ---- Used by `fresnel` ----

    /// Percent of light that a microfacet reflects when light hits it head-on (0 degrees from its normal).
    /// Scaled up to make up for `evaluate_specular_reflection` only simulating a single bounce, which can make it go
    /// above 1.
    specular_reflection_F0: vec3<f32>,
    /// Percent of light that a microfacet reflects when light hits it edge-on (90 degrees from its normal).
    /// Scaled up to make up for `evaluate_specular_reflection` only simulating a single bounce, which can make it go
    /// above 1.
    specular_reflection_F90: vec3<f32>,
}

fn lobe_strengths(material: ResolvedMaterial, NdotV: f32) -> LobeStrengths {
    let F_ab = F_AB(material.perceptual_roughness, max(NdotV, 0.0001));

    // Each type of material adds its lobes, based on how much of the surface is made out of it
    var strengths = LobeStrengths();
    add_metal_lobe_strengths(&strengths, material, F_ab);
    add_opaque_dielectric_lobe_strengths(&strengths, material, F_ab);
    return strengths;
}

fn add_metal_lobe_strengths(strengths: ptr<function, LobeStrengths>, material: ResolvedMaterial, F_ab: vec2<f32>) {
    let weight = material.metallic;

    let multiscattering = 1.0 + material.base_color * multiscattering_factor(material, F_ab);
    let F0 = material.base_color * multiscattering;
    let F90 = multiscattering;

    (*strengths).specular_reflection_F0 += weight * F0;
    (*strengths).specular_reflection_F90 += weight * F90;
    (*strengths).specular_reflection_strength += weight * (F0 * F_ab.x + F90 * F_ab.y);
}

fn add_opaque_dielectric_lobe_strengths(strengths: ptr<function, LobeStrengths>, material: ResolvedMaterial, F_ab: vec2<f32>) {
    let weight = 1.0 - material.metallic;

    let F0_sqrt = (material.ior - 1.0) / (material.ior + 1.0);
    let single_bounce_F0 = F0_sqrt * F0_sqrt;
    let multiscattering = 1.0 + single_bounce_F0 * multiscattering_factor(material, F_ab);
    let F0 = single_bounce_F0 * multiscattering;
    let F90 = calculate_F90_dielectric(material.ior, single_bounce_F0) * multiscattering;
    let specular_reflection_strength = F0 * F_ab.x + F90 * F_ab.y;

    (*strengths).specular_reflection_F0 += weight * F0;
    (*strengths).specular_reflection_F90 += weight * F90;
    (*strengths).specular_reflection_strength += weight * specular_reflection_strength;
    (*strengths).diffuse_strength += weight * layer(material.base_color, specular_reflection_strength);
}

/// For the specular reflection lobe, F_ab only counts light that bounces off of the microfacets once.
/// Scaling up the lobe's F0 and F90 by `1 + F0 * multiscattering_factor` adds back the energy from light that bounces
/// multiple times.
///
/// Perfectly smooth surfaces don't have microfacets for light to bounce between, so this returns 0.
///
/// https://google.github.io/filament/Filament.md.html#materialsystem/improvingthebrdfs/energylossinspecularreflectance
fn multiscattering_factor(material: ResolvedMaterial, F_ab: vec2<f32>) -> f32 {
    let is_perfectly_smooth = material.roughness <= PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD;
    return select(1.0 / (F_ab.x + F_ab.y) - 1.0, 0.0, is_perfectly_smooth);
}

/// Strength of a lobe after layering another lobe on top of it.
///
/// Instead of fully simulating how light bounces between the two layers, we use the albedo-scaling approximation: the
/// bottom lobe gets the percent of light that the top lobe didn't reflect.
/// https://academysoftwarefoundation.github.io/OpenPBR/index.html#formalism/layering
fn layer(bottom_strength: vec3<f32>, top_strength: f32) -> vec3<f32> {
    return bottom_strength * (1.0 - top_strength);
}

/// How the scattered energy is split between the two lobes for a given view direction,
/// from 0 (all of it goes to the diffuse lobe) to 1 (all of it goes to the specular reflection lobe)
fn specular_reflection_lobe_fraction(lobe_strengths: LobeStrengths) -> f32 {
    let specular_reflection_luminance = luminance(lobe_strengths.specular_reflection_strength);
    return specular_reflection_luminance / max(specular_reflection_luminance + luminance(lobe_strengths.diffuse_strength), 0.0001);
}

/// Chance of picking each lobe when sampling a material, summing to 1
struct LobeProbabilities {
    diffuse: f32,
    specular_reflection: f32,
}

fn lobe_probabilities(lobe_strengths: LobeStrengths, perceptual_roughness: f32) -> LobeProbabilities {
    // Pick each lobe based on the percent of the scattered light that it's responsible for
    let total = max(luminance(lobe_strengths.diffuse_strength + lobe_strengths.specular_reflection_strength), 0.0001);
    let diffuse = luminance(lobe_strengths.diffuse_strength) / total;
    let specular_reflection = 1.0 - diffuse;

    // Smooth dielectric reflections need more samples to prevent undersampling, so take some from the diffuse lobe.
    let extra_specular_reflection = 0.5 * max(diffuse - specular_reflection, 0.0) * (1.0 - perceptual_roughness);

    return LobeProbabilities(diffuse - extra_specular_reflection, specular_reflection + extra_specular_reflection);
}

// ---- Diffuse lobe: Lambert ----

/// https://en.wikipedia.org/wiki/Lambertian_reflectance
fn evaluate_diffuse(bsdf: Bsdf) -> vec3<f32> {
    return bsdf.lobe_strengths.diffuse_strength / PI;
}

fn sample_diffuse(bsdf: Bsdf, rng: ptr<function, u32>) -> vec3<f32> {
    return sample_cosine_hemisphere(bsdf.normal, rng);
}

fn diffuse_pdf(bsdf: Bsdf, wi: vec3<f32>) -> f32 {
    return dot(bsdf.normal, wi) / PI;
}

// ---- Specular reflection lobe: GGX ----

/// https://google.github.io/filament/Filament.md.html#materialsystem/specularbrdf
fn evaluate_specular_reflection(bsdf: Bsdf, wi: vec3<f32>) -> vec3<f32> {
    // Perfectly smooth surfaces only reflect in one direction, which `sample_and_evaluate_bsdf` handles separately
    if is_specular_reflection_perfectly_smooth(bsdf) { return vec3(0.0); }

    let NdotL = dot(bsdf.normal, wi);
    let H = normalize(wi + bsdf.wo);
    let D = D_GGX(bsdf.roughness, dot(bsdf.normal, H), cross(bsdf.normal, H));
    let V = V_SmithGGXCorrelated(bsdf.roughness, bsdf.NdotV, NdotL);
    let F = fresnel(bsdf, dot(wi, H));
    return D * V * F;
}

/// The result can point below the surface. Discard it if `dot(bsdf.normal, wi) <= 0.0`.
///
/// https://gpuopen.com/download/Bounded_VNDF_Sampling_for_Smith-GGX_Reflections.pdf (Listing 1)
fn sample_specular_reflection(bsdf: Bsdf, rng: ptr<function, u32>) -> vec3<f32> {
    // Perfectly smooth surfaces only reflect in one direction
    if is_specular_reflection_perfectly_smooth(bsdf) {
        return 2.0 * bsdf.NdotV * bsdf.normal - bsdf.wo;
    }

    // Skip most of the microfacets that would reflect light below the surface
    let a2 = bsdf.roughness * bsdf.roughness;
    let s = 1.0 + sqrt(saturate(1.0 - bsdf.NdotV * bsdf.NdotV));
    let s2 = s * s;
    let k = (1.0 - a2) * s2 / (s2 + a2 * bsdf.NdotV * bsdf.NdotV);

    let H = sample_microfacet_normal(bsdf, k, rng);
    return 2.0 * dot(bsdf.wo, H) * H - bsdf.wo;
}

/// https://gpuopen.com/download/Bounded_VNDF_Sampling_for_Smith-GGX_Reflections.pdf (Listing 2)
fn specular_reflection_pdf(bsdf: Bsdf, wi: vec3<f32>) -> f32 {
    // Perfectly smooth surfaces only reflect in one direction, which `sample_and_evaluate_bsdf` handles separately
    if is_specular_reflection_perfectly_smooth(bsdf) { return 0.0; }

    let H = normalize(wi + bsdf.wo);
    let D = D_GGX(bsdf.roughness, dot(bsdf.normal, H), cross(bsdf.normal, H));
    let a2 = bsdf.roughness * bsdf.roughness;
    let s = 1.0 + sqrt(saturate(1.0 - bsdf.NdotV * bsdf.NdotV));
    let s2 = s * s;
    let k = (1.0 - a2) * s2 / (s2 + a2 * bsdf.NdotV * bsdf.NdotV);
    let lambda_v = sqrt((bsdf.NdotV - a2 * bsdf.NdotV) * bsdf.NdotV + a2);
    return D / (2.0 * (k * bsdf.NdotV + lambda_v));
}

/// Whether the lobe only reflects light in one direction, which `sample_and_evaluate_bsdf` handles separately
fn is_specular_reflection_perfectly_smooth(bsdf: Bsdf) -> bool {
    return bsdf.roughness <= PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD;
}

/// Percent of light that the specular reflection lobe of a perfectly smooth surface reflects.
/// Only call this when `is_specular_reflection_perfectly_smooth` is true.
fn perfectly_smooth_specular_reflection_strength(bsdf: Bsdf) -> vec3<f32> {
    return fresnel(bsdf, bsdf.NdotV);
}

/// The Fresnel term of GGX. Percent of light that a microfacet reflects, combining every type of material that the
/// surface is made out of.
fn fresnel(bsdf: Bsdf, cos_theta: f32) -> vec3<f32> {
    // F0 and F90 are already scaled by how much of the surface is a metal or an opaque dielectric
    return fresnel_schlick(bsdf.lobe_strengths.specular_reflection_F0, bsdf.lobe_strengths.specular_reflection_F90, cos_theta);
}

/// Pick a random microfacet that's visible from `wo`, and return its normal.
///
/// `k` is how much to limit which microfacets can get picked, where 1 is no limit.
fn sample_microfacet_normal(bsdf: Bsdf, k: f32, rng: ptr<function, u32>) -> vec3<f32> {
    let TBN = orthonormalize(bsdf.normal);
    let wo = bsdf.wo * TBN;

    let rand = rand_vec2f(rng);
    let wo_std = normalize(vec3(wo.xy * bsdf.roughness, wo.z));
    let phi = PI_2 * rand.x;
    let b = k * wo_std.z;
    let z = fma(1.0 - rand.y, 1.0 + b, -b);
    let sin_theta = sqrt(saturate(1.0 - z * z));
    let H_std = wo_std + vec3(sin_theta * cos(phi), sin_theta * sin(phi), z);
    return TBN * normalize(vec3(H_std.xy * bsdf.roughness, H_std.z));
}

// ---- Fresnel ----

/// Schlick's approximation
fn fresnel_schlick(F0: vec3<f32>, F90: vec3<f32>, cos_theta: f32) -> vec3<f32> {
    return F0 + (F90 - F0) * pow5(saturate(1.0 - cos_theta));
}

/// Percent of light that a dielectric reflects at 90 degrees from the microfacet normal.
///
/// Schlick's approximation reflects too much light when F0 is low, so lower F90 to match the average of the exact
/// Fresnel equations.
/// See https://blog.selfshadow.com/publications/s2017-shading-course/imageworks/s2017_pbs_imageworks_slides_v2.pdf#page=23.
fn calculate_F90_dielectric(ior: f32, F0: f32) -> f32 {
    // Fit for the average of the exact Fresnel equations (page 23)
    let F_average = (ior - 1.0) / (4.08567 + 1.00071 * ior);
    // The average of Schlick's approximation is F0 + (F90 - F0) / 21 (page 28). Set it equal to F_average and solve for F90.
    return saturate(F0 + 21.0 * (F_average - F0));
}

// ---- Lookup tables ----

/// Looks up how much F0 (x) and F90 (y) each add to the total energy that the specular reflection lobe reflects for a
/// given view direction. Get the total with `F0 * F_ab.x + F90 * F_ab.y`.
///
/// This only counts light that bounces off of the microfacets once. `lobe_strengths` adds back the energy from light
/// that bounces multiple times.
///
/// https://google.github.io/filament/Filament.md.html#lighting/imagebasedlights/distantlightprobes/specularbrdfintegration/discretedomain
fn F_AB(perceptual_roughness: f32, NdotV: f32) -> vec2<f32> {
    let uv = (vec2(NdotV, perceptual_roughness) * 63.0 + 0.5) / 64.0;
    return textureSampleLevel(brdf_dfg_lut, linear_sampler, uv, 0.0).rg;
}
