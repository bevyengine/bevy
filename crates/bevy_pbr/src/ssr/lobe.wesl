//! How the reflections of rough surfaces look on screen, for approximate mode.
//!
//! In approximate mode, every ray is a mirror ray. A rough surface reflects light
//! from a lobe of directions around it, which spreads its reflection out, the
//! more the further the ray went. `trace.wesl` writes what the rays found to the
//! base of two pyramids, `reflection_pyramid.wesl` blurs them into the levels
//! after it, `blur.wesl` adds up the levels that make up the lobe of each pixel
//! that was traced, and `approximate.wesl` interpolates between those.

import package::{
    render::{
        pbr_types,
        mesh_view_bindings::{ssr_settings, view},
        view_transformations::{depth_ndc_to_view_z, frag_coord_to_ndc, position_ndc_to_world},
    },
    ssr::{
        common::{pixel_to_trace_coord, trace_texel_to_pixel, trace_texture},
        raymarch::is_orthographic,
    },
};
import bevy_render::{maths::PI, utils::octahedral_decode};

/// The scale of the Student-t that `lobe_share` splits up, over the standard
/// deviation that `lobe_sigma` returns. That's √2 α over 1.093 α.
const LOBE_SCALE: f32 = 1.294;

/// The standard deviation of the blur of a level of the pyramids, in its texels:
/// that of the pyramid's tents, the bilinear tap, and the pairs of taps in
/// `blur_level`.
const LEVEL_SIGMA: f32 = 0.82;

/// The most levels that the pyramids have; `REFLECTION_PYRAMID_MIPS` in Rust.
const MAX_PYRAMID_LEVELS: u32 = 8u;

/// The side of a tile of `tile_reach`; see `tiles.wesl`.
const TILE_SIZE: f32 = 16.0;

/// How far the blur of the hits reaches into each tile of the trace texture, in its
/// texels, squared, or 0 where none do; see `tiles.wesl`.
@group(2) @binding(12) var tile_reach: texture_2d<f32>;

/// Whether the blur of any hit reaches the tile of a point of the trace texture.
fn hits_reach_tile(trace_coord: vec2<f32>) -> bool {
    let last = vec2<i32>(textureDimensions(tile_reach)) - 1;
    let tile = clamp(vec2<i32>(floor(trace_coord / TILE_SIZE)), vec2(0), last);
    return textureLoad(tile_reach, tile, 0).x > 0.0;
}

/// How a pixel's reflected lobe looks on screen.
struct Cone {
    /// The pixel's position in the trace texture and the pyramids.
    uv: vec2<f32>,
    trace_size: vec2<f32>,
    /// The directions on screen of the lobe's long and narrow axes.
    along_axis: vec2<f32>,
    across_axis: vec2<f32>,
    /// How wide the lobe is across, over how long it is.
    aspect: f32,
    /// The cosine between its long axis and the plane of incidence on screen.
    incidence: f32,
    /// The elevation of the mirror ray over the surface, its tangent, and the
    /// square of its cosine.
    elevation: f32,
    slope: f32,
    cos2: f32,
    /// How wide the blur of this pixel's own rays is, over that of level 0, and the
    /// same along it.
    own_scale: f32,
    own_length: f32,
    /// The fraction of this pixel's own rays that hit, and how far they went.
    own_part: f32,
    own_distance: f32,
    /// The log2 of how wide the lobe is across, at a distance of 1.
    spread_log2: f32,
    /// How many levels of the pyramids the lobe takes in.
    count: u32,
}

/// What a pixel's lobe takes in of one level of the pyramids, or of several.
struct BlurLevel {
    /// The color of the hits, premultiplied by their share of the lobe, and that
    /// share in alpha.
    hit: vec4<f32>,
    /// The log2 of the scale of the blur of the hits, premultiplied.
    blur: f32,
    /// The fraction of the rays that missed, out of those traced.
    miss: f32,
}

/// How many texels of the trace texture a world unit covers, `distance` away from
/// the camera.
fn texels_per_unit(distance: f32) -> f32 {
    let trace_height = view.main_pass_viewport.w / f32(ssr_settings.resolution_scale);
    let at_1 = view.clip_from_view[1][1] * 0.5 * trace_height;
    if (is_orthographic()) {
        return at_1;
    }
    return at_1 / distance;
}

/// The depth of a surface as the distance pyramid holds it, in half floats.
///
/// That of a plane changes evenly across the screen, and it's larger the closer
/// to the camera. NDC depth is both, but in an orthographic view it's close to 1
/// near the camera, where half floats are coarse, so there it's counted from the
/// camera instead.
fn plane_depth(ndc_depth: f32) -> f32 {
    if (is_orthographic()) {
        return ndc_depth - view.clip_from_view[3][2];
    }
    return ndc_depth;
}

