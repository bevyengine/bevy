//! Octahedral projection used by point light shadow maps.
//!
//! A point light's shadow map stores every direction around the light in one
//! square texture, using the octahedral mapping. Within each of the eight
//! octants this mapping is a projective transform, so meshes are drawn once per
//! octant with that octant's transform and clipped to the octant.

/// The number of octants, and therefore the number of times each mesh is drawn.
const OCTAHEDRAL_SHADOW_OCTANTS: u32 = 8u;

/// The largest size of a shadow map texel, relative to its size along the axes
/// of the octahedral map. This is reached at the center of each octant.
const OCTAHEDRAL_SHADOW_MAX_TEXEL_SCALE: f32 = 3.0;

/// Converts an offset from the light into the space the octahedral map is built
/// in.
///
/// This puts the center of the map below the light and its outer edges, where
/// opposite sides of the map meet, above it. It also flips the handedness so
/// that triangles keep the same winding order as they do with a regular camera.
fn octahedral_shadow_space(light_to_point: vec3<f32>) -> vec3<f32> {
    return vec3(-light_to_point.x, light_to_point.z, -light_to_point.y);
}

/// Returns the sign of each axis inside the given octant.
fn octahedral_shadow_octant_signs(octant: u32) -> vec3<f32> {
    let bits = (vec3(octant) >> vec3(0u, 1u, 2u)) & vec3(1u);
    return select(vec3(1.0), vec3(-1.0), bits == vec3(1u));
}

/// Projects a point in octahedral shadow space into clip space, using the
/// transform of the octant with the given signs.
///
/// The clip space depth is `near / L1 distance`, which interpolates correctly
/// because the L1 distance is linear within an octant.
fn octahedral_shadow_clip_position(
    position: vec3<f32>,
    octant_signs: vec3<f32>,
    near: f32,
) -> vec4<f32> {
    let l1 = dot(octant_signs, position);
    var xy = position.xy;
    if (octant_signs.z < 0.0) {
        // Fold the `z < 0` hemisphere out into the corners of the map.
        xy = octant_signs.xy * l1 - octant_signs.x * octant_signs.y * position.yx;
    }
    return vec4(xy, near, l1);
}

/// Returns the distances to the three planes that bound the octant. A point is
/// inside the octant when all of them are positive.
fn octahedral_shadow_clip_distances(position: vec3<f32>, octant_signs: vec3<f32>) -> vec3<f32> {
    return octant_signs * position;
}

/// Returns the texture coordinates of the given direction in the octahedral
/// shadow map.
fn octahedral_shadow_uv(position: vec3<f32>) -> vec2<f32> {
    let n = position / dot(abs(position), vec3(1.0));
    let folded = (1.0 - abs(n.yx)) * select(vec2(-1.0), vec2(1.0), n.xy >= vec2(0.0));
    let xy = select(folded, n.xy, n.z >= 0.0);
    return xy * vec2(0.5, -0.5) + 0.5;
}
