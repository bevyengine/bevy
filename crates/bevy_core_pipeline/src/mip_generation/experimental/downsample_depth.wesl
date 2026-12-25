//! Generates a hierarchical depth buffer.
//! Based on FidelityFX SPD v2.1 https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/blob/d7531ae47d8b36a5d4025663e731a47a38be882f/sdk/include/FidelityFX/gpu/spd/ffx_spd.h#L528
//!
//! `mip_0` may be of any size, but `mip_1` and down must have side lengths that
//! are powers of two. Only the `source_origin`/`source_size` region of `mip_0`
//! is read.

@if(SECOND_PHASE) {
@group(0) @binding(0) var input_mip: texture_2d<f32>;
@group(0) @binding(1) var out_1: texture_storage_2d<r32float, write>;
@group(0) @binding(2) var out_2: texture_storage_2d<r32float, write>;
@group(0) @binding(3) var out_3: texture_storage_2d<r32float, write>;
@group(0) @binding(4) var out_4: texture_storage_2d<r32float, write>;
@group(0) @binding(5) var out_5: texture_storage_2d<r32float, write>;
@group(0) @binding(6) var out_6: texture_storage_2d<r32float, write>;
} @else {
@if(MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT)
@group(0) @binding(0) var mip_0: texture_storage_2d<r64uint, read>;
@elif(MESHLET)
@group(0) @binding(0) var mip_0: texture_storage_2d<r32uint, read>;
@elif(MULTISAMPLE)
@group(0) @binding(0) var mip_0: texture_depth_multisampled_2d;
@else
@group(0) @binding(0) var mip_0: texture_depth_2d;
@group(0) @binding(1) var mip_1: texture_storage_2d<r32float, write>;
@group(0) @binding(2) var mip_2: texture_storage_2d<r32float, write>;
@group(0) @binding(3) var mip_3: texture_storage_2d<r32float, write>;
@group(0) @binding(4) var mip_4: texture_storage_2d<r32float, write>;
@group(0) @binding(5) var mip_5: texture_storage_2d<r32float, write>;
@group(0) @binding(6) var mip_6: texture_storage_2d<r32float, write>;
@group(0) @binding(7) var samplr: sampler;
}
struct Constants {
    source_origin: vec2<u32>,
    source_size: vec2<u32>,
    max_mip_level: u32,
}
var<immediate> constants: Constants;

// TODO:
// * Subgroup support
// * True single pass downsampling

var<workgroup> intermediate_memory: array<array<f32, 16>, 16>;

@if(!SECOND_PHASE)
@compute
@workgroup_size(256, 1, 1)
fn downsample_depth_first(
    @builtin(workgroup_id) workgroup_id: vec3u,
    @builtin(local_invocation_index) local_invocation_index: u32,
) {
    let sub_xy = remap_for_wave_reduction(local_invocation_index % 64u);
    let x = sub_xy.x + 8u * ((local_invocation_index >> 6u) % 2u);
    let y = sub_xy.y + 8u * (local_invocation_index >> 7u);

    downsample_mips_0_and_1(x, y, workgroup_id.xy, local_invocation_index);

    downsample_mips_2_to_5(x, y, workgroup_id.xy, local_invocation_index);
}

@if(SECOND_PHASE)
@compute
@workgroup_size(256, 1, 1)
fn downsample_depth_second(
    @builtin(workgroup_id) workgroup_id: vec3u,
    @builtin(local_invocation_index) local_invocation_index: u32,
) {
    let sub_xy = remap_for_wave_reduction(local_invocation_index % 64u);
    let x = sub_xy.x + 8u * ((local_invocation_index >> 6u) % 2u);
    let y = sub_xy.y + 8u * (local_invocation_index >> 7u);

    downsample_mips_6_and_7(x, y, workgroup_id.xy);

    downsample_mips_8_to_11(x, y, workgroup_id.xy, local_invocation_index);
}

