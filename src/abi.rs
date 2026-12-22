//! EntryPoint v0.6 ABI: userOpHash, handleOps/simulateValidation/getNonce kodlama ve revert çözme. (AJAN A)
use crate::types::*;
use alloy_primitives::{Address, Bytes, U256, keccak256};
use alloy_sol_types::{SolCall, SolError, SolValue, sol};

/// `sol!` ile üretilen EntryPoint v0.6 türleri. `types::UserOperation` ile ad çakışmasın
/// diye ayrı bir modülde tutulur.
pub mod ep {
    use super::sol;
    sol! {
        /// ERC-4337 v0.6 UserOperation (zincir üstü ABI biçimi).
        #[derive(Debug, PartialEq, Eq)]
        struct UserOperation {
            address sender;
            uint256 nonce;
            bytes initCode;
            bytes callData;
            uint256 callGasLimit;
            uint256 verificationGasLimit;
            uint256 preVerificationGas;
            uint256 maxFeePerGas;
            uint256 maxPriorityFeePerGas;
            bytes paymasterAndData;
            bytes signature;
        }

        #[derive(Debug, PartialEq, Eq)]
        struct ReturnInfo {
            uint256 preOpGas;
            uint256 prefund;
            bool sigFailed;
            uint48 validAfter;
            uint48 validUntil;
            bytes paymasterContext;
        }

        #[derive(Debug, PartialEq, Eq)]
        struct StakeInfo {
            uint256 stake;
            uint256 unstakeDelaySec;
        }

        #[derive(Debug, PartialEq, Eq)]
        struct AggregatorStakeInfo {
            address aggregator;
            StakeInfo stakeInfo;
        }

        function handleOps(UserOperation[] calldata ops, address payable beneficiary) external;
        function simulateValidation(UserOperation calldata userOp) external;
        function getNonce(address sender, uint192 key) external view returns (uint256 nonce);

        error FailedOp(uint256 opIndex, string reason);
        error ValidationResult(ReturnInfo returnInfo, StakeInfo senderInfo, StakeInfo factoryInfo, StakeInfo paymasterInfo);
        error ValidationResultWithAggregation(ReturnInfo returnInfo, StakeInfo senderInfo, StakeInfo factoryInfo, StakeInfo paymasterInfo, AggregatorStakeInfo aggregatorInfo);
        error SignatureValidationFailed(address aggregator);
        error Error(string message);

        /// EntryPoint v0.6 her UserOperation için yayar (op'a özgü sonuç).
        event UserOperationEvent(bytes32 indexed userOpHash, address indexed sender, address indexed paymaster, uint256 nonce, bool success, uint256 actualGasCost, uint256 actualGasUsed);
    }
}

/// Uygulama içi UserOperation -> ABI UserOperation.
fn to_sol(op: &UserOperation) -> ep::UserOperation {
    ep::UserOperation {
        sender: op.sender,
        nonce: op.nonce,
        initCode: op.init_code.clone(),
        callData: op.call_data.clone(),
        callGasLimit: op.call_gas_limit,
        verificationGasLimit: op.verification_gas_limit,
        preVerificationGas: op.pre_verification_gas,
        maxFeePerGas: op.max_fee_per_gas,
        maxPriorityFeePerGas: op.max_priority_fee_per_gas,
        paymasterAndData: op.paymaster_and_data.clone(),
        signature: op.signature.clone(),
    }
}

/// EntryPoint.getUserOpHash ile birebir aynı: keccak256(abi.encode(keccak256(pack(op)), entryPoint, chainId)).
pub fn user_op_hash(op: &UserOperation, entry_point: Address, chain_id: u64) -> UserOpHash {
    // pack(op): imza hariç; dinamik alanlar keccak256 ile özetlenir.
    let packed = (
        op.sender,
        op.nonce,
        keccak256(&op.init_code),
        keccak256(&op.call_data),
        op.call_gas_limit,
        op.verification_gas_limit,
        op.pre_verification_gas,
        op.max_fee_per_gas,
        op.max_priority_fee_per_gas,
        keccak256(&op.paymaster_and_data),
    )
        .abi_encode_params();
    let inner = keccak256(packed);
    keccak256((inner, entry_point, U256::from(chain_id)).abi_encode_params())
}

