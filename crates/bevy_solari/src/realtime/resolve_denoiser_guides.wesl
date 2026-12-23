import bevy_pbr::deferred::types::unpack_24bit_normal;
import bevy_pbr::render::pbr_functions::{calculate_diffuse_color, calculate_F0};
import bevy_render::utils::{octahedral_decode, octahedral_encode};
import bevy_render::maths::affine3_to_square;
import package::realtime::gbuffer_utils::{gpixel_resolve, ResolvedGPixel};
import package::realtime::bindings::{gbuffer, depth_buffer, load_motion_vector, motion_vectors, previous_view, view, diffuse_albedo, specular_albedo, normal_roughness, denoiser_depth, specular_motion_vectors, psr_records_a, psr_records_b, psr_records_c, PsrRecordA, PsrRecordB, PsrRecordC};
import package::scene::brdf::{evaluate_mirror_brdf, F_AB, lobe_reflectances, specular_fraction};
import package::scene::bindings::{geometry_ids, load_vertices, previous_frame_transforms, transform_positions, transforms, MIRROR_ROUGHNESS_THRESHOLD, ResolvedMaterial, ResolvedRayHitFull};

enable wgpu_ray_query;

/// A surface is replaced outright only when nearly all of its reflectance leaves through the delta
/// lobe.
const FULL_REPLACEMENT_FRACTION = 0.9;

/// How far a reflector's virtual image may shift between neighboring pixels, as a fraction of the
/// virtual distance itself, before the surface is treated as too curved to replace.
const MAX_VIRTUAL_DEPTH_JITTER = 0.002;

/// Even a perfectly flat surface measures a small nonzero normal change, because G-buffer normals are
/// 24-bit octahedral and neighboring texels round differently.
const NORMAL_QUANTIZATION_FLOOR = 0.002;

/// Distance, in meters, standing in for "infinitely far" when a mirror ray finds nothing.
const ENVIRONMENT_VIRTUAL_DISTANCE = 10000.0;

const PSR_RECORD_VALID: u32 = 1u << 24u;
const PSR_RECORD_REPLACE_FULLY: u32 = 1u << 25u;
const PSR_RECORD_MIRROR_PARITY_ODD: u32 = 1u << 26u;
const PSR_RECORD_ENVIRONMENT_MISS: u32 = 1u << 27u;
const PSR_RECORD_INSTANCE_MASK: u32 = (1u << 24u) - 1u;
const PSR_THROUGHPUT_ONE: u32 = (1023u << 20u) | (1023u << 10u) | 1023u;

@compute @workgroup_size(8, 8, 1)
fn resolve_denoiser_guides(@builtin(global_invocation_id) global_id: vec3<u32>) {
    let pixel_id = global_id.xy;
    if any(pixel_id >= vec2u(view.main_pass_viewport.zw)) { return; }

    let depth = textureLoad(depth_buffer, pixel_id, 0);
    textureStore(denoiser_depth, pixel_id, vec4(depth));

    if depth == 0.0 {
        resolve_sky_defaults(pixel_id);
    } else {
        let surface = gpixel_resolve(textureLoad(gbuffer, pixel_id, 0), depth, pixel_id, view.main_pass_viewport.zw, view.world_from_clip, view.world_position);
        resolve_defaults(pixel_id, surface);
        finalize_psr_pixel(pixel_id, surface);
    }

    // Clear the record so the next frame doesn't reuse it
    psr_records_a[psr_record_index(pixel_id)].instance_id_and_flags = 0u;
}

/// Defaults for sky pixels from the DLSS-RR integration guide: diffuse albedo 0.5, and specular albedo, normal and roughness 0
fn resolve_sky_defaults(pixel_id: vec2<u32>) {
    textureStore(specular_motion_vectors, pixel_id, vec4(load_motion_vector(pixel_id), vec2(0.0)));
    textureStore(diffuse_albedo, pixel_id, vec4(0.5));
    textureStore(specular_albedo, pixel_id, vec4(0.0));
    textureStore(normal_roughness, pixel_id, vec4(0.0));
}

