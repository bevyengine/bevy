import bevy_core_pipeline::tonemapping::tonemapping_luminance as luminance;
import bevy_pbr::render::utils::{rand_f, rand_vec2f};
import bevy_render::view::View;
import package::scene::bsdf::{evaluate_bsdf, bsdf_pdf, sample_and_evaluate_bsdf, F_AB};
import package::scene::light_sampling::{sample_random_light, area_to_solid_angle_pdf, emissive_light_area_pdf, power_heuristic, sample_environment_map_light, total_light_count};
import package::scene::bindings::{trace_ray, resolve_ray_hit_full, RAY_T_MIN, RAY_T_MAX, PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD};
import package::scene::ray_cone::{ray_cone_from_camera, ray_cone_propagate, ray_cone_scatter};

enable wgpu_ray_query;

@group(1) @binding(0) var accumulation_texture: texture_storage_2d<rgba32float, read_write>;
@group(1) @binding(1) var view_output: texture_storage_2d<rgba16float, write>;
@group(1) @binding(2) var<uniform> view: View;

@compute @workgroup_size(8, 8, 1)
fn pathtrace(@builtin(global_invocation_id) global_id: vec3<u32>) {
    if any(global_id.xy >= vec2u(view.viewport.zw)) {
        return;
    }

    let old_color = textureLoad(accumulation_texture, global_id.xy);

    // Setup RNG
    let pixel_index = global_id.x + global_id.y * u32(view.viewport.z);
    let frame_index = u32(old_color.a) * 5782582u;
    var rng = pixel_index + frame_index;

    // Shoot the first ray from the camera
    let pixel_center = vec2<f32>(global_id.xy) + 0.5;
    let jitter = rand_vec2f(&rng) - 0.5;
    let pixel_uv = (pixel_center + jitter) / view.viewport.zw;
    let pixel_ndc = (pixel_uv * 2.0) - 1.0;
    let primary_ray_target = view.world_from_clip * vec4(pixel_ndc.x, -pixel_ndc.y, 1.0, 1.0);
    var ray_origin = view.world_position;
    var ray_direction = normalize((primary_ray_target.xyz / primary_ray_target.w) - ray_origin);
    var ray_t_min = 0.0;
    var ray_cone = ray_cone_from_camera(view.clip_from_view, view.viewport.w, view.mip_bias);

    // Path trace
    var radiance = vec3(0.0);
    var throughput = vec3(1.0);
    var p_bounce = 0.0;
    loop {
        let ray = trace_ray(ray_origin, ray_direction, ray_t_min, RAY_T_MAX, RAY_FLAG_NONE);
        if ray.kind != RAY_QUERY_INTERSECTION_NONE {
            let wo = -ray_direction;
            ray_cone = ray_cone_propagate(ray_cone, ray.t);
            let ray_hit = resolve_ray_hit_full(ray, wo, ray_cone.width);
            let NdotV = max(dot(ray_hit.world_normal, wo), 0.0001);
            let F_ab = F_AB(ray_hit.material.perceptual_roughness, NdotV);

            // Emissive contribution
            var mis_weight = 1.0;
            let cos_theta_light = dot(ray_hit.geometric_world_normal, wo);
            if cos_theta_light > 0.0 {
                if p_bounce != 0.0 { // Not first bounce
                    let p_light = area_to_solid_angle_pdf(emissive_light_area_pdf(ray_hit, total_light_count()), ray.t, cos_theta_light);
                    mis_weight = power_heuristic(p_bounce, p_light);
                }

                radiance += mis_weight * throughput * ray_hit.material.emissive;
            }

            // Sample direct lighting, unless the surface is a perfectly smooth metal
            let is_perfectly_smooth_metal = ray_hit.material.roughness <= PERFECTLY_SMOOTH_ROUGHNESS_THRESHOLD && ray_hit.material.metallic > 0.9999;
            if !is_perfectly_smooth_metal && total_light_count() > 0u {
                let direct_lighting = sample_random_light(ray_hit.world_position, ray_hit.world_normal, &rng);

                mis_weight = 1.0;
                if direct_lighting.bsdf_rays_can_hit {
                    let pdf_of_bounce = bsdf_pdf(wo, direct_lighting.wi, ray_hit.world_normal, ray_hit.material, F_ab);
                    mis_weight = power_heuristic(1.0 / direct_lighting.inverse_solid_angle_pdf, pdf_of_bounce);
                }

                let direct_lighting_bsdf = evaluate_bsdf(wo, direct_lighting.wi, ray_hit.world_normal, ray_hit.material, F_ab);
                radiance += mis_weight * throughput * direct_lighting.radiance * direct_lighting.inverse_pdf * direct_lighting_bsdf;
            }

            // Sample new ray direction from the material BSDF for next bounce and apply the BSDF
            let next_bounce = sample_and_evaluate_bsdf(wo, ray_hit.world_normal, ray_hit.material, F_ab, &rng);
            if next_bounce.pdf == 0.0 || dot(next_bounce.wi, ray_hit.geometric_world_normal) <= 0.0 { break; }
            ray_cone = ray_cone_scatter(ray_cone, ray_direction, ray_hit.vertex_world_normal, ray_hit.curvature, ray_hit.material.roughness, next_bounce.lobe, p_bounce == 0.0);
            ray_direction = next_bounce.wi;
            ray_origin = ray_hit.world_position + (ray_hit.vertex_world_normal * RAY_T_MIN);
            ray_t_min = RAY_T_MIN;
            p_bounce = next_bounce.pdf;
            throughput *= next_bounce.throughput;

            // Russian roulette for early termination
            let rr = saturate(luminance(throughput));
            if rand_f(&rng) >= rr { break; }
            throughput /= rr;
        } else {
            radiance += throughput * sample_environment_map_light(ray_direction);
            break;
        }
    }

    // Camera exposure
    radiance *= view.exposure;

    // Accumulation over time via running average
    let new_color = mix(old_color.rgb, radiance, 1.0 / (old_color.a + 1.0));
    textureStore(accumulation_texture, global_id.xy, vec4(new_color, old_color.a + 1.0));
    textureStore(view_output, global_id.xy, vec4(new_color, 1.0));
}
