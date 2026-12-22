//! Entegrasyon testleri için ortak yardımcılar: bellek içi `SahteZincir` ve tam yığın kurulumu.
#![allow(dead_code)]

use alloy_primitives::{Address, B256, Bytes, U256, keccak256};
use async_trait::async_trait;
use paketci::abi;
use paketci::bundler::{Bundler, BundlerConfig};
use paketci::chain::{Chain, HandleOpsFailure};
use paketci::error::BundlerError;
use paketci::mempool::{Mempool, OpStore, PoolConfig};
use paketci::rpc::{RpcState, handle_rpc};
use paketci::types::*;
use paketci::validation::{ValidationConfig, Validator};
use paketci::wallets::{WalletConfig, WalletPool};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

pub const ENTRY_POINT: Address = Address::new([
    0x5f, 0xf1, 0x37, 0xd4, 0xb0, 0xfd, 0xcd, 0x49, 0xdc, 0xa3, 0x0c, 0x7c, 0xf5, 0x7e, 0x57, 0x8a,
    0x02, 0x6d, 0x27, 0x89,
]);
pub const CHAIN_ID: u64 = 1337;
/// Testlerde kullanılan sabit "şimdi" (unix saniye).
pub const NOW: u64 = 1_700_000_000;
pub const GWEI: u64 = 1_000_000_000;

/// Zincire gönderilen tek bir handleOps çağrısının kaydı.
#[derive(Debug, Clone)]
pub struct GonderilenCagri {
    pub from: Address,
    pub ops: Vec<UserOperation>,
    pub beneficiary: Address,
    pub tx_hash: B256,
}

#[derive(Default)]
struct Ic {
    /// (sender, key) -> zincirdeki dizi numarası
    nonces: HashMap<(Address, U256), u64>,
    bakiyeler: HashMap<Address, U256>,
    kod_boyutlari: HashMap<Address, usize>,
    sim_ozel: HashMap<Address, SimulationOutcome>,
    /// estimate_handle_ops'ta FailedOp üreten göndericiler
    hatali_gondericiler: HashSet<Address>,
    gonderilenler: Vec<GonderilenCagri>,
    makbuzlar: HashMap<B256, TxReceiptInfo>,
    /// true ise gönderilen tx hemen madenlenir
    oto_maden: bool,
    bekleyen: Vec<B256>,
    sayac: u64,
    estimate_sayisi: usize,
}

/// Bellek içi sahte zincir: nonce'lar, bakiyeler, kod boyutları, simülasyon, gönderilen çağrılar, makbuz.
pub struct SahteZincir {
    ic: Mutex<Ic>,
    pub cuzdanlar: Vec<Address>,
    pub base_fee: U256,
}

impl SahteZincir {
    pub fn yeni(cuzdan_sayisi: u8) -> Arc<Self> {
        let cuzdanlar: Vec<Address> = (1..=cuzdan_sayisi)
            .map(|i| Address::repeat_byte(0xb0 + i))
            .collect();
        let mut ic = Ic {
            oto_maden: true,
            ..Default::default()
        };
        for c in &cuzdanlar {
            ic.bakiyeler.insert(
                *c,
                U256::from(100u64) * U256::from(10u64).pow(U256::from(18u64)),
            );
        }
        Arc::new(Self {
            ic: Mutex::new(ic),
            cuzdanlar,
            base_fee: U256::from(GWEI),
        })
    }

    pub fn set_sim(&self, sender: Address, sim: SimulationOutcome) {
        self.ic.lock().unwrap().sim_ozel.insert(sender, sim);
    }
    pub fn hatali_gonderici_ekle(&self, sender: Address) {
        self.ic.lock().unwrap().hatali_gondericiler.insert(sender);
    }
    pub fn set_nonce(&self, sender: Address, key: U256, seq: u64) {
        self.ic.lock().unwrap().nonces.insert((sender, key), seq);
    }
    pub fn set_kod_boyutu(&self, a: Address, n: usize) {
        self.ic.lock().unwrap().kod_boyutlari.insert(a, n);
    }
    pub fn set_oto_maden(&self, v: bool) {
        self.ic.lock().unwrap().oto_maden = v;
    }
    pub fn gonderilenler(&self) -> Vec<GonderilenCagri> {
        self.ic.lock().unwrap().gonderilenler.clone()
    }
    pub fn estimate_sayisi(&self) -> usize {
        self.ic.lock().unwrap().estimate_sayisi
    }
    /// Gönderilen tüm UserOperation hash'leri (gönderim sırasıyla).
    pub fn gonderilen_hashler(&self) -> Vec<UserOpHash> {
        self.gonderilenler()
            .iter()
            .flat_map(|c| {
                c.ops
                    .iter()
                    .map(|o| abi::user_op_hash(o, ENTRY_POINT, CHAIN_ID))
            })
            .collect()
    }

