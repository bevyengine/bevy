// Lens glare and ghosts by FFT convolution.
//
// Every frame:
// 0. If needed, the image is made smaller first: `clamp_fireflies` halves it and dims lone bright
//    pixels, and `shrink_columns` averages it down each grid cell's height when cells are large.
// 1. `fft_rows_forward`: each row of the image region is averaged down from the HDR image and
//    transformed. The grid is N x N with the image in its top left corner; the rest is zero,
//    which keeps the circular convolution from wrapping light around the screen's edges, and
//    rows below the region are never written or read. Red and green are packed into one complex
//    number (R + iG), blue into another (B + 0i), so one complex FFT transforms all three
//    channels.
// 2. Ghosts, if they are on. They are blurred and faint, so they have a grid of half the size,
//    with a quarter of the work:
//    - `fft_rows_forward` and `fft_columns_forward` transform the averaged image that step 1 kept.
//    - `fft_columns_inverse_disk` multiplies the spectrum's lowest frequencies (H x H of them) by
//      each blur's aperture disk as it loads them. Their inverse is the blurred image at a lower
//      resolution: H is N/2, N/4 or N/8, smaller for wider blurs.
//    - `fft_rows_inverse_blur` writes each blur into one layer of a texture array.
//    - `ghosts` draws every ghost into one image, reading the blurs.
// 3. `fft_columns_glare`: each pair of opposite columns is transformed, multiplied by the glare
//    kernel's spectrum, and transformed back, keeping only the image region's rows.
// 4. `fft_rows_inverse_glare`: transforms those rows back, scales them by `intensity`, the glare's
//    share of the light, and adds the ghosts. The result is the flare, one image the size of the
//    region. On cameras with a jittered image, `settle.wesl` then averages it over frames.
// 5. `composite.wesl`: the full resolution image keeps `1 - intensity` of its light and
//    gets the flare added.
//
// The grids are stored column by column: element (x, y) is at `x * size + y`. The passes over
// every column then read and write memory in order, and only the passes over the image region's
// rows, a fraction of the grid, read across it.
//
// Each FFT is one workgroup per line, held in workgroup memory, transformed with Cooley-Tukey
// butterflies after a bit-reversed load. The multiplies, the downsample and the
// copies into textures are done in the FFT passes' loads and stores, so that the grid makes as
// few trips through memory as possible.

import bevy_render::maths::PI;

// The size of the grid.
const N: u32 = constants::FFT_SIZE;
const LOG2_N: u32 = firstTrailingBit(N);
// The grid a ghost blur is transformed back at: wider blurs have less detail, and use smaller ones.
const H: u32 = N / constants::BLUR_SHRINK;
const LOG2_H: u32 = firstTrailingBit(H);
const THREADS: u32 = 256u;
// The largest value a half float holds.
const MAX_HALF: f32 = 65504.0;
// The values of `Params::fireflies`: `Fireflies` in settings.rs.
const FIREFLIES_CLAMP: u32 = 1u;
const FIREFLIES_BLOOM: u32 = 2u;

// Each member has a value per channel. Set by `GhostDraw` in uniforms.rs.
struct Ghost {
    // One over the ghost's position relative to the image center, as a multiple of the source's.
    inverse_scale: vec4<f32>,
    // The ghost's blur is between this layer's and the next's,
    layer: vec4<u32>,
    // this far from the first to the second.
    blend: vec4<f32>,
    // Intensity.
    gain: vec4<f32>,
}

// Where a blur is in its layer. Set by `BlurPlace` in uniforms.rs.
struct Blur {
    // Takes a position in the grid's texels, from the image's center, to texture coordinates.
    @align(16) offset: vec2<f32>,
    scale: f32,
    // How far from the image's center the blur has any light. Nothing past it is written.
    extent: vec2<f32>,
}

