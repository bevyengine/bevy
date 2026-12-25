import bevy_render::maths::{PI, HALF_PI};

/// Approximates single-bounce ambient occlusion to multi-bounce ambient occlusion
/// https://blog.selfshadow.com/publications/s2016-shading-course/activision/s2016_pbs_activision_occlusion.pdf#page=78
fn ssao_multibounce(visibility: f32, base_color: vec3<f32>) -> vec3<f32> {
    let a = 2.0404 * base_color - 0.3324;
    let b = -4.7951 * base_color + 0.6417;
    let c = 2.7552 * base_color + 0.6903;
    let x = vec3<f32>(visibility);
    return max(x, ((x * a + b) * x + c) * x);
}

/// Estimates specular occlusion from ambient occlusion.
/// Lagarde and Rousiers 2014, "Moving Frostbite to Physically Based Rendering"
fn ssao_specular_occlusion(ssao: f32, NdotV: f32, roughness: f32) -> f32 {
    return saturate(pow(NdotV + ssao, exp2(-16.0 * roughness - 1.0)) - 1.0 + ssao);
}
