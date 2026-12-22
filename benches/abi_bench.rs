mod ortak;
use alloy_primitives::Address;
use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use ortak::*;
use paketci::abi;
use std::time::Duration;

fn abi_bench(c: &mut Criterion) {
    let mut g = c.benchmark_group("abi");
    g.warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(2))
        .sample_size(50);
    let op = op_gercekci(gonderen(1), 0);
    g.bench_function("user_op_hash", |b| {
        b.iter(|| abi::user_op_hash(std::hint::black_box(&op), ENTRY_POINT, CHAIN_ID))
    });
    for n in [1usize, 10, 50] {
        let ops: Vec<_> = (0..n).map(|i| op_gercekci(gonderen(i as u32), 0)).collect();
        g.bench_with_input(BenchmarkId::new("encode_handle_ops", n), &ops, |b, ops| {
            b.iter(|| abi::encode_handle_ops(std::hint::black_box(ops), Address::repeat_byte(0xbe)))
        });
    }
    g.finish();
}
criterion_group!(benches, abi_bench);
criterion_main!(benches);