struct Params {
    // Size of the image region of the grid.
    region: vec2<u32>,
    ghost_count: u32,
    // The fraction of light that goes into glare.
    intensity: f32,
    // `FIREFLIES_CLAMP`: limited to their neighbors (`clamp_fireflies`). `FIREFLIES_BLOOM`: dimmed
    // as Bevy's bloom does (`bloom_compress`). 0: left alone.
    fireflies: u32,
    // 1 when an earlier pass made the image that `downsample` reads: all of `source` is the image,
    // and its fireflies are already treated.
    source_is_prepared: u32,
    // The view's part of the screen texture, in pixels: its corner, then its size. Cameras in split
    // screen share the texture.
    view: vec4<u32>,
    blurs: array<Blur, constants::MAX_BLURS>,
    ghosts: array<Ghost, constants::MAX_GHOSTS>,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var linear_sampler: sampler;

// The grid the FFT passes transform in place.
@group(0) @binding(3) var<storage, read_write> data: array<vec4<f32>>;
// The image's spectrum, for the ghost blurs.
@group(0) @binding(4) var<storage, read> spectrum: array<vec4<f32>>;
// The glare kernel's spectrum: real, 21 bits per channel (see `glare_at`). It is the same at
// opposite frequencies, so only columns 0 to N / 2 are stored.
@group(0) @binding(5) var<storage, read> glare_kernel: array<vec2<u32>>;
// For the blurs that share a grid size, `DISK` values each: an aperture disk's spectrum at the
// blur grid's frequencies, complex, in half floats; how many rows past the image, above and below,
// the blur reaches; and its layer.
@group(0) @binding(6) var<storage, read> disk_kernel: array<u32>;
// The image blurred by each aperture disk, over the whole grid.
@group(0) @binding(7) var blurs: texture_2d_array<f32>;

// What a pass writes, if not `data`: an image, or the blurs' layers.
@group(1) @binding(0) var output: texture_storage_2d<rgba16float, write>;
@group(1) @binding(0) var blur_layers: texture_storage_2d_array<rgba16float, write>;

var<workgroup> line: array<vec4<f32>, N>;

fn complex_mul(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

// The bit-reversed position in `line` of element `i` of a line of `1 << log2` elements.
fn slot(i: u32, log2: u32) -> u32 {
    return reverseBits(i) >> (32u - log2);
}

// Both complex numbers of `v` times `w`.
fn times(w: vec2<f32>, v: vec4<f32>) -> vec4<f32> {
    return vec4(complex_mul(w, v.xy), complex_mul(w, v.zw));
}

// Transforms `line`, whose first `len` (`1 << log2`, at most `N`) elements were loaded in
// bit-reversed order. `sign` is -1 for the forward transform and 1 for the inverse; the inverse's
// 1 / len scale is left to the caller's store.
//
// Radix-2 stages are done two at a time, as one radix-4 stage: each thread loads four elements,
// does both stages' butterflies on them in registers, and stores them back. That halves the trips
// through workgroup memory and the barriers between them. An odd last stage is done alone.
fn butterflies(sign: f32, thread: u32, len: u32) {
    workgroupBarrier();
    var half = 1u;
    for (; (half << 1u) < len; half <<= 2u) {
        // The stages of span `half` and `2 * half`, over blocks of `4 * half` elements.
        for (var g = thread; g < len / 4u; g += THREADS) {
            let k = g & (half - 1u);
            let i = ((g - k) << 2u) + k;
            let angle = sign * PI * f32(k) / f32(half << 1u);
            let w2 = vec2(cos(angle), sin(angle));
            let w1 = complex_mul(w2, w2);
            let a0 = line[i];
            let a1 = times(w1, line[i + half]);
            let a2 = line[i + 2u * half];
            let a3 = times(w1, line[i + 3u * half]);
            let b0 = a0 + a1;
            let b1 = a0 - a1;
            let b2 = times(w2, a2 + a3);
            // The second pair's twiddle is a quarter turn further on.
            let b3 = times(complex_mul(w2, vec2(0.0, sign)), a2 - a3);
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
            let angle = sign * PI * f32(k) / f32(half);
            let wc = times(vec2(cos(angle), sin(angle)), line[i1]);
            let a = line[i0];
            line[i0] = a + wc;
            line[i1] = a - wc;
        }
        workgroupBarrier();
    }
}

// Bevy bloom's first downsample weights each group of taps by 1 / (1 + luminance / 4), after
// scaling the center group by 1/2 and the others by 1/8, so a group's light stops growing near
// luminance 8 or 32.
fn bloom_compress(color: vec3<f32>) -> vec3<f32> {
    let l = luminance(color);
    return color * (0.5 / (1.0 + l / 8.0) + 0.5 / (1.0 + l / 32.0));
}

fn luminance(color: vec3<f32>) -> f32 {
    return dot(color, vec3(0.2126, 0.7152, 0.0722));
}

// A pixel read from the image, kept to what a half float holds. The transform would spread one NaN or
// infinite pixel over the whole screen.
fn finite(color: vec3<f32>) -> vec3<f32> {
    return clamp(color, vec3(0.0), vec3(MAX_HALF));
}

// The block of pixels each `clamp_fireflies` workgroup treats, and the block with a border of one
// pixel around it.
const TILE: u32 = 32u;
const BORDERED: u32 = TILE + 2u;
// That block's pixels as half floats: red and green, then blue and luminance.
var<workgroup> tile: array<vec2<u32>, BORDERED * BORDERED>;

// Writes the source at half size, each texel the average of two by two pixels after each pixel's
// luminance is limited to that of the brightest of its eight neighbors. A lone bright pixel, a
// firefly, drops to its surroundings' level. The pixels of a light more than a pixel across keep
// theirs. Each workgroup reads its block of pixels, and their border, once.
@compute @workgroup_size(256, 1, 1)
fn clamp_fireflies(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    let corner_of_view = vec2<i32>(params.view.xy);
    let size = vec2<i32>(params.view.zw);
    let last = size - 1;
    let origin = vec2<i32>(group.xy) * i32(TILE) - 1;
    for (var i = thread; i < BORDERED * BORDERED; i += THREADS) {
        // Past the view's edges, the image is mirrored about its outermost pixels. Repeating those
        // pixels would make each its own neighbor, and a firefly on the edge would keep its light.
        let p = origin + vec2<i32>(vec2(i % BORDERED, i / BORDERED));
        let q = clamp(last - abs(last - abs(p)), vec2(0), last);
        let c = finite(textureLoad(source, corner_of_view + q, 0).rgb);
        tile[i] = vec2(pack2x16float(c.rg), pack2x16float(vec2(c.b, luminance(c))));
    }
    workgroupBarrier();
    // This thread's two by two pixels, in the tile.
    let corner = vec2<i32>(vec2(thread % (TILE / 2u), thread / (TILE / 2u))) * 2 + 1;
    var sum = vec3(0.0);
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            let p = corner + vec2(i, j);
            var brightest = 0.0;
            for (var y = -1; y <= 1; y++) {
                for (var x = -1; x <= 1; x++) {
                    if x != 0 || y != 0 {
                        brightest = max(brightest, unpack2x16float(tile[(p.y + y) * i32(BORDERED) + p.x + x].y).y);
                    }
                }
            }
            let t = tile[p.y * i32(BORDERED) + p.x];
            let ba = unpack2x16float(t.y);
            let color = vec3(unpack2x16float(t.x), ba.x);
            sum += color * min(1.0, brightest / max(ba.y, 1e-6));
        }
    }
    let texel = (origin + corner) / 2;
    if all(texel < vec2<i32>(textureDimensions(output))) {
        textureStore(output, texel, vec4(sum * 0.25, 1.0));
    }
}