@if(!SECOND_PHASE)
fn downsample_mips_0_and_1(x: u32, y: u32, workgroup_id: vec2u, local_invocation_index: u32) {
    var v: vec4f;
    let mip_1_dims = textureDimensions(mip_1);

    var tex = vec2(workgroup_id * 64u) + vec2(x * 2u, y * 2u);
    var pix = vec2(workgroup_id * 32u) + vec2(x, y);
    v[0] = reduce_load_mip_0(tex);
    if all(pix < mip_1_dims) {
        textureStore(mip_1, pix, vec4(v[0]));
    }

    tex = vec2(workgroup_id * 64u) + vec2(x * 2u + 32u, y * 2u);
    pix = vec2(workgroup_id * 32u) + vec2(x + 16u, y);
    v[1] = reduce_load_mip_0(tex);
    if all(pix < mip_1_dims) {
        textureStore(mip_1, pix, vec4(v[1]));
    }

    tex = vec2(workgroup_id * 64u) + vec2(x * 2u, y * 2u + 32u);
    pix = vec2(workgroup_id * 32u) + vec2(x, y + 16u);
    v[2] = reduce_load_mip_0(tex);
    if all(pix < mip_1_dims) {
        textureStore(mip_1, pix, vec4(v[2]));
    }

    tex = vec2(workgroup_id * 64u) + vec2(x * 2u + 32u, y * 2u + 32u);
    pix = vec2(workgroup_id * 32u) + vec2(x + 16u, y + 16u);
    v[3] = reduce_load_mip_0(tex);
    if all(pix < mip_1_dims) {
        textureStore(mip_1, pix, vec4(v[3]));
    }

    if constants.max_mip_level <= 1u { return; }

    let mip_2_dims = textureDimensions(mip_2);
    for (var i = 0u; i < 4u; i++) {
        intermediate_memory[x][y] = v[i];
        workgroupBarrier();
        if local_invocation_index < 64u {
            v[i] = reduce_4(vec4(
                intermediate_memory[x * 2u + 0u][y * 2u + 0u],
                intermediate_memory[x * 2u + 1u][y * 2u + 0u],
                intermediate_memory[x * 2u + 0u][y * 2u + 1u],
                intermediate_memory[x * 2u + 1u][y * 2u + 1u],
            ));
            pix = (workgroup_id * 16u) + vec2(
                x + (i % 2u) * 8u,
                y + (i / 2u) * 8u,
            );
            if all(pix < mip_2_dims) {
                textureStore(mip_2, pix, vec4(v[i]));
            }
        }
        workgroupBarrier();
    }

    if local_invocation_index < 64u {
        intermediate_memory[x + 0u][y + 0u] = v[0];
        intermediate_memory[x + 8u][y + 0u] = v[1];
        intermediate_memory[x + 0u][y + 8u] = v[2];
        intermediate_memory[x + 8u][y + 8u] = v[3];
    }
}

@if(!SECOND_PHASE)
fn downsample_mips_2_to_5(x: u32, y: u32, workgroup_id: vec2u, local_invocation_index: u32) {
    if constants.max_mip_level <= 2u { return; }
    workgroupBarrier();
    downsample_mip_2(x, y, workgroup_id, local_invocation_index);

    if constants.max_mip_level <= 3u { return; }
    workgroupBarrier();
    downsample_mip_3(x, y, workgroup_id, local_invocation_index);

    if constants.max_mip_level <= 4u { return; }
    workgroupBarrier();
    downsample_mip_4(x, y, workgroup_id, local_invocation_index);

    if constants.max_mip_level <= 5u { return; }
    workgroupBarrier();
    downsample_mip_5(workgroup_id, local_invocation_index);
}

@if(!SECOND_PHASE)
fn downsample_mip_2(x: u32, y: u32, workgroup_id: vec2u, local_invocation_index: u32) {
    if local_invocation_index < 64u {
        let v = reduce_4(vec4(
            intermediate_memory[x * 2u + 0u][y * 2u + 0u],
            intermediate_memory[x * 2u + 1u][y * 2u + 0u],
            intermediate_memory[x * 2u + 0u][y * 2u + 1u],
            intermediate_memory[x * 2u + 1u][y * 2u + 1u],
        ));
        let pix = (workgroup_id * 8u) + vec2(x, y);
        if all(pix < textureDimensions(mip_3)) {
            textureStore(mip_3, pix, vec4(v));
        }
        intermediate_memory[x * 2u + y % 2u][y * 2u] = v;
    }
}