/// Write the guide buffers from the G-buffer, without primary surface replacement
fn resolve_defaults(pixel_id: vec2<u32>, surface: ResolvedGPixel) {
    let F0 = calculate_F0(surface.material.base_color, surface.material.metallic, vec3(surface.material.reflectance));
    let wo = normalize(view.world_position - surface.world_position);

    textureStore(diffuse_albedo, pixel_id, vec4(calculate_diffuse_color(surface.material.base_color, surface.material.metallic, 0.0, 0.0), 0.0));
    textureStore(specular_albedo, pixel_id, vec4(env_brdf_approx2(F0, surface.material.roughness, surface.world_normal, wo), 0.0));
    textureStore(normal_roughness, pixel_id, vec4(surface.world_normal, surface.material.perceptual_roughness));

    // Smooth surfaces get their specular motion vector from the PSR record. On frames where the path took the
    // diffuse lobe there is no record, so keep last frame's specular motion vector instead of writing the surface
    // one here. Otherwise the guide would flip between the two from frame to frame, and the denoiser would blur
    // the reflection instead of reprojecting it.
    if !needs_specular_motion_vector(surface.material.roughness) {
        textureStore(specular_motion_vectors, pixel_id, vec4(load_motion_vector(pixel_id), vec2(0.0)));
    }
}

/// Primary surface replacement from the pixel's PSR record, if it has one
fn finalize_psr_pixel(pixel_id: vec2<u32>, x1: ResolvedGPixel) {
    let i = psr_record_index(pixel_id);
    let a = psr_records_a[i];
    if (a.instance_id_and_flags & PSR_RECORD_ENVIRONMENT_MISS) != 0u {
        psr_environment_miss(pixel_id, normalize(view.world_position - x1.world_position));
        return;
    }

    if (a.instance_id_and_flags & PSR_RECORD_VALID) == 0u { return; }

    let b = psr_records_b[i];
    let c = psr_records_c[i];

    var psr: PsrState;
    psr.finished = true;
    psr.replace_fully = (a.instance_id_and_flags & PSR_RECORD_REPLACE_FULLY) != 0u;
    psr.mirror_parity_odd = (a.instance_id_and_flags & PSR_RECORD_MIRROR_PARITY_ODD) != 0u;
    psr.reflection_length = a.reflection_length;

    let x1_wo = normalize(view.world_position - x1.world_position);
    let x1_F_ab = F_AB(x1.material.perceptual_roughness, max(dot(x1.world_normal, x1_wo), 0.0001));

    // The record leaves out the primary surface, so add its reflection back from the G-buffer
    psr.mirror_rotor = quaternion_multiply(mirror_chain_rotor(x1.world_normal, false), vec4(unpack2x16float(b.mirror_rotor_xy), unpack2x16float(b.mirror_rotor_zw)));
    let x1_mirror_wi = 2.0 * dot(x1.world_normal, x1_wo) * x1.world_normal - x1_wo;
    let x1_delta = has_delta_specular_lobe(x1.material);
    psr.throughput = psr_bounce_reflectance(x1_wo, x1_mirror_wi, x1.world_normal, x1.material, x1_F_ab, x1_delta) * unpack_unorm10x3(b.throughput);

    // Rebuild the parts of the hit that `replace_primary_surface` uses
    let ray_barycentrics = unpack2x16unorm(a.barycentrics);
    var ray_hit: ResolvedRayHitFull;
    ray_hit.instance_id = a.instance_id_and_flags & PSR_RECORD_INSTANCE_MASK;
    ray_hit.triangle_id = a.triangle_id;
    ray_hit.barycentrics = vec3(1.0 - ray_barycentrics.x - ray_barycentrics.y, ray_barycentrics);
    ray_hit.world_normal = octahedral_decode(unpack2x16unorm(b.hit_normal));

    let base_color_metallic = unpack4x8unorm(c.base_color_metallic);
    let roughness_reflectance = unpack2x16unorm(c.roughness_reflectance);
    ray_hit.material.base_color = base_color_metallic.rgb * base_color_metallic.rgb;
    ray_hit.material.metallic = base_color_metallic.a;
    ray_hit.material.perceptual_roughness = roughness_reflectance.x;
    ray_hit.material.roughness = roughness_reflectance.x * roughness_reflectance.x;
    ray_hit.material.reflectance = roughness_reflectance.y;

    replace_primary_surface(pixel_id, psr, ray_hit, x1.material, x1.world_position, x1.world_normal, x1_wo, x1_F_ab);
}

