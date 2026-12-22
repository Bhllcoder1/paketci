//! Özellik tabanlı (proptest) testler.
mod common;

use alloy_primitives::{Address, Bytes, U256};
use alloy_sol_types::SolError;
use common::{CHAIN_ID, ENTRY_POINT};
use paketci::abi::{self, RevertDecoded};
use paketci::mempool::{Mempool, PoolConfig, PoolEntry};
use paketci::types::UserOperation;
use proptest::prelude::*;
use std::collections::HashMap;

fn u256_strat() -> impl Strategy<Value = U256> {
    prop_oneof![
        any::<u64>().prop_map(U256::from),
        any::<[u8; 32]>().prop_map(U256::from_be_bytes),
    ]
}
fn bytes_strat(max: usize) -> impl Strategy<Value = Bytes> {
    proptest::collection::vec(any::<u8>(), 0..max).prop_map(Bytes::from)
}
fn addr_strat() -> impl Strategy<Value = Address> {
    any::<[u8; 20]>().prop_map(Address::new)
}
fn op_strat() -> impl Strategy<Value = UserOperation> {
    (
        (
            addr_strat(),
            u256_strat(),
            bytes_strat(64),
            bytes_strat(128),
        ),
        (
            u256_strat(),
            u256_strat(),
            u256_strat(),
            u256_strat(),
            u256_strat(),
        ),
        (bytes_strat(64), bytes_strat(100)),
    )
        .prop_map(
            |((sender, nonce, init_code, call_data), (c, v, p, mf, mp), (pd, sig))| UserOperation {
                sender,
                nonce,
                init_code,
                call_data,
                call_gas_limit: c,
                verification_gas_limit: v,
                pre_verification_gas: p,
                max_fee_per_gas: mf,
                max_priority_fee_per_gas: mp,
                paymaster_and_data: pd,
                signature: sig,
            },
        )
}

// (d) serde gidiş-dönüş
proptest! {
    #[test]
    fn serde_gidis_donus(op in op_strat()) {
        let s = serde_json::to_string(&op).unwrap();
        let geri: UserOperation = serde_json::from_str(&s).unwrap();
        prop_assert_eq!(&geri, &op);
        let v = serde_json::to_value(&op).unwrap();
        let geri2: UserOperation = serde_json::from_value(v).unwrap();
        prop_assert_eq!(geri2, op);
    }
}

// (b) user_op_hash
proptest! {
    #[test]
    fn hash_belirlenimli_ve_imzadan_bagimsiz(op in op_strat(), imza in bytes_strat(200), ep in addr_strat(), cid in any::<u64>()) {
        let h1 = abi::user_op_hash(&op, ep, cid);
        prop_assert_eq!(h1, abi::user_op_hash(&op.clone(), ep, cid));
        let mut o2 = op.clone();
        o2.signature = imza;
        prop_assert_eq!(h1, abi::user_op_hash(&o2, ep, cid), "imza hash'e girmemeli");
    }

    #[test]
    fn hash_alan_degisince_degisir(op in op_strat(), alan in 0usize..12, ep in addr_strat(), cid in 0u64..u64::MAX) {
        let h = abi::user_op_hash(&op, ep, cid);
        let mut o = op.clone();
        let mut ep2 = ep;
        let mut cid2 = cid;
        match alan {
            0 => o.sender = Address::new((U256::from_be_slice(op.sender.as_slice()) ^ U256::from(1u64)).to_be_bytes::<32>()[12..].try_into().unwrap()),
            1 => o.nonce ^= U256::from(1u64),
            2 => { let mut v = o.init_code.to_vec(); v.push(1); o.init_code = v.into(); }
            3 => { let mut v = o.call_data.to_vec(); v.push(1); o.call_data = v.into(); }
            4 => o.call_gas_limit ^= U256::from(1u64),
            5 => o.verification_gas_limit ^= U256::from(1u64),
            6 => o.pre_verification_gas ^= U256::from(1u64),
            7 => o.max_fee_per_gas ^= U256::from(1u64),
            8 => o.max_priority_fee_per_gas ^= U256::from(1u64),
            9 => { let mut v = o.paymaster_and_data.to_vec(); v.push(1); o.paymaster_and_data = v.into(); }
            10 => ep2 = Address::new((U256::from_be_slice(ep.as_slice()) ^ U256::from(1u64)).to_be_bytes::<32>()[12..].try_into().unwrap()),
            _ => cid2 = cid ^ 1,
        }
        prop_assert_ne!(h, abi::user_op_hash(&o, ep2, cid2), "alan {} hash'i değiştirmedi", alan);
    }
}

