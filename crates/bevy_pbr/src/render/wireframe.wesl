@if(WIREFRAME_WIDE) import package::render::{
    mesh_bindings::mesh,
    mesh_view_bindings::view,
    view_transformations::position_world_to_clip,
};
@if(WIREFRAME_WIDE) import bevy_render::maths::affine3_to_square;
@if(!WIREFRAME_WIDE) import package::render::forward_io::VertexOutput;

@if(WIREFRAME_WIDE) {
struct Immediates {
    color: vec4<f32>,
    line_width: f32,
    smoothing: f32,
    @if(SIXTEEN_BYTE_ALIGNMENT)
    _pad0: f32,
    @if(SIXTEEN_BYTE_ALIGNMENT)
    _pad1: f32,
}

var<immediate> immediates: Immediates;

struct VertexPullParams {
    index_offset: u32,
    vertex_stride: u32,
    position_offset: u32,
}

@group(3) @binding(0) var<storage, read> vertex_data: array<u32>;
@group(3) @binding(1) var<storage, read> index_data: array<u32>;
@group(3) @binding(2) var<uniform> vp_params: VertexPullParams;

struct WireframeVertexOutput {
    @builtin(position) position: vec4<f32>,
    // the signed distance in pixels from each edge's line, scaled by the clip-space w. the
    // product varies linearly across the triangle, so perspective-correct interpolation stays
    // exact even after the GPU clips the triangle at the camera.
    @location(0) @interpolate(perspective) edge_distance: vec4<f32>,
    // the clip-space w, interpolated the same way, so each pixel can divide by its own w.
    @location(1) @interpolate(perspective) clip_w: f32,
}

/// returns the screen line through two homogeneous points (their cross product), scaled so its
/// dot product with (x, y, 1) is the signed distance in pixels. with a homogeneous point, the
/// dot product is that distance times the point's w. when the edge points straight at the
/// camera there is no line, and it returns (0, 0, 1e6): 1e6 pixels away everywhere.
fn line_through(a: vec3<f32>, b: vec3<f32>) -> vec3<f32> {
    let line = cross(a, b);
    let len = length(line.xy);
    if len <= 1e-6 * length(line) {
        return vec3<f32>(0.0, 0.0, 1e6);
    }
    return line / len;
}

/// finds the local-space vertex position for a given vertex index by reading from the vertex buffer using the provided
/// parameters. the vertex buffer is interpreted as an array of u32s, so the parameters allow us to calculate the
/// correct offset for the position attribute of the vertex at the given index.
fn read_local_position(first_vertex: u32, vertex_index: u32) -> vec3<f32> {
    let base = (first_vertex + vertex_index) * vp_params.vertex_stride
               + vp_params.position_offset;
    return vec3<f32>(
        bitcast<f32>(vertex_data[base]),
        bitcast<f32>(vertex_data[base + 1u]),
        bitcast<f32>(vertex_data[base + 2u]),
    );
}

@vertex
fn vertex(
    @builtin(vertex_index) vertex_index: u32,
    @builtin(instance_index) instance_index: u32,
) -> WireframeVertexOutput {
    var out: WireframeVertexOutput;

    let first_vertex = mesh[instance_index].first_vertex_index;
    let draw_id = vertex_index - first_vertex;
    let corner = draw_id % 3u;
    let tri_base = draw_id - corner;

    let idx0 = index_data[vp_params.index_offset + tri_base];
    let idx1 = index_data[vp_params.index_offset + tri_base + 1u];
    let idx2 = index_data[vp_params.index_offset + tri_base + 2u];

    let p0 = read_local_position(first_vertex, idx0);
    let p1 = read_local_position(first_vertex, idx1);
    let p2 = read_local_position(first_vertex, idx2);

    let world_from_local = affine3_to_square(mesh[instance_index].world_from_local);
    let clip0 = position_world_to_clip((world_from_local * vec4(p0, 1.0)).xyz);
    let clip1 = position_world_to_clip((world_from_local * vec4(p1, 1.0)).xyz);
    let clip2 = position_world_to_clip((world_from_local * vec4(p2, 1.0)).xyz);

    // the corners stay as homogeneous points (x, y, w). dividing by w is what broke the old
    // code: a corner with w zero or below lands in a wrong or infinite place. kept as (x, y, w),
    // the corners still define the right screen line.
    let viewport_size = view.viewport.zw;
    let screen0 = vec3(clip0.xy * viewport_size * 0.5, clip0.w);
    let screen1 = vec3(clip1.xy * viewport_size * 0.5, clip1.w);
    let screen2 = vec3(clip2.xy * viewport_size * 0.5, clip2.w);

    // each corner's signed distance from the opposite edge's line, times its w. measuring from
    // the edges' screen lines works for triangles that reach behind the viewer.
    let h0 = dot(line_through(screen1, screen2), screen0);
    let h1 = dot(line_through(screen2, screen0), screen1);
    let h2 = dot(line_through(screen0, screen1), screen2);

@if(WIREFRAME_QUADS) {
    // detect and suppress the shared diagonal between two triangles forming a quad.
    let quad_base = (draw_id / 6u) * 6u;
    let tri_in_quad = (draw_id / 3u) % 2u;
    let other_tri_base = quad_base + (1u - tri_in_quad) * 3u;

    let j0 = index_data[vp_params.index_offset + other_tri_base];
    let j1 = index_data[vp_params.index_offset + other_tri_base + 1u];
    let j2 = index_data[vp_params.index_offset + other_tri_base + 2u];

    let in_other_0 = (idx0 == j0) || (idx0 == j1) || (idx0 == j2);
    let in_other_1 = (idx1 == j0) || (idx1 == j1) || (idx1 == j2);
    let in_other_2 = (idx2 == j0) || (idx2 == j1) || (idx2 == j2);

    // edge is diagonal if both endpoints appear in the other triangle
    let diag_01 = in_other_0 && in_other_1;
    let diag_12 = in_other_1 && in_other_2;
    let diag_20 = in_other_2 && in_other_0;
    let has_diagonal = diag_01 || diag_12 || diag_20;

    // find the extra vertex from the other triangle (the one not shared with ours)
    // and compute distances to the other triangle's two perimeter edges.
    // this ensures each fragment sees all 4 quad perimeter edges, not just the 2
    // belonging to its own triangle. without this, pixels near the diagonal see the
    // wrong triangle's edges and the wireframe line appears to thin at vertices.
    // the fragment divides by the pixel's w, so the "no edge" constant is premultiplied by each
    // corner's w to interpolate back to the same constant at every pixel.
    var other_d0 = vec2<f32>(1e6 * clip0.w);
    var other_d1 = vec2<f32>(1e6 * clip1.w);
    var other_d2 = vec2<f32>(1e6 * clip2.w);

    if has_diagonal {
        // identify the extra vertex index
        let j0_shared = (j0 == idx0) || (j0 == idx1) || (j0 == idx2);
        let j1_shared = (j1 == idx0) || (j1 == idx1) || (j1 == idx2);
        var extra_idx = j2;
        if !j0_shared {
            extra_idx = j0;
        } else if !j1_shared {
            extra_idx = j1;
        }

        let p_extra = read_local_position(first_vertex, extra_idx);
        let clip_extra = position_world_to_clip((world_from_local * vec4(p_extra, 1.0)).xyz);
        let screen_extra = vec3(clip_extra.xy * viewport_size * 0.5, clip_extra.w);

        // the two "other" perimeter edges connect the extra vertex to each diagonal
        // endpoint. identify the diagonal endpoints from our triangle's vertices.
        var diag_a = screen0;
        var diag_b = screen1;
        if diag_12 {
            diag_a = screen1;
            diag_b = screen2;
        } else if diag_20 {
            diag_a = screen2;
            diag_b = screen0;
        }

        // other edge 1: extra_vertex → diag_a
        // other edge 2: extra_vertex → diag_b
        // each corner's signed distance from the other triangle's two outer edges, times its w.
        // the values stay signed: a negative w, or a line running between the corners, flips the
        // sign. taking the absolute value here would break the interpolation, so the fragment
        // does it per pixel instead.
        let other_edge_a = line_through(screen_extra, diag_a);
        let other_edge_b = line_through(screen_extra, diag_b);
        other_d0 = vec2<f32>(dot(other_edge_a, screen0), dot(other_edge_b, screen0));
        other_d1 = vec2<f32>(dot(other_edge_a, screen1), dot(other_edge_b, screen1));
        other_d2 = vec2<f32>(dot(other_edge_a, screen2), dot(other_edge_b, screen2));
    }

    let mask = vec3<f32>(
        select(1.0, 0.0, diag_12),
        select(1.0, 0.0, diag_20),
        select(1.0, 0.0, diag_01),
    );
    let suppress = vec3<f32>(1.0) - mask;

    // pack all 4 quad perimeter edge distances into edge_distance:
    // xyz = own triangle's edges (diagonal slot replaced with other_d.x)
    // w   = other_d.y
    // taking min(other_d.x, other_d.y) at the vertex level would be wrong
    // because the diagonal endpoints lie ON the other perimeter edges,
    // giving min = 0 at both endpoints and 0 along the entire diagonal
    // after interpolation. keeping them separate ensures the interpolated
    // values are nonzero at the diagonal's midpoint.
    if corner == 0u {
        let ed = vec3<f32>(h0, 0.0, 0.0) * mask + suppress * other_d0.x;
        out.edge_distance = vec4<f32>(ed.x, ed.y, ed.z, other_d0.y);
        out.position = clip0;
    } else if corner == 1u {
        let ed = vec3<f32>(0.0, h1, 0.0) * mask + suppress * other_d1.x;
        out.edge_distance = vec4<f32>(ed.x, ed.y, ed.z, other_d1.y);
        out.position = clip1;
    } else {
        let ed = vec3<f32>(0.0, 0.0, h2) * mask + suppress * other_d2.x;
        out.edge_distance = vec4<f32>(ed.x, ed.y, ed.z, other_d2.y);
        out.position = clip2;
    }
} @else { // WIREFRAME_QUADS
    if corner == 0u {
        out.edge_distance = vec4<f32>(h0, 0.0, 0.0, 1e6 * clip0.w);
        out.position = clip0;
    } else if corner == 1u {
        out.edge_distance = vec4<f32>(0.0, h1, 0.0, 1e6 * clip1.w);
        out.position = clip1;
    } else {
        out.edge_distance = vec4<f32>(0.0, 0.0, h2, 1e6 * clip2.w);
        out.position = clip2;
    }
}

    out.clip_w = out.position.w;
    return out;
}

@fragment
fn fragment(in: WireframeVertexOutput) -> @location(0) vec4<f32> {
    // dividing by the pixel's w turns the interpolated value into a signed distance in pixels;
    // taking the absolute value makes it unsigned.
    let distance = abs(in.edge_distance) / in.clip_w;
    let d = min(min(distance.x, distance.y), min(distance.z, distance.w));

    let width = immediates.line_width;
    let smoothing = immediates.smoothing;

    let effective_width = max(width, 1.0);
    let alpha_scale = min(width, 1.0);

    let half_width = effective_width * 0.5;

    let alpha = (1.0 - smoothstep(half_width, half_width + smoothing, d))
              * alpha_scale
              * immediates.color.a;

    if alpha < 0.01 {
        discard;
    }

    return vec4<f32>(immediates.color.rgb, alpha);
}
}


// the fast path for thin wireframes that render as lines
@if(!WIREFRAME_WIDE) {
struct Immediates {
    color: vec4<f32>,
}

var<immediate> immediates: Immediates;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    return immediates.color;
}
}