// How far from a whole number of pixels a cell can be and still count as whole. `shrunk_columns_size`
// in textures.rs allows for it.
const CELL_TOLERANCE: f32 = 0.05;

// The width of a grid cell in pixels of an image `pixels` wide, along one axis.
// The image region is an exact fraction of the screen, so a cell is a whole number of pixels
// across (see `image_region`). Rounded to whole pixels when within a few percent: at sizes the
// region doesn't divide exactly, such as 1366 x 768, the remainder would otherwise build up
// across the screen and move the taps off the pixel corners. The last pixel or so of a row is
// then left unread. An upscaler can render at any size, where rounding could move the far side of the
// image by many pixels, and its glare with it. So the remainder, over the whole image, must also be
// what rounding the region's size leaves: half a cell at most, and a pixel for the image's own size.
fn cell_size(pixels: vec2<f32>) -> vec2<f32> {
    let region = vec2<f32>(params.region);
    let exact = pixels / region;
    let whole = round(exact);
    let tolerance = min(vec2(CELL_TOLERANCE), (0.5 * whole + 1.0) / region);
    return select(exact, whole, abs(exact - whole) < tolerance);
}

// The part of `source` that holds the image, its corner then its size: the view's part of the
// screen, or all of a texture an earlier pass made for this view.
fn source_rect(screen: bool) -> vec4<f32> {
    return select(vec4(vec2(0.0), vec2<f32>(textureDimensions(source))), vec4<f32>(params.view), screen);
}

