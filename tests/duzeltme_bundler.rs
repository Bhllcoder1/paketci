//! Bundler düzeltmeleri: op başına sonuç (iç çağrı revert), dış API üzerinden.
use alloy_primitives::{Address, B256, U256};
use async_trait::async_trait;
use paketci::bundler::{Bundler, BundlerConfig};
use paketci::chain::{Chain, HandleOpsFailure};
use paketci::error::BundlerError;
use paketci::mempool::{Mempool, OpRecord, OpStore, PoolConfig, PoolEntry};
use paketci::types::*;
use paketci::wallets::{WalletConfig, WalletPool};
use std::sync::Arc;

struct Zincir {
    hedef: B256,
}

#[async_trait]
impl Chain for Zincir {
    async fn chain_id(&self) -> Result<u64, BundlerError> {
        Ok(1)
    }
    async fn entry_point_nonce(&self, _: Address, _: U256) -> Result<U256, BundlerError> {
        Ok(U256::ZERO)
    }
    async fn balance(&self, _: Address) -> Result<U256, BundlerError> {
        Ok(U256::from(10u64).pow(U256::from(20u64)))
    }
    async fn code_size(&self, _: Address) -> Result<usize, BundlerError> {
        Ok(1)
    }
    async fn fee_data(&self) -> Result<FeeData, BundlerError> {
        Ok(FeeData {
            base_fee: U256::from(10u64),
            max_priority_fee: U256::from(1u64),
        })
    }
    async fn simulate_validation(
        &self,
        _: &UserOperation,
    ) -> Result<SimulationOutcome, BundlerError> {
        Err(BundlerError::Internal("unused".into()))
    }
    async fn estimate_handle_ops(
        &self,
        _: Address,
        _: &[UserOperation],
        _: Address,
    ) -> Result<u64, HandleOpsFailure> {
        Ok(100_000)
    }
    async fn send_handle_ops(
        &self,
        _: Address,
        _: &[UserOperation],
        _: Address,
        _: u64,
        _: U256,
        _: U256,
    ) -> Result<B256, BundlerError> {
        Ok(B256::repeat_byte(0xaa))
    }
    async fn receipt(&self, h: B256) -> Result<Option<TxReceiptInfo>, BundlerError> {
        Ok(Some(TxReceiptInfo {
            tx_hash: h,
            block_number: 5,
            block_hash: B256::repeat_byte(0xbb),
            success: true,
            gas_used: 1000,
            effective_gas_price: U256::from(2u64),
        }))
    }
    async fn user_op_results(&self, _: B256) -> Result<Vec<UserOpResult>, BundlerError> {
        Ok(vec![UserOpResult {
            user_op_hash: self.hedef,
            sender: Address::repeat_byte(1),
            nonce: U256::ZERO,
            success: false,
            actual_gas_cost: U256::from(7u64),
            actual_gas_used: U256::from(3u64),
        }])
    }
    fn wallet_addresses(&self) -> Vec<Address> {
        vec![]
    }
}

#[tokio::test]
async fn ic_cagri_revert_eden_op_success_false() {
    let hash = B256::repeat_byte(1);
    let pool = Arc::new(Mempool::new(PoolConfig::default()));
    let store = Arc::new(OpStore::new(10));
    let wallets = Arc::new(WalletPool::new(
        vec![Address::repeat_byte(0xd1)],
        WalletConfig::default(),
    ));
    let op = UserOperation {
        sender: Address::repeat_byte(1),
        nonce: U256::ZERO,
        init_code: Default::default(),
        call_data: Default::default(),
        call_gas_limit: U256::from(1u64),
        verification_gas_limit: U256::from(1u64),
        pre_verification_gas: U256::from(1u64),
        max_fee_per_gas: U256::from(1000u64),
        max_priority_fee_per_gas: U256::from(10u64),
        paymaster_and_data: Default::default(),
        signature: Default::default(),
    };
    pool.add(PoolEntry {
        hash,
        op: op.clone(),
        added_at: 0,
        valid_until: 0,
    })
    .unwrap();
    store.insert(
        hash,
        OpRecord {
            op,
            entry_point: Address::ZERO,
            status: OpStatus::Pending,
        },
    );
    let b = Bundler::new(
        Arc::new(Zincir { hedef: hash }),
        pool,
        store.clone(),
        wallets,
        BundlerConfig::default(),
    )
    .with_poll_interval_ms(1);
    let r = b.bundle_once(0).await.unwrap().unwrap();
    b.track(&r).await.unwrap();
    match store.get(&hash).unwrap().status {
        OpStatus::Included {
            success,
            actual_gas_used,
            actual_gas_cost,
            ..
        } => {
            assert!(!success);
            assert_eq!(actual_gas_used, U256::from(3u64));
            assert_eq!(actual_gas_cost, U256::from(7u64));
        }
        s => panic!("{s:?}"),
    }
}