@if(!SECOND_PHASE)
fn downsample_mip_3(x: u32, y: u32, workgroup_id: vec2u, local_invocation_index: u32) {
    if local_invocation_index < 16u {
        let v = reduce_4(vec4(
            intermediate_memory[x * 4u + 0u + 0u][y * 4u + 0u],
            intermediate_memory[x * 4u + 2u + 0u][y * 4u + 0u],
            intermediate_memory[x * 4u + 0u + 1u][y * 4u + 2u],
            intermediate_memory[x * 4u + 2u + 1u][y * 4u + 2u],
        ));
        let pix = (workgroup_id * 4u) + vec2(x, y);
        if all(pix < textureDimensions(mip_4)) {
            textureStore(mip_4, pix, vec4(v));
        }
        intermediate_memory[x * 4u + y][y * 4u] = v;
    }
}

@if(!SECOND_PHASE)
fn downsample_mip_4(x: u32, y: u32, workgroup_id: vec2u, local_invocation_index: u32) {
    if local_invocation_index < 4u {
        let v = reduce_4(vec4(
            intermediate_memory[x * 8u + 0u + 0u + y * 2u][y * 8u + 0u],
            intermediate_memory[x * 8u + 4u + 0u + y * 2u][y * 8u + 0u],
            intermediate_memory[x * 8u + 0u + 1u + y * 2u][y * 8u + 4u],
            intermediate_memory[x * 8u + 4u + 1u + y * 2u][y * 8u + 4u],
        ));
        let pix = (workgroup_id * 2u) + vec2(x, y);
        if all(pix < textureDimensions(mip_5)) {
            textureStore(mip_5, pix, vec4(v));
        }
        intermediate_memory[x + y * 2u][0u] = v;
    }
}

@if(!SECOND_PHASE)
fn downsample_mip_5(workgroup_id: vec2u, local_invocation_index: u32) {
    if local_invocation_index < 1u {
        let v = reduce_4(vec4(
            intermediate_memory[0u][0u],
            intermediate_memory[1u][0u],
            intermediate_memory[2u][0u],
            intermediate_memory[3u][0u],
        ));
        if all(workgroup_id < textureDimensions(mip_6)) {
            textureStore(mip_6, workgroup_id, vec4(v));
        }
    }
}

@if(SECOND_PHASE)
fn downsample_mips_6_and_7(x: u32, y: u32, workgroup_id: vec2u) {
    var v: vec4f;
    let out_1_dims = textureDimensions(out_1);
    let base_tex = workgroup_id * 64u;
    let base_pix = workgroup_id * 32u;

    var tex = base_tex + vec2(x * 4u + 0u, y * 4u + 0u);
    var pix = base_pix + vec2(x * 2u + 0u, y * 2u + 0u);
    v[0] = reduce_load_input(tex);
    if all(pix < out_1_dims) {
        textureStore(out_1, pix, vec4(v[0]));
    }

    tex = base_tex + vec2(x * 4u + 2u, y * 4u + 0u);
    pix = base_pix + vec2(x * 2u + 1u, y * 2u + 0u);
    v[1] = reduce_load_input(tex);
    if all(pix < out_1_dims) {
        textureStore(out_1, pix, vec4(v[1]));
    }

    tex = base_tex + vec2(x * 4u + 0u, y * 4u + 2u);
    pix = base_pix + vec2(x * 2u + 0u, y * 2u + 1u);
    v[2] = reduce_load_input(tex);
    if all(pix < out_1_dims) {
        textureStore(out_1, pix, vec4(v[2]));
    }

    tex = base_tex + vec2(x * 4u + 2u, y * 4u + 2u);
    pix = base_pix + vec2(x * 2u + 1u, y * 2u + 1u);
    v[3] = reduce_load_input(tex);
    if all(pix < out_1_dims) {
        textureStore(out_1, pix, vec4(v[3]));
    }

    if constants.max_mip_level <= 1u { return; }

    let vr = reduce_4(v);
    let pix2 = workgroup_id * 16u + vec2(x, y);
    if all(pix2 < textureDimensions(out_2)) {
        textureStore(out_2, pix2, vec4(vr));
    }
    intermediate_memory[x][y] = vr;
}

@if(SECOND_PHASE)
fn downsample_mips_8_to_11(x: u32, y: u32, workgroup_id: vec2u, local_invocation_index: u32) {
    if constants.max_mip_level <= 2u { return; }
    workgroupBarrier();
    downsample_mip_8(x, y, workgroup_id, local_invocation_index);

    if constants.max_mip_level <= 3u { return; }
    workgroupBarrier();
    downsample_mip_9(x, y, workgroup_id, local_invocation_index);

    if constants.max_mip_level <= 4u { return; }
    workgroupBarrier();
    downsample_mip_10(x, y, workgroup_id, local_invocation_index);

    if constants.max_mip_level <= 5u { return; }
    workgroupBarrier();
    downsample_mip_11(workgroup_id, local_invocation_index);
}