// Reads `source` at `p`, in pixels from the corner of `rect`. It never reads outside `rect`, where
// another camera's image may be.
fn read_source(p: vec2<f32>, rect: vec4<f32>) -> vec3<f32> {
    let inside = rect.xy + clamp(p, vec2(0.5), rect.zw - 0.5);
    let uv = inside / vec2<f32>(textureDimensions(source));
    return finite(textureSampleLevel(source, linear_sampler, uv, 0.0).rgb);
}

// For large cells, the first half of the shrink: each thread averages one column of pixels down
// one cell's height, with bilinear taps between pairs of pixels. Neighboring threads read
// neighboring pixels. `fft_rows_forward` then averages the result across each cell's width.
// Taken in one step, each of its threads would read a whole cell one tap after another, 64 taps
// at 4K with the 512 grid; in two, each reads 8.
@compute @workgroup_size(64, 1, 1)
fn shrink_columns(@builtin(global_invocation_id) id: vec3<u32>) {
    // With fireflies clamped, `source` is already the clamped image.
    let rect = source_rect(params.fireflies != FIREFLIES_CLAMP);
    let pixels = rect.zw;
    if f32(id.x) >= pixels.x || id.y >= params.region.y {
        return;
    }
    let cell = cell_size(pixels).y;
    let origin = f32(id.y) * cell;
    // The 0.01 keeps rounding in `cell` from adding a tap. While a view that shrank still has its old
    // kernel, a cell can be a tiny part of a pixel, and still needs one.
    let taps = max(u32(ceil(cell * 0.5 - 0.01)), 1u);
    var color = vec3(0.0);
    var total = 0.0;
    for (var i = 0u; i < taps; i++) {
        let start = 2.0 * f32(i);
        let width = min(2.0, cell - start);
        var tap = read_source(vec2(f32(id.x) + 0.5, origin + start + width * 0.5), rect);
        if params.fireflies == FIREFLIES_BLOOM {
            tap = bloom_compress(tap);
        }
        color += tap * width;
        total += width;
    }
    textureStore(output, id.xy, vec4(color / total, 0.0));
}

// The image averaged over grid texel `texel` of the image region, from bilinear taps. After
// `shrink_columns`, `source` has one row per cell, so this averages only across each row.
fn downsample(texel: vec2<u32>) -> vec4<f32> {
    // With fireflies clamped, `source` is already the clamped image.
    let rect = source_rect(params.fireflies != FIREFLIES_CLAMP && params.source_is_prepared == 0u);
    let pixels = rect.zw;
    // A bilinear tap where four pixels meet averages those four equally, so taps two pixels
    // apart weigh every pixel exactly once. With an odd number of pixels, the last tap along that
    // axis sits on a pixel's center and reads that one pixel, weighted half as much.
    let cell = cell_size(pixels);
    let origin = vec2<f32>(texel) * cell;
    // The 0.01 keeps rounding in `cell` from adding a tap. At least one, as in `shrink_columns`.
    let taps = max(vec2<u32>(ceil(cell * 0.5 - 0.01)), vec2(1u));
    var color = vec3(0.0);
    var total = 0.0;
    for (var j = 0u; j < taps.y; j++) {
        for (var i = 0u; i < taps.x; i++) {
            let start = 2.0 * vec2(f32(i), f32(j));
            let width = min(vec2(2.0), cell - start);
            var tap = read_source(origin + start + width * 0.5, rect);
            if params.fireflies == FIREFLIES_BLOOM && params.source_is_prepared == 0u {
                tap = bloom_compress(tap);
            }
            let weight = width.x * width.y;
            color += tap * weight;
            total += weight;
        }
    }
    return vec4(color / total, 0.0);
}

@compute @workgroup_size(256, 1, 1)
fn fft_rows_forward(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    let y = group.x;
    for (var x = thread; x < N; x += THREADS) {
        var value = vec4(0.0);
        if x < params.region.x {
            value = downsample(vec2(x, y));
            // The ghosts are made from this too.
            @if(KEEP_IMAGE)
            textureStore(output, vec2(x, y), value);
        }
        line[slot(x, LOG2_N)] = value;
    }
    butterflies(-1.0, thread, N);
    for (var x = thread; x < N; x += THREADS) {
        data[x * N + y] = line[x];
    }
}

// Loads column `x` into `line` for `butterflies`. Rows below the image region are zero.
fn load_column(x: u32, thread: u32) {
    for (var y = thread; y < N; y += THREADS) {
        var value = vec4(0.0);
        if y < params.region.y {
            value = data[x * N + y];
        }
        line[slot(y, LOG2_N)] = value;
    }
}

