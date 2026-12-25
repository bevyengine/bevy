//! Blurs the view with one convolution, done by FFT. `composite.wesl` then blends the result over it.
//!
//! 1. `rows_forward` shrinks the view to the size of `output` and transforms each of its rows.
//! 2. `columns` transforms each column, multiplies it by the blur's spectrum, and transforms it back.
//! 3. `rows_inverse` transforms the rows back and writes them to `output`.
//!
//! This is cheap because the spectrum is made and used up inside `columns`, so the image makes only
//! two round trips through memory. Each workgroup holds one row or column in workgroup memory, and
//! only the image's own rows are stored.
//!
//! Past its edges, the image is reflected or black.
//!
//! Red and green share one complex number, and blue has another, so one transform of a row does all
//! three. The spectrum of a row of real numbers is the conjugate of itself in reverse. That tells red
//! from green, and leaves only half of the columns to store and transform.

struct LensFlareUniforms {
    // `Bloom`'s threshold, the start of its soft knee, the knee's width, and the knee's factor.
    threshold_precomputations: vec4<f32>,
    // The view's corner and size, in texture coordinates.
    viewport: vec4<f32>,
    // Whether to dim fireflies as `Bloom` does.
    dims_fireflies: u32,
    // Whether the image is reflected past its edges, which keeps a blur from darkening there and is
    // nearly the same as `Bloom`'s clamped samples. Otherwise it is black there, so that nothing
    // out of view flares.
    mirrors_edges: u32,
}

/// The length of the rows or columns that the pipeline transforms, a power of two.
const LEN: u32 = constants::FFT_LEN;
const THREADS: u32 = 256;
/// The first of blue's columns in `grid`, where `LEN` is the length of a row.
const FIRST_BLUE: u32 = LEN / 2u + 1u;
const PI: f32 = 3.14159265;

@group(0) @binding(0) var view: texture_2d<f32>;
@group(0) @binding(1) var view_sampler: sampler;
@group(0) @binding(2) var<uniform> uniforms: LensFlareUniforms;
/// The image's rows, transformed. Column `i` of row `y` is at `i * height + y`, so that `columns`,
/// which reads and writes the most, goes through memory in order. Each column here holds two: up to
/// the middle of a row, red's and green's, and after those, blue's in pairs.
@group(0) @binding(3) var<storage, read_write> grid: array<vec4<f32>>;
/// The blur's spectrum, by column as in `grid`: a number for each of the two columns, 16 bits each.
/// They are real, because the blur is the same half a turn around.
@group(0) @binding(4) var<storage, read> spectrum: array<u32>;
@group(0) @binding(5) var output: texture_storage_2d<rgba16float, write>;

var<workgroup> line: array<vec4<f32>, LEN>;

/// Where `fft` expects element `i`.
fn bit_reversed(i: u32) -> u32 {
    return reverseBits(i) >> (countLeadingZeros(LEN) + 1u);
}

/// The element of an image `size` long to read for element `i` of a line. Past the image's end, the
/// first half of the line's remainder reflects the image's end, and the second half its start.
fn reflect_at_edges(i: u32, size: u32) -> u32 {
    if i < size {
        return i;
    }
    let past_end = i - size;
    let before_start = LEN - 1u - i;
    let at_end = past_end < before_start;
    // A small image is reflected more than once.
    let distance = min(past_end, before_start) % (2u * size);
    let reflected = select(2u * size - 1u - distance, distance, distance < size);
    return select(reflected, size - 1u - reflected, at_end);
}

fn complex_mul(a: vec2<f32>, b: vec2<f32>) -> vec2<f32> {
    return vec2(a.x * b.x - a.y * b.y, a.x * b.y + a.y * b.x);
}

/// Multiplies both complex numbers in `v` by `w`.
fn rotate(w: vec2<f32>, v: vec4<f32>) -> vec4<f32> {
    return vec4(complex_mul(w, v.xy), complex_mul(w, v.zw));
}

