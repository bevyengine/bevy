/// Must match `LayerTextures` in Rust.
struct Layers {
    /// Alpha is the blur radius, raised to at least `guessed * SMOOTHING_FADE_RADII.y`.
    @location(0) background: vec4<f32>,
    /// Premultiplied alpha.
    @location(1) foreground: vec4<f32>,
    /// The share of the background color that was guessed.
    @location(2) guessed: f32,
}