/// handleOps(UserOperation[] ops, address beneficiary) çağrı verisi.
pub fn encode_handle_ops(ops: &[UserOperation], beneficiary: Address) -> Bytes {
    ep::handleOpsCall {
        ops: ops.iter().map(to_sol).collect(),
        beneficiary,
    }
    .abi_encode()
    .into()
}

/// simulateValidation(UserOperation) çağrı verisi.
pub fn encode_simulate_validation(op: &UserOperation) -> Bytes {
    ep::simulateValidationCall { userOp: to_sol(op) }
        .abi_encode()
        .into()
}

/// getNonce(address sender, uint192 key) çağrı verisi. `key` 192 bite kırpılır.
pub fn encode_get_nonce(sender: Address, key: U256) -> Bytes {
    let mask = (U256::from(1u8) << 192) - U256::from(1u8);
    let key: U256 = key & mask;
    ep::getNonceCall {
        sender,
        key: key.to::<alloy_primitives::aliases::U192>(),
    }
    .abi_encode()
    .into()
}

/// getNonce dönüşünü (uint256) çözer.
pub fn decode_nonce(ret: &[u8]) -> Option<U256> {
    if ret.len() < 32 {
        return None;
    }
    ep::getNonceCall::abi_decode_returns(ret).ok()
}

/// EntryPoint revert verisinin anlamı.
#[derive(Debug, Clone, PartialEq)]
pub enum RevertDecoded {
    /// simulateValidation'ın normal (revert ile dönen) sonucu.
    ValidationResult(SimulationOutcome),
    /// FailedOp(uint256 opIndex, string reason)
    FailedOp {
        /// Başarısız işlemin paket içindeki sırası.
        op_index: usize,
        /// EntryPoint'in verdiği red nedeni.
        reason: String,
    },
    /// SignatureValidationFailed(address aggregator) ya da ValidationResultWithAggregation
    Aggregator(Address),
    /// Error(string) standart revert
    ErrorString(String),
    /// Tanınmayan revert verisi (ham baytlar).
    Unknown(Bytes),
}

fn outcome_from(ri: &ep::ReturnInfo) -> SimulationOutcome {
    SimulationOutcome {
        pre_op_gas: ri.preOpGas,
        prefund: ri.prefund,
        sig_failed: ri.sigFailed,
        valid_after: ri.validAfter.to::<u64>(),
        // v0.6'da validUntil=0 "süresiz" demektir; 0 olarak bırakılır.
        valid_until: ri.validUntil.to::<u64>(),
    }
}

/// 4 baytlık seçiciye göre revert verisini çözer. Kısa/bozuk veri asla panik üretmez; `Unknown` döner.
pub fn decode_revert(data: &[u8]) -> RevertDecoded {
    let unknown = || RevertDecoded::Unknown(Bytes::copy_from_slice(data));
    if data.len() < 4 {
        return unknown();
    }
    let sel: [u8; 4] = [data[0], data[1], data[2], data[3]];
    if sel == ep::ValidationResult::SELECTOR {
        return match ep::ValidationResult::abi_decode(data) {
            Ok(v) => RevertDecoded::ValidationResult(outcome_from(&v.returnInfo)),
            Err(_) => unknown(),
        };
    }
    if sel == ep::FailedOp::SELECTOR {
        return match ep::FailedOp::abi_decode(data) {
            Ok(v) => match usize::try_from(v.opIndex) {
                Ok(op_index) => RevertDecoded::FailedOp {
                    op_index,
                    reason: v.reason,
                },
                Err(_) => unknown(),
            },
            Err(_) => unknown(),
        };
    }
    if sel == ep::SignatureValidationFailed::SELECTOR {
        return match ep::SignatureValidationFailed::abi_decode(data) {
            Ok(v) => RevertDecoded::Aggregator(v.aggregator),
            Err(_) => unknown(),
        };
    }
    if sel == ep::ValidationResultWithAggregation::SELECTOR {
        return match ep::ValidationResultWithAggregation::abi_decode(data) {
            Ok(v) => RevertDecoded::Aggregator(v.aggregatorInfo.aggregator),
            Err(_) => unknown(),
        };
    }
    if sel == ep::Error::SELECTOR {
        return match ep::Error::abi_decode(data) {
            Ok(v) => RevertDecoded::ErrorString(v.message),
            Err(_) => unknown(),
        };
    }
    unknown()
}

