/// Must match `LIGHT_SIZE` in Rust.
struct Light {
    /// In excess of the color around the light.
    color: vec3<f32>,
    blur_radius: f32,
    center: vec2<f32>,
    width: f32,
}
