//! UserOperation doğrulama: durumsuz kurallar + zincir üzerinde simülasyon. (AJAN B)
use crate::abi;
use crate::chain::Chain;
use crate::error::BundlerError;
use crate::types::*;
use alloy_primitives::{Address, U256};
use std::{collections::HashSet, sync::Arc};

#[derive(Debug, Clone)]
/// Doğrulama sınırları ve bağlam.
pub struct ValidationConfig {
    /// Hedef EntryPoint adresi.
    pub entry_point: Address,
    /// Zincir kimliği.
    pub chain_id: u64,
    /// İşlem başına en fazla doğrulama gazı.
    pub max_verification_gas: U256,
    /// Paket başına en fazla toplam gaz.
    pub max_bundle_gas: U256,
    /// En fazla çağrı verisi boyutu (bayt).
    pub max_calldata_bytes: usize,
    /// Yasaklı adresler.
    pub banned_addresses: HashSet<Address>,
    /// valid_until bu kadar saniyeden yakınsa reddedilir (ShortDeadline). Varsayılan 30.
    pub min_validity_secs: u64,
}

#[derive(Debug, Clone, PartialEq)]
/// Başarılı doğrulamanın çıktısı.
pub struct Validated {
    /// İşlemin hash'i.
    pub hash: UserOpHash,
    /// Geçerlilik bitiş zamanı (0 = süresiz).
    pub valid_until: u64,
    /// Gereken ön ödeme tutarı.
    pub prefund: U256,
}

/// preVerificationGas için makul üst sınır.
pub const MAX_PRE_VERIFICATION_GAS: u64 = 5_000_000;
/// İmza alanı için üst sınır (bayt).
pub const MAX_SIGNATURE_BYTES: usize = 4096;
/// `initCode` için üst sınır (bayt): EIP-170 sözleşme kodu sınırı (24_576).
pub const MAX_INIT_CODE_BYTES: usize = 24_576;
/// `paymasterAndData` için üst sınır (bayt).
pub const MAX_PAYMASTER_AND_DATA_BYTES: usize = 24_576;
/// `maxFeePerGas`, güncel baseFee'nin bu böleninin altındaysa (yani < baseFee/2) işlem
/// yakın gelecekte paketlenemez sayılır ve reddedilir.
pub const MIN_FEE_BASE_FEE_DIVISOR: u64 = 2;
/// valid_after bu kadar saniyeden fazla ilerideyse işlem reddedilir.
pub const MAX_VALID_AFTER_AHEAD_SECS: u64 = 30;

fn gecersiz(msg: impl Into<String>) -> BundlerError {
    BundlerError::InvalidParams(msg.into())
}

/// UserOperation doğrulayıcısı.
pub struct Validator {
    chain: Arc<dyn Chain>,
    cfg: ValidationConfig,
}
impl Validator {
    /// Yeni bir doğrulayıcı oluşturur.
    pub fn new(chain: Arc<dyn Chain>, cfg: ValidationConfig) -> Self {
        Self { chain, cfg }
    }

