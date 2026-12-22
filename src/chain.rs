use crate::error::BundlerError;
use crate::types::*;
use alloy_primitives::{Address, B256, Bytes, U256};
use async_trait::async_trait;

/// Zincire erişim sözleşmesi. Gerçek uygulama `chain_alloy::AlloyChain`, testlerde sahte uygulamalar kullanılır.
#[async_trait]
pub trait Chain: Send + Sync {
    /// Bağlı olunan zincirin kimliği.
    async fn chain_id(&self) -> Result<u64, BundlerError>;
    /// EntryPoint.getNonce(sender, key)
    async fn entry_point_nonce(&self, sender: Address, key: U256) -> Result<U256, BundlerError>;
    /// Adresin yerel bakiyesi (wei).
    async fn balance(&self, address: Address) -> Result<U256, BundlerError>;
    /// Adresteki kod boyutu (bayt); 0 ise hesap sözleşme değildir.
    async fn code_size(&self, address: Address) -> Result<usize, BundlerError>;
    /// Güncel base fee ve öncelik ücreti.
    async fn fee_data(&self) -> Result<FeeData, BundlerError>;
    /// EntryPoint.simulateValidation (her zaman ValidationResult ile revert eder); revert verisini çözüp döndürür.
    async fn simulate_validation(
        &self,
        op: &UserOperation,
    ) -> Result<SimulationOutcome, BundlerError>;
    /// handleOps için gaz tahmini (eth_estimateGas). FailedOp revert'ü `Err(RejectedByEntryPoint("AAxx ...", op_index))` olarak
    /// değil `FailedOp` bilgisiyle dönmelidir: bkz. `HandleOpsFailure`.
    async fn estimate_handle_ops(
        &self,
        from: Address,
        ops: &[UserOperation],
        beneficiary: Address,
    ) -> Result<u64, HandleOpsFailure>;
    /// handleOps işlemini `from` cüzdanıyla imzalayıp gönderir.
    async fn send_handle_ops(
        &self,
        from: Address,
        ops: &[UserOperation],
        beneficiary: Address,
        gas_limit: u64,
        max_fee_per_gas: U256,
        max_priority_fee_per_gas: U256,
    ) -> Result<B256, BundlerError>;
    /// Henüz madenlenmediyse None.
    async fn receipt(&self, tx_hash: B256) -> Result<Option<TxReceiptInfo>, BundlerError>;
    /// Madenlenmiş bir handleOps işlemindeki her UserOperation'ın kendi sonucu (UserOperationEvent günlüklerinden).
    /// Boş dönmesi "bilinmiyor" demektir; çağıran tx düzeyi sonuca düşer. Varsayılan: bilinmiyor.
    async fn user_op_results(&self, _tx_hash: B256) -> Result<Vec<UserOpResult>, BundlerError> {
        Ok(Vec::new())
    }
    /// Bundler cüzdan adresleri.
    fn wallet_addresses(&self) -> Vec<Address>;
}

/// handleOps simülasyon/tahmin başarısızlığı.
#[derive(Debug, Clone, PartialEq)]
pub enum HandleOpsFailure {
    /// EntryPoint FailedOp(opIndex, reason) ile geri aldı: bu işlem çıkarılıp tekrar denenmeli.
    FailedOp {
        /// Başarısız işlemin paket içindeki sırası.
        op_index: usize,
        /// EntryPoint'in verdiği red nedeni.
        reason: String,
    },
    /// Başka bir hata (ağ, bakiye, vb.)
    Other(String),
}

/// Kullanılmayan yer tutucu (`Bytes` içe aktarımının uyarı vermemesi için).
pub fn _unused(_: Bytes) {}