// (c) decode_revert panik etmez
proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]
    #[test]
    fn decode_revert_panik_etmez(data in proptest::collection::vec(any::<u8>(), 0..600)) {
        let _ = abi::decode_revert(&data);
    }

    /// Bilinen seçicilerle başlayıp bozuk gövde taşıyan veri de panik etmemeli.
    #[test]
    fn decode_revert_bilinen_secicilerle_bozuk_govde(
        sel in prop::sample::select(vec![
            abi::ep::ValidationResult::SELECTOR,
            abi::ep::FailedOp::SELECTOR,
            abi::ep::SignatureValidationFailed::SELECTOR,
            abi::ep::ValidationResultWithAggregation::SELECTOR,
            abi::ep::Error::SELECTOR,
            [0u8; 4],
        ]),
        govde in proptest::collection::vec(any::<u8>(), 0..400),
    ) {
        let mut d = sel.to_vec();
        d.extend(govde);
        let _ = abi::decode_revert(&d);
        // Her kesilmiş önek de güvenli olmalı.
        for n in 0..d.len().min(80) {
            let _ = abi::decode_revert(&d[..n]);
        }
    }
}

#[test]
fn decode_revert_uc_durumlar() {
    assert!(matches!(abi::decode_revert(&[]), RevertDecoded::Unknown(_)));
    assert!(matches!(
        abi::decode_revert(&[1, 2, 3]),
        RevertDecoded::Unknown(_)
    ));
    // Çok büyük opIndex (uint256 max) panik/taşma yapmamalı.
    let mut d = abi::ep::FailedOp::SELECTOR.to_vec();
    d.extend([0xffu8; 32]);
    d.extend([0u8; 31]);
    d.push(0x40);
    d.extend([0u8; 32]);
    assert!(matches!(abi::decode_revert(&d), RevertDecoded::Unknown(_)));
}

proptest! {
    /// Geçerli kodlanmış FailedOp / Error(string) doğru çözülür.
    #[test]
    fn decode_revert_gecerli_kodlama(idx in 0u32..1000, neden in "[ -~]{0,80}") {
        let d = abi::ep::FailedOp { opIndex: U256::from(idx), reason: neden.clone() }.abi_encode();
        prop_assert_eq!(abi::decode_revert(&d), RevertDecoded::FailedOp { op_index: idx as usize, reason: neden.clone() });
        let e = abi::ep::Error { message: neden.clone() }.abi_encode();
        prop_assert_eq!(abi::decode_revert(&e), RevertDecoded::ErrorString(neden));
    }
}

// (a) take_batch
#[derive(Debug, Clone)]
struct Girdi {
    sender: u8,
    nonce: u64,
    max_fee: u64,
    prio: u64,
    gaz: (u64, u64, u64),
    eklenme: u64,
}

fn girdi_strat() -> impl Strategy<Value = Girdi> {
    (
        0u8..6,
        0u64..8,
        1u64..5_000,
        0u64..5_000,
        (1u64..400_000, 1u64..400_000, 1u64..100_000),
        0u64..1000,
    )
        .prop_map(|(sender, nonce, max_fee, prio, gaz, eklenme)| Girdi {
            sender,
            nonce,
            max_fee,
            prio,
            gaz,
            eklenme,
        })
}

