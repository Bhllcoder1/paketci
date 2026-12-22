//! Bench'ler için ortak yardımcılar (benches ayrı derlendiğinden tests/common kullanılamaz).
#![allow(dead_code)]
use alloy_primitives::{Address, B256, Bytes, U256};
use async_trait::async_trait;
use paketci::chain::{Chain, HandleOpsFailure};
use paketci::error::BundlerError;
use paketci::mempool::{Mempool, OpStore, PoolConfig};
use paketci::rpc::RpcState;
use paketci::types::*;
use paketci::validation::{ValidationConfig, Validator};
use std::collections::HashSet;
use std::sync::Arc;

pub const ENTRY_POINT: Address = Address::new([
    0x5f, 0xf1, 0x37, 0xd4, 0xb0, 0xfd, 0xcd, 0x49, 0xdc, 0xa3, 0x0c, 0x7c, 0xf5, 0x7e, 0x57, 0x8a,
    0x02, 0x6d, 0x27, 0x89,
]);
pub const CHAIN_ID: u64 = 1337;
pub const NOW: u64 = 1_700_000_000;
pub const GWEI: u64 = 1_000_000_000;

/// Gecikmesiz, durumsuz sahte zincir: her çağrı hemen döner.
pub struct HizliZincir;

#[async_trait]
impl Chain for HizliZincir {
    async fn chain_id(&self) -> Result<u64, BundlerError> {
        Ok(CHAIN_ID)
    }
    async fn entry_point_nonce(&self, _s: Address, key: U256) -> Result<U256, BundlerError> {
        Ok(key << 64usize)
    }
    async fn balance(&self, _a: Address) -> Result<U256, BundlerError> {
        Ok(U256::from(10u64).pow(U256::from(20u64)))
    }
    async fn code_size(&self, _a: Address) -> Result<usize, BundlerError> {
        Ok(100)
    }
    async fn fee_data(&self) -> Result<FeeData, BundlerError> {
        Ok(FeeData {
            base_fee: U256::from(GWEI),
            max_priority_fee: U256::from(GWEI),
        })
    }
    async fn simulate_validation(
        &self,
        _op: &UserOperation,
    ) -> Result<SimulationOutcome, BundlerError> {
        Ok(SimulationOutcome {
            pre_op_gas: U256::from(50_000u64),
            prefund: U256::from(1_000_000u64),
            sig_failed: false,
            valid_after: 0,
            valid_until: 0,
        })
    }
    async fn estimate_handle_ops(
        &self,
        _f: Address,
        ops: &[UserOperation],
        _b: Address,
    ) -> Result<u64, HandleOpsFailure> {
        Ok(100_000 * ops.len() as u64)
    }
    async fn send_handle_ops(
        &self,
        _f: Address,
        _o: &[UserOperation],
        _b: Address,
        _g: u64,
        _m: U256,
        _p: U256,
    ) -> Result<B256, BundlerError> {
        Ok(B256::ZERO)
    }
    async fn receipt(&self, _t: B256) -> Result<Option<TxReceiptInfo>, BundlerError> {
        Ok(None)
    }
    fn wallet_addresses(&self) -> Vec<Address> {
        vec![Address::repeat_byte(0xb1)]
    }
}

pub fn gonderen(i: u32) -> Address {
    let mut b = [0u8; 20];
    b[0] = 0xaa;
    b[16..20].copy_from_slice(&i.to_be_bytes());
    Address::new(b)
}

pub fn op_yap(sender: Address, nonce: u64, max_fee: u64, prio: u64) -> UserOperation {
    UserOperation {
        sender,
        nonce: U256::from(nonce),
        init_code: Bytes::new(),
        call_data: Bytes::from(vec![0xde, 0xad, nonce as u8]),
        call_gas_limit: U256::from(100_000u64),
        verification_gas_limit: U256::from(150_000u64),
        pre_verification_gas: U256::from(21_000u64),
        max_fee_per_gas: U256::from(max_fee),
        max_priority_fee_per_gas: U256::from(prio),
        paymaster_and_data: Bytes::new(),
        signature: Bytes::from(vec![0x11; 65]),
    }
}

/// Gerçekçi boyutta op: 256 bayt callData.
pub fn op_gercekci(sender: Address, nonce: u64) -> UserOperation {
    let mut op = op_yap(sender, nonce, 3 * GWEI + (nonce % 7) * GWEI / 10, GWEI);
    op.call_data = Bytes::from(vec![0xab; 256]);
    op
}

pub fn yeni_state(max_size: usize) -> RpcState {
    let chain: Arc<dyn Chain> = Arc::new(HizliZincir);
    let validator = Arc::new(Validator::new(
        chain.clone(),
        ValidationConfig {
            entry_point: ENTRY_POINT,
            chain_id: CHAIN_ID,
            max_verification_gas: U256::from(5_000_000u64),
            max_bundle_gas: U256::from(12_000_000u64),
            max_calldata_bytes: 100_000,
            banned_addresses: HashSet::new(),
            min_validity_secs: 30,
        },
    ));
    RpcState {
        chain,
        pool: Arc::new(Mempool::new(PoolConfig {
            max_size,
            max_ops_per_sender: 4,
            ..PoolConfig::default()
        })),
        store: Arc::new(OpStore::new(100_000)),
        validator,
        entry_point: ENTRY_POINT,
        chain_id: CHAIN_ID,
        cors_origin: "*".into(),
        rate_limit_per_min: 1_000_000_000,
    }
}