@if(SECOND_PHASE)
fn downsample_mip_8(x: u32, y: u32, workgroup_id: vec2u, local_invocation_index: u32) {
    if local_invocation_index < 64u {
        let v = reduce_4(vec4(
            intermediate_memory[x * 2u + 0u][y * 2u + 0u],
            intermediate_memory[x * 2u + 1u][y * 2u + 0u],
            intermediate_memory[x * 2u + 0u][y * 2u + 1u],
            intermediate_memory[x * 2u + 1u][y * 2u + 1u],
        ));
        let pix = workgroup_id * 8u + vec2(x, y);
        if all(pix < textureDimensions(out_3)) {
            textureStore(out_3, pix, vec4(v));
        }
        intermediate_memory[x * 2u + y % 2u][y * 2u] = v;
    }
}

@if(SECOND_PHASE)
fn downsample_mip_9(x: u32, y: u32, workgroup_id: vec2u, local_invocation_index: u32) {
    if local_invocation_index < 16u {
        let v = reduce_4(vec4(
            intermediate_memory[x * 4u + 0u + 0u][y * 4u + 0u],
            intermediate_memory[x * 4u + 2u + 0u][y * 4u + 0u],
            intermediate_memory[x * 4u + 0u + 1u][y * 4u + 2u],
            intermediate_memory[x * 4u + 2u + 1u][y * 4u + 2u],
        ));
        let pix = workgroup_id * 4u + vec2(x, y);
        if all(pix < textureDimensions(out_4)) {
            textureStore(out_4, pix, vec4(v));
        }
        intermediate_memory[x * 4u + y][y * 4u] = v;
    }
}

@if(SECOND_PHASE)
fn downsample_mip_10(x: u32, y: u32, workgroup_id: vec2u, local_invocation_index: u32) {
    if local_invocation_index < 4u {
        let v = reduce_4(vec4(
            intermediate_memory[x * 8u + 0u + 0u + y * 2u][y * 8u + 0u],
            intermediate_memory[x * 8u + 4u + 0u + y * 2u][y * 8u + 0u],
            intermediate_memory[x * 8u + 0u + 1u + y * 2u][y * 8u + 4u],
            intermediate_memory[x * 8u + 4u + 1u + y * 2u][y * 8u + 4u],
        ));
        let pix = workgroup_id * 2u + vec2(x, y);
        if all(pix < textureDimensions(out_5)) {
            textureStore(out_5, pix, vec4(v));
        }
        intermediate_memory[x + y * 2u][0u] = v;
    }
}

@if(SECOND_PHASE)
fn downsample_mip_11(workgroup_id: vec2u, local_invocation_index: u32) {
    if local_invocation_index < 1u {
        let v = reduce_4(vec4(
            intermediate_memory[0u][0u],
            intermediate_memory[1u][0u],
            intermediate_memory[2u][0u],
            intermediate_memory[3u][0u],
        ));
        if all(workgroup_id < textureDimensions(out_6)) {
            textureStore(out_6, workgroup_id, vec4(v));
        }
    }
}

fn remap_for_wave_reduction(a: u32) -> vec2u {
    return vec2(
        insertBits(extractBits(a, 2u, 3u), a, 0u, 1u),
        insertBits(extractBits(a, 3u, 3u), extractBits(a, 1u, 2u), 0u, 2u),
    );
}

@if(!SECOND_PHASE)
fn reduce_load_mip_0(tex: vec2u) -> f32 {
    let a = load_mip_0(tex.x, tex.y);
    let b = load_mip_0(tex.x + 1u, tex.y);
    let c = load_mip_0(tex.x, tex.y + 1u);
    let d = load_mip_0(tex.x + 1u, tex.y + 1u);
    return reduce_4(vec4(a, b, c, d));
}

@if(SECOND_PHASE)
fn reduce_load_input(tex: vec2u) -> f32 {
    let max_coord = textureDimensions(input_mip, 0) - 1u;
    let t0 = min(tex, max_coord);
    let t1 = min(tex + 1u, max_coord);
    return reduce_4(vec4(
        textureLoad(input_mip, vec2(t0.x, t0.y), 0).r,
        textureLoad(input_mip, vec2(t0.x, t1.y), 0).r,
        textureLoad(input_mip, vec2(t1.x, t0.y), 0).r,
        textureLoad(input_mip, vec2(t1.x, t1.y), 0).r,
    ));
}

