import bevy_core_pipeline::tonemapping::tonemapping_luminance as luminance;
import bevy_pbr::render::pbr_lighting::D_GGX;
import bevy_pbr::render::pbr_functions::calculate_F0_dielectric;
import bevy_pbr::render::utils::{rand_f, rand_vec2f, sample_cosine_hemisphere};
import bevy_render::maths::{PI, PI_2, orthonormalize, pow5};
import package::scene::light_sampling::isnan;
import package::scene::bindings::{ResolvedMaterial, PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD, brdf_dfg_lut, linear_sampler};

enable wgpu_ray_query;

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

fn sample_and_evaluate_bsdf(
    wo: vec3<f32>,
    world_normal: vec3<f32>,
    material: ResolvedMaterial,
    F_ab: vec2<f32>,
    rng: ptr<function, u32>,
) -> NextBounce {
    let NdotV = dot(world_normal, wo);
    if NdotV < 0.0001 { return NextBounce(vec3(0.0), vec3(0.0), 0.0, LOBE_SPECULAR_REFLECTION); }
    let specular_weight = specular_lobe_sampling_probability(material, F_ab);
    let diffuse_weight = 1.0 - specular_weight;

    let TBN = orthonormalize(world_normal);
    let T = TBN[0];
    let B = TBN[1];
    let N = TBN[2];

    let wo_tangent = vec3(dot(wo, T), dot(wo, B), dot(wo, N));

    var wi: vec3<f32>;
    var wi_tangent: vec3<f32>;
    let diffuse_selected = rand_f(rng) < diffuse_weight;
    if diffuse_selected {
        wi = sample_cosine_hemisphere(world_normal, rng);
        wi_tangent = vec3(dot(wi, T), dot(wi, B), dot(wi, N));
    } else {
        wi_tangent = sample_ggx_vndf(wo_tangent, material.roughness, rng);
        if ggx_vndf_sample_invalid(wi_tangent) {
            return NextBounce(vec3(0.0), vec3(0.0), 0.0, LOBE_SPECULAR_REFLECTION);
        }
        wi = wi_tangent.x * T + wi_tangent.y * B + wi_tangent.z * N;

        // Mirror specular is a delta function
        if material.roughness <= PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD {
            return NextBounce(
                wi,
                evaluate_mirror_bsdf(wo, wi, world_normal, material) / specular_weight,
                bitcast<f32>(0x7F800000u), // INF
                LOBE_SPECULAR_REFLECTION,
            );
        }
    }

    let diffuse_pdf = wi_tangent.z / PI;
    let specular_pdf = ggx_vndf_pdf(wo_tangent, wi_tangent, material.roughness);
    let pdf = (diffuse_weight * diffuse_pdf) + (specular_weight * specular_pdf);
    let throughput = evaluate_bsdf(wo, wi, world_normal, material, F_ab) / pdf;
    return NextBounce(wi, throughput, pdf, select(LOBE_SPECULAR_REFLECTION, LOBE_DIFFUSE, diffuse_selected));
}

fn evaluate_bsdf(
    wo: vec3<f32>,
    wi: vec3<f32>,
    world_normal: vec3<f32>,
    material: ResolvedMaterial,
    F_ab: vec2<f32>,
) -> vec3<f32> {
    let bsdf = evaluate_bsdf_with_context(bsdf_eval_context(wo, world_normal, material, F_ab), wi);
    if material.roughness > PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD { return bsdf; }
    return bsdf + evaluate_mirror_bsdf(wo, wi, world_normal, material);
}

fn bsdf_pdf(wo: vec3<f32>, wi: vec3<f32>, world_normal: vec3<f32>, material: ResolvedMaterial, F_ab: vec2<f32>) -> f32 {
    let specular_weight = specular_lobe_sampling_probability(material, F_ab);
    let diffuse_weight = 1.0 - specular_weight;

    let TBN = orthonormalize(world_normal);
    let T = TBN[0];
    let B = TBN[1];
    let N = TBN[2];

    let wo_tangent = vec3(dot(wo, T), dot(wo, B), dot(wo, N));
    let wi_tangent = vec3(dot(wi, T), dot(wi, B), dot(wi, N));

    let diffuse_pdf = wi_tangent.z / PI;
    let specular_pdf = ggx_vndf_pdf(wo_tangent, wi_tangent, material.roughness);
    return (diffuse_weight * diffuse_pdf) + (specular_weight * specular_pdf);
}