/// Günlük listesinden (JSON: `address`, `topics`, `data`) EntryPoint'in `UserOperationEvent`
/// olaylarını çıkarır. Yalnızca `entry_point` adresinden gelen, topic0'ı eşleşen ve çözülebilen
/// günlükler alınır; başka sözleşmelerin sahte olayları ve bozuk günlükler sessizce atlanır.
/// Sıra günlük sırasıdır (handleOps içindeki op sırası).
pub fn decode_user_op_events(
    logs: &[serde_json::Value],
    entry_point: Address,
) -> Vec<UserOpResult> {
    use alloy_primitives::B256;
    use alloy_sol_types::SolEvent;
    let mut out = Vec::new();
    for log in logs {
        let Some(addr) = log
            .get("address")
            .and_then(|v| v.as_str())
            .and_then(|s| s.parse::<Address>().ok())
        else {
            continue;
        };
        if addr != entry_point {
            continue;
        }
        let Some(topics) = log.get("topics").and_then(|v| v.as_array()) else {
            continue;
        };
        let topics: Option<Vec<B256>> = topics
            .iter()
            .map(|t| t.as_str().and_then(|s| s.parse::<B256>().ok()))
            .collect();
        let Some(topics) = topics else { continue };
        let Some(data) = log
            .get("data")
            .and_then(|v| v.as_str())
            .and_then(|s| hex::decode(s.trim_start_matches("0x")).ok())
        else {
            continue;
        };
        if topics.first() != Some(&ep::UserOperationEvent::SIGNATURE_HASH) {
            continue;
        }
        if let Ok(ev) = ep::UserOperationEvent::decode_raw_log(topics, &data) {
            out.push(UserOpResult {
                user_op_hash: ev.userOpHash,
                sender: ev.sender,
                nonce: ev.nonce,
                success: ev.success,
                actual_gas_cost: ev.actualGasCost,
                actual_gas_used: ev.actualGasUsed,
            });
        }
    }
    out
}

