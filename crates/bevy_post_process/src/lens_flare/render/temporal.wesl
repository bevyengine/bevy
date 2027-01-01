//! Averages the flare over several frames.

@group(0) @binding(0) var current: texture_2d<f32>;
@group(0) @binding(1) var history: texture_2d<f32>;
@group(1) @binding(0) var averaged: texture_storage_2d<rgba16float, write>;

// `DEFAULT_HISTORY_BLEND_RATE` in taa.wesl.
const STEADY_WEIGHT: f32 = 0.1;
// TAA's jitter changes the flare by a few percent, and motion by more. With lower limits, still
// flares flicker more. With higher ones, moving flares trail more.
const JITTER_CHANGE: f32 = 0.05;
const MOVED_CHANGE: f32 = 0.25;

@compute @workgroup_size(8, 8, 1)
fn temporal_average(@builtin(global_invocation_id) id: vec3<u32>) {
    let size = textureDimensions(current);
    if any(id.xy >= size) {
        return;
    }
    let now = textureLoad(current, id.xy, 0);
    let old = textureLoad(history, id.xy, 0);
    let luma = vec4(0.2126, 0.7152, 0.0722, 0.0);
    let change = abs(dot(now - old, luma)) / max(dot(max(now, old), luma), 1e-6);
    let weight = mix(STEADY_WEIGHT, 1.0, smoothstep(JITTER_CHANGE, MOVED_CHANGE, change));
    textureStore(averaged, id.xy, vec4(mix(old.rgb, now.rgb, weight), now.a));
}