    fn maden(ic: &mut Ic, tx: B256) {
        let cagri = ic
            .gonderilenler
            .iter()
            .find(|c| c.tx_hash == tx)
            .cloned()
            .expect("tx kaydı yok");
        for op in &cagri.ops {
            let key = op.nonce >> 64usize;
            *ic.nonces.entry((op.sender, key)).or_insert(0) += 1;
        }
        let blok = ic.makbuzlar.len() as u64 + 1;
        ic.makbuzlar.insert(
            tx,
            TxReceiptInfo {
                tx_hash: tx,
                block_number: blok,
                block_hash: keccak256(blok.to_be_bytes()),
                success: true,
                gas_used: 100_000 * cagri.ops.len() as u64,
                effective_gas_price: U256::from(GWEI),
            },
        );
    }

    /// Bekleyen (otomatik madenlenmemiş) işlemleri madenle.
    pub fn maden_et(&self) {
        let mut ic = self.ic.lock().unwrap();
        let b: Vec<B256> = std::mem::take(&mut ic.bekleyen);
        for tx in b {
            Self::maden(&mut ic, tx);
        }
    }
}

#[async_trait]
impl Chain for SahteZincir {
    async fn chain_id(&self) -> Result<u64, BundlerError> {
        Ok(CHAIN_ID)
    }
    async fn entry_point_nonce(&self, sender: Address, key: U256) -> Result<U256, BundlerError> {
        let seq = self
            .ic
            .lock()
            .unwrap()
            .nonces
            .get(&(sender, key))
            .copied()
            .unwrap_or(0);
        // EntryPoint.getNonce: (key << 64) | seq
        Ok((key << 64usize) | U256::from(seq))
    }
    async fn balance(&self, address: Address) -> Result<U256, BundlerError> {
        Ok(self
            .ic
            .lock()
            .unwrap()
            .bakiyeler
            .get(&address)
            .copied()
            .unwrap_or(U256::from(10u64).pow(U256::from(20u64))))
    }
    async fn code_size(&self, address: Address) -> Result<usize, BundlerError> {
        Ok(self
            .ic
            .lock()
            .unwrap()
            .kod_boyutlari
            .get(&address)
            .copied()
            .unwrap_or(100))
    }
    async fn fee_data(&self) -> Result<FeeData, BundlerError> {
        Ok(FeeData {
            base_fee: self.base_fee,
            max_priority_fee: U256::from(GWEI),
        })
    }
    async fn simulate_validation(
        &self,
        op: &UserOperation,
    ) -> Result<SimulationOutcome, BundlerError> {
        let ic = self.ic.lock().unwrap();
        Ok(ic
            .sim_ozel
            .get(&op.sender)
            .cloned()
            .unwrap_or(SimulationOutcome {
                pre_op_gas: U256::from(50_000u64),
                prefund: U256::from(1_000_000u64),
                sig_failed: false,
                valid_after: 0,
                valid_until: 0,
            }))
    }
    async fn estimate_handle_ops(
        &self,
        _from: Address,
        ops: &[UserOperation],
        _b: Address,
    ) -> Result<u64, HandleOpsFailure> {
        let mut ic = self.ic.lock().unwrap();
        ic.estimate_sayisi += 1;
        // Paket içindeki beklenen nonce'ları gerçek EntryPoint gibi sırayla denetle.
        let mut beklenen: HashMap<(Address, U256), u64> = HashMap::new();
        for (i, op) in ops.iter().enumerate() {
            if ic.hatali_gondericiler.contains(&op.sender) {
                return Err(HandleOpsFailure::FailedOp {
                    op_index: i,
                    reason: "AA23 reverted (or OOG)".into(),
                });
            }
            let key = op.nonce >> 64usize;
            let seq: u64 = (op.nonce & U256::from(u64::MAX)).to::<u64>();
            let bek = *beklenen
                .entry((op.sender, key))
                .or_insert_with(|| ic.nonces.get(&(op.sender, key)).copied().unwrap_or(0));
            if seq != bek {
                return Err(HandleOpsFailure::FailedOp {
                    op_index: i,
                    reason: "AA25 invalid account nonce".into(),
                });
            }
            beklenen.insert((op.sender, key), bek + 1);
        }
        Ok(100_000 * ops.len() as u64 + 50_000)
    }
    async fn send_handle_ops(
        &self,
        from: Address,
        ops: &[UserOperation],
        beneficiary: Address,
        _gas_limit: u64,
        _max_fee: U256,
        _max_prio: U256,
    ) -> Result<B256, BundlerError> {
        let mut ic = self.ic.lock().unwrap();
        ic.sayac += 1;
        let tx_hash = keccak256((ic.sayac, from).abi_hash_input());
        ic.gonderilenler.push(GonderilenCagri {
            from,
            ops: ops.to_vec(),
            beneficiary,
            tx_hash,
        });
        if ic.oto_maden {
            Self::maden(&mut ic, tx_hash);
        } else {
            ic.bekleyen.push(tx_hash);
        }
        Ok(tx_hash)
    }
    async fn receipt(&self, tx_hash: B256) -> Result<Option<TxReceiptInfo>, BundlerError> {
        Ok(self.ic.lock().unwrap().makbuzlar.get(&tx_hash).cloned())
    }
    fn wallet_addresses(&self) -> Vec<Address> {
        self.cuzdanlar.clone()
    }
}

