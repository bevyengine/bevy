---
title: Dithered alpha mode
authors: ["@barsoosayque"]
pull_requests: [26441]
---

`AlphaMode::Dither` is a new alpha mode that approximates transparency by discarding a fraction of an object's pixels proportional to its alpha, following a 4x4 ordered dithering pattern (also known as "screen-door transparency").

Dithered objects are rendered in the opaque pass: they write depth, cast (dithered) shadows, and work with the depth prepass and deferred rendering.
Unlike `AlphaMode::AlphaToCoverage`, dithering doesn't require MSAA, and it preserves partial transparency in base color textures.

Each mesh instance uses its own, stable variation of the dithering pattern, so overlapping dithered objects can still be seen through one another.

This makes it a cheap way to fade objects in and out, for example when they occlude the camera, or when they spawn and despawn. Note that the dithering pattern is fixed in screen space, so it remains visible up close.

```rust
StandardMaterial {
    base_color: Color::srgba(1.0, 1.0, 1.0, 0.5),
    alpha_mode: AlphaMode::Dither,
    ..default()
}
```

An `ExtendedMaterial<StandardMaterial, _>` needs no shader changes: set `alpha_mode: AlphaMode::Dither` on its base material.
This works as long as the extension's shader calls `pbr_input_from_standard_material` and then `alpha_discard`, like most extension shaders do, and it can still modify the alpha in between, for example to fade the object out:

```rust
ExtendedMaterial {
    base: StandardMaterial {
        base_color: Color::WHITE,
        alpha_mode: AlphaMode::Dither,
        ..default()
    },
    extension: FadeExtension { fade: 0.5 },
}
```

```wgsl
import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, apply_pbr_lighting, main_pass_post_lighting_processing},
};

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> fade: f32;

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);

    // Modifying the alpha before `alpha_discard` changes how much of the object is dithered away.
    pbr_input.material.base_color.a *= fade;
    pbr_input.material.base_color = alpha_discard(
        pbr_input.material.flags,
        pbr_input.material.alpha_cutoff,
        pbr_input.material.base_color,
    );

    var out: FragmentOutput;
    out.color = main_pass_post_lighting_processing(pbr_input, apply_pbr_lighting(pbr_input));
    return out;
}
```

A fully custom `Material` can opt in by returning `AlphaMode::Dither` from `Material::alpha_mode`, and comparing its alpha against `dither_alpha_cutoff` in its fragment shader:

```rust
impl Material for MyMaterial {
    fn fragment_shader() -> ShaderRef {
        "shaders/my_material.wesl".into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Dither
    }
}
```

```wgsl
import bevy_pbr::render::{
    forward_io::VertexOutput,
    mesh_bindings::mesh,
    pbr_functions::dither_alpha_cutoff,
};

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> color: vec4<f32>;

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let cutoff = dither_alpha_cutoff(in.position.xy, mesh[in.instance_index].instance_seed);
    if color.a < cutoff {
        discard;
    }
    return vec4(color.rgb, 1.0);
}
```

To also get dithered shadows and depth prepass, do the same in `Material::prepass_fragment_shader`.
