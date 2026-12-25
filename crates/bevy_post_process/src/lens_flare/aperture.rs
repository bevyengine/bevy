//! The glare of a camera's lens, from the shape of its aperture.
//!
//! Light bends around the edges of the aperture, so one point of light reaches the sensor as a
//! pattern: the squared magnitude of the Fourier transform of the aperture's shape (Goodman,
//! *Introduction to Fourier Optics*). The pattern grows with the wavelength, which colors its edges.

use super::{Aperture, LensGlare};
use bevy_math::{ops, FloatPow, Vec2, Vec3};
use core::f32::consts::{PI, TAU};

/// The wavelength of green light, which the pattern is first made for, in nanometers.
const GREEN: f32 = 550.0;

/// The height of a full-frame camera's sensor, in nanometers.
const SENSOR_HEIGHT: f32 = 24.0e6;

/// The radius of the halo's bright center, as a share of the image's height.
const HALO_CORE: f32 = 0.004;

/// The radius of the first dark ring around the pattern of a round aperture that is one texel wide,
/// over the grid's length.
const DARK_RING: f32 = 1.22;

/// The shares of the light that a real lens would diffract and scatter, where the pattern is drawn
/// on an `n` by `n` grid with an image `height` texels tall.
///
/// Far from its center, a pattern drawn twice as large is twice as bright. A real one is much
/// smaller than a pixel, so the pattern gets less of the light the larger it is drawn, which leaves
/// its spikes as bright as real ones.
fn shares(aperture: &Aperture, glare: &LensGlare, height: u32, n: usize) -> (f32, f32) {
    let real_radius = DARK_RING * GREEN * aperture.f_number.max(0.0) / SENSOR_HEIGHT;
    let drawn_radius = DARK_RING * n as f32 / diameter(glare, height, n) / height as f32;
    (real_radius / drawn_radius, glare.halo.max(0.0))
}

/// The share of the image's light that becomes glare.
pub fn glare_share(aperture: &Aperture, glare: &LensGlare, height: u32, n: usize) -> f32 {
    let (diffracted, scattered) = shares(aperture, glare, height, n);
    (glare.intensity * (diffracted + scattered)).clamp(0.0, 1.0)
}

/// The width of the aperture that makes a pattern of the size that `glare` asks for, in texels.
fn diameter(glare: &LensGlare, height: u32, n: usize) -> f32 {
    let radius = glare.starburst_size * height as f32;
    // The pattern of a wider aperture has details smaller than a texel.
    (DARK_RING * n as f32 / radius.max(1.0)).min(n as f32 * 0.5)
}

/// The spectrum of the glare around one point of light, whose brightness is 1 in all. Element `y` of
/// column `x` is at `x * n + y`, for red, green and blue.
///
/// This runs only when the settings or the view's size change.
pub fn glare_spectrum(aperture: &Aperture, glare: &LensGlare, height: u32, n: usize) -> Vec<Vec3> {
    let pattern = green_pattern(aperture, diameter(glare, height, n) * 0.5, n);
    let colors: Vec<(f32, Vec3)> = (0..16)
        .map(|i| {
            let wavelength = 410.0 + 20.0 * i as f32;
            (GREEN / wavelength, linear_rgb(wavelength))
        })
        .collect();
    let halo_core = (HALO_CORE * height as f32).max(0.25);

    // The pattern is the same half a turn around, so half of it is enough.
    let mut starburst = vec![Vec3::ZERO; n * n];
    let mut halo = vec![0.0; n * n];
    for y in 0..n {
        for x in 0..=n / 2 {
            let position = Vec2::new(wrap(x, n), wrap(y, n));
            let radius = position.length();
            // Fades out before it would reach around the grid to the other side.
            let edge = ((radius / (n as f32 * 0.5) - 0.8) / 0.2).clamp(0.0, 1.0);
            let fade = 1.0 - edge.squared() * (3.0 - 2.0 * edge);
            if fade == 0.0 {
                continue;
            }
            let color: Vec3 = colors
                .iter()
                .map(|&(scale, color)| {
                    color * (scale.squared() * sample(&pattern, n, position * scale))
                })
                .sum();
            let opposite = (n - y) % n * n + (n - x) % n;
            for i in [y * n + x, opposite] {
                starburst[i] = color * fade;
                halo[i] = ops::powf(1.0 + (radius / halo_core).squared(), -1.25) * fade;
            }
        }
    }

    let (diffracted, scattered) = shares(aperture, glare, height, n);
    let total = (diffracted + scattered).max(f32::MIN_POSITIVE);
    let starburst_scale = diffracted / total / starburst.iter().sum::<Vec3>();
    let halo_scale = scattered / total / halo.iter().sum::<f32>();
    let (mut red_green, mut blue): (Vec<Vec2>, Vec<Vec2>) = starburst
        .iter()
        .zip(&halo)
        .map(|(starburst, halo)| {
            let color = starburst * starburst_scale + halo * halo_scale;
            (color.truncate(), Vec2::new(color.z, 0.0))
        })
        .unzip();
    // The spectrum of a pattern that is the same half a turn around has no imaginary part, so red's
    // is the real part of this transform, and green's the imaginary part.
    fft_2d(&mut red_green, n);
    fft_2d(&mut blue, n);
    red_green
        .iter()
        .zip(&blue)
        .map(|(red_green, blue)| red_green.extend(blue.x))
        .collect()
}