proptest! {
    #[test]
    fn take_batch_nonce_sirasi_ve_sinirlar(
        girdiler in proptest::collection::vec(girdi_strat(), 0..60),
        max_ops in 0usize..30,
        max_gas in 0u64..3_000_000,
        base_fee in 0u64..3_000,
    ) {
        let havuz = Mempool::new(PoolConfig { max_size: 10_000, max_ops_per_sender: 1000, replacement_bump_percent: 10, ttl_secs: 1_000_000 });
        let mut eklenen: HashMap<Address, Vec<UserOperation>> = HashMap::new();
        for (i, g) in girdiler.iter().enumerate() {
            let sender = common::gonderen(g.sender as u32);
            let mut op = common::op_yap(sender, g.nonce, g.max_fee, g.prio.min(g.max_fee));
            op.call_gas_limit = U256::from(g.gaz.0);
            op.verification_gas_limit = U256::from(g.gaz.1);
            op.pre_verification_gas = U256::from(g.gaz.2);
            op.call_data = vec![i as u8, (i >> 8) as u8].into();
            let hash = common::hash_of(&op);
            let sonuc = havuz.add(PoolEntry { hash, op: op.clone(), added_at: g.eklenme, valid_until: 0 });
            if sonuc.is_ok() {
                // Değiştirme olduysa eskisi havuzdan çıkmıştır; havuzun gerçek durumunu aşağıda okuruz.
                eklenen.entry(sender).or_default().push(op);
            }
        }
        let secilen = havuz.take_batch(max_ops, U256::from(max_gas), U256::from(base_fee));

        // Adet ve gaz sınırı
        prop_assert!(secilen.len() <= max_ops);
        let toplam: U256 = secilen.iter().map(|e| e.op.call_gas_limit + e.op.verification_gas_limit + e.op.pre_verification_gas).fold(U256::ZERO, |a, b| a + b);
        prop_assert!(toplam <= U256::from(max_gas), "gaz sınırı aşıldı: {} > {}", toplam, max_gas);

        // Hepsi havuzda, tekil, ücret >= baseFee
        let mut gorulen = std::collections::HashSet::new();
        for e in &secilen {
            prop_assert!(havuz.get(&e.hash).is_some());
            prop_assert!(gorulen.insert(e.hash), "çift seçim");
            let efektif = e.op.max_fee_per_gas.min(U256::from(base_fee) + e.op.max_priority_fee_per_gas);
            prop_assert!(efektif >= U256::from(base_fee));
        }

        // Her göndericinin seçilenleri, o göndericinin havuzdaki nonce-sıralı kuyruğunun BAŞINDAN bir önek olmalı.
        let mut sender_secilen: HashMap<Address, Vec<U256>> = HashMap::new();
        for e in &secilen {
            sender_secilen.entry(e.op.sender).or_default().push(e.op.nonce);
        }
        for (s, nonce_listesi) in &sender_secilen {
            let mut sirali = nonce_listesi.clone();
            sirali.sort();
            prop_assert_eq!(&sirali, nonce_listesi, "gönderen {} için nonce sırası bozuk", s);
            // Havuzdaki gerçek kuyruk: eklenen op'lardan havuzda hâlâ bulunanlar, nonce'a göre sıralı.
            let mut kuyruk: Vec<U256> = eklenen[s].iter().filter(|o| havuz.get(&common::hash_of(o)).is_some()).map(|o| o.nonce).collect();
            kuyruk.sort();
            prop_assert_eq!(&kuyruk[..nonce_listesi.len()], &nonce_listesi[..], "önek değil (nonce atlanmış) gönderen {}", s);
        }
        // take_batch havuzdan silmez.
        let once = havuz.len();
        let _ = havuz.take_batch(max_ops, U256::from(max_gas), U256::from(base_fee));
        prop_assert_eq!(once, havuz.len());
    }
}

#[allow(dead_code)]
const _: (Address, u64) = (ENTRY_POINT, CHAIN_ID);