/// Loads the top mip level at virtual position (x, y).
///
/// This is the value that *would be* returned from sampling a scaled depth
/// buffer with side lengths rounded up to the next power of two, without
/// actually constructing such a depth buffer.
///
/// See the comments in `ViewDepthPyramid::downsample_depth_with_ctx` for more
/// information.
@if(!SECOND_PHASE)
fn load_mip_0(x: u32, y: u32) -> f32 {
    let source_origin = vec2<f32>(constants.source_origin);
    let source_size = constants.source_size;
    let virtual_size = vec2<u32>(
        next_power_of_two(source_size.x),
        next_power_of_two(source_size.y)
    );
    let virtual_uv = (vec2<f32>(f32(x), f32(y)) + 0.5) / vec2<f32>(virtual_size);
    // Keep the 2×2 texels around `st` inside the source region.
    let st = clamp(
        source_origin + virtual_uv * vec2<f32>(source_size),
        source_origin + 1.0,
        source_origin + vec2<f32>(source_size) - 1.0,
    );
    @if(MESHLET_VISIBILITY_BUFFER_RASTER_PASS_OUTPUT) {
    let visibility = load_mip_0_meshlet(st, 32u);
    return reduce_4(visibility);
    } @elif(MESHLET) {
    let visibility = load_mip_0_meshlet(st, 0u);
    return reduce_4(visibility);
    } @elif(MULTISAMPLE) {
    // Downsample the top level.
    // The top level is multisampled, so we need to loop over all the samples
    // and reduce them to 1.
    var result = load_mip_0_single_sample(st, 0);
    let sample_count = i32(textureNumSamples(mip_0));
    for (var sample = 1; sample < sample_count; sample += 1) {
        result = min(result, load_mip_0_single_sample(st, sample));
    }
    return result;
    } @else {
    return reduce_4(textureGather(mip_0, samplr, st / vec2<f32>(textureDimensions(mip_0))));
    }
}

/// Loads a single 2×2 square of texels at the given position from the source
/// image and returns all four (like `textureGather` does).
///
/// `st` should be in texels, not in the [0, 1] range like UVs.
@if(!SECOND_PHASE && MESHLET)
fn load_mip_0_meshlet(st: vec2<f32>, shift: u32) -> vec4<f32> {
    let st0 = vec2<u32>(floor(st - 0.5));
    let st1 = st0 + 1u;
    return vec4<f32>(
        bitcast<f32>(u32(textureLoad(mip_0, vec2<u32>(st0.x, st0.y)).r) >> shift),
        bitcast<f32>(u32(textureLoad(mip_0, vec2<u32>(st0.x, st1.y)).r) >> shift),
        bitcast<f32>(u32(textureLoad(mip_0, vec2<u32>(st1.x, st0.y)).r) >> shift),
        bitcast<f32>(u32(textureLoad(mip_0, vec2<u32>(st1.x, st1.y)).r) >> shift)
    );
}

/// Loads a single 2×2 square of texels at the given position from the source
/// image, reduces them, and returns the result.
///
/// `st` should be in texels, not in the [0, 1] range like UVs.
@if(!SECOND_PHASE && MULTISAMPLE)
fn load_mip_0_single_sample(st: vec2<f32>, sample: i32) -> f32 {
    let st0 = vec2<u32>(floor(st - 0.5));
    let st1 = st0 + 1u;
    let v = vec4<f32>(
        textureLoad(mip_0, vec2<u32>(st0.x, st0.y), sample),
        textureLoad(mip_0, vec2<u32>(st0.x, st1.y), sample),
        textureLoad(mip_0, vec2<u32>(st1.x, st0.y), sample),
        textureLoad(mip_0, vec2<u32>(st1.x, st1.y), sample)
    );
    return reduce_4(v);
}

fn reduce_4(v: vec4f) -> f32 {
    return min(min(v.x, v.y), min(v.z, v.w));
}

/// Returns the next power of two of x.
///
/// If x is itself a power of two, this still returns the *next* power of two.
/// This is different from Rust's `next_power_of_two` function.
fn next_power_of_two(x: u32) -> u32 {
    return 1u << (32u - countLeadingZeros(x));
}