fn psr_environment_miss(pixel_id: vec2<u32>, primary_wo: vec3<f32>) {
    let far_position = view.world_position - (primary_wo * ENVIRONMENT_VIRTUAL_DISTANCE);
    textureStore(specular_motion_vectors, pixel_id, vec4(calculate_motion_vector(far_position, far_position), vec2(0.0)));
}

/// Primary surface replacement for perfect mirrors. The reflection chain has been followed to its
/// first non-mirror hit; write that surface's attributes, reflected into the mirror's virtual space,
/// to the denoiser guide buffers so the denoiser treats this pixel as directly seeing it.
/// https://developer.nvidia.com/blog/rendering-perfect-reflections-and-refractions-in-path-traced-games/#primary_surface_replacement
fn replace_primary_surface(
    pixel_id: vec2<u32>,
    psr: PsrState,
    ray_hit: ResolvedRayHitFull,
    primary_material: ResolvedMaterial,
    primary_world_position: vec3<f32>,
    primary_normal: vec3<f32>,
    primary_wo: vec3<f32>,
    primary_F_ab: vec2<f32>,
) {
    let primary_distance = length(primary_world_position - view.world_position);
    let path_length = primary_distance + psr.reflection_length;

    // Too curved to track the reflection; fall back to the surface's own motion so the guide is not stale
    if psr.replace_fully && 2.0 * reflector_curvature(pixel_id, primary_normal) * psr.reflection_length > MAX_VIRTUAL_DEPTH_JITTER * path_length {
        textureStore(specular_motion_vectors, pixel_id, vec4(load_motion_vector(pixel_id), vec2(0.0)));
        return;
    }

    let virtual_position = primary_world_position - (primary_wo * psr.reflection_length);
    let world_motion = psr_hit_world_motion(ray_hit.instance_id, ray_hit.triangle_id, ray_hit.barycentrics);
    let virtual_previous_position = virtual_position + apply_mirror_chain(psr, world_motion);
    let specular_motion_vector = calculate_motion_vector(virtual_position, virtual_previous_position);

    textureStore(specular_motion_vectors, pixel_id, vec4(specular_motion_vector, vec2(0.0)));

    if !psr.replace_fully {
        return;
    }

    let wo = normalize(view.world_position - virtual_position);
    let virtual_normal = normalize(apply_mirror_chain(psr, ray_hit.world_normal));

    let primary_depth = textureLoad(depth_buffer, pixel_id, 0);
    textureStore(denoiser_depth, pixel_id, vec4(primary_depth * primary_distance / path_length));
    @if(MOTION_VECTORS_READ_WRITE)
    textureStore(motion_vectors, pixel_id, vec4(specular_motion_vector, vec2(0.0)));

    let reflected_diffuse = calculate_diffuse_color(ray_hit.material.base_color, ray_hit.material.metallic, 0.0, 0.0);
    let reflected_F0 = calculate_F0(ray_hit.material.base_color, ray_hit.material.metallic, vec3(ray_hit.material.reflectance));
    let reflected_specular = env_brdf_approx2(reflected_F0, ray_hit.material.roughness, virtual_normal, wo);

    let own_diffuse = calculate_diffuse_color(primary_material.base_color, primary_material.metallic, 0.0, 0.0);
    let own_F0 = calculate_F0(primary_material.base_color, primary_material.metallic, vec3(primary_material.reflectance));
    let own_specular = env_brdf_approx2(own_F0, primary_material.roughness, primary_normal, primary_wo);

    let specular_fraction = specular_fraction(primary_material, primary_F_ab);

    textureStore(diffuse_albedo, pixel_id, vec4(psr.throughput * reflected_diffuse + own_diffuse, 0.0));
    textureStore(specular_albedo, pixel_id, vec4(mix(own_specular, psr.throughput * reflected_specular, specular_fraction), 0.0));
    textureStore(normal_roughness, pixel_id, vec4(virtual_normal, ray_hit.material.perceptual_roughness));
}