/// The blur of a reflection on screen, over that of a flat surface like it; see
/// `curved_lobe` in `trace.wesl`.
struct Lobe {
    /// How wide it is across its narrow axis, and along its long one, over the flat
    /// surface's.
    narrow: f32,
    long: f32,
    /// How wide it is across, over how long it is.
    aspect: f32,
    /// The direction of its long axis.
    axis: vec2<f32>,
}

/// The blur of a flat surface.
fn flat_lobe(long_axis: vec2<f32>) -> Lobe {
    let aspect = 1.0 / length(long_axis);
    return Lobe(1.0, 1.0, aspect, long_axis * aspect);
}

/// Packs the roughness of a surface and its lobe.
fn pack_lobe(perceptual_roughness: f32, lobe: Lobe) -> u32 {
    // The last angle stands for flat surfaces.
    var angle = 1.0;
    if (lobe.narrow < 1.0 || lobe.long < 1.0) {
        angle = fract(atan2(lobe.axis.y, lobe.axis.x) / PI + 1.0) * 254.0 / 255.0;
    }
    return pack4x8unorm(vec4(perceptual_roughness, sqrt(lobe.narrow), lobe.aspect, angle));
}

/// Unpacks the lobe of a surface whose `lobe_long_axis` is `long_axis`.
fn unpack_lobe(packed: u32, long_axis: vec2<f32>) -> Lobe {
    var lobe = flat_lobe(long_axis);
    let surface = unpack4x8unorm(packed);
    if (surface.w < 1.0) {
        let angle = surface.w * 255.0 / 254.0 * PI;
        let axis = vec2(cos(angle), sin(angle));
        lobe.narrow = surface.y * surface.y;
        lobe.long = min(lobe.narrow * lobe.aspect / max(surface.z, 0.05), 1.0);
        lobe.aspect = max(surface.z, 0.05);
        // Away from the foot of what it reflects.
        lobe.axis = select(-axis, axis, dot(axis, long_axis) >= 0.0);
    }
    return lobe;
}

/// The long axis on screen of the lobe that a surface reflects, where its narrow
/// one is 1 long.
///
/// It's longer by 1 / N·V: tilting the half vector by δ within the plane of
/// incidence turns the reflected direction by 2δ, but across it by only
/// 2δ (N·V).
fn lobe_long_axis(N: vec3<f32>, V: vec3<f32>) -> vec2<f32> {
    // Where on screen the pixel moves to as its surface point moves along N.
    let view_normal = (view.view_from_world * vec4(N, 0.0)).xyz;
    let to_eye = (view.view_from_world * vec4(V, 0.0)).xyz;
    let moved = view_normal.xy - to_eye.xy / max(to_eye.z, 1e-3) * view_normal.z;
    let axis = vec2(moved.x, -moved.y);
    return select(vec2(0.0, 1.0), normalize(axis), length(axis) > 1e-4) / clamp(dot(N, V), 0.05, 1.0);
}

/// The standard deviation, in texels of the trace texture, of the gaussian with
/// the same half-maximum width as the GGX lobe of a reflection `distance` away
/// from a surface at `view_z`.
fn lobe_sigma(distance: f32, view_z: f32, perceptual_roughness: f32) -> f32 {
    return lobe_spread(perceptual_roughness) * lobe_reach(distance, view_z);
}

/// How wide the lobe of `lobe_sigma` is at a distance of 1.
///
/// At normal incidence, the reflected rays of a GGX surface of roughness α cross a
/// plane 1 away at a density that falls to half at a radius of 1.1774 times this:
/// from the distribution of normals D(h), the turn of the reflected direction by
/// twice the half vector's, and the cos³ of the projection onto the plane. That
/// has no closed form. This rational fit is within 0.2% of it.
fn lobe_spread(perceptual_roughness: f32) -> f32 {
    let alpha = min(perceptual_roughness * perceptual_roughness, 0.99);
    let alpha2 = alpha * alpha;
    return 1.093 * alpha / (1.0 + 1.02 * alpha2 - 0.34 * alpha2 * alpha);
}

/// How wide a lobe with a spread of 1 looks, in texels of the trace texture.
fn lobe_reach(distance: f32, view_z: f32) -> f32 {
    return distance * texels_per_unit(-view_z + distance);
}

/// The share of a lobe of scale `2^log2_scale` texels that level `k` of the first
/// `count` levels of the pyramids stands for.
///
/// The rays a GGX surface reflects spread out with the heavy tail of a 2D
/// Student-t with 2 degrees of freedom of that scale `s`: a sum of gaussians, of
/// which a share `exp(-(s / σ)²)` has a standard deviation below `σ`. Level `k`
/// stands for those from `2^(k - 1/2)` to `2^(k + 1/2)`, the first for all those
/// below as well, and the last for all those above.
fn lobe_share(log2_scale: f32, k: u32, count: u32) -> f32 {
    var share = 1.0;
    if (k + 1u < count) { share = exp(-exp2(2.0 * (log2_scale - f32(k) - 0.5))); }
    if (k > 0u) { share -= exp(-exp2(2.0 * (log2_scale - f32(k) + 0.5))); }
    return share;
}

