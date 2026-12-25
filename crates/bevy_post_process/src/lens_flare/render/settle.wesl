// Averages the flare over frames: `settle.rs` says why.
@group(0) @binding(0) var current: texture_2d<f32>;
@group(0) @binding(1) var history: texture_2d<f32>;
@group(0) @binding(2) var settled: texture_storage_2d<rgba16float, write>;
// This frame's share of the average, where the flare is steady.
@group(0) @binding(3) var<uniform> steady_weight: f32;

// Jitter changes the flare by a few percent. A larger change means the flare moved, so it takes
// more of this frame, up to all of it, or it would trail behind its light.
const JITTER_CHANGE: f32 = 0.05;
const MOVED_CHANGE: f32 = 0.25;

@compute @workgroup_size(8, 8, 1)
fn settle(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(current);
    if any(id.xy >= size) {
        return;
    }
    let now = textureLoad(current, id.xy, 0);
    let old = textureLoad(history, id.xy, 0);
    let luma = vec4(0.2126, 0.7152, 0.0722, 0.0);
    let change = abs(dot(now - old, luma)) / max(dot(max(now, old), luma), 1e-6);
    let weight = mix(steady_weight, 1.0, smoothstep(JITTER_CHANGE, MOVED_CHANGE, change));
    textureStore(settled, id.xy, mix(old, now, weight));
}
