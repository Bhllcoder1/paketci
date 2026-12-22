use alloy_primitives::{Address, B256, Bytes, U256};
use serde::{Deserialize, Serialize};

/// ERC-4337 v0.6 UserOperation (JSON-RPC biçimi: camelCase, hex nicelikler).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UserOperation {
    /// Gönderen akıllı hesap adresi.
    pub sender: Address,
    /// Hesap nonce'u.
    pub nonce: U256,
    /// Hesap henüz yoksa fabrika + çağrı verisi.
    pub init_code: Bytes,
    /// Hesapta yürütülecek çağrı verisi.
    pub call_data: Bytes,
    /// Çağrı gaz limiti.
    pub call_gas_limit: U256,
    /// Doğrulama gaz limiti.
    pub verification_gas_limit: U256,
    /// preVerificationGas.
    pub pre_verification_gas: U256,
    /// maxFeePerGas.
    pub max_fee_per_gas: U256,
    /// maxPriorityFeePerGas.
    pub max_priority_fee_per_gas: U256,
    /// Paymaster adresi ve verisi (boş olabilir).
    pub paymaster_and_data: Bytes,
    /// Hesap imzası.
    pub signature: Bytes,
}

/// UserOperation hash'i.
pub type UserOpHash = B256;

/// Ağ ücret verisi (wei).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeeData {
    /// Güncel base fee.
    pub base_fee: U256,
    /// Önerilen öncelik ücreti.
    pub max_priority_fee: U256,
}

/// EntryPoint.simulateValidation'ın ValidationResult çıktısından türetilen sonuç.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulationOutcome {
    /// Doğrulama öncesi gaz kullanımı.
    pub pre_op_gas: U256,
    /// Ön ödeme (prefund) tutarı.
    pub prefund: U256,
    /// İmza doğrulaması başarısız oldu mu?
    pub sig_failed: bool,
    /// 0 = sınır yok
    pub valid_after: u64,
    /// 0 = süresiz
    pub valid_until: u64,
}

/// handleOps işleminin zincirdeki sonucu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TxReceiptInfo {
    /// Paket işleminin hash'i.
    pub tx_hash: B256,
    /// İşlemin dahil olduğu blok numarası.
    pub block_number: u64,
    /// İşlemin dahil olduğu blok hash'i.
    pub block_hash: B256,
    /// handleOps çağrısı başarılı mı?
    pub success: bool,
    /// Kullanılan gaz.
    pub gas_used: u64,
    /// Etkin gaz fiyatı.
    pub effective_gas_price: U256,
}

/// Bir UserOperation'ın yaşam döngüsü.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpStatus {
    /// Havuzda bekliyor.
    Pending,
    /// Zincire gönderildi.
    Submitted {
        /// Gönderim işleminin hash'i.
        tx_hash: B256,
    },
    /// Bir bloğa dahil edildi.
    Included {
        /// Paket işleminin hash'i.
        tx_hash: B256,
        /// Blok numarası.
        block_number: u64,
        /// Blok hash'i.
        block_hash: B256,
        /// İşlem başarılı mı?
        success: bool,
        /// Gerçekte kullanılan gaz.
        actual_gas_used: U256,
        /// Gerçekte ödenen maliyet.
        actual_gas_cost: U256,
    },
    /// Elendi.
    Dropped {
        /// Elenme nedeni.
        reason: String,
    },
}

/// handleOps içindeki TEK bir UserOperation'ın zincirdeki sonucu (EntryPoint `UserOperationEvent`'inden).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserOpResult {
    pub user_op_hash: B256,
    pub sender: Address,
    pub nonce: U256,
    /// İç çağrının başarısı (tx durumundan bağımsız).
    pub success: bool,
    pub actual_gas_cost: U256,
    pub actual_gas_used: U256,
}