/// World-space motion of the hit point since the previous frame. Zero if its instance didn't move.
fn psr_hit_world_motion(instance_id: u32, triangle_id: u32, barycentrics: vec3<f32>) -> vec3<f32> {
    let current = transforms[instance_id];
    let previous = previous_frame_transforms[instance_id];
    if all(current[0] == previous[0]) && all(current[1] == previous[1]) && all(current[2] == previous[2]) {
        return vec3(0.0);
    }

    let vertices = load_vertices(geometry_ids[instance_id], triangle_id);
    let motion = transform_positions(affine3_to_square(previous) - affine3_to_square(current), vertices);
    return mat3x3(motion[0], motion[1], motion[2]) * barycentrics;
}

/// Angle, in radians, that the shading normal changes over one pixel in screen space.
fn reflector_curvature(pixel_id: vec2<u32>, normal: vec3<f32>) -> f32 {
    let max_pixel_id = vec2<u32>(view.main_pass_viewport.zw) - vec2(1u);
    let right = load_gbuffer_normal(min(pixel_id + vec2(1u, 0u), max_pixel_id));
    let down = load_gbuffer_normal(min(pixel_id + vec2(0u, 1u), max_pixel_id));

    let min_cos = min(dot(normal, right), dot(normal, down));
    let angle = sqrt(max(0.0, 2.0 * (1.0 - min_cos)));
    return max(0.0, angle - NORMAL_QUANTIZATION_FLOOR);
}

fn load_gbuffer_normal(pixel_id: vec2<u32>) -> vec3<f32> {
    return octahedral_decode(unpack_24bit_normal(textureLoad(gbuffer, pixel_id, 0).a));
}

fn apply_mirror_chain(psr: PsrState, v: vec3<f32>) -> vec3<f32> {
    var reflected = v;
    if psr.mirror_parity_odd {
        reflected.z = -reflected.z;
    }

    let t = 2.0 * cross(psr.mirror_rotor.xyz, reflected);
    return reflected + psr.mirror_rotor.w * t + cross(psr.mirror_rotor.xyz, t);
}

fn calculate_motion_vector(world_position: vec3<f32>, previous_world_position: vec3<f32>) -> vec2<f32> {
    let clip_position_t = view.unjittered_clip_from_world * vec4(world_position, 1.0);
    let clip_position = clip_position_t.xy / clip_position_t.w;

    let previous_clip_position_t = previous_view.unjittered_clip_from_world * vec4(previous_world_position, 1.0);
    let previous_clip_position = previous_clip_position_t.xy / previous_clip_position_t.w;

    // Motion vectors are UV-space offsets in [-1, 1], from one corner to the diagonally-opposite one.
    // A clip-space diagonal difference is in [-2, 2], so scale by 0.5, and flip y since V goes down
    // where clip-space y goes up.
    return (clip_position - previous_clip_position) * vec2(0.5, -0.5);
}

fn env_brdf_approx2(specular_color: vec3<f32>, alpha: f32, N: vec3<f32>, V: vec3<f32>) -> vec3<f32> {
    let NoV = abs(dot(N, V));

    var X: vec4<f32>;
    X.x = 1.0;
    X.y = NoV;
    X.z = NoV * NoV;
    X.w = NoV * X.z;

    var Y: vec4<f32>;
    Y.x = 1.0;
    Y.y = alpha;
    Y.z = alpha * alpha;
    Y.w = alpha * Y.z;

    let M1 = mat2x2<f32>(0.99044, 1.29678, -1.28514, -0.755907);
    let M2 = mat3x3<f32>(1.0, 20.3225, 121.563, 2.92338, -27.0302, 626.13, 59.4188, 222.592, 316.627);
    let M3 = mat2x2<f32>(0.0365463, 9.0632, 3.32707, -9.04756);
    let M4 = mat3x3<f32>(1.0, 9.04401, 5.56589, 3.59685, -16.3174, 19.7886, -1.36772, 9.22949, -20.2123);

    var bias = dot(M1 * X.xy, Y.xy) / dot(M2 * X.xyw, Y.xyw);
    let scale = dot(M3 * X.xy, Y.xy) / dot(M4 * X.xzw, Y.xyw);

    bias *= saturate(specular_color.g * 50.0);

    return fma(specular_color, vec3(max(0.0, scale)), vec3(max(0.0, bias)));
}