/// The pattern that green light makes, by column, with its center at the first element.
fn green_pattern(aperture: &Aperture, radius: f32, n: usize) -> Vec<f32> {
    const SAMPLES: usize = 4;
    let dust = Dust::new(aperture.dust);
    let scratch_width = 0.0015 + 1.0 / radius;
    let mut open = vec![Vec2::ZERO; n * n];
    for y in 0..n {
        for x in 0..n {
            let texel = Vec2::new(wrap(x, n), wrap(y, n));
            if texel.abs().max_element() > radius + 1.0 {
                continue;
            }
            let samples = (0..SAMPLES * SAMPLES).filter(|i| {
                let offset = Vec2::new((i % SAMPLES) as f32, (i / SAMPLES) as f32);
                let point = (texel + (offset + 0.5) / SAMPLES as f32 - 0.5) / radius;
                point.length() <= edge_radius(aperture, ops::atan2(point.y, point.x))
                    && !dust.blocks(point, scratch_width)
            });
            open[y * n + x].x = samples.count() as f32;
        }
    }
    fft_2d(&mut open, n);
    open.iter().map(|value| value.length_squared()).collect()
}

/// How far the aperture's edge is from its center in the direction `angle`. Its corners are at 1.
fn edge_radius(aperture: &Aperture, angle: f32) -> f32 {
    if aperture.blades < 3 {
        return 1.0;
    }
    let blade = TAU / aperture.blades as f32;
    let from_middle = (angle - aperture.rotation).rem_euclid(blade) - blade * 0.5;
    let straight = ops::cos(blade * 0.5) / ops::cos(from_middle);
    straight + (1.0 - straight) * aperture.roundness.clamp(0.0, 1.0)
}

/// Specks and scratches on the front of the lens, where the aperture's radius is 1.
struct Dust {
    /// Centers and radii.
    specks: Vec<(Vec2, f32)>,
    /// Centers, directions and half lengths.
    scratches: Vec<(Vec2, Vec2, f32)>,
}

impl Dust {
    fn new(amount: f32) -> Self {
        let amount = amount.clamp(0.0, 1.0);
        // SplitMix64, so that the dust is the same every time.
        let mut state = 0x5EED_u64;
        let mut random = move || {
            state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = state;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            (z >> 40) as f32 / (1_u64 << 24) as f32
        };
        Self {
            specks: (0..(amount * 160.0) as usize)
                .map(|_| {
                    let radius = random().sqrt();
                    let center = Vec2::from_angle(random() * TAU) * radius;
                    (center, 0.004 + 0.02 * random() * random())
                })
                .collect(),
            scratches: (0..(amount * 10.0) as usize)
                .map(|_| {
                    let center = Vec2::new(random(), random()) * 2.0 - 1.0;
                    let direction = Vec2::from_angle(random() * PI);
                    (center, direction, 0.1 + 0.4 * random())
                })
                .collect(),
        }
    }

    fn blocks(&self, point: Vec2, scratch_width: f32) -> bool {
        self.specks
            .iter()
            .any(|&(center, radius)| point.distance_squared(center) < radius.squared())
            || self.scratches.iter().any(|&(center, direction, length)| {
                let offset = point - center;
                offset.dot(direction).abs() < length
                    && offset.perp_dot(direction).abs() < scratch_width
            })
    }
}

/// The color of one wavelength, from the fit to the CIE 1931 color matching functions in Wyman et
/// al., *Simple Analytic Approximations to the CIE XYZ Color Matching Functions* (JCGT 2013).
fn linear_rgb(wavelength: f32) -> Vec3 {
    let lobe = |center: f32, below: f32, above: f32| {
        let width = if wavelength < center { below } else { above };
        ops::exp(-0.5 * ((wavelength - center) / width).squared())
    };
    let x = 1.056 * lobe(599.8, 37.9, 31.0) + 0.362 * lobe(442.0, 16.0, 26.7)
        - 0.065 * lobe(501.1, 20.4, 26.2);
    let y = 0.821 * lobe(568.8, 46.9, 40.5) + 0.286 * lobe(530.9, 16.3, 31.1);
    let z = 1.217 * lobe(437.0, 11.8, 36.0) + 0.681 * lobe(459.0, 26.0, 13.8);
    Vec3::new(
        3.2406 * x - 1.5372 * y - 0.4986 * z,
        -0.9689 * x + 1.8758 * y + 0.0415 * z,
        0.0557 * x - 0.2040 * y + 1.0570 * z,
    )
    .max(Vec3::ZERO)
}

