//! The blur's size, and its spectrum: how much of each frequency in the image it keeps.

use super::{
    aperture::{glare_share, glare_spectrum},
    Glare, LensFlare,
};
use crate::bloom::{compute_blend_factor, Bloom, BloomCompositeMode};
use bevy_math::{ops, FloatPow, UVec2, Vec3};
use core::f32::consts::PI;

/// The most texels along the longer side of the blurred image: half the longest transform.
pub const MAX_BLURRED_SIZE: u32 = 512;

/// The number of threads in each of `fft.wesl`'s workgroups.
pub const WORKGROUP_THREADS: u32 = 256;

/// The sizes of a view and of its blur.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct BlurSize {
    pub viewport: UVec2,
    pub blurred: UVec2,
    /// The lengths of the transforms along each axis.
    pub grid: UVec2,
}

impl BlurSize {
    pub fn new(viewport: UVec2, glare: &Glare) -> Self {
        let longest = match glare {
            Glare::Lens(_) => MAX_BLURRED_SIZE,
            Glare::Bloom(bloom) => bloom.max_mip_dimension,
        };
        let longest = longest
            .clamp(WORKGROUP_THREADS / 2, MAX_BLURRED_SIZE)
            .next_power_of_two();
        // Shrink by a whole number, so that each texel averages the same pixels as its neighbors do.
        let shrink = viewport.max_element().div_ceil(longest).max(1);
        let blurred = (viewport.as_vec2() / shrink as f32)
            .round()
            .as_uvec2()
            .max(UVec2::ONE);
        // The rest of each line keeps the light at one edge from wrapping around to the other.
        let grid = match glare {
            // Spikes can cross the whole view in any direction.
            Glare::Lens(_) => UVec2::splat(2 * blurred.max_element()),
            // `Bloom`'s blur has faded by 80% more than the image's length.
            Glare::Bloom(_) => (blurred * 9).map(|length| length.div_ceil(5)),
        };
        Self {
            viewport,
            blurred,
            grid: grid
                .max(UVec2::splat(WORKGROUP_THREADS))
                .map(u32::next_power_of_two),
        }
    }

    /// The number of columns in `fft.wesl`'s grid. Each holds two: red's and green's, and then two of
    /// blue's.
    pub fn grid_columns(&self) -> u32 {
        (self.grid.x / 2 + 1) + (self.grid.x / 4 + 1)
    }
}

/// The spectrum of a flare's blur, as `fft.wesl` reads it: element `y` of the grid's column `i` is at
/// `i * size.grid.y + y`, with one number for each of the two columns that it holds.
///
/// The numbers are 16 bits each, which halves the memory that the shader reads. They are shares of
/// the first, which is the largest.
pub fn packed_spectrum(flare: &LensFlare, size: BlurSize) -> Vec<u32> {
    let height = size.grid.y;
    match &flare.glare {
        Glare::Lens(glare) => {
            let n = height as usize;
            let spectrum = glare_spectrum(&flare.aperture, glare, size.blurred.y, n);
            pack(size, |x, y| spectrum[(x * height + y) as usize])
        }
        Glare::Bloom(bloom) => {
            // The same along both directions of each axis.
            let spectrum = blur_spectrum(bloom, size);
            let peak = spectrum[0];
            pack(size, |x, y| {
                let i = x * (height / 2 + 1) + y.min(height - y);
                Vec3::splat(spectrum[i as usize] / peak)
            })
        }
    }
}

fn pack(size: BlurSize, spectrum: impl Fn(u32, u32) -> Vec3) -> Vec<u32> {
    let pack = |a: f32, b: f32| {
        let [a, b] = [a, b].map(|v| (v.clamp(-1.0, 1.0) * 32767.0).round() as i16 as u16 as u32);
        a | b << 16
    };
    let rows = 0..size.grid.y;
    let spectrum = &spectrum;
    let red_green = (0..=size.grid.x / 2).flat_map(|x| {
        rows.clone().map(move |y| {
            let color = spectrum(x, y);
            pack(color.x, color.y)
        })
    });
    let blue = (0..=size.grid.x / 2).step_by(2).flat_map(|x| {
        rows.clone().map(move |y| {
            // The last column has no pair.
            let next = (x + 1).min(size.grid.x / 2);
            pack(spectrum(x, y).z, spectrum(next, y).z)
        })
    });
    red_green.chain(blue).collect()
}

/// How much of the blurred image to add to the view.
pub fn blend_factor(flare: &LensFlare, size: BlurSize) -> f32 {
    match &flare.glare {
        Glare::Lens(glare) => {
            glare_share(&flare.aperture, glare, size.blurred.y, size.grid.y as usize)
        }
        Glare::Bloom(bloom) => {
            let last_mip = (mip_chain_size(bloom, size.viewport).1 - 1) as f32;
            // `packed_spectrum` divides by the peak.
            let peak = level_weights(bloom, last_mip as u32 + 1)
                .iter()
                .sum::<f32>();
            compute_blend_factor(bloom, 0.0, last_mip) * peak
        }
    }
}

