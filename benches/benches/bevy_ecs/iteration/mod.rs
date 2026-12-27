mod contiguous_par_iter_simple;
mod heavy_compute;
mod iter_changed_frag;
mod iter_changed_simple;
mod iter_choose_target;
mod iter_frag;
mod iter_frag_foreach;
mod iter_frag_foreach_sparse;
mod iter_frag_foreach_wide;
mod iter_frag_foreach_wide_sparse;
mod iter_frag_sparse;
mod iter_frag_wide;
mod iter_frag_wide_sparse;
mod iter_simple;
mod iter_simple_contiguous;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod iter_simple_contiguous_avx2;
mod iter_simple_foreach;
mod iter_simple_foreach_hybrid;
mod iter_simple_foreach_sparse_set;
mod iter_simple_foreach_wide;
mod iter_simple_foreach_wide_sparse_set;
mod iter_simple_no_detection;
mod iter_simple_no_detection_contiguous;
mod iter_simple_sparse_set;
mod iter_simple_summary_tick;
mod iter_simple_system;
mod iter_simple_wide;
mod iter_simple_wide_sparse_set;
mod par_iter_compare;
mod par_iter_many;
mod par_iter_simple;
mod par_iter_simple_foreach_hybrid;
mod par_iter_simple_summary_tick;

use criterion::{criterion_group, BenchmarkId, Criterion};
use heavy_compute::*;

criterion_group!(
    benches,
    iter_frag,
    iter_frag_sparse,
    iter_simple,
    heavy_compute,
    par_iter_simple,
    par_iter_many,
    par_iter_compare,
    contiguous_par_iter_simple,
    iter_changed,
);