/// The position of element `i` of `n`, where the second half comes before the first.
fn wrap(i: usize, n: usize) -> f32 {
    if i < n / 2 {
        i as f32
    } else {
        i as f32 - n as f32
    }
}

/// Reads a pattern stored by column, with bilinear filtering.
fn sample(pattern: &[f32], n: usize, position: Vec2) -> f32 {
    if position.abs().max_element() >= n as f32 * 0.5 - 1.0 {
        return 0.0;
    }
    let base = position.floor();
    let blend = position - base;
    let (x, y) = (base.x as i32 as usize, base.y as i32 as usize);
    let column = |x: usize| {
        let read = |y: usize| pattern[(x & (n - 1)) * n + (y & (n - 1))];
        read(y) * (1.0 - blend.y) + read(y.wrapping_add(1)) * blend.y
    };
    column(x) * (1.0 - blend.x) + column(x.wrapping_add(1)) * blend.x
}

/// Transforms an `n` by `n` grid stored by row, and leaves it stored by column.
fn fft_2d(grid: &mut Vec<Vec2>, n: usize) {
    let turns: Vec<Vec2> = (0..n / 2)
        .map(|i| Vec2::from_angle(-TAU * i as f32 / n as f32))
        .collect();
    grid.chunks_exact_mut(n).for_each(|row| fft(row, &turns));
    *grid = (0..n * n).map(|i| grid[i % n * n + i / n]).collect();
    grid.chunks_exact_mut(n).for_each(|row| fft(row, &turns));
}

/// Transforms a line of complex numbers whose length is a power of two. `turns` has the first half
/// of the powers of its root of unity.
fn fft(line: &mut [Vec2], turns: &[Vec2]) {
    let n = line.len();
    for i in 0..n {
        let reversed = i.reverse_bits() >> (n.leading_zeros() + 1);
        if i < reversed {
            line.swap(i, reversed);
        }
    }
    let mut span = 1;
    while span < n {
        for block in line.chunks_exact_mut(2 * span) {
            let (first, second) = block.split_at_mut(span);
            let turns = turns.iter().step_by(n / (2 * span));
            for ((a, b), turn) in first.iter_mut().zip(second).zip(turns) {
                let turned = b.rotate(*turn);
                (*a, *b) = (*a + turned, *a - turned);
            }
        }
        span *= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fft_matches_its_definition() {
        let n = 16;
        let value = |x: usize, y: usize| Vec2::new((x * 7 % 5) as f32, (y * 3 % 4 + x) as f32);
        let mut grid: Vec<Vec2> = (0..n * n).map(|i| value(i % n, i / n)).collect();
        fft_2d(&mut grid, n);
        for (u, v) in [(0, 0), (1, 0), (3, 5), (8, 15)] {
            let expected: Vec2 = (0..n * n)
                .map(|i| {
                    let phase = (u * (i % n) + v * (i / n)) as f32 / n as f32;
                    value(i % n, i / n).rotate(Vec2::from_angle(-TAU * phase))
                })
                .sum();
            assert!(grid[u * n + v].distance(expected) < 1e-2, "{u} {v}");
        }
    }

    /// Glare moves light, and neither adds nor loses any.
    #[test]
    fn glare_keeps_the_light() {
        for blades in [0, 3, 6] {
            let aperture = Aperture {
                blades,
                ..Default::default()
            };
            let spectrum = glare_spectrum(&aperture, &LensGlare::default(), 64, 256);
            assert!(spectrum[0].distance(Vec3::ONE) < 1e-3);
            assert!(spectrum.iter().all(|v| v.abs().max_element() < 1.001));
        }
    }

    /// The spikes are as bright however large the pattern is drawn, and brighter with a smaller
    /// aperture.
    #[test]
    fn spikes_are_as_bright_as_a_real_lens() {
        let share = |f_number, starburst_size| {
            let aperture = Aperture {
                f_number,
                ..Default::default()
            };
            let glare = LensGlare {
                starburst_size,
                ..Default::default()
            };
            shares(&aperture, &glare, 270, 1024).0
        };
        assert!((share(8.0, 0.02) / share(8.0, 0.04) - 2.0).abs() < 1e-3);
        assert!((share(8.0, 0.02) / share(4.0, 0.02) - 2.0).abs() < 1e-3);
        assert!((0.01..0.04).contains(&share(8.0, LensGlare::default().starburst_size)));
    }
}