    /// Zincire gitmeden: gaz sınırları, boyutlar, ücret ilişkileri (maxPriority <= maxFee), initCode/paymasterAndData biçimi.
    pub fn check_stateless(&self, op: &UserOperation) -> Result<(), BundlerError> {
        let cfg = &self.cfg;
        if op.sender == Address::ZERO {
            return Err(gecersiz("sender must not be the zero address"));
        }
        if op.verification_gas_limit > cfg.max_verification_gas {
            return Err(gecersiz(format!(
                "verificationGasLimit {} exceeds maximum {}",
                op.verification_gas_limit, cfg.max_verification_gas
            )));
        }
        let toplam = op
            .call_gas_limit
            .saturating_add(op.verification_gas_limit)
            .saturating_add(op.pre_verification_gas);
        if toplam > cfg.max_bundle_gas {
            return Err(gecersiz(format!(
                "total gas {} exceeds maximum {}",
                toplam, cfg.max_bundle_gas
            )));
        }
        if op.call_data.len() > cfg.max_calldata_bytes {
            return Err(gecersiz(format!(
                "callData too large: {} bytes (max {})",
                op.call_data.len(),
                cfg.max_calldata_bytes
            )));
        }
        if op.max_priority_fee_per_gas > op.max_fee_per_gas {
            return Err(gecersiz(
                "maxPriorityFeePerGas must not exceed maxFeePerGas",
            ));
        }
        if op.pre_verification_gas.is_zero() {
            return Err(gecersiz("preVerificationGas must be greater than zero"));
        }
        if op.pre_verification_gas > U256::from(MAX_PRE_VERIFICATION_GAS) {
            return Err(gecersiz(format!(
                "preVerificationGas {} exceeds maximum {}",
                op.pre_verification_gas, MAX_PRE_VERIFICATION_GAS
            )));
        }
        if !op.init_code.is_empty() && op.init_code.len() < 20 {
            return Err(gecersiz(
                "initCode must be empty or at least 20 bytes (factory address)",
            ));
        }
        if op.init_code.len() > MAX_INIT_CODE_BYTES {
            return Err(gecersiz(format!(
                "initCode too large: {} bytes (max {})",
                op.init_code.len(),
                MAX_INIT_CODE_BYTES
            )));
        }
        if op.paymaster_and_data.len() > MAX_PAYMASTER_AND_DATA_BYTES {
            return Err(gecersiz(format!(
                "paymasterAndData too large: {} bytes (max {})",
                op.paymaster_and_data.len(),
                MAX_PAYMASTER_AND_DATA_BYTES
            )));
        }
        if op.max_fee_per_gas.is_zero() && op.max_priority_fee_per_gas.is_zero() {
            return Err(gecersiz(
                "maxFeePerGas and maxPriorityFeePerGas must not both be zero",
            ));
        }
        if !op.paymaster_and_data.is_empty() && op.paymaster_and_data.len() < 20 {
            return Err(gecersiz(
                "paymasterAndData must be empty or at least 20 bytes (paymaster address)",
            ));
        }
        if op.signature.len() > MAX_SIGNATURE_BYTES {
            return Err(gecersiz(format!(
                "signature too large: {} bytes (max {})",
                op.signature.len(),
                MAX_SIGNATURE_BYTES
            )));
        }
        // Yasaklı adresler: sender, factory, paymaster.
        if cfg.banned_addresses.contains(&op.sender) {
            return Err(gecersiz(format!("sender {} is banned", op.sender)));
        }
        if op.init_code.len() >= 20 {
            let factory = Address::from_slice(&op.init_code[..20]);
            if cfg.banned_addresses.contains(&factory) {
                return Err(gecersiz(format!("factory {} is banned", factory)));
            }
        }
        if op.paymaster_and_data.len() >= 20 {
            let paymaster = Address::from_slice(&op.paymaster_and_data[..20]);
            if cfg.banned_addresses.contains(&paymaster) {
                return Err(gecersiz(format!("paymaster {} is banned", paymaster)));
            }
        }
        Ok(())
    }

