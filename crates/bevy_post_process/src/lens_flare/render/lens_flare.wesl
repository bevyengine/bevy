//! Convolves the image with the lens's glare kernel, and draws its ghosts.

import bevy_render::maths::PI;

const N: u32 = constants::FFT_SIZE;
const LOG2_N: u32 = firstTrailingBit(N);
const BLUR_N: u32 = N / constants::BLUR_GRID_DIVISOR;
const LOG2_BLUR_N: u32 = firstTrailingBit(BLUR_N);
const THREADS: u32 = 256u;
const MAX_HALF_FLOAT: f32 = 65504.0;

// The structs must match those in uniforms.rs. Each `xyz` is one value per color channel.
struct GhostDraw {
    inverse_scale: vec4<f32>,
    first_layer: vec4<u32>,
    blend_to_next_layer: vec4<f32>,
    gain: vec4<f32>,
}

struct BlurPlace {
    @align(16) uv_offset: vec2<f32>,
    uv_scale: f32,
    // In grid texels from the center of the image. Texels past it can be left over from earlier
    // frames.
    half_extent: vec2<f32>,
}

struct Params {
    // In grid texels.
    region: vec2<u32>,
    ghost_count: u32,
    glare_share: f32,
    fireflies: u32,
    source_is_screen: u32,
    // The offset and size in the screen texture, in pixels.
    viewport: vec4<u32>,
    blurs: array<BlurPlace, constants::MAX_BLURS>,
    ghosts: array<GhostDraw, constants::MAX_GHOSTS>,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;

// Two complex numbers per texel: R + iG, and B. Column-major, because row-major is slower.
@group(0) @binding(3) var<storage, read_write> data: array<vec4<f32>>;
@group(0) @binding(4) var<storage, read> image_spectrum: array<vec4<f32>>;
// 21 bits per channel, with blue split between the high bits of both words. Only columns 0 to N / 2
// of the symmetric spectrum are stored. Must match `pack_glare` in kernels.rs.
@group(0) @binding(5) var<storage, read> glare_kernel: array<vec2<u32>>;
// Per blur: BLUR_N * BLUR_N complex half floats, the margin in rows, and the layer. Must match
// `GhostBuild::disks` in kernels.rs.
@group(0) @binding(6) var<storage, read> disk_kernel: array<u32>;
@group(0) @binding(7) var blurs: texture_2d_array<f32>;

@group(1) @binding(0) var output: texture_storage_2d<rgba16float, write>;
@group(1) @binding(0) var blur_layers: texture_storage_2d_array<rgba16float, write>;

var<workgroup> line: array<vec4<f32>, N>;

fn complex_mul(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

fn bit_reversed(i: u32, log2: u32) -> u32 {
    return reverseBits(i) >> (32u - log2);
}

fn complex_mul_both(w: vec2<f32>, v: vec4<f32>) -> vec4<f32> {
    return vec4(complex_mul(w, v.xy), complex_mul(w, v.zw));
}

const FORWARD: f32 = -1.0;
const INVERSE: f32 = 1.0;

// Cooley-Tukey: <https://en.wikipedia.org/wiki/Cooley%E2%80%93Tukey_FFT_algorithm>
//
// Radix-4 needs about half as many barriers as radix-2.
fn fft_bit_reversed_line(direction: f32, thread: u32, len: u32) {
    workgroupBarrier();
    var half = 1u;
    for (; (half << 1u) < len; half <<= 2u) {
        for (var g = thread; g < len / 4u; g += THREADS) {
            let k = g & (half - 1u);
            let i = ((g - k) << 2u) + k;
            let angle = direction * PI * f32(k) / f32(half << 1u);
            let w2 = vec2(cos(angle), sin(angle));
            let w1 = complex_mul(w2, w2);
            let a0 = line[i];
            let a1 = complex_mul_both(w1, line[i + half]);
            let a2 = line[i + 2u * half];
            let a3 = complex_mul_both(w1, line[i + 3u * half]);
            let b0 = a0 + a1;
            let b1 = a0 - a1;
            let b2 = complex_mul_both(w2, a2 + a3);
            let b3 = complex_mul_both(direction * vec2(-w2.y, w2.x), a2 - a3);
            line[i] = b0 + b2;
            line[i + 2u * half] = b0 - b2;
            line[i + half] = b1 + b3;
            line[i + 3u * half] = b1 - b3;
        }
        workgroupBarrier();
    }
    if half < len {
        for (var b = thread; b < len / 2u; b += THREADS) {
            let k = b & (half - 1u);
            let i0 = ((b - k) << 1u) + k;
            let i1 = i0 + half;
            let angle = direction * PI * f32(k) / f32(half);
            let wc = complex_mul_both(vec2(cos(angle), sin(angle)), line[i1]);
            let a = line[i0];
            line[i0] = a + wc;
            line[i1] = a - wc;
        }
        workgroupBarrier();
    }
}

// The first downsample in bloom.wesl weights one group of taps by 1/2 and four by 1/8, then each
// weighted group by 1 / (1 + luminance / 4).
fn bloom_compress(color: vec3<f32>) -> vec3<f32> {
    let l = luminance(color);
    return color * (0.5 / (1.0 + l / 8.0) + 0.5 / (1.0 + l / 32.0));
}

// Rec. 709.
fn luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3(0.2126, 0.7152, 0.0722));
}

