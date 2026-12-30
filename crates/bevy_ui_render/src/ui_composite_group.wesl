struct UiCompositeGroup {
    // The bounds of the group's node in the viewport, in physical pixels: (min.x, min.y, max.x, max.y)
    node_rect: vec4<f32>,
}

@group(0) @binding(0) var group_texture: texture_2d<f32>;
@group(0) @binding(1) var group_sampler: sampler;
@group(0) @binding(2) var<uniform> composite_group: UiCompositeGroup;