/// Mirror chain state for the path loop. Values that come from the G-buffer aren't stored here, since
/// `resolve_denoiser_guides` reloads them.
struct PsrState {
    finished: bool,
    /// If true, the primary surface is replaced with the reflected hit. If false, only the specular motion
    /// vector is written. Set from the primary surface, and false for glossy surfaces.
    replace_fully: bool,
    /// Whether the chain can continue through mirrors past the primary surface
    primary_has_delta_specular: bool,
    /// Product of the mirror reflections in the chain, as a rotor and whether the reflection count is odd.
    /// The rotor is only set in `resolve_denoiser_guides`. During the path loop, `PsrRecordB` holds it.
    mirror_rotor: vec4<f32>,
    mirror_parity_odd: bool,
    /// Distance from the primary surface to the hit, through every mirror. The camera to primary surface
    /// distance is added in `resolve_denoiser_guides`.
    reflection_length: f32,
    /// Product of the reflectance at each mirror in the chain. Only set in `resolve_denoiser_guides`.
    throughput: vec3<f32>,
    /// If this pixel's `PsrRecordB` has been initialized
    chained: bool,
}

fn psr_init(material: ResolvedMaterial) -> PsrState {
    var psr: PsrState;
    psr.finished = !needs_specular_motion_vector(material.roughness);
    psr.replace_fully = is_delta_mirror(material);
    psr.primary_has_delta_specular = has_delta_specular_lobe(material);

    // The chain opens with the primary surface's own reflection, so parity starts odd.
    psr.mirror_parity_odd = true;
    psr.reflection_length = 0.0;
    psr.chained = false;
    return psr;
}

/// Fold one more mirror into the chain, equivalent to right-multiplying the chain's matrix by this
/// mirror's Householder reflection.
/// https://en.wikipedia.org/wiki/Householder_transformation
///
/// A product of k Householder reflections is orthogonal with determinant (-1)^k, so it is a rotation
/// when k is even, and a rotation composed with any one fixed reflection when k is odd.
///
/// The product is stored in `PsrRecordB` rather than `PsrState`, to keep it out of registers during ray queries.
fn psr_chain_mirror(pixel_id: vec2<u32>, psr: PsrState, plane_normal: vec3<f32>) -> PsrState {
    let i = psr_record_index(pixel_id);
    let factor = mirror_chain_rotor(plane_normal, psr.mirror_parity_odd);

    if psr.chained {
        let b = psr_records_b[i];
        let rotor = quaternion_multiply(vec4(unpack2x16float(b.mirror_rotor_xy), unpack2x16float(b.mirror_rotor_zw)), factor);
        psr_records_b[i].mirror_rotor_xy = pack2x16float(rotor.xy);
        psr_records_b[i].mirror_rotor_zw = pack2x16float(rotor.zw);
    } else {
        psr_records_b[i] = PsrRecordB(pack2x16float(factor.xy), pack2x16float(factor.zw), PSR_THROUGHPUT_ONE, 0u);
    }

    var chained = psr;
    chained.mirror_parity_odd = !psr.mirror_parity_odd;
    chained.chained = true;
    return chained;
}

/// Multiply a mirror's reflectance into the throughput in `PsrRecordB`
fn psr_chain_throughput(pixel_id: vec2<u32>, reflectance: vec3<f32>) {
    let i = psr_record_index(pixel_id);
    psr_records_b[i].throughput = pack_unorm10x3(unpack_unorm10x3(psr_records_b[i].throughput) * reflectance);
}