// The FFT would spread a single infinite or NaN pixel over the entire screen.
fn clamp_to_half_float(color: vec3<f32>) -> vec3<f32> {
    return clamp(color, vec3(0.0), vec3(MAX_HALF_FLOAT));
}

@compute @workgroup_size(16, 16, 1)
fn clamp_fireflies(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= textureDimensions(output)) {
        return;
    }
    let last = vec2<i32>(params.viewport.zw) - 1;
    // The 2x2 pixels that are averaged, and those around them, with their luminance in `a`.
    var pixels: array<vec4<f32>, 16>;
    for (var i = 0; i < 16; i++) {
        // Mirrored at the edges. Clamping would make a pixel there its own neighbor, and keep its
        // firefly.
        let p = 2 * vec2<i32>(id.xy) - 1 + vec2(i % 4, i / 4);
        let q = clamp(last - abs(last - abs(p)), vec2(0), last);
        let color = clamp_to_half_float(textureLoad(source, vec2<i32>(params.viewport.xy) + q, 0).rgb);
        pixels[i] = vec4(color, luminance(color));
    }
    var sum = vec3(0.0);
    for (var i = 0; i < 4; i++) {
        let p = 5 + i % 2 + i / 2 * 4;
        // Unrolled, because a loop over the neighbors is slower.
        let above = max(max(pixels[p - 5].a, pixels[p - 4].a), pixels[p - 3].a);
        let beside = max(pixels[p - 1].a, pixels[p + 1].a);
        let below = max(max(pixels[p + 3].a, pixels[p + 4].a), pixels[p + 5].a);
        let brightest = max(max(above, beside), below);
        sum += pixels[p].rgb * min(1.0, brightest / max(pixels[p].a, 1e-6));
    }
    textureStore(output, id.xy, vec4(sum * 0.25, 1.0));
}

fn source_offset_and_size(is_screen: bool) -> vec4<f32> {
    return select(vec4(vec2(0.0), vec2<f32>(textureDimensions(source))), vec4<f32>(params.viewport), is_screen);
}

// Outside `rect` may be another camera's image.
fn read_source(p: vec2<f32>, rect: vec4<f32>) -> vec3<f32> {
    let inside = rect.xy + clamp(p, vec2(0.5), rect.zw - 0.5);
    let uv = inside / vec2<f32>(textureDimensions(source));
    return clamp_to_half_float(textureSampleLevel(source, linear_sampler, uv, 0.0).rgb);
}

