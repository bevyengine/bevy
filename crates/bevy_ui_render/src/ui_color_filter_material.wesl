import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;
import package::ui_composite_group::group_texture;

struct ColorFilter {
    matrix: mat4x4<f32>,
    offset: vec4<f32>,
}

@group(1) @binding(0) var<uniform> color_filter: ColorFilter;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    // The group's texture holds premultiplied color, the filter is applied to straight color.
    let premultiplied = textureLoad(group_texture, vec2<i32>(in.position.xy), 0);
    if premultiplied.a <= 0.0 {
        return vec4(0.0);
    }
    let color = vec4(premultiplied.rgb / premultiplied.a, premultiplied.a);
    let filtered = color_filter.matrix * color + color_filter.offset;
    let alpha = clamp(filtered.a, 0.0, 1.0);
    return vec4(max(filtered.rgb, vec3(0.0)) * alpha, alpha);
}