/// Transforms `line`, whose elements are in bit-reversed order, leaving them in order. `direction` is
/// -1 for the forward transform and 1 for the inverse, which is not divided by `LEN`.
///
/// Radix-2 stages are done in pairs, which halves the trips through workgroup memory and the
/// barriers between them.
fn fft(direction: f32, thread: u32) {
    workgroupBarrier();
    var span = 1u;
    for (; span * 2u < LEN; span *= 4u) {
        for (var i = thread; i < LEN / 4u; i += THREADS) {
            let k = i % span;
            let first = (i - k) * 4u + k;
            let angle = direction * PI * f32(k) / f32(span * 2u);
            let w2 = vec2(cos(angle), sin(angle));
            let w1 = complex_mul(w2, w2);
            let a0 = line[first];
            let a1 = rotate(w1, line[first + span]);
            let a2 = line[first + 2u * span];
            let a3 = rotate(w1, line[first + 3u * span]);
            let b0 = a0 + a1;
            let b1 = a0 - a1;
            let b2 = rotate(w2, a2 + a3);
            let b3 = rotate(complex_mul(w2, vec2(0.0, direction)), a2 - a3);
            line[first] = b0 + b2;
            line[first + span] = b1 + b3;
            line[first + 2u * span] = b0 - b2;
            line[first + 3u * span] = b1 - b3;
        }
        workgroupBarrier();
    }
    // With an odd number of stages, the last has no pair.
    if span < LEN {
        for (var i = thread; i < LEN / 2u; i += THREADS) {
            let angle = direction * PI * f32(i) / f32(span);
            let a = line[i];
            let b = rotate(vec2(cos(angle), sin(angle)), line[i + span]);
            line[i] = a + b;
            line[i + span] = a - b;
        }
        workgroupBarrier();
    }
}

/// The average of the view over one texel of `output`, in which every pixel counts the same.
///
/// Each group of samples covers up to 4x4 pixels, and can be dimmed as `sample_input_13_tap` in
/// `bloom.wesl` dims its groups: half by the weight of its center group, and half by the others'.
fn shrink(texel: vec2<u32>) -> vec3<f32> {
    let view_size = uniforms.viewport.zw * vec2<f32>(textureDimensions(view));
    // A texel covers a whole number of pixels, unless the view is very small.
    let exact = view_size / vec2<f32>(textureDimensions(output));
    let pixels = select(exact, round(exact), abs(exact - round(exact)) < vec2(0.05));
    let groups = vec2<u32>(ceil(pixels / 4.0));
    let origin = vec2<f32>(texel) * pixels;
    var sum = vec3(0.0);
    for (var y = 0u; y < groups.y; y++) {
        for (var x = 0u; x < groups.x; x++) {
            let start = vec2(f32(x), f32(y)) * 4.0;
            // Each sample averages up to 2x2 pixels. Where a texel is one pixel, the samples reach into
            // the pixels beside it, as `Bloom`'s do in a view that small.
            let size = min(pixels - start, vec2(4.0));
            let near = select(min(size, vec2(2.0)), pixels * 0.5, pixels < vec2(2.0));
            let far = size - near;
            let a = origin + start + near * 0.5;
            let b = origin + start + near + far * 0.5;
            var color = sample_view(a, view_size) * near.x * near.y;
            if far.x > 0.0 {
                color += sample_view(vec2(b.x, a.y), view_size) * far.x * near.y;
            }
            if far.y > 0.0 {
                color += sample_view(vec2(a.x, b.y), view_size) * near.x * far.y;
            }
            if far.x > 0.0 && far.y > 0.0 {
                color += sample_view(b, view_size) * far.x * far.y;
            }
            let area = size.x * size.y;
            color /= area;
            if uniforms.dims_fireflies != 0u {
                let luma = dot(color, vec3(0.2126, 0.7152, 0.0722));
                color *= 0.5 / (1.0 + luma / 8.0) + 0.5 / (1.0 + luma / 32.0);
            }
@if(USE_THRESHOLD)
            color = soft_threshold(color);
            sum += color * area;
        }
    }
    return sum / (pixels.x * pixels.y);
}

/// Reads the view at a position in pixels, and never outside it, where another camera's image may
/// be. An infinite pixel would spread over the whole view, so samples stop at what a half float
/// holds.
fn sample_view(position: vec2<f32>, view_size: vec2<f32>) -> vec3<f32> {
    let inside = clamp(position, vec2(0.5), view_size - 0.5);
    let uv = uniforms.viewport.xy + inside / vec2<f32>(textureDimensions(view));
    return clamp(textureSampleLevel(view, view_sampler, uv, 0.0).rgb, vec3(0.0), vec3(65504.0));
}