/// Specular delta lobe of a mirror. Only call this when `material.roughness <= PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD`.
fn evaluate_mirror_bsdf(wo: vec3<f32>, wi: vec3<f32>, world_normal: vec3<f32>, material: ResolvedMaterial) -> vec3<f32> {
    let H = normalize(wi + wo);
    let NdotL = dot(world_normal, wi);
    let NdotH = min(dot(world_normal, H), 1.0);
    let LdotH = dot(wi, H);
    let NdotV = dot(world_normal, wo);
    if NdotL < 0.0001 || NdotH < 0.0001 || LdotH < 0.0001 || NdotV < 0.0001 { return vec3(0.0); }

    // Delta function, so only the exact mirror direction is nonzero
    let mirror_wi = 2.0 * NdotV * world_normal - wo;
    if distance(mirror_wi, wi) >= 0.0001 { return vec3(0.0); }

    let F0 = mix(calculate_F0_dielectric(vec3(material.reflectance)), material.base_color, material.metallic);
    let F90 = mix(calculate_F90_dielectric(material.reflectance), 1.0, material.metallic);
    return F0 + (F90 - F0) * pow5(saturate(1.0 - LdotH));
}

/// The parts of `evaluate_bsdf` that only depend on the shading point, meant for RIS.
///
/// `evaluate_bsdf_with_context` skips the mirror specular delta lobe, which light sampling can't hit.
struct BsdfEvalContext {
    wo: vec3<f32>,
    world_normal: vec3<f32>,
    NdotV: f32,
    /// rho.diffuse / PI
    diffuse: vec3<f32>,
    /// mix(F_dielectric * c_dielectric, F_metal * c_metal, metallic) = specular_a + specular_b * pow5(1 - LdotH),
    /// where c is the multiscattering energy compensation
    specular_a: vec3<f32>,
    specular_b: vec3<f32>,
    roughness: f32,
    a2: f32,
    /// The NdotV-only factor of lambdaV in V_SmithGGXCorrelated
    lambda_v_sqrt: f32,
    /// False for mirrors, since light sampling can't hit a delta lobe
    specular_enabled: bool,
}

fn bsdf_eval_context(wo: vec3<f32>, world_normal: vec3<f32>, material: ResolvedMaterial, F_ab: vec2<f32>) -> BsdfEvalContext {
    let NdotV = dot(world_normal, wo);
    let F0_metal = material.base_color;
    let F0_dielectric = calculate_F0_dielectric(vec3(material.reflectance));
    let rho = lobe_reflectances(material, F_ab);
    let multiscattering_factor = 1.0 / (F_ab.x + F_ab.y) - 1.0;
    let c_metal = 1.0 + F0_metal * multiscattering_factor;
    let c_dielectric = 1.0 + F0_dielectric * multiscattering_factor;
    let specular_a = mix(c_dielectric * F0_dielectric, c_metal * F0_metal, material.metallic);
    let F90_dielectric = calculate_F90_dielectric(material.reflectance);
    let specular_b = mix(c_dielectric * (F90_dielectric - F0_dielectric), c_metal * (1.0 - F0_metal), material.metallic);
    let a2 = material.roughness * material.roughness;
    return BsdfEvalContext(
        wo,
        world_normal,
        NdotV,
        rho.diffuse / PI,
        specular_a,
        specular_b,
        material.roughness,
        a2,
        sqrt((NdotV - a2 * NdotV) * NdotV + a2),
        material.roughness > PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD,
    );
}

/// Evaluates to `dot(world_normal, wi)`, for weighting light by cosine alone
fn cosine_eval_context(world_normal: vec3<f32>) -> BsdfEvalContext {
    return BsdfEvalContext(world_normal, world_normal, 1.0, vec3(1.0), vec3(0.0), vec3(0.0), 0.0, 0.0, 0.0, false);
}

fn evaluate_bsdf_with_context(ctx: BsdfEvalContext, wi: vec3<f32>) -> vec3<f32> {
    let NdotL = dot(ctx.world_normal, wi);
    if NdotL < 0.0001 || ctx.NdotV < 0.0001 { return vec3(0.0); }
    var bsdf = ctx.diffuse * NdotL;

    if ctx.specular_enabled {
        let H = normalize(wi + ctx.wo);
        let NdotH = min(dot(ctx.world_normal, H), 1.0);
        let LdotH = dot(wi, H);
        if NdotH >= 0.0001 && LdotH >= 0.0001 {
            let D = D_GGX(ctx.roughness, NdotH, cross(ctx.world_normal, H));
            let lambdaV = NdotL * ctx.lambda_v_sqrt;
            let lambdaL = ctx.NdotV * sqrt((NdotL - ctx.a2 * NdotL) * NdotL + ctx.a2);
            let V = 0.5 / (lambdaV + lambdaL);
            let s = pow5(saturate(1.0 - LdotH));
            bsdf += (D * V * NdotL) * (ctx.specular_a + ctx.specular_b * s);
        }
    }
    return bsdf;
}

