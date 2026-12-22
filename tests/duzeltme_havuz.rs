//! Havuz düzeltmeleri: take_batch (yığın tabanlı) eşdeğerliği, ücret tabanlı tahliye.
use alloy_primitives::{Address, B256, Bytes, U256};
use paketci::mempool::{AddOutcome, Mempool, PoolConfig, PoolEntry, PoolError};
use paketci::types::UserOperation;
use std::collections::VecDeque;

fn op(sender: u8, nonce: u64, max_fee: u64, prio: u64) -> UserOperation {
    UserOperation {
        sender: Address::repeat_byte(sender),
        nonce: U256::from(nonce),
        init_code: Bytes::new(),
        call_data: Bytes::new(),
        call_gas_limit: U256::from(100u64),
        verification_gas_limit: U256::from(100u64),
        pre_verification_gas: U256::from(100u64),
        max_fee_per_gas: U256::from(max_fee),
        max_priority_fee_per_gas: U256::from(prio),
        paymaster_and_data: Bytes::new(),
        signature: Bytes::new(),
    }
}
fn giris(h: u64, added_at: u64, o: UserOperation) -> PoolEntry {
    PoolEntry {
        hash: B256::from(U256::from(h)),
        op: o,
        added_at,
        valid_until: 0,
    }
}
fn hs(n: u64) -> B256 {
    B256::from(U256::from(n))
}

/// Eski (doğrusal tarama) algoritmanın bağımsız referans uygulaması.
fn referans(entries: &[PoolEntry], max_ops: usize, max_gas: U256, base_fee: U256) -> Vec<B256> {
    let mut by: std::collections::BTreeMap<Address, Vec<&PoolEntry>> = Default::default();
    for e in entries {
        by.entry(e.op.sender).or_default().push(e);
    }
    let mut q: Vec<VecDeque<&PoolEntry>> = by
        .into_values()
        .map(|mut v| {
            v.sort_by_key(|e| e.op.nonce);
            v.into()
        })
        .collect();
    let ef = |e: &PoolEntry| {
        e.op.max_fee_per_gas
            .min(base_fee + e.op.max_priority_fee_per_gas)
    };
    let (mut out, mut gaz) = (vec![], max_gas);
    while out.len() < max_ops {
        let mut best: Option<usize> = None;
        for (i, d) in q.iter().enumerate() {
            let Some(e) = d.front() else { continue };
            if best.is_none_or(|j| {
                let f = q[j].front().unwrap();
                ef(e) > ef(f) || (ef(e) == ef(f) && (e.added_at, e.hash) < (f.added_at, f.hash))
            }) {
                best = Some(i);
            }
        }
        let Some(i) = best else { break };
        let e = q[i].front().copied().unwrap();
        let g = e.op.call_gas_limit + e.op.verification_gas_limit + e.op.pre_verification_gas;
        if e.op.max_fee_per_gas < base_fee || ef(e) < base_fee || g > gaz {
            q[i].clear();
            continue;
        }
        gaz -= g;
        out.push(e.hash);
        q[i].pop_front();
    }
    out
}

#[test]
fn take_batch_referansla_ayni() {
    // Deterministik sahte-rastgele havuz; çeşitli base_fee/gaz/adet sınırları.
    let mut x: u64 = 0x9E3779B97F4A7C15;
    let mut rnd = move |m: u64| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x % m
    };
    let p = Mempool::new(PoolConfig {
        max_size: 10_000,
        max_ops_per_sender: 8,
        ..PoolConfig::default()
    });
    let mut hepsi = vec![];
    for h in 1..=300u64 {
        let mut o = op(1 + rnd(40) as u8, rnd(8), 1 + rnd(200), rnd(100));
        o.call_gas_limit = U256::from(50 + rnd(300));
        let e = giris(h, 1000 + rnd(5), o);
        if p.add(e.clone()).is_ok() {
            hepsi.push(e);
        }
    }
    let mevcut: Vec<PoolEntry> = hepsi
        .into_iter()
        .filter(|e| p.get(&e.hash).is_some())
        .collect();
    for base in [0u64, 20, 60, 150] {
        for max_ops in [0usize, 1, 7, 50, 1000] {
            for gaz in [0u64, 500, 3000, u64::MAX] {
                let beklenen = referans(&mevcut, max_ops, U256::from(gaz), U256::from(base));
                let gercek: Vec<_> = p
                    .take_batch(max_ops, U256::from(gaz), U256::from(base))
                    .iter()
                    .map(|e| e.hash)
                    .collect();
                assert_eq!(gercek, beklenen, "base={base} ops={max_ops} gaz={gaz}");
            }
        }
    }
}

#[test]
fn eviction_en_dusuk_ucretliyi_atar() {
    let p = Mempool::new(PoolConfig {
        max_size: 3,
        ..PoolConfig::default()
    });
    p.add(giris(1, 1000, op(1, 0, 100, 10))).unwrap();
    p.add(giris(2, 1000, op(2, 0, 50, 10))).unwrap(); // en ucuz
    p.add(giris(3, 1000, op(3, 0, 80, 10))).unwrap();
    // add() davranışı değişmedi
    assert_eq!(
        p.add(giris(4, 1000, op(4, 0, 500, 10))),
        Err(PoolError::Full)
    );
    // eşit ücret yetmez
    assert_eq!(
        p.add_with_eviction(giris(5, 1000, op(5, 0, 50, 10))),
        Err(PoolError::Full)
    );
    assert_eq!(p.len(), 3);
    let r = p
        .add_with_eviction(giris(6, 1000, op(6, 0, 60, 10)))
        .unwrap();
    assert_eq!(r, (AddOutcome::Added, Some(hs(2))));
    assert!(p.get(&hs(2)).is_none());
    assert!(p.get(&hs(6)).is_some());
    assert_eq!(p.len(), 3);
    // yer varken tahliye yok
    p.remove(&[hs(1)]);
    assert_eq!(
        p.add_with_eviction(giris(7, 1000, op(7, 0, 1, 1))),
        Ok((AddOutcome::Added, None))
    );
}

#[test]
fn eviction_nonce_bosluk_acmaz_ve_gonderen_limiti() {
    let p = Mempool::new(PoolConfig {
        max_size: 3,
        max_ops_per_sender: 2,
        ..PoolConfig::default()
    });
    // gönderen 1: nonce 0 ucuz (10), nonce 1 pahalı (90); gönderen 2: 60
    p.add(giris(1, 1000, op(1, 0, 10, 1))).unwrap();
    p.add(giris(2, 1000, op(1, 1, 90, 1))).unwrap();
    p.add(giris(3, 1000, op(2, 0, 60, 1))).unwrap();
    // Aday: kuyruk sonları = hash2 (90) ve hash3 (60) -> hash3 gider; hash1 (nonce 0) korunur.
    let r = p
        .add_with_eviction(giris(4, 1000, op(3, 0, 70, 1)))
        .unwrap();
    assert_eq!(r.1, Some(hs(3)));
    assert!(p.get(&hs(1)).is_some());
    // gönderen limiti doluyken tahliye yapılmaz
    assert_eq!(
        p.add_with_eviction(giris(5, 1000, op(1, 2, 1000, 1))),
        Err(PoolError::SenderLimit)
    );
    assert_eq!(p.len(), 3);
}