    /// Tam doğrulama: durumsuz + nonce ≥ zincirdeki + sender kodu/initCode + simulate_validation + imza + zaman aralığı.
    /// `now` unix saniye (test edilebilirlik için dışarıdan).
    pub async fn validate(&self, op: &UserOperation, now: u64) -> Result<Validated, BundlerError> {
        self.check_stateless(op)?;
        // Ücret tabanı: maxFeePerGas < baseFee/2 olan işlem yakın gelecekte paketlenemez; havuzu şişirmesin.
        // fee_data hatası yutulmaz, çağırana iletilir.
        let ucret = self.chain.fee_data().await?;
        if op.max_fee_per_gas < ucret.base_fee / U256::from(MIN_FEE_BASE_FEE_DIVISOR) {
            return Err(gecersiz("maxFeePerGas too low"));
        }
        let hash = abi::user_op_hash(op, self.cfg.entry_point, self.cfg.chain_id);

        // Nonce: anahtar = üst 192 bit, dizi = alt 64 bit.
        let alt64 = U256::from(u64::MAX);
        let key = op.nonce >> 64usize;
        let dizi = op.nonce & alt64;
        let zincir_dizi = self.chain.entry_point_nonce(op.sender, key).await? & alt64;
        if dizi < zincir_dizi {
            return Err(gecersiz("nonce too low"));
        }

        // Sender kodu <-> initCode tutarlılığı.
        let kod = self.chain.code_size(op.sender).await?;
        if kod == 0 && op.init_code.is_empty() {
            return Err(gecersiz("sender has no code and initCode is empty"));
        }
        if kod != 0 && !op.init_code.is_empty() {
            return Err(gecersiz(
                "sender already deployed but initCode is not empty",
            ));
        }

        let sonuc = self.chain.simulate_validation(op).await?;
        if sonuc.sig_failed {
            return Err(BundlerError::InvalidSignature);
        }
        if sonuc.valid_until != 0
            && sonuc.valid_until <= now.saturating_add(self.cfg.min_validity_secs)
        {
            return Err(BundlerError::ShortDeadline);
        }
        if sonuc.valid_after > now.saturating_add(MAX_VALID_AFTER_AHEAD_SECS) {
            return Err(gecersiz(format!(
                "validAfter {} is too far in the future",
                sonuc.valid_after
            )));
        }
        Ok(Validated {
            hash,
            valid_until: sonuc.valid_until,
            prefund: sonuc.prefund,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::HandleOpsFailure;
    use alloy_primitives::{B256, Bytes};
    use async_trait::async_trait;

    struct MockChain {
        nonce: U256,
        /// `nonce` yalnızca bu anahtar sorulunca döner
        anahtar: U256,
        code_size: usize,
        sim: Result<SimulationOutcome, BundlerError>,
        base_fee: U256,
        fee_hata: bool,
    }
    impl MockChain {
        fn iyi() -> Self {
            Self {
                base_fee: U256::ZERO,
                fee_hata: false,
                nonce: U256::ZERO,
                anahtar: U256::ZERO,
                code_size: 100,
                sim: Ok(SimulationOutcome {
                    pre_op_gas: U256::from(50_000u64),
                    prefund: U256::from(777u64),
                    sig_failed: false,
                    valid_after: 0,
                    valid_until: 0,
                }),
            }
        }
    }
    #[async_trait]
    impl Chain for MockChain {
        async fn chain_id(&self) -> Result<u64, BundlerError> {
            Ok(1)
        }
        async fn entry_point_nonce(&self, _s: Address, k: U256) -> Result<U256, BundlerError> {
            Ok(if k == self.anahtar {
                self.nonce
            } else {
                U256::ZERO
            })
        }
        async fn balance(&self, _a: Address) -> Result<U256, BundlerError> {
            Ok(U256::ZERO)
        }
        async fn code_size(&self, _a: Address) -> Result<usize, BundlerError> {
            Ok(self.code_size)
        }
        async fn fee_data(&self) -> Result<FeeData, BundlerError> {
            if self.fee_hata {
                return Err(BundlerError::Internal("fee_data down".into()));
            }
            Ok(FeeData {
                base_fee: self.base_fee,
                max_priority_fee: U256::ZERO,
            })
        }
        async fn simulate_validation(
            &self,
            _op: &UserOperation,
        ) -> Result<SimulationOutcome, BundlerError> {
            self.sim.clone()
        }
        async fn estimate_handle_ops(
            &self,
            _f: Address,
            _o: &[UserOperation],
            _b: Address,
        ) -> Result<u64, HandleOpsFailure> {
            Ok(0)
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
            vec![]
        }
    }

    fn cfg() -> ValidationConfig {
        ValidationConfig {
            entry_point: Address::repeat_byte(0xee),
            chain_id: 1,
            max_verification_gas: U256::from(1_000_000u64),
            max_bundle_gas: U256::from(5_000_000u64),
            max_calldata_bytes: 1000,
            banned_addresses: HashSet::new(),
            min_validity_secs: 30,
        }
    }
    fn op() -> UserOperation {
        UserOperation {
            sender: Address::repeat_byte(0x11),
            nonce: U256::from(5u64),
            init_code: Bytes::new(),
            call_data: Bytes::from(vec![1, 2, 3]),
            call_gas_limit: U256::from(100_000u64),
            verification_gas_limit: U256::from(200_000u64),
            pre_verification_gas: U256::from(50_000u64),
            max_fee_per_gas: U256::from(100u64),
            max_priority_fee_per_gas: U256::from(10u64),
            paymaster_and_data: Bytes::new(),
            signature: Bytes::from(vec![0u8; 65]),
        }
    }
    fn dogrulayici(c: MockChain, cfg: ValidationConfig) -> Validator {
        Validator::new(Arc::new(c), cfg)
    }
    fn hata_mesaji(r: Result<(), BundlerError>) -> String {
        match r {
            Err(BundlerError::InvalidParams(m)) => m,
            other => panic!("InvalidParams bekleniyordu, gelen: {other:?}"),
        }
    }

    #[test]
    fn durumsuz_basarili() {
        assert!(
            dogrulayici(MockChain::iyi(), cfg())
                .check_stateless(&op())
                .is_ok()
        );
    }

    #[test]
    fn durumsuz_sifir_sender() {
        let mut o = op();
        o.sender = Address::ZERO;
        assert!(
            hata_mesaji(dogrulayici(MockChain::iyi(), cfg()).check_stateless(&o)).contains("zero")
        );
    }

    #[test]
    fn durumsuz_dogrulama_gazi_asimi() {
        let mut o = op();
        o.verification_gas_limit = U256::from(1_000_001u64);
        assert!(
            hata_mesaji(dogrulayici(MockChain::iyi(), cfg()).check_stateless(&o))
                .contains("verificationGasLimit")
        );
        o.verification_gas_limit = U256::from(1_000_000u64); // sınırda kabul
        assert!(
            dogrulayici(MockChain::iyi(), cfg())
                .check_stateless(&o)
                .is_ok()
        );
    }

    #[test]
    fn durumsuz_toplam_gaz_asimi() {
        let mut o = op();
        o.call_gas_limit = U256::from(4_800_000u64);
        assert!(
            hata_mesaji(dogrulayici(MockChain::iyi(), cfg()).check_stateless(&o))
                .contains("total gas")
        );
    }

    #[test]
    fn durumsuz_calldata_buyuk() {
        let mut o = op();
        o.call_data = Bytes::from(vec![0u8; 1001]);
        assert!(
            hata_mesaji(dogrulayici(MockChain::iyi(), cfg()).check_stateless(&o))
                .contains("callData")
        );
        o.call_data = Bytes::from(vec![0u8; 1000]);
        assert!(
            dogrulayici(MockChain::iyi(), cfg())
                .check_stateless(&o)
                .is_ok()
        );
    }

    #[test]
    fn durumsuz_oncelik_ucreti_fazla() {
        let mut o = op();
        o.max_priority_fee_per_gas = U256::from(101u64);
        assert!(
            hata_mesaji(dogrulayici(MockChain::iyi(), cfg()).check_stateless(&o))
                .contains("maxPriorityFeePerGas")
        );
    }

    #[test]
    fn durumsuz_pre_verification_gas() {
        let mut c = cfg();
        c.max_bundle_gas = U256::from(100_000_000u64);
        let v = dogrulayici(MockChain::iyi(), c);
        let mut o = op();
        o.pre_verification_gas = U256::ZERO;
        assert!(hata_mesaji(v.check_stateless(&o)).contains("preVerificationGas"));
        o.pre_verification_gas = U256::from(MAX_PRE_VERIFICATION_GAS + 1);
        assert!(hata_mesaji(v.check_stateless(&o)).contains("preVerificationGas"));
    }

    #[test]
    fn durumsuz_init_code_ve_paymaster_bicimi() {
        let v = dogrulayici(MockChain::iyi(), cfg());
        let mut o = op();
        o.init_code = Bytes::from(vec![1u8; 19]);
        assert!(hata_mesaji(v.check_stateless(&o)).contains("initCode"));
        o.init_code = Bytes::from(vec![1u8; 20]);
        assert!(v.check_stateless(&o).is_ok());
        o.paymaster_and_data = Bytes::from(vec![1u8; 19]);
        assert!(hata_mesaji(v.check_stateless(&o)).contains("paymasterAndData"));
        o.paymaster_and_data = Bytes::from(vec![1u8; 20]);
        assert!(v.check_stateless(&o).is_ok());
    }

    #[test]
    fn durumsuz_imza_buyuk() {
        let v = dogrulayici(MockChain::iyi(), cfg());
        let mut o = op();
        o.signature = Bytes::from(vec![0u8; 4097]);
        assert!(hata_mesaji(v.check_stateless(&o)).contains("signature"));
        o.signature = Bytes::from(vec![0u8; 4096]);
        assert!(v.check_stateless(&o).is_ok());
    }

    #[test]
    fn durumsuz_yasakli_adresler() {
        let yasakli = Address::repeat_byte(0xbb);
        let mut c = cfg();
        c.banned_addresses.insert(yasakli);
        c.banned_addresses.insert(Address::repeat_byte(0x11));
        let v = dogrulayici(MockChain::iyi(), c);
        // sender yasaklı
        assert!(hata_mesaji(v.check_stateless(&op())).contains("sender"));
        // factory yasaklı
        let mut o = op();
        o.sender = Address::repeat_byte(0x22);
        let mut ic = yasakli.to_vec();
        ic.extend_from_slice(&[9, 9]);
        o.init_code = Bytes::from(ic);
        assert!(hata_mesaji(v.check_stateless(&o)).contains("factory"));
        // paymaster yasaklı
        let mut o = op();
        o.sender = Address::repeat_byte(0x22);
        o.paymaster_and_data = Bytes::from(yasakli.to_vec());
        assert!(hata_mesaji(v.check_stateless(&o)).contains("paymaster"));
        // yasaksız kabul
        let mut o = op();
        o.sender = Address::repeat_byte(0x22);
        assert!(v.check_stateless(&o).is_ok());
    }

    // ---- validate: abi::user_op_hash'e bağlıdır ----

    #[tokio::test]
    async fn validate_basari_yolu() {
        let v = dogrulayici(MockChain::iyi(), cfg());
        let o = op();
        let r = v.validate(&o, 1_000).await.unwrap();
        assert_eq!(r.hash, abi::user_op_hash(&o, cfg().entry_point, 1));
        assert_eq!(r.valid_until, 0);
        assert_eq!(r.prefund, U256::from(777u64));
    }

    #[tokio::test]
    async fn validate_nonce_dusuk() {
        let mut c = MockChain::iyi();
        c.nonce = U256::from(6u64);
        let v = dogrulayici(c, cfg());
        match v.validate(&op(), 1_000).await {
            Err(BundlerError::InvalidParams(m)) => assert!(m.contains("nonce too low")),
            d => panic!("{d:?}"),
        }
    }

    #[tokio::test]
    async fn validate_nonce_esit_ve_anahtar_yoksayilir() {
        // zincirde alt 64 bit = 5, op nonce'u anahtar 7 ile dizi 5 -> kabul
        let mut c = MockChain::iyi();
        c.nonce = U256::from(5u64);
        c.anahtar = U256::from(7u64);
        let v = dogrulayici(c, cfg());
        let mut o = op();
        o.nonce = (U256::from(7u64) << 64usize) | U256::from(5u64);
        assert!(v.validate(&o, 1_000).await.is_ok());
        // dizi 4 < 5 -> red (anahtar büyük olsa da)
        o.nonce = (U256::from(7u64) << 64usize) | U256::from(4u64);
        assert!(matches!(
            v.validate(&o, 1_000).await,
            Err(BundlerError::InvalidParams(_))
        ));
    }

    #[tokio::test]
    async fn validate_sender_kodu_ve_init_code() {
        // kod yok + initCode yok -> red
        let mut c = MockChain::iyi();
        c.code_size = 0;
        let v = dogrulayici(c, cfg());
        assert!(matches!(
            v.validate(&op(), 1_000).await,
            Err(BundlerError::InvalidParams(_))
        ));
        // kod yok + initCode var -> kabul
        let mut o = op();
        o.init_code = Bytes::from(vec![3u8; 24]);
        assert!(v.validate(&o, 1_000).await.is_ok());
        // kod var + initCode var -> red
        let v2 = dogrulayici(MockChain::iyi(), cfg());
        assert!(matches!(
            v2.validate(&o, 1_000).await,
            Err(BundlerError::InvalidParams(_))
        ));
        // kod var + initCode yok -> kabul
        assert!(v2.validate(&op(), 1_000).await.is_ok());
    }

    #[tokio::test]
    async fn validate_simulasyon_hatasi_iletilir() {
        let mut c = MockChain::iyi();
        c.sim = Err(BundlerError::RejectedByEntryPoint("AA23 reverted".into()));
        let v = dogrulayici(c, cfg());
        assert_eq!(
            v.validate(&op(), 1_000).await.unwrap_err(),
            BundlerError::RejectedByEntryPoint("AA23 reverted".into())
        );
    }

    #[tokio::test]
    async fn validate_imza_basarisiz() {
        let mut c = MockChain::iyi();
        c.sim = Ok(SimulationOutcome {
            pre_op_gas: U256::ZERO,
            prefund: U256::ZERO,
            sig_failed: true,
            valid_after: 0,
            valid_until: 0,
        });
        let v = dogrulayici(c, cfg());
        assert_eq!(
            v.validate(&op(), 1_000).await.unwrap_err(),
            BundlerError::InvalidSignature
        );
    }

    #[tokio::test]
    async fn validate_kisa_sure() {
        let sim = |vu| SimulationOutcome {
            pre_op_gas: U256::ZERO,
            prefund: U256::ZERO,
            sig_failed: false,
            valid_after: 0,
            valid_until: vu,
        };
        // valid_until = now + 30 -> reddedilir
        let mut c = MockChain::iyi();
        c.sim = Ok(sim(1_030));
        assert_eq!(
            dogrulayici(c, cfg())
                .validate(&op(), 1_000)
                .await
                .unwrap_err(),
            BundlerError::ShortDeadline
        );
        // now + 31 -> kabul, valid_until iletilir
        let mut c = MockChain::iyi();
        c.sim = Ok(sim(1_031));
        assert_eq!(
            dogrulayici(c, cfg())
                .validate(&op(), 1_000)
                .await
                .unwrap()
                .valid_until,
            1_031
        );
    }

    #[tokio::test]
    async fn validate_valid_after_cok_ileride() {
        let sim = |va| SimulationOutcome {
            pre_op_gas: U256::ZERO,
            prefund: U256::ZERO,
            sig_failed: false,
            valid_after: va,
            valid_until: 0,
        };
        let mut c = MockChain::iyi();
        c.sim = Ok(sim(1_031));
        assert!(matches!(
            dogrulayici(c, cfg()).validate(&op(), 1_000).await,
            Err(BundlerError::InvalidParams(_))
        ));
        let mut c = MockChain::iyi();
        c.sim = Ok(sim(1_030));
        assert!(dogrulayici(c, cfg()).validate(&op(), 1_000).await.is_ok());
    }

    #[tokio::test]
    async fn validate_durumsuz_hata_once_gelir() {
        let mut o = op();
        o.sender = Address::ZERO;
        let v = dogrulayici(MockChain::iyi(), cfg());
        assert!(
            matches!(v.validate(&o, 1_000).await, Err(BundlerError::InvalidParams(m)) if m.contains("zero"))
        );
    }

    #[test]
    fn init_code_ve_paymaster_ust_sinir() {
        let v = dogrulayici(MockChain::iyi(), cfg());
        let mut o = op();
        o.init_code = Bytes::from(vec![1u8; MAX_INIT_CODE_BYTES]);
        assert!(v.check_stateless(&o).is_ok());
        o.init_code = Bytes::from(vec![1u8; MAX_INIT_CODE_BYTES + 1]);
        assert!(hata_mesaji(v.check_stateless(&o)).contains("initCode too large"));
        let mut o = op();
        o.paymaster_and_data = Bytes::from(vec![1u8; MAX_PAYMASTER_AND_DATA_BYTES + 1]);
        assert!(hata_mesaji(v.check_stateless(&o)).contains("paymasterAndData too large"));
    }

    #[test]
    fn sifir_ucret_reddedilir() {
        let v = dogrulayici(MockChain::iyi(), cfg());
        let mut o = op();
        o.max_fee_per_gas = U256::ZERO;
        o.max_priority_fee_per_gas = U256::ZERO;
        assert!(hata_mesaji(v.check_stateless(&o)).contains("both be zero"));
    }

    #[tokio::test]
    async fn max_fee_cok_dusuk_reddedilir() {
        let mut c = MockChain::iyi();
        c.base_fee = U256::from(300u64); // eşik 150
        let v = dogrulayici(c, cfg());
        let mut o = op();
        o.max_fee_per_gas = U256::from(149u64);
        o.max_priority_fee_per_gas = U256::from(1u64);
        match v.validate(&o, 1000).await {
            Err(BundlerError::InvalidParams(m)) => assert_eq!(m, "maxFeePerGas too low"),
            other => panic!("beklenmeyen: {other:?}"),
        }
        o.max_fee_per_gas = U256::from(150u64); // tam sınır kabul
        assert!(v.validate(&o, 1000).await.is_ok());
    }

    #[tokio::test]
    async fn fee_data_hatasi_iletilir() {
        let mut c = MockChain::iyi();
        c.fee_hata = true;
        let v = dogrulayici(c, cfg());
        let r = v.validate(&op(), 1000).await;
        assert!(matches!(r, Err(BundlerError::Internal(_))), "{r:?}");
    }

    #[test]
    fn sinir_degerleri_tam_esitlikte_kabul() {
        let v = |c: ValidationConfig| Validator::new(Arc::new(MockChain::iyi()), c);

        let mut o = op();
        o.verification_gas_limit = U256::from(1_000_000u64);
        assert!(v(cfg()).check_stateless(&o).is_ok());

        let mut o = op();
        let mut c = cfg();
        c.max_bundle_gas = U256::from(350_000u64); // 100k + 200k + 50k
        assert!(v(c).check_stateless(&o).is_ok());

        let mut c = cfg();
        c.max_bundle_gas = U256::from(u64::MAX);
        o.pre_verification_gas = U256::from(MAX_PRE_VERIFICATION_GAS);
        assert!(v(c).check_stateless(&o).is_ok());

        let mut o = op();
        o.paymaster_and_data = vec![7u8; MAX_PAYMASTER_AND_DATA_BYTES].into();
        assert!(v(cfg()).check_stateless(&o).is_ok());
    }

    #[test]
    fn ucretlerden_yalniz_biri_sifir_olabilir() {
        let v = Validator::new(Arc::new(MockChain::iyi()), cfg());
        let mut o = op();
        o.max_priority_fee_per_gas = U256::ZERO;
        assert!(v.check_stateless(&o).is_ok());
    }

    #[tokio::test]
    async fn nonce_anahtari_ust_192_bittir() {
        let mut m = MockChain::iyi();
        m.anahtar = U256::from(3u64);
        m.nonce = U256::from(2u64);
        let v = Validator::new(Arc::new(m), cfg());
        let mut o = op();
        o.nonce = (U256::from(3u64) << 64) | U256::from(1u64);
        let e = v.validate(&o, 1_700_000_000).await.unwrap_err();
        assert!(e.to_string().contains("nonce too low"), "{e}");
    }
}
