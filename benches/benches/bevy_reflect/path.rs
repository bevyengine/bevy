use core::{fmt::Write, hint::black_box, str, time::Duration};

use benches::bench;
use bevy_reflect::ParsedPath;
use chacha20::ChaCha8Rng;
use criterion::{criterion_group, BatchSize, BenchmarkId, Criterion, Throughput};
use rand::{distr::Uniform, RngExt, SeedableRng};

criterion_group!(benches, parse_reflect_path, parse_reflect_path_with_keys);

const WARM_UP_TIME: Duration = Duration::from_millis(500);
const MEASUREMENT_TIME: Duration = Duration::from_secs(2);
const SAMPLE_SIZE: usize = 500;
const NOISE_THRESHOLD: f64 = 0.03;
const SIZES: [usize; 6] = [100, 316, 1_000, 3_162, 10_000, 24_000];
const KEY_SIZES: [usize; 7] = [4, 100, 316, 1_000, 3_162, 10_000, 24_000];
const KEY_ALPHABET: &[u8] =
    b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 -_.#[]";

fn deterministic_rand() -> ChaCha8Rng {
    ChaCha8Rng::seed_from_u64(42)
}
fn random_ident(rng: &mut ChaCha8Rng, f: &mut dyn Write) {
    let between = Uniform::new_inclusive(b'a', b'z').unwrap();
    let ident_size = rng.random_range(1..128);
    let ident: Vec<u8> = rng.sample_iter(between).take(ident_size).collect();
    let ident = str::from_utf8(&ident).unwrap();
    let _ = write!(f, "{ident}");
}

fn random_index(rng: &mut ChaCha8Rng, f: &mut dyn Write) {
    let index = rng.random_range(1..128);
    let _ = write!(f, "{index}");
}

fn random_key_chars(rng: &mut ChaCha8Rng, f: &mut dyn Write, len: usize) {
    let index_dist = Uniform::new_inclusive(0, KEY_ALPHABET.len() - 1).unwrap();
    let bytes: Vec<u8> = rng
        .sample_iter(index_dist)
        .take(len)
        .map(|i| KEY_ALPHABET[i])
        .collect();
    let key = str::from_utf8(&bytes).unwrap();
    f.write_str(key).unwrap();
}

fn random_key(rng: &mut ChaCha8Rng, f: &mut dyn Write) {
    f.write_str("[\"").unwrap();
    match rng.random_range(0..10) {
        0 => {
            // Integer map/set key
            random_index(rng, f);
        }
        1 => {
            // Mixed-character string key containing escaped quotes and backslashes
            let prefix_len = rng.random_range(1..32);
            let suffix_len = rng.random_range(1..32);
            random_key_chars(rng, f, prefix_len);
            f.write_str(r#"\"\\"#).unwrap();
            random_key_chars(rng, f, suffix_len);
        }
        _ => {
            // Mixed-character unescaped string key
            let len = rng.random_range(1..64);
            random_key_chars(rng, f, len);
        }
    }
    f.write_str("\"]").unwrap();
}

fn write_random_access_kind(rng: &mut ChaCha8Rng, f: &mut dyn Write, kind: i32) {
    match kind {
        0 => {
            // Access::Field
            f.write_char('.').unwrap();
            random_ident(rng, f);
        }
        1 => {
            // Access::FieldIndex
            f.write_char('#').unwrap();
            random_index(rng, f);
        }
        2 => {
            // Access::ListIndex
            f.write_char('[').unwrap();
            random_index(rng, f);
            f.write_char(']').unwrap();
        }
        3 => {
            // Access::TupleIndex
            f.write_char('.').unwrap();
            random_index(rng, f);
        }
        4 => {
            // Access::Key
            random_key(rng, f);
        }
        _ => unreachable!(),
    }
}

fn write_random_access(rng: &mut ChaCha8Rng, f: &mut dyn Write) {
    let kind = rng.random_range(0..4);
    write_random_access_kind(rng, f, kind);
}

fn write_random_access_with_keys(rng: &mut ChaCha8Rng, f: &mut dyn Write) {
    let kind = rng.random_range(0..5);
    write_random_access_kind(rng, f, kind);
}

fn mk_paths(
    size: usize,
    write_access: fn(&mut ChaCha8Rng, &mut dyn Write),
) -> impl FnMut() -> String {
    let mut rng = deterministic_rand();
    move || {
        let mut ret = String::new();
        (0..size).for_each(|_| write_access(&mut rng, &mut ret));
        ret
    }
}

fn bench_parse_paths(
    criterion: &mut Criterion,
    group_name: &str,
    sizes: &[usize],
    write_access: fn(&mut ChaCha8Rng, &mut dyn Write),
) {
    let mut group = criterion.benchmark_group(group_name);

    group.warm_up_time(WARM_UP_TIME);
    group.measurement_time(MEASUREMENT_TIME);
    group.sample_size(SAMPLE_SIZE);
    group.noise_threshold(NOISE_THRESHOLD);

    for &size in sizes {
        group.throughput(Throughput::Elements(size as u64));

        group.bench_with_input(
            BenchmarkId::from_parameter(size),
            &size,
            |bencher, &size| {
                let mk_paths = mk_paths(size, write_access);
                bencher.iter_batched(
                    mk_paths,
                    |path| {
                        let parsed_path = black_box(ParsedPath::parse(black_box(&path)));

                        // When `cargo test --benches` is run, each benchmark is run once. This
                        // verifies that we are benchmarking a successful parse without it
                        // affecting the recorded time.
                        #[cfg(test)]
                        assert!(parsed_path.is_ok());
                    },
                    BatchSize::SmallInput,
                );
            },
        );
    }
}

fn parse_reflect_path(criterion: &mut Criterion) {
    bench_parse_paths(
        criterion,
        bench!("parse_reflect_path"),
        &SIZES,
        write_random_access,
    );
}

fn parse_reflect_path_with_keys(criterion: &mut Criterion) {
    bench_parse_paths(
        criterion,
        bench!("parse_reflect_path_with_keys"),
        &KEY_SIZES,
        write_random_access_with_keys,
    );
}