// A bilinear tap reads 2x2 pixels, which can overhang the area. With equal weights, small lights
// flicker as they move.
fn average_pixels(start: vec2<f32>, end: vec2<f32>, rect: vec4<f32>, compress: bool) -> vec3<f32> {
    // The 0.01 absorbs rounding errors, which would add a tap.
    let first = floor(start + 0.01);
    let taps = max(vec2<u32>(ceil((ceil(end - 0.01) - first) * 0.5)), vec2(1u));
    var color = vec3(0.0);
    var total = 0.0;
    for (var j = 0u; j < taps.y; j++) {
        for (var i = 0u; i < taps.x; i++) {
            let corner = first + 2.0 * vec2(f32(i), f32(j));
            let a = saturate(min(end, corner + 1.0) - max(start, corner));
            let b = saturate(min(end, corner + 2.0) - max(start, corner + 1.0));
            let width = max(a + b, vec2(1e-4));
            var tap = read_source(corner + 0.5 + b / width, rect);
            if compress {
                tap = bloom_compress(tap);
            }
            let weight = width.x * width.y;
            color += tap * weight;
            total += weight;
        }
    }
    return color / total;
}

@compute @workgroup_size(64, 1, 1)
fn downsample_columns(@builtin(global_invocation_id) id: vec3<u32>) {
    let rect = source_offset_and_size(params.fireflies != constants::FIREFLIES_CLAMP);
    if f32(id.x) >= rect.z || id.y >= params.region.y {
        return;
    }
    let cell = vec2(1.0, rect.w / f32(params.region.y));
    let start = vec2<f32>(id.xy) * cell;
    let color = average_pixels(start, start + cell, rect, params.fireflies == constants::FIREFLIES_BLOOM);
    textureStore(output, id.xy, vec4(color, 0.0));
}

fn downsample_cell(texel: vec2<u32>) -> vec4<f32> {
    let is_screen = params.source_is_screen != 0u;
    let rect = source_offset_and_size(is_screen);
    let cell = rect.zw / vec2<f32>(params.region);
    let start = vec2<f32>(texel) * cell;
    let compress = is_screen && params.fireflies == constants::FIREFLIES_BLOOM;
    return vec4(average_pixels(start, start + cell, rect, compress), 0.0);
}

@compute @workgroup_size(256, 1, 1)
fn fft_rows_forward(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    let y = group.x;
    for (var x = thread; x < N; x += THREADS) {
        var value = vec4(0.0);
        if x < params.region.x {
            value = downsample_cell(vec2(x, y));
            @if(KEEP_IMAGE)
            textureStore(output, vec2(x, y), value);
        }
        line[bit_reversed(x, LOG2_N)] = value;
    }
    fft_bit_reversed_line(FORWARD, thread, N);
    for (var x = thread; x < N; x += THREADS) {
        data[x * N + y] = line[x];
    }
}

fn load_column(x: u32, thread: u32) {
    for (var y = thread; y < N; y += THREADS) {
        var value = vec4(0.0);
        if y < params.region.y {
            value = data[x * N + y];
        }
        line[bit_reversed(y, LOG2_N)] = value;
    }
}

@compute @workgroup_size(256, 1, 1)
fn fft_columns_forward(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    let x = group.x;
    load_column(x, thread);
    fft_bit_reversed_line(FORWARD, thread, N);
    for (var y = thread; y < N; y += THREADS) {
        data[x * N + y] = line[y];
    }
}

// Half floats would take as much memory, but cause visible mottling around bright lights.
fn glare_at(x: u32, y: u32) -> vec3<f32> {
    let k = glare_kernel[x * N + y];
    let rgb = vec3(k.x & 0x1fffffu, k.y & 0x1fffffu, (k.x >> 21u) | ((k.y >> 21u) << 11u));
    return vec3<f32>(rgb) * (1.0 / f32((1u << 20u) - 1u)) - 1.0;
}