@compute @workgroup_size(256, 1, 1)
fn fft_columns_forward(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    let x = group.x;
    load_column(x, thread);
    butterflies(-1.0, thread, N);
    for (var y = thread; y < N; y += THREADS) {
        data[x * N + y] = line[y];
    }
}

// The glare kernel's spectrum, for columns up to N / 2. Each channel is from -1 to 1 in 21 bits:
// red then blue's low 11 bits, green then blue's high 10. Half floats would take the same space,
// but they are too coarse: they mottle the dark around bright lamps.
fn glare_at(x: u32, y: u32) -> vec3<f32> {
    let k = glare_kernel[x * N + y];
    let rgb = vec3(k.x & 0x1fffffu, k.y & 0x1fffffu, (k.x >> 21u) | ((k.y >> 21u) << 11u));
    return vec3<f32>(rgb) * (1.0 / 1048575.0) - 1.0;
}

// The spectrum `s` at a frequency times the glare kernel's spectrum `k` there, given the spectrum
// `sm` at the opposite frequency. The red and green channels share one complex FFT, but have
// different kernels. Both kernels are real and symmetric, so with X the packed spectrum and
// X' = conj(X(-k)):
//   R(k) = (X + X') / 2,   G(k) = (X - X') / 2i
//   R K_r + i G K_g = X (K_r + K_g) / 2 + X' (K_r - K_g) / 2
fn times_glare(s: vec4<f32>, sm: vec4<f32>, k: vec3<f32>) -> vec4<f32> {
    let conj_sm = vec2(sm.x, -sm.y);
    let rg = s.xy * (k.r + k.g) * 0.5 + conj_sm * (k.r - k.g) * 0.5;
    return vec4(rg, s.zw * k.b);
}

// Transforms column `x` and its opposite forward, multiplies each by the glare kernel, for which each
// needs the other's spectrum, and transforms them back. In one pass, the spectrum is never stored,
// which would add two fifths to the memory traffic that bounds the compute pass's speed.
@compute @workgroup_size(256, 1, 1)
fn fft_columns_glare(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    let x = group.x;
    let xm = (N - x) % N;
    // Column `x`'s spectrum, held while the opposite column is transformed.
    var held: array<vec4<f32>, N / THREADS>;
    load_column(x, thread);
    butterflies(-1.0, thread, N);
    for (var j = 0u; j < N / THREADS; j++) {
        held[j] = line[thread + j * THREADS];
    }
    workgroupBarrier();
    // Columns 0 and N / 2 are their own opposites; they are simply transformed twice.
    load_column(xm, thread);
    butterflies(-1.0, thread, N);
    // `line` now holds the opposite column's spectrum, in natural order.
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
        line[slot(thread + j * THREADS, LOG2_N)] = held[j];
    }
    butterflies(1.0, thread, N);
    for (var y = thread; y < params.region.y; y += THREADS) {
        data[x * N + y] = line[y] * (1.0 / f32(N));
    }
    if xm == x {
        return;
    }
    workgroupBarrier();
    for (var j = 0u; j < N / THREADS; j++) {
        let y = thread + j * THREADS;
        line[slot((N - y) % N, LOG2_N)] = opposite[j];
    }
    butterflies(1.0, thread, N);
    for (var y = thread; y < params.region.y; y += THREADS) {
        data[xm * N + y] = line[y] * (1.0 / f32(N));
    }
}

@compute @workgroup_size(256, 1, 1)
fn fft_rows_inverse_glare(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    let y = group.x;
    for (var x = thread; x < N; x += THREADS) {
        line[slot(x, LOG2_N)] = data[x * N + y];
    }
    butterflies(1.0, thread, N);
    for (var x = thread; x < params.region.x; x += THREADS) {
        // Real parts: red and blue. Imaginary part of the first: green.
        let value = line[x] * (1.0 / f32(N));
        var color = max(value.xyz, vec3(0.0)) * params.intensity;
        // The ghosts are added here, so that later passes handle one image. `source` holds them.
        @if(GHOSTS) {
            let uv = (vec2(f32(x), f32(y)) + 0.5) / vec2<f32>(params.region);
            color += textureSampleLevel(source, linear_sampler, uv, 0.0).rgb;
        }
        // The history averages this, and an infinity would never leave it.
        textureStore(output, vec2(x, y), vec4(min(color, vec3(MAX_HALF)), 1.0));
    }
}