/// Whether two flares have the same [`packed_spectrum`].
pub fn same_spectrum(a: &LensFlare, b: &LensFlare) -> bool {
    match (&a.glare, &b.glare) {
        (Glare::Lens(glare_a), Glare::Lens(glare_b)) => {
            a.aperture == b.aperture
                && glare_a.starburst_size == glare_b.starburst_size
                && glare_a.halo == glare_b.halo
        }
        (Glare::Bloom(a), Glare::Bloom(b)) => same_bloom(a, b),
        _ => false,
    }
}

/// Whether two settings have the same [`blur_spectrum`].
fn same_bloom(a: &Bloom, b: &Bloom) -> bool {
    a.intensity == b.intensity
        && a.low_frequency_boost == b.low_frequency_boost
        && a.low_frequency_boost_curvature == b.low_frequency_boost_curvature
        && a.high_pass_frequency == b.high_pass_frequency
        && a.composite_mode == b.composite_mode
        && a.max_mip_dimension == b.max_mip_dimension
        && a.scale == b.scale
}

/// The size of the first mip in `Bloom`'s chain, and the number of mips.
fn mip_chain_size(bloom: &Bloom, viewport: UVec2) -> (UVec2, u32) {
    let mip_count = bloom.max_mip_dimension.ilog2().max(2) - 1;
    let ratio = bloom.max_mip_dimension as f32 / viewport.y as f32;
    let size = (viewport.as_vec2() * ratio).round().as_uvec2();
    (size.max(UVec2::ONE), mip_count)
}

/// How much of each level of the chain of mips reaches the view, before the final pass's blend factor.
fn level_weights(bloom: &Bloom, mip_count: u32) -> Vec<f32> {
    let last_mip = (mip_count - 1) as f32;
    let mut remaining = 1.0;
    (0..mip_count)
        .map(|mip| {
            if mip + 1 == mip_count {
                return remaining;
            }
            let blend = compute_blend_factor(bloom, (mip + 1) as f32, last_mip);
            let weight = match bloom.composite_mode {
                BloomCompositeMode::EnergyConserving => remaining * (1.0 - blend),
                BloomCompositeMode::Additive => remaining,
            };
            remaining *= blend;
            weight
        })
        .collect()
}

/// How much the passes that sample and draw one level of the chain of mips keep of each frequency
/// along one axis.
struct LevelResponse {
    /// `sample_input_13_tap`'s four inner taps, and its other nine.
    inner: Vec<f32>,
    outer: Vec<f32>,
    /// Every `sample_input_3x3_tent` from this level up to the view.
    upsampled: Vec<f32>,
}

/// The spectrum of the blur that [`Bloom`]'s chain of mips makes with these settings, by column. It is
/// even along both axes, so it has only the first half of each, with the middle element.
///
/// Every pass of the chain is a weighted sum of samples at fixed offsets, so what it does to one
/// frequency is a product of cosines.
///
/// This runs only when the settings or the view's size change. It is cheap because each pass's
/// response is a product, or a sum of two products, of functions of one axis. The cosines are taken
/// once per row and column, which leaves a few multiplications per element.
fn blur_spectrum(bloom: &Bloom, size: BlurSize) -> Vec<f32> {
    let (first_mip, mip_count) = mip_chain_size(bloom, size.viewport);
    let weights = level_weights(bloom, mip_count);

    let axis = |axis: usize| -> Vec<LevelResponse> {
        // Cycles across the view.
        let frequencies: Vec<f32> = (0..=size.grid[axis] / 2)
            .map(|i| i as f32 / size.grid[axis] as f32 * size.blurred[axis] as f32)
            .collect();
        let scale = bloom.scale[axis];
        let mut source = size.viewport[axis] as f32;
        let mut upsampled = vec![1.0; frequencies.len()];
        (0..mip_count)
            .map(|mip| {
                let texels = (first_mip[axis] >> mip).max(1) as f32;
                let sampled = |offset: f32| {
                    frequencies
                        .iter()
                        .map(move |f| bilinear_response(offset * scale, 2.0 * PI * f / source))
                };
                let inner = sampled(1.0).collect();
                let outer = sampled(0.0)
                    .zip(sampled(2.0))
                    .map(|(center, edge)| 0.5 * (center + edge))
                    .collect();
                for (response, f) in upsampled.iter_mut().zip(&frequencies) {
                    let angle = 2.0 * PI * f / texels;
                    let tent = 0.5 + 0.5 * ops::cos(angle * scale);
                    let interpolation = if mip == 0 {
                        // Bilinear filtering up to the view's size.
                        sinc(angle * 0.5).squared()
                    } else {
                        // Bilinear filtering at twice the size, which samples a quarter of a texel
                        // to each side of the texels.
                        ops::cos(angle * 0.25).cubed()
                    };
                    *response *= tent * interpolation;
                }
                source = texels;
                LevelResponse {
                    inner,
                    outer,
                    upsampled: upsampled.clone(),
                }
            })
            .collect()
    };
    let (columns, rows) = (axis(0), axis(1));

    let height = size.grid.y as usize / 2 + 1;
    let mut spectrum = vec![0.0; (size.grid.x as usize / 2 + 1) * height];
    let mut downsampled = vec![0.0; height];
    for (x, column) in spectrum.chunks_exact_mut(height).enumerate() {
        downsampled.fill(1.0);
        for ((column_level, row_level), weight) in columns.iter().zip(&rows).zip(&weights) {
            let inner = 0.5 * column_level.inner[x];
            let outer = 0.5 * column_level.outer[x];
            let upsampled = weight * column_level.upsampled[x];
            for (((value, downsampled), (row_inner, row_outer)), row_upsampled) in column
                .iter_mut()
                .zip(&mut downsampled)
                .zip(row_level.inner.iter().zip(&row_level.outer))
                .zip(&row_level.upsampled)
            {
                *downsampled *= inner * row_inner + outer * row_outer;
                *value += *downsampled * upsampled * row_upsampled;
            }
        }
    }
    spectrum
}

