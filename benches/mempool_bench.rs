mod ortak;
use alloy_primitives::{U256, keccak256};
use criterion::{BatchSize, BenchmarkId, Criterion, criterion_group, criterion_main};
use ortak::*;
use paketci::abi;
use paketci::mempool::{Mempool, PoolConfig, PoolEntry};
use std::time::Duration;

/// n işlem: n/4 gönderen x 4 nonce (çok sender), ücretler değişken.
fn girdiler(n: usize) -> Vec<PoolEntry> {
    (0..n)
        .map(|i| {
            let op = op_yap(
                gonderen((i / 4) as u32),
                (i % 4) as u64,
                2 * GWEI + (i as u64 * 7919 % 1000) * GWEI / 100,
                GWEI,
            );
            let hash = abi::user_op_hash(&op, ENTRY_POINT, CHAIN_ID);
            PoolEntry {
                hash,
                op,
                added_at: NOW,
                valid_until: 0,
            }
        })
        .collect()
}
fn dolu(n: usize, ent: &[PoolEntry]) -> Mempool {
    let p = Mempool::new(PoolConfig {
        max_size: n * 2,
        ..PoolConfig::default()
    });
    for e in ent {
        p.add(e.clone()).unwrap();
    }
    p
}

fn mempool_bench(c: &mut Criterion) {
    let _ = keccak256([0u8]);
    let mut g = c.benchmark_group("mempool");
    g.warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(3))
        .sample_size(20);
    for n in [1_000usize, 5_000] {
        let ent = girdiler(n);
        // Toplam süre n işlemin eklenmesi (boş havuzdan).
        g.bench_with_input(BenchmarkId::new("add_hepsi", n), &ent, |b, ent| {
            b.iter_batched(
                || {
                    (
                        Mempool::new(PoolConfig {
                            max_size: n * 2,
                            ..PoolConfig::default()
                        }),
                        ent.clone(),
                    )
                },
                |(p, ent)| {
                    for e in ent {
                        p.add(e).unwrap();
                    }
                    p
                },
                BatchSize::LargeInput,
            )
        });
        let p = dolu(n, &ent);
        for max_ops in [10usize, 50, 500] {
            g.bench_with_input(
                BenchmarkId::new(format!("take_batch_{max_ops}"), n),
                &p,
                |b, p| {
                    b.iter(|| p.take_batch(max_ops, U256::from(1_000_000_000u64), U256::from(GWEI)))
                },
            );
        }
        // Dolu havuza tek add (kopya + yeni sender); Duplicate hızlı yolu değil, gerçek ekleme + geri alma.
        let yeni = {
            let op = op_yap(gonderen(9_999_999), 0, 3 * GWEI, GWEI);
            let h = abi::user_op_hash(&op, ENTRY_POINT, CHAIN_ID);
            PoolEntry {
                hash: h,
                op,
                added_at: NOW,
                valid_until: 0,
            }
        };
        g.bench_with_input(
            BenchmarkId::new("add_tek_dolu_havuza+remove", n),
            &p,
            |b, p| {
                b.iter(|| {
                    p.add(yeni.clone()).unwrap();
                    p.remove(&[yeni.hash]);
                })
            },
        );
    }
    g.finish();
}
criterion_group!(benches, mempool_bench);
criterion_main!(benches);