struct LobeReflectances {
    specular: vec3<f32>,
    diffuse: vec3<f32>,
}

/// Hemispherical reflectance of each lobe
fn lobe_reflectances(material: ResolvedMaterial, F_ab: vec2<f32>) -> LobeReflectances {
    let F0_metal = material.base_color;
    let F0_dielectric = calculate_F0_dielectric(vec3(material.reflectance));
    let multiscattering_factor = 1.0 / (F_ab.x + F_ab.y) - 1.0;
    let rho_specular_metallic = (F0_metal * F_ab.x + F_ab.y) * (1.0 + F0_metal * multiscattering_factor);
    let F90_dielectric = calculate_F90_dielectric(material.reflectance);
    let rho_specular_dielectric = (F0_dielectric * F_ab.x + F90_dielectric * F_ab.y) * (1.0 + F0_dielectric * multiscattering_factor);
    return LobeReflectances(
        mix(rho_specular_dielectric, rho_specular_metallic, material.metallic),
        (1.0 - material.metallic) * (1.0 - rho_specular_dielectric) * material.base_color,
    );
}

/// Share of a surface's total reflectance that leaves through the specular lobe, in 0..1.
fn specular_fraction(material: ResolvedMaterial, F_ab: vec2<f32>) -> f32 {
    let rho = lobe_reflectances(material, F_ab);
    let specular_luminance = luminance(rho.specular);
    return specular_luminance / max(specular_luminance + luminance(rho.diffuse), 0.0001);
}

fn specular_lobe_sampling_probability(material: ResolvedMaterial, F_ab: vec2<f32>) -> f32 {
    let energy_probability = specular_fraction(material, F_ab);

    // Give smooth dielectric reflections more specular samples to prevent undersampling
    let roughness_biased_probability = mix(0.5, energy_probability, material.perceptual_roughness);
    return max(energy_probability, roughness_biased_probability);
}

/// https://gpuopen.com/download/Bounded_VNDF_Sampling_for_Smith-GGX_Reflections.pdf (Listing 1)
/// Result is invalid when output.z <= 0.0, and must be discarded
fn sample_ggx_vndf(wi_tangent: vec3<f32>, roughness: f32, rng: ptr<function, u32>) -> vec3<f32> {
    // Mirror BSDF case
    if roughness <= PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD {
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

/// https://gpuopen.com/download/Bounded_VNDF_Sampling_for_Smith-GGX_Reflections.pdf (Listing 2)
fn ggx_vndf_pdf(wi_tangent: vec3<f32>, wo_tangent: vec3<f32>, roughness: f32) -> f32 {
    // Mirror BSDF case
    if roughness <= PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD {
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

fn ggx_vndf_sample_invalid(ray_tangent: vec3<f32>) -> bool {
    return !(ray_tangent.z > 0.0);
}

/// Reflectance at grazing angles.
///
/// Schlick's approximation reflects too much light when F0 is low, so lower F90 to match the average of the exact
/// Fresnel equations.
/// See https://blog.selfshadow.com/publications/s2017-shading-course/imageworks/s2017_pbs_imageworks_slides_v2.pdf#page=23.
fn calculate_F90_dielectric(reflectance: f32) -> f32 {
    // F0 = 0.16 * reflectance^2, see calculate_F0_dielectric
    let F0_sqrt = 0.4 * saturate(reflectance);
    let F0 = F0_sqrt * F0_sqrt;
    // Fit for the average of the exact Fresnel equations (page 23): (ior - 1) / (4.08567 + 1.00071 * ior)
    // Plugging in ior = (1 + F0_sqrt) / (1 - F0_sqrt) and simplifying gives:
    let F_average = 2.0 * F0_sqrt / (5.08638 - 3.08496 * F0_sqrt);
    // The average of Schlick's approximation is F0 + (F90 - F0) / 21 (page 28). Set it equal to F_average and solve for F90.
    return saturate(F0 + 21.0 * (F_average - F0));
}

/// Scale/bias approximation
fn F_AB(perceptual_roughness: f32, NdotV: f32) -> vec2<f32> {
    let uv = (vec2(NdotV, perceptual_roughness) * 63.0 + 0.5) / 64.0;
    return textureSampleLevel(brdf_dfg_lut, linear_sampler, uv, 0.0).rg;
}
