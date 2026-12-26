/// A pixel of the small image with something small and bright. Must match `LIGHT_SIZE` in Rust.
struct Light {
    /// How much brighter it is than what is around it.
    color: vec3<f32>,
    /// Its blur radius.
    radius: f32,
    /// In pixels of the small image.
    position: vec2<f32>,
    /// How wide it is.
    width: f32,
}
