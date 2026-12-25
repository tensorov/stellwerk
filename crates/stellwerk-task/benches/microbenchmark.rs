use std::hint::black_box;

use criterion::{criterion_group, criterion_main, Criterion};
use stellwerk_task::measure::adapters::run_microbenchmark;

fn fixture_microbenchmark(criterion: &mut Criterion) {
    criterion.bench_function("fixture_microbenchmark_1000", |bencher| {
        bencher.iter(|| black_box(run_microbenchmark(1000).expect("microbenchmark succeeds")));
    });
}

criterion_group!(benches, fixture_microbenchmark);
criterion_main!(benches);