/// `Bloom`'s threshold.
@if(USE_THRESHOLD)
fn soft_threshold(color: vec3<f32>) -> vec3<f32> {
    let threshold = uniforms.threshold_precomputations;
    let brightness = max(color.r, max(color.g, color.b));
    let soft = clamp(brightness - threshold.y, 0.0, threshold.z);
    let kept = max(brightness - threshold.x, soft * soft * threshold.w);
    return color * kept / max(brightness, 0.00001);
}

@compute @workgroup_size(256)
fn rows_forward(
    @builtin(workgroup_id) workgroup: vec3<u32>,
    @builtin(local_invocation_index) thread: u32,
) {
    let size = textureDimensions(output);
    let y = workgroup.x;
    for (var x = thread; x < size.x; x += THREADS) {
        line[bit_reversed(x)] = vec4(shrink(vec2(x, y)), 0.0);
    }
    workgroupBarrier();
    for (var x = thread; x < LEN; x += THREADS) {
        if x >= size.x {
            let reflected = line[bit_reversed(reflect_at_edges(x, size.x))];
            line[bit_reversed(x)] = select(vec4(0.0), reflected, uniforms.mirrors_edges != 0u);
        }
    }
    fft(-1.0, thread);
    for (var i = thread; i < FIRST_BLUE + LEN / 4u + 1u; i += THREADS) {
        var value: vec4<f32>;
        if i < FIRST_BLUE {
            let a = line[i].xy;
            let b = line[(LEN - i) % LEN].xy;
            value = 0.5 * vec4(a.x + b.x, a.y - b.y, a.y + b.y, b.x - a.x);
        } else {
            let x = 2u * (i - FIRST_BLUE);
            value = vec4(line[x].zw, line[x + 1u].zw);
        }
        grid[i * size.y + y] = value;
    }
}

@compute @workgroup_size(256)
fn columns(
    @builtin(workgroup_id) workgroup: vec3<u32>,
    @builtin(local_invocation_index) thread: u32,
) {
    let height = textureDimensions(output).y;
    let i = workgroup.x;
    for (var y = thread; y < LEN; y += THREADS) {
        var value = vec4(0.0);
        if y < height || uniforms.mirrors_edges != 0u {
            value = grid[i * height + reflect_at_edges(y, height)];
        }
        line[bit_reversed(y)] = value;
    }
    fft(-1.0, thread);

    var product: array<vec4<f32>, LEN / THREADS>;
    for (var j = 0u; j < LEN / THREADS; j++) {
        let y = thread + j * THREADS;
        product[j] = line[y] * unpack2x16snorm(spectrum[i * LEN + y]).xxyy / f32(LEN);
    }
    workgroupBarrier();
    for (var j = 0u; j < LEN / THREADS; j++) {
        line[bit_reversed(thread + j * THREADS)] = product[j];
    }

    fft(1.0, thread);
    for (var y = thread; y < height; y += THREADS) {
        grid[i * height + y] = line[y];
    }
}

@compute @workgroup_size(256)
fn rows_inverse(
    @builtin(workgroup_id) workgroup: vec3<u32>,
    @builtin(local_invocation_index) thread: u32,
) {
    let size = textureDimensions(output);
    let y = workgroup.x;
    for (var x = thread; x <= LEN / 2u; x += THREADS) {
        let red_green = grid[x * size.y + y];
        let blues = grid[(FIRST_BLUE + x / 2u) * size.y + y];
        let blue = select(blues.zw, blues.xy, x % 2u == 0u);
        let sums = vec4(red_green.x - red_green.w, red_green.y + red_green.z, blue);
        let reversed = vec4(red_green.x + red_green.w, red_green.z - red_green.y, blue.x, -blue.y);
        line[bit_reversed(x)] = sums;
        if x > 0u && x < LEN / 2u {
            line[bit_reversed(LEN - x)] = reversed;
        }
    }
    fft(1.0, thread);
    for (var x = thread; x < size.x; x += THREADS) {
        // Red, green and blue. Rounding can leave dark pixels a little below zero.
        let color = max(line[x].xyz / f32(LEN), vec3(0.0));
        textureStore(output, vec2(x, y), vec4(color, 1.0));
    }
}