/// What the average of two bilinear samples keeps of a wave, `offset` texels to each side of a point
/// between two texels. `angle` is the wave's phase from one texel to the next.
fn bilinear_response(offset: f32, angle: f32) -> f32 {
    let before = ops::floor(offset - 0.5) + 0.5;
    let blend = offset - before;
    (1.0 - blend) * ops::cos(angle * before) + blend * ops::cos(angle * (before + 1.0))
}

fn sinc(x: f32) -> f32 {
    if x == 0.0 {
        1.0
    } else {
        ops::sin(x) / x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PRESETS: [Bloom; 4] = [
        Bloom::NATURAL,
        Bloom::ANAMORPHIC,
        Bloom::OLD_SCHOOL,
        Bloom::SCREEN_BLUR,
    ];

    #[test]
    fn transforms_fit_the_image_and_its_reflection() {
        let size = |x, y| BlurSize::new(UVec2::new(x, y), &Glare::Bloom(Bloom::NATURAL));
        assert_eq!(size(1920, 1080).blurred, UVec2::new(480, 270));
        assert_eq!(size(1920, 1080).grid, UVec2::new(1024, 512));
        assert_eq!(size(3840, 2160).blurred, UVec2::new(480, 270));
        assert_eq!(size(1080, 1920).grid, UVec2::new(512, 1024));
        let viewports = [(1, 1), (100, 1), (513, 513), (2560, 1600), (7680, 4320)];
        for (viewport, glare) in viewports.into_iter().flat_map(|viewport| {
            [LensFlare::default().glare, LensFlare::BLOOM.glare].map(|glare| (viewport, glare))
        }) {
            let size = BlurSize::new(viewport.into(), &glare);
            assert!(size.blurred.min_element() >= 1);
            assert!(size.blurred.max_element() <= MAX_BLURRED_SIZE);
            assert!(size.grid.min_element() >= WORKGROUP_THREADS);
            assert!(size.grid.max_element() <= 2 * MAX_BLURRED_SIZE);
        }
    }

    /// An image of one color keeps its color, as it does through `Bloom`'s mips.
    #[test]
    fn flat_images_keep_their_brightness() {
        for bloom in PRESETS {
            let last_mip = (mip_chain_size(&bloom, UVec2::new(1920, 1080)).1 - 1) as f32;
            let mut expected = 1.0;
            for mip in (1..=last_mip as u32).rev() {
                let blend = compute_blend_factor(&bloom, mip as f32, last_mip);
                expected = match bloom.composite_mode {
                    BloomCompositeMode::EnergyConserving => expected * blend + (1.0 - blend),
                    BloomCompositeMode::Additive => expected * blend + 1.0,
                };
            }
            let size = BlurSize::new(UVec2::new(1920, 1080), &Glare::Bloom(bloom.clone()));
            let spectrum = blur_spectrum(&bloom, size);
            assert!((spectrum[0] - expected).abs() < 1e-4);
            let weights = level_weights(&bloom, last_mip as u32 + 1);
            assert!((weights.iter().sum::<f32>() - expected).abs() < 1e-4);
            // No frequency is made stronger.
            assert!(spectrum.iter().all(|v| v.abs() <= spectrum[0] * 1.0001));
        }
    }

    /// The blur covers the same share of the view at any size.
    #[test]
    fn blur_scales_with_the_view() {
        let spectrum = |width, height| {
            let size = BlurSize::new(UVec2::new(width, height), &Glare::Bloom(Bloom::NATURAL));
            blur_spectrum(&Bloom::NATURAL, size)
        };
        let (small, large) = (spectrum(1920, 1080), spectrum(3840, 2160));
        for i in 0..64 {
            assert!((small[i] - large[i]).abs() < 0.02, "{i}");
        }
    }
}