/// (sayaç, adres) çiftinden basit bir bayt dizisi (tx hash üretmek için).
trait HashGirdisi {
    fn abi_hash_input(&self) -> Vec<u8>;
}
impl HashGirdisi for (u64, Address) {
    fn abi_hash_input(&self) -> Vec<u8> {
        let mut v = self.0.to_be_bytes().to_vec();
        v.extend_from_slice(self.1.as_slice());
        v
    }
}

/// Tüm modülleri birleştiren test ortamı.
pub struct Ortam {
    pub zincir: Arc<SahteZincir>,
    pub havuz: Arc<Mempool>,
    pub depo: Arc<OpStore>,
    pub cuzdanlar: Arc<WalletPool>,
    pub bundler: Arc<Bundler>,
    pub state: RpcState,
}

pub struct OrtamAyar {
    pub pool: PoolConfig,
    pub max_bundle_size: usize,
    pub cuzdan_sayisi: u8,
    pub rate_limit: u32,
}
impl Default for OrtamAyar {
    fn default() -> Self {
        Self {
            pool: PoolConfig::default(),
            max_bundle_size: 10,
            cuzdan_sayisi: 2,
            rate_limit: 1_000_000,
        }
    }
}

impl Ortam {
    pub fn kur() -> Self {
        Self::kur_ile(OrtamAyar::default())
    }
    pub fn kur_ile(a: OrtamAyar) -> Self {
        let zincir = SahteZincir::yeni(a.cuzdan_sayisi);
        let havuz = Arc::new(Mempool::new(a.pool));
        let depo = Arc::new(OpStore::new(10_000));
        let cuzdanlar = Arc::new(WalletPool::new(
            zincir.wallet_addresses(),
            WalletConfig::default(),
        ));
        let zincir_dyn: Arc<dyn Chain> = zincir.clone();
        let validator = Arc::new(Validator::new(
            zincir_dyn.clone(),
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
        let bundler = Arc::new(Bundler::new(
            zincir_dyn.clone(),
            havuz.clone(),
            depo.clone(),
            cuzdanlar.clone(),
            BundlerConfig {
                entry_point: ENTRY_POINT,
                beneficiary: Address::repeat_byte(0xbe),
                max_bundle_size: a.max_bundle_size,
                max_bundle_gas: 12_000_000,
                interval_ms: 50,
                max_failed_op_rounds: 5,
                receipt_timeout_secs: 5,
                gas_buffer_percent: 10,
            },
        ));
        let state = RpcState {
            chain: zincir_dyn,
            pool: havuz.clone(),
            store: depo.clone(),
            validator,
            entry_point: ENTRY_POINT,
            chain_id: CHAIN_ID,
            cors_origin: "*".into(),
            rate_limit_per_min: a.rate_limit,
        };
        Self {
            zincir,
            havuz,
            depo,
            cuzdanlar,
            bundler,
            state,
        }
    }

    /// handle_rpc üzerinden tek çağrı; tam JSON-RPC yanıtını döndürür.
    pub async fn rpc(&self, method: &str, params: Value) -> Value {
        handle_rpc(
            &self.state,
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}),
            NOW,
        )
        .await
    }
    pub async fn rpc_at(&self, method: &str, params: Value, now: u64) -> Value {
        handle_rpc(
            &self.state,
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":params}),
            now,
        )
        .await
    }
    /// eth_sendUserOperation; başarıda hash'i, hatada tüm yanıtı Err ile döndürür.
    pub async fn gonder(&self, op: &UserOperation) -> Result<UserOpHash, Value> {
        let r = self
            .rpc("eth_sendUserOperation", json!([op, ENTRY_POINT]))
            .await;
        match r.get("result").and_then(|v| v.as_str()) {
            Some(s) => Ok(s.parse().expect("hash çözülemedi")),
            None => Err(r),
        }
    }
}

/// Gönderen adresi: indeksten türetilir (sıfır adres olmaz).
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

pub fn op_basit(sender: Address, nonce: u64) -> UserOperation {
    op_yap(sender, nonce, 2 * GWEI, GWEI)
}

pub fn hash_of(op: &UserOperation) -> UserOpHash {
    abi::user_op_hash(op, ENTRY_POINT, CHAIN_ID)
}

pub fn hata_kodu(yanit: &Value) -> Option<i64> {
    yanit
        .get("error")
        .and_then(|e| e.get("code"))
        .and_then(|c| c.as_i64())
}
