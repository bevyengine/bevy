use criterion::criterion_main;

mod dir_light_visibility;

criterion_main!(dir_light_visibility::benches);