fn iter_simple(c: &mut Criterion) {
    let mut group = c.benchmark_group("iter_simple");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));
    group.bench_function("base", |b| {
        let mut bench = iter_simple::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("base_contiguous", |b| {
        let mut bench = iter_simple_contiguous::Benchmark::new();
        b.iter(move || bench.run());
    });
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if iter_simple_contiguous_avx2::Benchmark::supported() {
            group.bench_function("base_contiguous_avx2", |b| {
                let mut bench = iter_simple_contiguous_avx2::Benchmark::new().unwrap();
                b.iter(move || bench.run());
            });
        }
    }
    group.bench_function("base_no_detection", |b| {
        let mut bench = iter_simple_no_detection::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("base_no_detection_contiguous", |b| {
        let mut bench = iter_simple_no_detection_contiguous::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("wide", |b| {
        let mut bench = iter_simple_wide::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("system", |b| {
        let mut bench = iter_simple_system::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("sparse_set", |b| {
        let mut bench = iter_simple_sparse_set::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("sparse_set_count", |b| {
        let mut bench = iter_simple_sparse_set::Benchmark::new();
        b.iter(move || bench.run_count());
    });
    group.bench_function("sparse_set_nth", |b| {
        let mut bench = iter_simple_sparse_set::Benchmark::new();
        b.iter(move || bench.run_nth());
    });
    group.bench_function("wide_sparse_set", |b| {
        let mut bench = iter_simple_wide_sparse_set::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("foreach", |b| {
        let mut bench = iter_simple_foreach::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("foreach_wide", |b| {
        let mut bench = iter_simple_foreach_wide::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("foreach_sparse_set", |b| {
        let mut bench = iter_simple_foreach_sparse_set::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("foreach_wide_sparse_set", |b| {
        let mut bench = iter_simple_foreach_wide_sparse_set::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("foreach_hybrid", |b| {
        let mut bench = iter_simple_foreach_hybrid::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("choose_target", |b| {
        let mut bench = iter_choose_target::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("summary_tick", |b| {
        let mut bench = iter_simple_summary_tick::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.finish();
}

fn iter_frag(c: &mut Criterion) {
    let mut group = c.benchmark_group("iter_fragmented");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));
    group.bench_function("base", |b| {
        let mut bench = iter_frag::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("wide", |b| {
        let mut bench = iter_frag_wide::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("foreach", |b| {
        let mut bench = iter_frag_foreach::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("foreach_wide", |b| {
        let mut bench = iter_frag_foreach_wide::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.finish();
}

fn iter_frag_sparse(c: &mut Criterion) {
    let mut group = c.benchmark_group("iter_fragmented_sparse");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));
    group.bench_function("base", |b| {
        let mut bench = iter_frag_sparse::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("wide", |b| {
        let mut bench = iter_frag_wide_sparse::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("foreach", |b| {
        let mut bench = iter_frag_foreach_sparse::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.bench_function("foreach_wide", |b| {
        let mut bench = iter_frag_foreach_wide_sparse::Benchmark::new();
        b.iter(move || bench.run());
    });
    group.finish();
}

fn par_iter_simple(c: &mut Criterion) {
    let mut group = c.benchmark_group("par_iter_simple");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));
    for f in [0, 10, 100, 1000] {
        group.bench_function(format!("with_{f}_fragment"), |b| {
            let mut bench = par_iter_simple::Benchmark::new(f);
            b.iter(move || bench.run());
        });
    }
    group.bench_function("hybrid".to_string(), |b| {
        let mut bench = par_iter_simple_foreach_hybrid::Benchmark::new();
        b.iter(move || bench.run());
    });
    for f in [0, 10, 100, 1000] {
        group.bench_function(format!("summary_tick_with_{f}_fragment"), |b| {
            let mut bench = par_iter_simple_summary_tick::Benchmark::new(f);
            b.iter(move || bench.run());
        });
    }
}

fn par_iter_many(c: &mut Criterion) {
    let mut group = c.benchmark_group("par_iter_many");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));
    for f in [0, 10, 100, 1000] {
        group.bench_function(format!("many_with_{f}_fragment"), |b| {
            let mut bench = par_iter_many::Benchmark::new(f);
            b.iter(move || bench.run_many());
        });
        group.bench_function(format!("many_unique_with_{f}_fragment"), |b| {
            let mut bench = par_iter_many::Benchmark::new(f);
            b.iter(move || bench.run_many_unique());
        });
        group.bench_function(format!("many_unique_mut_with_{f}_fragment"), |b| {
            let mut bench = par_iter_many::Benchmark::new(f);
            b.iter(move || bench.run_many_unique_mut());
        });
    }
    group.finish();
}

fn contiguous_par_iter_simple(c: &mut Criterion) {
    let mut group = c.benchmark_group("contiguous_par_iter_simple");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));
    for f in [0, 10, 100, 1000] {
        group.bench_function(format!("with_{f}_fragment"), |b| {
            let mut bench = contiguous_par_iter_simple::Benchmark::new(f);
            b.iter(move || bench.run());
        });
    }
}

fn par_iter_compare(c: &mut Criterion) {
    let mut group = c.benchmark_group("par_iter_compare");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));
    for (name, mode) in [
        ("per_entity", par_iter_compare::Mode::PerEntity),
        ("contiguous", par_iter_compare::Mode::Contiguous),
        (
            "contiguous_indexed",
            par_iter_compare::Mode::ContiguousIndexed,
        ),
    ] {
        for batches in [1, 2, 4] {
            group.bench_with_input(BenchmarkId::new(name, batches), &batches, |b, &batches| {
                let mut bench = par_iter_compare::Benchmark::new(mode, batches);
                b.iter(move || bench.run());
            });
        }
    }
    for (name, mode) in [
        ("fragmented_per_entity", par_iter_compare::Mode::PerEntity),
        ("fragmented_contiguous", par_iter_compare::Mode::Contiguous),
        (
            "fragmented_contiguous_indexed",
            par_iter_compare::Mode::ContiguousIndexed,
        ),
    ] {
        group.bench_with_input(BenchmarkId::from_parameter(name), &mode, |b, &mode| {
            let mut bench = par_iter_compare::Benchmark::fragmented(mode);
            b.iter(move || bench.run());
        });
    }
}

fn iter_changed(c: &mut Criterion) {
    let mut group = c.benchmark_group("iter_changed");
    group.warm_up_time(core::time::Duration::from_millis(500));
    group.measurement_time(core::time::Duration::from_secs(4));

    group.bench_function("simple_unchanged".to_string(), |b| {
        let mut bench = iter_changed_simple::Benchmark::new(false, false);
        b.iter(move || bench.run());
    });

    group.bench_function("simple_changed".to_string(), |b| {
        let mut bench = iter_changed_simple::Benchmark::new(true, false);
        b.iter(move || bench.run());
    });

    group.bench_function("simple_changed_count".to_string(), |b| {
        let mut bench = iter_changed_simple::Benchmark::new(true, false);
        b.iter(move || bench.run_count());
    });

    group.bench_function("simple_changed_nth".to_string(), |b| {
        let mut bench = iter_changed_simple::Benchmark::new(true, false);
        b.iter(move || bench.run_nth());
    });

    for f in [10, 100, 1000] {
        group.bench_function(format!("with_{f}_fragment"), |b| {
            let mut bench = iter_changed_frag::Benchmark::new(f, false);
            b.iter(move || bench.run());
        });
    }

    group.bench_function("simple_unchanged_sparse_set".to_string(), |b| {
        let mut bench = iter_changed_simple::Benchmark::new(false, true);
        b.iter(move || bench.run());
    });

    group.bench_function("foreach_simple_unchanged_sparse_set".to_string(), |b| {
        let mut bench = iter_changed_simple::Benchmark::new(false, true);
        b.iter(move || bench.run_foreach());
    });

    group.bench_function("simple_changed_sparse_set".to_string(), |b| {
        let mut bench = iter_changed_simple::Benchmark::new(true, true);
        b.iter(move || bench.run());
    });

    group.bench_function("foreach_simple_changed_sparse_set".to_string(), |b| {
        let mut bench = iter_changed_simple::Benchmark::new(true, true);
        b.iter(move || bench.run_foreach());
    });

    for f in [10, 100, 1000] {
        group.bench_function(format!("with_{f}_fragment_sparse_set"), |b| {
            let mut bench = iter_changed_frag::Benchmark::new(f, true);
            b.iter(move || bench.run());
        });
        group.bench_function(format!("foreach_with_{f}_fragment_sparse_set"), |b| {
            let mut bench = iter_changed_frag::Benchmark::new(f, true);
            b.iter(move || bench.run_foreach());
        });
    }
}