/// How many levels the pyramids have.
fn pyramid_levels() -> u32 {
    let size = textureDimensions(trace_texture);
    return min(firstLeadingBit(max(size.x, size.y)) + 1u, MAX_PYRAMID_LEVELS);
}

/// Returns how the lobe of a pixel looks on screen, given the fraction of its own
/// rays that hit, how far they went, and the lobe of its surface.
fn make_cone(
    frag_coord: vec4<f32>,
    pbr_input: pbr_types::PbrInput,
    own_distance: f32,
    own_part: f32,
    lobe: Lobe,
) -> Cone {
    var cone: Cone;
    cone.trace_size = vec2<f32>(textureDimensions(trace_texture));
    cone.uv = (pixel_to_trace_coord(frag_coord.xy) + 0.5) / cone.trace_size;

    let NdotV = clamp(dot(pbr_input.N, pbr_input.V), 0.05, 1.0);
    cone.along_axis = lobe.axis;
    cone.across_axis = vec2(-lobe.axis.y, lobe.axis.x);
    cone.aspect = lobe.aspect;
    cone.incidence = dot(lobe.axis, normalize(lobe_long_axis(pbr_input.N, pbr_input.V)));

    let sine = min(NdotV, 0.9999);
    cone.elevation = asin(sine);
    cone.slope = tan(cone.elevation);
    cone.cos2 = 1.0 - sine * sine;

    // However far away what it hits is, a lobe this rough blurs no wider than
    // `widest`. The last level stands for all blurs wider than its own, so leaving
    // out those after it moves only the lobe's tail there: at most 1.1% of it.
    let view_z = depth_ndc_to_view_z(max(frag_coord.z, 1e-7));
    let spread = lobe_spread(pbr_input.material.perceptual_roughness) * NdotV;
    cone.spread_log2 = log2(max(spread, 1e-6));
    let widest = cone.spread_log2 + log2(LOBE_SCALE / LEVEL_SIGMA * lobe_reach(1e7, view_z));
    cone.count = u32(clamp(ceil(widest + 3.75), 2.0, f32(pyramid_levels())));

    // Level 0 holds everything narrower than itself too, so where this pixel's own
    // blur is says how far to stretch it. Rays that missed may blur as wide as the
    // lobe ever does.
    cone.own_part = own_part;
    cone.own_distance = own_distance;
    let own_blur = LOBE_SCALE / LEVEL_SIGMA * spread * lobe_reach(own_distance, view_z);
    let missed_blur = min(exp2(widest), 1.0);
    cone.own_scale = mix(missed_blur, clamp(lobe.narrow * own_blur, 1e-3, 1.4142135), own_part);
    cone.own_length = mix(missed_blur, clamp(lobe.long * own_blur, 1e-3, 1.4142135), own_part);
    return cone;
}

/// Whether the pixel that traced a ray is on the same surface as another one, next
/// to it in the trace texture.
fn on_same_surface(texel: vec2<i32>, ray: vec4<u32>, pbr_input: pbr_types::PbrInput) -> bool {
    if (ray.w == 0u) {
        return false;
    }
    // It lies in the other one's plane, to within the width of a texel there.
    let pixel = vec2<f32>(trace_texel_to_pixel(texel)) + 0.5;
    let depth = bitcast<f32>(ray.w);
    let position = position_ndc_to_world(frag_coord_to_ndc(vec4(pixel, depth, 1.0)));
    let texel_width = 1.0 / texels_per_unit(-depth_ndc_to_view_z(depth));
    return abs(dot(position - pbr_input.world_position.xyz, pbr_input.N)) <= texel_width;
}

/// Whether the blur of the pixel that traced a ray is like that of another one,
/// next to it on the same surface.
///
/// That's if it has the same footprint on screen, to within the half octave that
/// the pyramids' levels tell widths apart by. The mirror directions don't have to
/// agree, because the levels are sampled around the pixel, wherever its own ray
/// went.
fn blurs_alike(ray: vec4<u32>, pbr_input: pbr_types::PbrInput) -> bool {
    let normal = normalize(octahedral_decode(unpack2x16unorm(ray.x)) + pbr_input.V);
    let axis = lobe_long_axis(pbr_input.N, pbr_input.V);
    let other_axis = lobe_long_axis(normal, pbr_input.V);
    let spread = lobe_spread(pbr_input.material.perceptual_roughness);
    let other_spread = lobe_spread(unpack4x8unorm(ray.z).x);
    return distance(axis, other_axis) <= 0.41421356 * min(length(axis), length(other_axis))
        && abs(spread - other_spread) <= 0.41421356 * min(spread, other_spread) + 1e-3;
}