// Two real signals in one complex FFT: <https://www.ti.com/lit/pdf/spra291>
//
// With X = R + iG and X' = conj(X(-k)), for real images R and G:
//   R = (X + X') / 2,   G = (X - X') / 2i
//   R K_r + i G K_g = X (K_r + K_g) / 2 + X' (K_r - K_g) / 2
fn times_glare(s: vec4<f32>, opposite_s: vec4<f32>, k: vec3<f32>) -> vec4<f32> {
    let conj_opposite = vec2(opposite_s.x, -opposite_s.y);
    let rg = s.xy * (k.r + k.g) * 0.5 + conj_opposite * (k.r - k.g) * 0.5;
    return vec4(rg, s.zw * k.b);
}

// Forward and inverse FFTs share a pass, to avoid a slow round trip through storage memory. Columns
// are done in pairs, because `times_glare` also needs the opposite frequency.
@compute @workgroup_size(256, 1, 1)
fn fft_columns_glare(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    let x = group.x;
    let opposite_x = (N - x) % N;
    var held: array<vec4<f32>, N / THREADS>;
    load_column(x, thread);
    fft_bit_reversed_line(FORWARD, thread, N);
    for (var j = 0u; j < N / THREADS; j++) {
        held[j] = line[thread + j * THREADS];
    }
    workgroupBarrier();
    load_column(opposite_x, thread);
    fft_bit_reversed_line(FORWARD, thread, N);
    var opposite: array<vec4<f32>, N / THREADS>;
    for (var j = 0u; j < N / THREADS; j++) {
        let y = thread + j * THREADS;
        let s = held[j];
        let sm = line[(N - y) % N];
        let k = glare_at(x, y);
        held[j] = times_glare(s, sm, k);
        opposite[j] = times_glare(sm, s, k);
    }
    workgroupBarrier();
    for (var j = 0u; j < N / THREADS; j++) {
        line[bit_reversed(thread + j * THREADS, LOG2_N)] = held[j];
    }
    fft_bit_reversed_line(INVERSE, thread, N);
    for (var y = thread; y < params.region.y; y += THREADS) {
        data[x * N + y] = line[y] * (1.0 / f32(N));
    }
    if opposite_x == x {
        return;
    }
    workgroupBarrier();
    for (var j = 0u; j < N / THREADS; j++) {
        let y = thread + j * THREADS;
        line[bit_reversed((N - y) % N, LOG2_N)] = opposite[j];
    }
    fft_bit_reversed_line(INVERSE, thread, N);
    for (var y = thread; y < params.region.y; y += THREADS) {
        data[opposite_x * N + y] = line[y] * (1.0 / f32(N));
    }
}

@compute @workgroup_size(256, 1, 1)
fn fft_rows_inverse_glare(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    let y = group.x;
    for (var x = thread; x < N; x += THREADS) {
        line[bit_reversed(x, LOG2_N)] = data[x * N + y];
    }
    fft_bit_reversed_line(INVERSE, thread, N);
    for (var x = thread; x < params.region.x; x += THREADS) {
        let value = line[x] * (1.0 / f32(N));
        var color = max(value.xyz, vec3(0.0)) * params.glare_share;
        @if(GHOSTS) {
            let uv = (vec2(f32(x), f32(y)) + 0.5) / vec2<f32>(params.region);
            color += textureSampleLevel(source, linear_sampler, uv, 0.0).rgb;
        }
        // An infinity would never leave the history in `temporal.wesl`.
        textureStore(output, vec2(x, y), vec4(min(color, vec3(MAX_HALF_FLOAT)), params.glare_share));
    }
}

fn full_grid_index(x: u32, y: u32) -> u32 {
    let fx = select(x, x + N - BLUR_N, x >= BLUR_N / 2u);
    let fy = select(y, y + N - BLUR_N, y >= BLUR_N / 2u);
    return fx * N + fy;
}

const DISK_STRIDE: u32 = BLUR_N * BLUR_N + 2u;

// Must match `blur_image_rows` in uniforms.rs.
fn blur_image_rows() -> u32 {
    return (params.region.y * BLUR_N + N - 1u) / N;
}