/// uint256 validationData paketini ayrıştırır: (aggregator_or_flag, valid_until, valid_after).
/// Alt 160 bit aggregator/flag (0 = geçerli imza, 1 = imza hatası), sonraki 48 bit validUntil,
/// sonraki 48 bit validAfter.
pub fn parse_validation_data(vd: U256) -> (Address, u64, u64) {
    let b: [u8; 32] = vd.to_be_bytes();
    // big-endian: [0..6] validAfter, [6..12] validUntil, [12..32] aggregator
    let mut a = [0u8; 8];
    a[2..].copy_from_slice(&b[0..6]);
    let valid_after = u64::from_be_bytes(a);
    let mut u = [0u8; 8];
    u[2..].copy_from_slice(&b[6..12]);
    let valid_until = u64::from_be_bytes(u);
    let aggregator = Address::from_slice(&b[12..32]);
    (aggregator, valid_until, valid_after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    const VECTORS: &str = include_str!("../tests/vectors/abi_vectors.json");

    fn vecs() -> Value {
        serde_json::from_str(VECTORS).expect("vektör JSON geçerli olmalı")
    }
    fn s(v: &Value) -> &str {
        v.as_str().unwrap()
    }
    fn hx(v: &Value) -> Vec<u8> {
        hex::decode(s(v).trim_start_matches("0x")).unwrap()
    }
    fn u(v: &Value) -> U256 {
        U256::from_str_radix(s(v), 10).unwrap()
    }
    fn op_of(v: &Value) -> UserOperation {
        UserOperation {
            sender: s(&v["sender"]).parse().unwrap(),
            nonce: u(&v["nonce"]),
            init_code: hx(&v["initCode"]).into(),
            call_data: hx(&v["callData"]).into(),
            call_gas_limit: u(&v["callGasLimit"]),
            verification_gas_limit: u(&v["verificationGasLimit"]),
            pre_verification_gas: u(&v["preVerificationGas"]),
            max_fee_per_gas: u(&v["maxFeePerGas"]),
            max_priority_fee_per_gas: u(&v["maxPriorityFeePerGas"]),
            paymaster_and_data: hx(&v["paymasterAndData"]).into(),
            signature: hx(&v["signature"]).into(),
        }
    }

    #[test]
    fn user_op_hash_viem_ile_eslesir() {
        let v = vecs();
        let arr = v["userOps"].as_array().unwrap();
        assert!(arr.len() >= 12);
        for c in arr {
            let op = op_of(&c["op"]);
            let got = user_op_hash(
                &op,
                s(&c["entryPoint"]).parse().unwrap(),
                s(&c["chainId"]).parse::<u64>().unwrap(),
            );
            assert_eq!(
                format!("{got:#x}"),
                s(&c["userOpHash"]),
                "vaka {}",
                s(&c["name"])
            );
        }
    }

    #[test]
    fn simulate_validation_viem_ile_eslesir() {
        for c in vecs()["userOps"].as_array().unwrap() {
            let got = encode_simulate_validation(&op_of(&c["op"]));
            assert_eq!(
                got.to_vec(),
                hx(&c["simulateValidation"]),
                "vaka {}",
                s(&c["name"])
            );
        }
    }

    #[test]
    fn handle_ops_viem_ile_eslesir() {
        let v = vecs();
        let all: Vec<UserOperation> = v["userOps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| op_of(&c["op"]))
            .collect();
        for h in v["handleOps"].as_array().unwrap() {
            let ops: Vec<UserOperation> = h["ops"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| all[i.as_u64().unwrap() as usize].clone())
                .collect();
            let got = encode_handle_ops(&ops, s(&h["beneficiary"]).parse().unwrap());
            assert_eq!(got.to_vec(), hx(&h["calldata"]), "vaka {}", s(&h["name"]));
        }
    }

    #[test]
    fn get_nonce_viem_ile_eslesir() {
        for g in vecs()["getNonce"].as_array().unwrap() {
            let got = encode_get_nonce(s(&g["sender"]).parse().unwrap(), u(&g["key"]));
            assert_eq!(got.to_vec(), hx(&g["calldata"]));
        }
    }

    #[test]
    fn get_nonce_anahtari_192_bite_kirpilir() {
        let sender: Address = Address::repeat_byte(1);
        let tam = encode_get_nonce(sender, (U256::from(1u8) << 192) - U256::from(1u8));
        let tasan = encode_get_nonce(sender, U256::MAX);
        assert_eq!(tam, tasan);
    }

    #[test]
    fn decode_nonce_calisir() {
        let n: U256 = U256::from(0x1234u64) << 64;
        assert_eq!(decode_nonce(&n.to_be_bytes::<32>()), Some(n));
        assert_eq!(decode_nonce(&[]), None);
        assert_eq!(decode_nonce(&[0u8; 31]), None);
    }

    #[test]
    fn validation_result_viem_ile_eslesir() {
        for r in vecs()["reverts"]["validationResult"].as_array().unwrap() {
            let e = &r["expected"];
            let want = SimulationOutcome {
                pre_op_gas: u(&e["preOpGas"]),
                prefund: u(&e["prefund"]),
                sig_failed: e["sigFailed"].as_bool().unwrap(),
                valid_after: e["validAfter"].as_u64().unwrap(),
                valid_until: e["validUntil"].as_u64().unwrap(),
            };
            assert_eq!(
                decode_revert(&hx(&r["data"])),
                RevertDecoded::ValidationResult(want),
                "vaka {}",
                s(&r["name"])
            );
        }
    }

    #[test]
    fn failed_op_viem_ile_eslesir() {
        for f in vecs()["reverts"]["failedOp"].as_array().unwrap() {
            assert_eq!(
                decode_revert(&hx(&f["data"])),
                RevertDecoded::FailedOp {
                    op_index: f["opIndex"].as_u64().unwrap() as usize,
                    reason: s(&f["reason"]).to_string()
                }
            );
        }
    }

    #[test]
    fn error_string_viem_ile_eslesir() {
        for e in vecs()["reverts"]["errorString"].as_array().unwrap() {
            assert_eq!(
                decode_revert(&hx(&e["data"])),
                RevertDecoded::ErrorString(s(&e["message"]).to_string())
            );
        }
    }

    #[test]
    fn aggregator_hatalari() {
        let v = vecs();
        let r = &v["reverts"];
        let agg: Address = s(&r["signatureValidationFailed"]["aggregator"])
            .parse()
            .unwrap();
        assert_eq!(
            decode_revert(&hx(&r["signatureValidationFailed"]["data"])),
            RevertDecoded::Aggregator(agg)
        );
        assert_eq!(
            decode_revert(&hx(&r["validationResultWithAggregation"]["data"])),
            RevertDecoded::Aggregator(agg)
        );
    }

    #[test]
    fn bos_ve_kisa_veri_unknown() {
        assert_eq!(decode_revert(&[]), RevertDecoded::Unknown(Bytes::new()));
        assert_eq!(
            decode_revert(&[1, 2, 3]),
            RevertDecoded::Unknown(Bytes::from(vec![1, 2, 3]))
        );
    }

    #[test]
    fn bilinmeyen_secici_unknown() {
        let d = [0xde, 0xad, 0xbe, 0xef, 0, 0];
        assert_eq!(
            decode_revert(&d),
            RevertDecoded::Unknown(Bytes::copy_from_slice(&d))
        );
    }

    #[test]
    fn kesilmis_gecerli_veri_panik_etmez() {
        let v = vecs();
        let r = &v["reverts"];
        let mut tum = vec![
            hx(&r["validationResult"][2]["data"]),
            hx(&r["failedOp"][0]["data"]),
            hx(&r["errorString"][2]["data"]),
            hx(&r["signatureValidationFailed"]["data"]),
            hx(&r["validationResultWithAggregation"]["data"]),
        ];
        for d in tum.drain(..) {
            for n in 0..d.len() {
                // Seçici tam olsa bile kesik veri Unknown olmalı (ya da geçerli çözüm); panik olmamalı.
                let _ = decode_revert(&d[..n]);
            }
            if d.len() > 40 {
                // Başlık (selector + 32 bayt) tek başına eksik kalır: çözülemez.
                assert!(matches!(decode_revert(&d[..36]), RevertDecoded::Unknown(_)));
            }
        }
    }

    #[test]
    fn rastgele_bayt_panik_etmez() {
        // Basit xorshift ile deterministik sahte-rastgele veri.
        let mut x: u64 = 0x9e3779b97f4a7c15;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let sels = [
            ep::ValidationResult::SELECTOR,
            ep::FailedOp::SELECTOR,
            ep::Error::SELECTOR,
            ep::SignatureValidationFailed::SELECTOR,
            ep::ValidationResultWithAggregation::SELECTOR,
        ];
        for i in 0..3000 {
            let len = (next() % 400) as usize;
            let mut d: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            if i % 2 == 0 && d.len() >= 4 {
                d[..4].copy_from_slice(&sels[(next() % 5) as usize]);
            }
            let _ = decode_revert(&d);
        }
    }

    #[test]
    fn parse_validation_data_alanlari() {
        let agg1 = U256::from(1u8);
        let vd = (U256::from(1000u64) << 208) | (U256::from(2000u64) << 160) | agg1;
        let (a, until, after) = parse_validation_data(vd);
        assert_eq!(a, Address::with_last_byte(1));
        assert_eq!((until, after), (2000, 1000));
        let (a0, u0, f0) = parse_validation_data(U256::ZERO);
        assert_eq!((a0, u0, f0), (Address::ZERO, 0, 0));
        let (_, um, fm) = parse_validation_data(U256::MAX);
        assert_eq!((um, fm), ((1u64 << 48) - 1, (1u64 << 48) - 1));
        let ag: Address = "0x00000000000000000000000000000000000000ab"
            .parse()
            .unwrap();
        assert_eq!(parse_validation_data(U256::from(0xabu8)).0, ag);
    }

    // --- UserOperationEvent (viem ile üretilmiş gerçek vektörler) ---

    fn log_of(addr: &str, c: &Value) -> Value {
        serde_json::json!({"address": addr, "topics": c["topics"], "data": c["data"]})
    }

    #[test]
    fn user_op_event_viem_vektorleri() {
        let v = vecs();
        let evs = &v["userOpEvents"];
        let ep_addr: Address = s(&evs["entryPoint"]).parse().unwrap();
        let cases = evs["cases"].as_array().unwrap();
        let logs: Vec<Value> = cases
            .iter()
            .map(|c| log_of(s(&evs["entryPoint"]), c))
            .collect();
        let got = decode_user_op_events(&logs, ep_addr);
        assert_eq!(got.len(), cases.len());
        for (g, c) in got.iter().zip(cases) {
            assert_eq!(
                g.user_op_hash,
                s(&c["userOpHash"])
                    .parse::<alloy_primitives::B256>()
                    .unwrap(),
                "{}",
                s(&c["name"])
            );
            assert_eq!(g.sender, s(&c["sender"]).parse::<Address>().unwrap());
            assert_eq!(g.nonce, u(&c["nonce"]));
            assert_eq!(g.success, c["success"].as_bool().unwrap());
            assert_eq!(g.actual_gas_cost, u(&c["actualGasCost"]));
            assert_eq!(g.actual_gas_used, u(&c["actualGasUsed"]));
        }
        assert!(!got[1].success);
    }

    #[test]
    fn user_op_event_yabanci_adres_ve_bozuk_gunluk_atlanir() {
        let v = vecs();
        let evs = &v["userOpEvents"];
        let ep_addr: Address = s(&evs["entryPoint"]).parse().unwrap();
        let c = &evs["cases"][0];
        let yabanci = "0x000000000000000000000000000000000000dead";
        let logs = vec![
            log_of(yabanci, c), // başka sözleşmenin sahte olayı
            serde_json::json!({"address": s(&evs["entryPoint"]), "topics": evs["beforeExecutionTopics"], "data": "0x"}),
            serde_json::json!({"address": s(&evs["entryPoint"]), "topics": c["topics"], "data": "0x1234"}), // kısa veri
            serde_json::json!({"address": s(&evs["entryPoint"]), "topics": [], "data": "0x"}),
            serde_json::json!({"nonsense": 1}),
            log_of(s(&evs["entryPoint"]), c),
        ];
        let got = decode_user_op_events(&logs, ep_addr);
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0].user_op_hash,
            s(&c["userOpHash"])
                .parse::<alloy_primitives::B256>()
                .unwrap()
        );
        assert!(decode_user_op_events(&[], ep_addr).is_empty());
    }

    #[test]
    fn decode_nonce_uzunluk_siniri() {
        assert_eq!(decode_nonce(&[0u8; 31]), None);
        let mut ret = [0u8; 64];
        ret[31] = 7;
        assert_eq!(decode_nonce(&ret), Some(U256::from(7u64)));
    }
}