// The full grid's index of the blur grid's frequency (x, y): the lowest H / 2 frequencies of
// each sign, along each axis.
fn full_frequency(x: u32, y: u32) -> u32 {
    let fx = select(x, x + N - H, x >= H / 2u);
    let fy = select(y, y + N - H, y >= H / 2u);
    return fx * N + fy;
}

// How many values each blur has in `disk_kernel`.
const DISK: u32 = H * H + 2u;

// The image region's rows in the blur's grid.
fn blur_rows() -> u32 {
    return (params.region.y * H + N - 1u) / N;
}

// Transforms back column `x` of the low frequencies of the spectrum times an aperture disk's
// spectrum, in the blur grid. The disk is the same for every channel, so the packed channels need
// no separating. Scaling by (H / N)^2 makes the blur grid's inverse, scaled by 1 / H per axis,
// match the full grid's. One dispatch does every blur of this size, each in its own part of
// `data`: a dispatch waits for the one before it, and one blur is too little to fill the GPU.
@compute @workgroup_size(256, 1, 1)
fn fft_columns_inverse_disk(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    const SCALE: f32 = f32(H) / f32(N) * f32(H) / f32(N);
    let x = group.x;
    let disk = group.y * DISK;
    let grid = group.y * H * H;
    for (var y = thread; y < H; y += THREADS) {
        let k = unpack2x16float(disk_kernel[disk + x * H + y]) * SCALE;
        let s = spectrum[full_frequency(x, y)];
        line[slot(y, LOG2_H)] = times(k, s);
    }
    butterflies(1.0, thread, H);
    let margin = disk_kernel[disk + H * H];
    for (var y = thread; y < H; y += THREADS) {
        if y < blur_rows() + margin || y + margin >= H {
            data[grid + x * H + y] = line[y] * (1.0 / f32(H));
        }
    }
}

// Stores the blurs with the image in the middle of their grid, so that reading around the image
// never crosses the grid's edge. Only the rows a blur reaches are transformed.
@compute @workgroup_size(256, 1, 1)
fn fft_rows_inverse_blur(@builtin(workgroup_id) group: vec3<u32>, @builtin(local_invocation_index) thread: u32) {
    let disk = group.y * DISK;
    let grid = group.y * H * H;
    let margin = disk_kernel[disk + H * H];
    let layer = disk_kernel[disk + H * H + 1u];
    if group.x >= blur_rows() + 2u * margin {
        return;
    }
    let y = (group.x + H - margin) % H;
    for (var x = thread; x < H; x += THREADS) {
        line[slot(x, LOG2_H)] = data[grid + x * H + y];
    }
    butterflies(1.0, thread, H);
    let border = (vec2(N) - params.region) / 2u * H / N;
    for (var x = thread; x < H; x += THREADS) {
        let value = line[x] * (1.0 / f32(H));
        // A blur overshoots slightly at the edges of a light, which can take the brightest past what
        // a half float holds.
        let color = clamp(value.xyz, vec3(0.0), vec3(MAX_HALF));
        textureStore(blur_layers, (vec2(x, y) + border) % H, layer, vec4(color, 1.0));
    }
}

// Reads blur `layer` at `p`, in the grid's texels from the image's center.
fn blur_sample(p: vec2<f32>, layer: u32) -> vec4<f32> {
    let extent = params.blurs[layer].extent;
    let uv = clamp(p, -extent, extent) * params.blurs[layer].scale + params.blurs[layer].offset;
    return textureSampleLevel(blurs, linear_sampler, uv, layer, 0.0);
}

// This runs for every ghost and channel at every pixel, so all that can be worked out beforehand
// is, on the CPU.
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
            // A ghost's image is the image scaled about the center. The second blur is the wider.
            let p = position * ghost.inverse_scale[c];
            let layer = ghost.layer[c];
            if any(abs(p) > params.blurs[layer + 1u].extent) {
                continue;
            }
            let a = blur_sample(p, layer)[c];
            let b = blur_sample(p, layer + 1u)[c];
            color[c] += ghost.gain[c] * mix(a, b, ghost.blend[c]);
        }
    }
    textureStore(output, id.xy, vec4(min(color, vec3(MAX_HALF)), 1.0));
}