/// Store the hit at the end of the mirror chain. Primary surface replacement happens later in
/// `resolve_denoiser_guides`, to keep it out of the path tracing loop.
fn psr_record_hit(pixel_id: vec2<u32>, psr: PsrState, ray_instance_custom_data: u32, ray_primitive_index: u32, ray_barycentrics: vec2<f32>, hit_normal: vec3<f32>, hit_material: ResolvedMaterial) {
    let i = psr_record_index(pixel_id);

    var flags = PSR_RECORD_VALID;
    if psr.replace_fully { flags |= PSR_RECORD_REPLACE_FULLY; }
    if psr.mirror_parity_odd { flags |= PSR_RECORD_MIRROR_PARITY_ODD; }
    psr_records_a[i] = PsrRecordA(ray_instance_custom_data | flags, ray_primitive_index, pack2x16unorm(ray_barycentrics), psr.reflection_length);

    let packed_normal = pack2x16unorm(octahedral_encode(hit_normal));
    if psr.chained {
        psr_records_b[i].hit_normal = packed_normal;
    } else {
        psr_records_b[i] = PsrRecordB(pack2x16float(vec2(0.0)), pack2x16float(vec2(0.0, 1.0)), PSR_THROUGHPUT_ONE, packed_normal);
    }

    psr_records_c[i] = PsrRecordC(
        pack4x8unorm(vec4(sqrt(hit_material.base_color), hit_material.metallic)),
        pack2x16unorm(vec2(hit_material.perceptual_roughness, hit_material.reflectance)),
    );
}

/// Record that the mirror chain hit the environment
fn psr_record_environment_miss(pixel_id: vec2<u32>) {
    psr_records_a[psr_record_index(pixel_id)].instance_id_and_flags = PSR_RECORD_ENVIRONMENT_MISS;
}

fn psr_record_index(pixel_id: vec2<u32>) -> u32 {
    return pixel_id.x + pixel_id.y * u32(view.main_pass_viewport.z);
}

fn needs_specular_motion_vector(roughness: f32) -> bool {
    return roughness <= 0.0625;
}

fn has_delta_specular_lobe(material: ResolvedMaterial) -> bool {
    return material.roughness <= MIRROR_ROUGHNESS_THRESHOLD;
}

fn is_delta_mirror(material: ResolvedMaterial) -> bool {
    return material.roughness <= MIRROR_ROUGHNESS_THRESHOLD
        && specular_fraction(material, F_AB(material.perceptual_roughness, 1.0)) >= FULL_REPLACEMENT_FRACTION;
}

fn psr_bounce_reflectance(wo: vec3<f32>, wi: vec3<f32>, normal: vec3<f32>, material: ResolvedMaterial, F_ab: vec2<f32>, delta: bool) -> vec3<f32> {
    if delta {
        return evaluate_mirror_brdf(wo, wi, normal, material);
    }
    return lobe_reflectances(material, F_ab).specular;
}

/// The rotation half of `H(n) * F` at even parity, or of `F * H(n)` at odd, where `H(n)` is the
/// Householder reflection about `plane_normal` and `F` the fixed z-axis one.
fn mirror_chain_rotor(plane_normal: vec3<f32>, parity_odd: bool) -> vec4<f32> {
    if parity_odd {
        return vec4(plane_normal.y, -plane_normal.x, 0.0, plane_normal.z);
    }
    return vec4(-plane_normal.y, plane_normal.x, 0.0, plane_normal.z);
}

fn quaternion_multiply(a: vec4<f32>, b: vec4<f32>) -> vec4<f32> {
    return vec4(a.w * b.xyz + b.w * a.xyz + cross(a.xyz, b.xyz), a.w * b.w - dot(a.xyz, b.xyz));
}

fn pack_unorm10x3(v: vec3<f32>) -> u32 {
    let q = vec3<u32>(round(saturate(v) * 1023.0));
    return q.x | (q.y << 10u) | (q.z << 20u);
}

fn unpack_unorm10x3(p: u32) -> vec3<f32> {
    return vec3<f32>(vec3(p & 1023u, (p >> 10u) & 1023u, (p >> 20u) & 1023u)) / 1023.0;
}
