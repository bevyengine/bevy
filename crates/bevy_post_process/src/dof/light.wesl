/// A half size pixel of something small and bright. Must match `LIGHT_SIZE` in Rust.
struct Light {
    /// How much brighter it is than what is around it.
    color: vec3<f32>,
    /// Its blur radius.
    radius: f32,
    /// In pixels of the half size image.
    position: vec2<f32>,
}