// Blurs of one size share a dispatch, because one is too small to keep the GPU busy.
@compute @workgroup_size(256, 1, 1)
fn fft_columns_inverse_disk(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    // The inverse FFTs divide by BLUR_N, but the forward FFTs were of size N.
    const SCALE: f32 = f32(BLUR_N) / f32(N) * f32(BLUR_N) / f32(N);
    let x = group.x;
    let disk = group.y * DISK_STRIDE;
    let grid = group.y * BLUR_N * BLUR_N;
    for (var y = thread; y < BLUR_N; y += THREADS) {
        let k = unpack2x16float(disk_kernel[disk + x * BLUR_N + y]) * SCALE;
        let s = image_spectrum[full_grid_index(x, y)];
        line[bit_reversed(y, LOG2_BLUR_N)] = complex_mul_both(k, s);
    }
    fft_bit_reversed_line(INVERSE, thread, BLUR_N);
    let margin = disk_kernel[disk + BLUR_N * BLUR_N];
    for (var y = thread; y < BLUR_N; y += THREADS) {
        if y < blur_image_rows() + margin || y + margin >= BLUR_N {
            data[grid + x * BLUR_N + y] = line[y] * (1.0 / f32(BLUR_N));
        }
    }
}

@compute @workgroup_size(256, 1, 1)
fn fft_rows_inverse_blur(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    let disk = group.y * DISK_STRIDE;
    let grid = group.y * BLUR_N * BLUR_N;
    let margin = disk_kernel[disk + BLUR_N * BLUR_N];
    let layer = disk_kernel[disk + BLUR_N * BLUR_N + 1u];
    if group.x >= blur_image_rows() + 2u * margin {
        return;
    }
    let y = (group.x + BLUR_N - margin) % BLUR_N;
    for (var x = thread; x < BLUR_N; x += THREADS) {
        line[bit_reversed(x, LOG2_BLUR_N)] = data[grid + x * BLUR_N + y];
    }
    fft_bit_reversed_line(INVERSE, thread, BLUR_N);
    // Light blurred past the top and left edges has wrapped to the far side of the grid. Centering
    // the image moves it back, so that bilinear reads don't cross the wrap. Must match
    // `BlurPlace::new` in uniforms.rs.
    let border = (vec2(N) - params.region) / 2u * BLUR_N / N;
    for (var x = thread; x < BLUR_N; x += THREADS) {
        let value = line[x] * (1.0 / f32(BLUR_N));
        let color = clamp_to_half_float(value.xyz);
        textureStore(blur_layers, (vec2(x, y) + border) % BLUR_N, layer, vec4(color, 1.0));
    }
}

fn blur_sample(p: vec2<f32>, layer: u32) -> vec4<f32> {
    let half_extent = params.blurs[layer].half_extent;
    let uv = clamp(p, -half_extent, half_extent) * params.blurs[layer].uv_scale + params.blurs[layer].uv_offset;
    return textureSampleLevel(blurs, linear_sampler, uv, layer, 0.0);
}

@compute @workgroup_size(8, 8, 1)
fn ghosts(@builtin(global_invocation_id) id: vec3<u32>) {
    if any(id.xy >= params.region) {
        return;
    }
    let position = vec2<f32>(id.xy) + 0.5 - vec2<f32>(params.region) * 0.5;
    var color = vec3(0.0);
    for (var g = 0u; g < params.ghost_count; g++) {
        let ghost = params.ghosts[g];
        for (var c = 0u; c < 3u; c++) {
            let p = position * ghost.inverse_scale[c];
            let layer = ghost.first_layer[c];
            if any(abs(p) > params.blurs[layer + 1u].half_extent) {
                continue;
            }
            let a = blur_sample(p, layer)[c];
            let b = blur_sample(p, layer + 1u)[c];
            color[c] += ghost.gain[c] * mix(a, b, ghost.blend_to_next_layer[c]);
        }
    }
    textureStore(output, id.xy, vec4(min(color, vec3(MAX_HALF_FLOAT)), 1.0));
}
