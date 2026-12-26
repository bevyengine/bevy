/// The layers between the passes.
struct Layers {
    /// Everything in focus or beyond, continued behind blurred things in the foreground, with the
    /// radius it was blurred by in alpha.
    @location(0) background: vec4<f32>,
    /// Everything nearer than the focus, multiplied by its coverage, which is in alpha.
    @location(1) foreground: vec4<f32>,
    /// How much of the background is a guess from around it: all of it behind something blurred,
    /// and less and less with distance outside its edge.
    @location(2) guessed: f32,
}
