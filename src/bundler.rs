//! Paketleme döngüsü: havuzdan seç → gaz tahmin → gönder → makbuz izle → durum güncelle. (AJAN D)
//!
//! Ücret kuralı: `tip = fee_data.max_priority_fee` (ağın önerdiği bahşiş),
//! `max_fee = 2 * base_fee + tip` (base fee'nin art arda iki kez %12,5 artışını karşılar).
//! Gaz limiti: `tahmin * (100 + gas_buffer_percent) / 100`.
use crate::chain::{Chain, HandleOpsFailure};
use crate::error::BundlerError;
use crate::mempool::{Mempool, OpStore, PoolEntry};
use crate::types::*;
use crate::wallets::WalletPool;
use alloy_primitives::{Address, B256, U256};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone)]
/// Bundler çalışma yapılandırması.
pub struct BundlerConfig {
    /// Hedef EntryPoint adresi.
    pub entry_point: Address,
    /// handleOps ücretlerinin gideceği adres.
    pub beneficiary: Address,
    /// Bir pakette en fazla işlem sayısı.
    pub max_bundle_size: usize,
    /// Bir paketin toplam gaz üst sınırı.
    pub max_bundle_gas: u64,
    /// Paketleme turları arası bekleme (milisaniye).
    pub interval_ms: u64,
    /// FailedOp ile çıkarılıp yeniden denenecek en fazla tur
    pub max_failed_op_rounds: usize,
    /// İşlem makbuzu için en fazla bekleme süresi (saniye).
    pub receipt_timeout_secs: u64,
    /// Gaz tahminine eklenecek güvenlik payı (yüzde)
    pub gas_buffer_percent: u64,
}

impl Default for BundlerConfig {
    fn default() -> Self {
        Self {
            entry_point: Address::ZERO,
            beneficiary: Address::ZERO,
            max_bundle_size: 10,
            max_bundle_gas: 15_000_000,
            interval_ms: 1000,
            max_failed_op_rounds: 3,
            receipt_timeout_secs: 120,
            gas_buffer_percent: 10,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
/// Gönderilen bir paketin sonuç raporu.
pub struct BundleReport {
    /// Paket işleminin hash'i.
    pub tx_hash: B256,
    /// Pakete dahil edilen işlemler.
    pub included: Vec<UserOpHash>,
    /// Elenen işlemler ve nedenleri.
    pub dropped: Vec<(UserOpHash, String)>,
    /// Paketi gönderen bundler cüzdanı.
    pub wallet: Address,
}

/// Makbuz sorgu aralığının varsayılanı (ms).
const DEFAULT_POLL_MS: u64 = 1000;

/// Havuzdan işlem alıp paketleyen ve zincire gönderen bundler.
pub struct Bundler {
    chain: Arc<dyn Chain>,
    pool: Arc<Mempool>,
    store: Arc<OpStore>,
    wallets: Arc<WalletPool>,
    cfg: BundlerConfig,
    /// `track` makbuz sorgu aralığı (ms); `with_poll_interval_ms` ile değiştirilir.
    poll_interval_ms: u64,
    /// Gönderilmiş ama henüz izlemesi bitmemiş işlemler (hash -> sender). Bunlar ve aynı gönderenin
    /// sonraki işlemleri (nonce sırası tx madenlenene dek belirsiz) yeniden paketlenmez.
    in_flight: Mutex<HashMap<UserOpHash, Address>>,
    /// Her zincir çağrısı için üst süre; aşılırsa çağrı hata sayılır (RPC askıda kalmasın).
    rpc_timeout: Duration,
    /// Revert eden handleOps sonrası işlem başına yeniden deneme sayacı.
    revert_attempts: Mutex<HashMap<UserOpHash, u32>>,
    /// Revert eden pakette girmemiş bir işlemin en fazla kaç kez yeniden paketleneceği.
    max_revert_retries: u32,
}

/// Zincir çağrıları için varsayılan zaman aşımı (saniye).
const DEFAULT_RPC_TIMEOUT_SECS: u64 = 20;
/// Revert eden handleOps sonrası varsayılan yeniden deneme sınırı.
const DEFAULT_MAX_REVERT_RETRIES: u32 = 3;

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Bundler {
    /// Yeni bir bundler oluşturur.
    pub fn new(
        chain: Arc<dyn Chain>,
        pool: Arc<Mempool>,
        store: Arc<OpStore>,
        wallets: Arc<WalletPool>,
        cfg: BundlerConfig,
    ) -> Self {
        Self {
            chain,
            pool,
            store,
            wallets,
            cfg,
            poll_interval_ms: DEFAULT_POLL_MS,
            in_flight: Mutex::new(HashMap::new()),
            rpc_timeout: Duration::from_secs(DEFAULT_RPC_TIMEOUT_SECS),
            revert_attempts: Mutex::new(HashMap::new()),
            max_revert_retries: DEFAULT_MAX_REVERT_RETRIES,
        }
    }

    /// Her zincir çağrısı için zaman aşımı (saniye; varsayılan 20).
    pub fn with_rpc_timeout_secs(self, secs: u64) -> Self {
        self.with_rpc_timeout_ms(secs.saturating_mul(1000))
    }

    /// Her zincir çağrısı için zaman aşımı (milisaniye; testler için).
    pub fn with_rpc_timeout_ms(mut self, ms: u64) -> Self {
        self.rpc_timeout = Duration::from_millis(ms);
        self
    }

    /// Revert eden handleOps sonrası, girmemiş bir işlemin en fazla kaç kez yeniden
    /// paketleneceği (varsayılan 3); aşılırsa işlem `Dropped` olur.
    pub fn with_max_revert_retries(mut self, n: u32) -> Self {
        self.max_revert_retries = n;
        self
    }

    /// Zincir çağrısını zaman aşımıyla sarar.
    async fn rpc<T>(
        &self,
        ad: &str,
        f: impl std::future::Future<Output = Result<T, BundlerError>>,
    ) -> Result<T, BundlerError> {
        match tokio::time::timeout(self.rpc_timeout, f).await {
            Ok(r) => r,
            Err(_) => Err(BundlerError::Internal(format!("rpc timeout: {ad}"))),
        }
    }

    /// Op'un EntryPoint nonce'u zincirde ilerlemiş mi (op dahil edilmiş mi)? Hata/zaman aşımında None.
    async fn op_included(&self, op: &UserOperation) -> Option<bool> {
        let key = op.nonce >> 64;
        let mask = U256::from(u64::MAX);
        let zincir = self
            .rpc(
                "entry_point_nonce",
                self.chain.entry_point_nonce(op.sender, key),
            )
            .await
            .ok()?;
        Some((zincir & mask) > (op.nonce & mask))
    }

    /// Makbuz sorgu aralığını ayarlar (varsayılan 1000 ms).
    pub fn with_poll_interval_ms(mut self, ms: u64) -> Self {
        self.poll_interval_ms = ms;
        self
    }

    fn in_flight(&self) -> std::sync::MutexGuard<'_, HashMap<UserOpHash, Address>> {
        self.in_flight.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tek paketleme turu. Havuz boşsa Ok(None). Başarıda tx gönderilir (makbuz beklenmez; `track` ayrı).
    ///
    /// Tüm işlemler FailedOp ile düşerse de `Ok(None)` döner (durumları `Dropped` olur).
    pub async fn bundle_once(&self, now: u64) -> Result<Option<BundleReport>, BundlerError> {
        let fee = self.rpc("fee_data", self.chain.fee_data()).await?;
        let mut entries = self.select_batch(fee.base_fee);
        if entries.is_empty() {
            return Ok(None);
        }
        // Cüzdan yoksa işlemler havuzda kalır (hiçbir şey silinmedi).
        let wallet = self
            .wallets
            .acquire(now)
            .ok_or_else(|| BundlerError::Internal("no wallet".into()))?;

        let mut dropped: Vec<(UserOpHash, String)> = Vec::new();
        let mut rounds = 0usize;
        let estimate = loop {
            if entries.is_empty() {
                self.wallets.cancel(wallet);
                return Ok(None);
            }
            let ops: Vec<UserOperation> = entries.iter().map(|e| e.op.clone()).collect();
            let est = match tokio::time::timeout(
                self.rpc_timeout,
                self.chain
                    .estimate_handle_ops(wallet, &ops, self.cfg.beneficiary),
            )
            .await
            {
                Ok(r) => r,
                Err(_) => Err(HandleOpsFailure::Other(
                    "rpc timeout: estimate_handle_ops".into(),
                )),
            };
            match est {
                Ok(g) => break g,
                Err(HandleOpsFailure::FailedOp { op_index, reason }) => {
                    if op_index >= entries.len() || rounds >= self.cfg.max_failed_op_rounds {
                        // Geçersiz indeks ya da tur sınırı: cüzdan suçsuz; kalanlar havuzda.
                        self.wallets.cancel(wallet);
                        return Err(BundlerError::Internal(format!(
                            "handleOps estimate failed (op {op_index}, round {rounds}): {reason}"
                        )));
                    }
                    let bad = entries.remove(op_index);
                    self.pool.remove(&[bad.hash]);
                    self.store.set_status(
                        &bad.hash,
                        OpStatus::Dropped {
                            reason: reason.clone(),
                        },
                    );
                    dropped.push((bad.hash, reason));
                    rounds += 1;
                }
                Err(HandleOpsFailure::Other(e)) => {
                    self.wallets.release(wallet, false, now);
                    return Err(BundlerError::Internal(format!("estimate_handle_ops: {e}")));
                }
            }
        };

        let gas_limit = estimate.saturating_mul(100 + self.cfg.gas_buffer_percent) / 100;
        let tip = fee.max_priority_fee;
        let max_fee = fee
            .base_fee
            .saturating_mul(U256::from(2u64))
            .saturating_add(tip);
        let ops: Vec<UserOperation> = entries.iter().map(|e| e.op.clone()).collect();
        // Ücret ekonomisi uyarısı (davranışı değiştirmez): op'ların bahşiş toplamı bundler'ın
        // ödeyeceği bahşişten azsa bundler bu pakette zarar edebilir.
        let op_tip_toplam = ops.iter().fold(U256::ZERO, |a, o| {
            let efektif = o
                .max_priority_fee_per_gas
                .min(o.max_fee_per_gas.saturating_sub(fee.base_fee));
            a.saturating_add(efektif)
        });
        if op_tip_toplam < tip {
            tracing::warn!(
                op_tip_toplam = %op_tip_toplam, bundler_tip = %tip, ops = ops.len(),
                "op bahşişleri toplamı bundler bahşişinden az: bu paket bundler için zararlı olabilir"
            );
        }
        let tx_hash = match self
            .rpc(
                "send_handle_ops",
                self.chain.send_handle_ops(
                    wallet,
                    &ops,
                    self.cfg.beneficiary,
                    gas_limit,
                    max_fee,
                    tip,
                ),
            )
            .await
        {
            Ok(h) => h,
            Err(e) => {
                self.wallets.release(wallet, false, now);
                return Err(e);
            }
        };
        let included: Vec<UserOpHash> = entries.iter().map(|e| e.hash).collect();
        {
            let mut f = self.in_flight();
            for e in &entries {
                f.insert(e.hash, e.op.sender);
            }
        }
        for h in &included {
            self.store.set_status(h, OpStatus::Submitted { tx_hash });
        }
        Ok(Some(BundleReport {
            tx_hash,
            included,
            dropped,
            wallet,
        }))
    }

    /// Havuzdan, yolda olmayan işlemleri seçer (yolda olanlar atlanır).
    fn select_batch(&self, base_fee: U256) -> Vec<PoolEntry> {
        let skip: HashMap<UserOpHash, Address> = self.in_flight().clone();
        let skip_senders: std::collections::HashSet<Address> = skip.values().copied().collect();
        let batch = self.pool.take_batch(
            self.cfg.max_bundle_size.saturating_add(skip.len()),
            U256::from(self.cfg.max_bundle_gas),
            base_fee,
        );
        batch
            .into_iter()
            .filter(|e| !skip.contains_key(&e.hash) && !skip_senders.contains(&e.op.sender))
            .take(self.cfg.max_bundle_size)
            .collect()
    }

    fn clear_in_flight(&self, hashes: &[UserOpHash]) {
        let mut f = self.in_flight();
        for h in hashes {
            f.remove(h);
        }
    }

    /// Gönderilmiş paket için makbuz gelene dek (ya da zaman aşımına) bekler; durumları günceller ve havuzdan temizler.
    ///
    /// Makbuz sorgusundaki geçici hatalar zaman aşımına dek yoksayılır. Davranış:
    /// - Makbuz geldi, tx başarılı: her op için `user_op_results` (userOpHash ile eşleşir) içindeki kendi
    ///   `success/actual_gas_*` değerleri `Included`'a yazılır; sonuç bilinmiyorsa/eşleşmiyorsa tx düzeyine düşülür.
    /// - Makbuz geldi, tx REVERT: op'lar zincire girmemiştir. `entry_point_nonce` ile bakılır; girenler
    ///   `Included{success:false}`, girmeyenler havuzda kalır (yeniden denenir; `max_revert_retries` sonra `Dropped`).
    /// - Makbuz zaman aşımı: aynı tx_hash için son bir makbuz sorgusu yapılır (geç gelen makbuz normal işlenir);
    ///   hâlâ yoksa her op için nonce'a bakılır: nonce geçtiyse dahil kabul edilir (`Included`, ayrıntı bilinmez:
    ///   block 0, success=false) ve havuzdan silinir; geçmediyse (ya da nonce okunamadıysa) op `Pending` olup
    ///   yeniden paketlenebilir. Zaman aşımı yine `Err` döner ve cüzdan başarısız sayılır.
    pub async fn track(&self, report: &BundleReport) -> Result<(), BundlerError> {
        let deadline =
            tokio::time::Instant::now() + Duration::from_secs(self.cfg.receipt_timeout_secs);
        let mut last_err: Option<BundlerError> = None;
        let mut timed_out = false;
        let receipt = loop {
            match self
                .rpc("receipt", self.chain.receipt(report.tx_hash))
                .await
            {
                Ok(Some(r)) => break Some(r),
                Ok(None) => {}
                Err(e) => last_err = Some(e),
            }
            if tokio::time::Instant::now() >= deadline {
                timed_out = true;
                break None;
            }
            tokio::time::sleep(Duration::from_millis(self.poll_interval_ms)).await;
        };
        let receipt = match receipt {
            Some(r) => Some(r),
            None => {
                // İkinci tur: aynı tx için son bir makbuz sorgusu.
                match self
                    .rpc("receipt", self.chain.receipt(report.tx_hash))
                    .await
                {
                    Ok(r) => r,
                    Err(e) => {
                        last_err = Some(e);
                        None
                    }
                }
            }
        };

        let Some(receipt) = receipt else {
            debug_assert!(timed_out);
            self.resolve_timeout(report).await;
            self.wallets.release(report.wallet, false, unix_now());
            return Err(match last_err {
                Some(BundlerError::Internal(m)) => {
                    BundlerError::Internal(format!("receipt timeout (last error: {m})"))
                }
                _ => BundlerError::Internal("receipt timeout".into()),
            });
        };

        if !receipt.success {
            self.resolve_reverted(report, &receipt).await;
            self.wallets.release(report.wallet, false, unix_now());
            return Ok(());
        }

        let results = self
            .rpc(
                "user_op_results",
                self.chain.user_op_results(receipt.tx_hash),
            )
            .await
            .unwrap_or_default();
        let tx_gas = U256::from(receipt.gas_used);
        let tx_cost = tx_gas.saturating_mul(receipt.effective_gas_price);
        for h in &report.included {
            let (success, used, cost) = match results.iter().find(|r| r.user_op_hash == *h) {
                Some(r) => (r.success, r.actual_gas_used, r.actual_gas_cost),
                None => (receipt.success, tx_gas, tx_cost),
            };
            self.store.set_status(
                h,
                OpStatus::Included {
                    tx_hash: receipt.tx_hash,
                    block_number: receipt.block_number,
                    block_hash: receipt.block_hash,
                    success,
                    actual_gas_used: used,
                    actual_gas_cost: cost,
                },
            );
        }
        self.finish_ops(&report.included);
        self.wallets.release(report.wallet, true, unix_now());
        Ok(())
    }

    /// Op'ları havuzdan siler, yolda kaydını ve deneme sayaçlarını temizler.
    fn finish_ops(&self, hashes: &[UserOpHash]) {
        self.pool.remove(hashes);
        self.clear_in_flight(hashes);
        let mut a = self
            .revert_attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        for h in hashes {
            a.remove(h);
        }
    }

    /// Op'u yeniden paketlenebilir yapar (havuzda kalır, durum Pending).
    fn requeue(&self, h: &UserOpHash) {
        self.clear_in_flight(std::slice::from_ref(h));
        self.store.set_status(h, OpStatus::Pending);
    }

    /// Yoldayken havuzdan silinmiş (süresi dolmuş) op'u son duruma taşır; yoksa `Submitted` kalır.
    async fn resolve_missing(&self, h: &UserOpHash, tx_hash: B256, included: OpStatus) {
        self.finish_ops(std::slice::from_ref(h));
        let Some(rec) = self.store.get(h) else {
            return;
        };
        if !matches!(rec.status, OpStatus::Submitted { tx_hash: t } if t == tx_hash) {
            return;
        }
        let status = if self.op_included(&rec.op).await == Some(true) {
            included
        } else {
            OpStatus::Dropped {
                reason: "expired".into(),
            }
        };
        self.store.set_status(h, status);
    }

    /// Makbuz zaman aşımı sonrası her op için nonce'a bakar (bkz. `track`).
    async fn resolve_timeout(&self, report: &BundleReport) {
        for h in &report.included {
            let Some(entry) = self.pool.get(h) else {
                let included = OpStatus::Included {
                    tx_hash: report.tx_hash,
                    block_number: 0,
                    block_hash: B256::ZERO,
                    success: false,
                    actual_gas_used: U256::ZERO,
                    actual_gas_cost: U256::ZERO,
                };
                self.resolve_missing(h, report.tx_hash, included).await;
                continue;
            };
            if self.op_included(&entry.op).await == Some(true) {
                // Dahil edilmiş ama makbuz/ayrıntı elde edilemedi.
                self.store.set_status(
                    h,
                    OpStatus::Included {
                        tx_hash: report.tx_hash,
                        block_number: 0,
                        block_hash: B256::ZERO,
                        success: false,
                        actual_gas_used: U256::ZERO,
                        actual_gas_cost: U256::ZERO,
                    },
                );
                self.finish_ops(std::slice::from_ref(h));
            } else {
                self.requeue(h);
            }
        }
    }

    /// Revert eden handleOps: girmeyen op'lar havuzda kalır (en fazla N deneme), girenler Included.
    async fn resolve_reverted(&self, report: &BundleReport, receipt: &TxReceiptInfo) {
        let tx_gas = U256::from(receipt.gas_used);
        let tx_cost = tx_gas.saturating_mul(receipt.effective_gas_price);
        for h in &report.included {
            let Some(entry) = self.pool.get(h) else {
                let included = OpStatus::Included {
                    tx_hash: receipt.tx_hash,
                    block_number: receipt.block_number,
                    block_hash: receipt.block_hash,
                    success: false,
                    actual_gas_used: tx_gas,
                    actual_gas_cost: tx_cost,
                };
                self.resolve_missing(h, report.tx_hash, included).await;
                continue;
            };
            if self.op_included(&entry.op).await == Some(true) {
                self.store.set_status(
                    h,
                    OpStatus::Included {
                        tx_hash: receipt.tx_hash,
                        block_number: receipt.block_number,
                        block_hash: receipt.block_hash,
                        success: false,
                        actual_gas_used: tx_gas,
                        actual_gas_cost: tx_cost,
                    },
                );
                self.finish_ops(std::slice::from_ref(h));
                continue;
            }
            let n = {
                let mut a = self
                    .revert_attempts
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let c = a.entry(*h).or_insert(0);
                *c += 1;
                *c
            };
            if n > self.max_revert_retries {
                self.store.set_status(
                    h,
                    OpStatus::Dropped {
                        reason: format!("handleOps reverted {n} times"),
                    },
                );
                self.finish_ops(std::slice::from_ref(h));
            } else {
                self.requeue(h);
            }
        }
    }

    /// Cüzdan bakiyelerini zincirden yeniler (hatalar yoksayılır).
    async fn refresh_balances(&self) {
        for a in self.chain.wallet_addresses() {
            if let Ok(b) = self.rpc("balance", self.chain.balance(a)).await {
                self.wallets.set_balance(a, b);
            }
        }
    }

    /// Arka plan döngüsü: aralıklarla bundle_once + track; `shutdown` true olunca biter.
    ///
    /// `track` ayrı görevde çalışır; kapanışta devam eden izlemelere kısa bir süre tanınır, sonra iptal edilir.
    pub async fn run(self: Arc<Self>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        let mut tracks: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
        loop {
            if *shutdown.borrow() {
                break;
            }
            // Havuz TTL'si: süresi dolanları düşür (yolda olanların durumu bozulmaz).
            for h in self.pool.expire(unix_now()) {
                if matches!(
                    self.store.get(&h).map(|r| r.status),
                    Some(OpStatus::Pending)
                ) {
                    self.store.set_status(
                        &h,
                        OpStatus::Dropped {
                            reason: "expired".into(),
                        },
                    );
                }
            }
            self.refresh_balances().await;
            match self.bundle_once(unix_now()).await {
                Ok(Some(report)) => {
                    tracing::info!(tx = %report.tx_hash, included = report.included.len(), dropped = report.dropped.len(), "bundle sent");
                    let me = self.clone();
                    tracks.spawn(async move {
                        if let Err(e) = me.track(&report).await {
                            tracing::warn!(tx = %report.tx_hash, error = %e, detail = ?e, "bundle tracking failed");
                        }
                    });
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, detail = ?e, "bundle_once failed"),
            }
            // biten izleme görevlerini topla
            while tracks.try_join_next().is_some() {}
            tokio::select! {
                r = shutdown.changed() => {
                    // gönderici düştüyse de kapat
                    if r.is_err() || *shutdown.borrow() { break; }
                }
                _ = tokio::time::sleep(Duration::from_millis(self.cfg.interval_ms)) => {}
            }
        }
        let grace = Duration::from_secs(self.cfg.receipt_timeout_secs.min(5));
        let _ = tokio::time::timeout(grace, async { while tracks.join_next().await.is_some() {} })
            .await;
        tracks.abort_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mempool::{OpRecord, PoolConfig};
    use crate::wallets::WalletConfig;
    use async_trait::async_trait;
    use std::collections::VecDeque;

    type SendCall = (Address, usize, u64, U256, U256);

    /// Sıralı yanıtlar dönen sahte zincir. Kuyruk boşsa makul varsayılan döner.
    struct MockChain {
        fee: FeeData,
        estimates: Mutex<VecDeque<Result<u64, HandleOpsFailure>>>,
        sends: Mutex<VecDeque<Result<B256, BundlerError>>>,
        receipts: Mutex<VecDeque<Result<Option<TxReceiptInfo>, BundlerError>>>,
        wallets: Vec<Address>,
        /// estimate çağrılarında görülen işlem nonce'ları
        estimate_calls: Mutex<Vec<Vec<u64>>>,
        send_calls: Mutex<Vec<SendCall>>,
        /// op sender -> zincir nonce'u (yoksa 0)
        nonces: Mutex<HashMap<Address, U256>>,
        /// entry_point_nonce çağrılarında görülen anahtarlar
        nonce_keys: Mutex<Vec<U256>>,
        results: Mutex<Vec<UserOpResult>>,
        /// true ise ilgili çağrı sonsuza dek askıda kalır
        hang_receipt: bool,
        hang_estimate: bool,
        hang_send: bool,
    }
    impl MockChain {
        fn new(wallets: Vec<Address>) -> Self {
            Self {
                fee: FeeData {
                    base_fee: U256::from(10u64),
                    max_priority_fee: U256::from(2u64),
                },
                estimates: Mutex::new(VecDeque::new()),
                sends: Mutex::new(VecDeque::new()),
                receipts: Mutex::new(VecDeque::new()),
                wallets,
                estimate_calls: Mutex::new(vec![]),
                send_calls: Mutex::new(vec![]),
                nonces: Mutex::new(HashMap::new()),
                nonce_keys: Mutex::new(vec![]),
                results: Mutex::new(vec![]),
                hang_receipt: false,
                hang_estimate: false,
                hang_send: false,
            }
        }
        fn est(self, v: Vec<Result<u64, HandleOpsFailure>>) -> Self {
            *self.estimates.lock().unwrap() = v.into();
            self
        }
        fn snd(self, v: Vec<Result<B256, BundlerError>>) -> Self {
            *self.sends.lock().unwrap() = v.into();
            self
        }
        fn rcp(self, v: Vec<Result<Option<TxReceiptInfo>, BundlerError>>) -> Self {
            *self.receipts.lock().unwrap() = v.into();
            self
        }
    }
    #[async_trait]
    impl Chain for MockChain {
        async fn chain_id(&self) -> Result<u64, BundlerError> {
            Ok(1)
        }
        async fn entry_point_nonce(&self, s: Address, k: U256) -> Result<U256, BundlerError> {
            self.nonce_keys.lock().unwrap().push(k);
            Ok(self
                .nonces
                .lock()
                .unwrap()
                .get(&s)
                .copied()
                .unwrap_or_default())
        }
        async fn user_op_results(&self, _: B256) -> Result<Vec<UserOpResult>, BundlerError> {
            Ok(self.results.lock().unwrap().clone())
        }
        async fn balance(&self, _: Address) -> Result<U256, BundlerError> {
            Ok(U256::from(10u64).pow(U256::from(20u64)))
        }
        async fn code_size(&self, _: Address) -> Result<usize, BundlerError> {
            Ok(1)
        }
        async fn fee_data(&self) -> Result<FeeData, BundlerError> {
            Ok(self.fee)
        }
        async fn simulate_validation(
            &self,
            _: &UserOperation,
        ) -> Result<SimulationOutcome, BundlerError> {
            Err(BundlerError::Internal("unused".into()))
        }
        async fn estimate_handle_ops(
            &self,
            _f: Address,
            ops: &[UserOperation],
            _b: Address,
        ) -> Result<u64, HandleOpsFailure> {
            if self.hang_estimate {
                std::future::pending::<()>().await;
            }
            self.estimate_calls
                .lock()
                .unwrap()
                .push(ops.iter().map(|o| o.nonce.to::<u64>()).collect());
            self.estimates
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(100_000))
        }
        async fn send_handle_ops(
            &self,
            from: Address,
            ops: &[UserOperation],
            _b: Address,
            g: u64,
            mf: U256,
            mp: U256,
        ) -> Result<B256, BundlerError> {
            if self.hang_send {
                std::future::pending::<()>().await;
            }
            self.send_calls
                .lock()
                .unwrap()
                .push((from, ops.len(), g, mf, mp));
            self.sends
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(B256::repeat_byte(0xaa)))
        }
        async fn receipt(&self, h: B256) -> Result<Option<TxReceiptInfo>, BundlerError> {
            if self.hang_receipt {
                std::future::pending::<()>().await;
            }
            self.receipts
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(Some(rcp(h, true))))
        }
        fn wallet_addresses(&self) -> Vec<Address> {
            self.wallets.clone()
        }
    }

    fn rcp(h: B256, success: bool) -> TxReceiptInfo {
        TxReceiptInfo {
            tx_hash: h,
            block_number: 77,
            block_hash: B256::repeat_byte(0xbb),
            success,
            gas_used: 50_000,
            effective_gas_price: U256::from(12u64),
        }
    }
    fn wallet() -> Address {
        Address::repeat_byte(0xd1)
    }

    struct Env {
        b: Arc<Bundler>,
        chain: Arc<MockChain>,
        pool: Arc<Mempool>,
        store: Arc<OpStore>,
        wallets: Arc<WalletPool>,
    }
    fn cfg() -> BundlerConfig {
        BundlerConfig {
            entry_point: Address::repeat_byte(0xee),
            beneficiary: Address::repeat_byte(0xbe),
            max_bundle_size: 10,
            max_bundle_gas: 15_000_000,
            interval_ms: 10,
            max_failed_op_rounds: 3,
            receipt_timeout_secs: 5,
            gas_buffer_percent: 10,
        }
    }
    fn env_with(chain: MockChain, wallet_addrs: Vec<Address>, c: BundlerConfig) -> Env {
        let chain = Arc::new(chain);
        let pool = Arc::new(Mempool::new(PoolConfig::default()));
        let store = Arc::new(OpStore::new(100));
        let wallets = Arc::new(WalletPool::new(wallet_addrs, WalletConfig::default()));
        let b = Arc::new(
            Bundler::new(
                chain.clone(),
                pool.clone(),
                store.clone(),
                wallets.clone(),
                c,
            )
            .with_poll_interval_ms(5),
        );
        Env {
            b,
            chain,
            pool,
            store,
            wallets,
        }
    }
    fn env(chain: MockChain) -> Env {
        env_with(chain, vec![wallet()], cfg())
    }
    /// n numaralı işlem: ayrı gönderen, nonce = n, hash = repeat_byte(n)
    fn add(e: &Env, n: u8) -> UserOpHash {
        let op = UserOperation {
            sender: Address::repeat_byte(n),
            nonce: U256::from(n as u64),
            init_code: Default::default(),
            call_data: Default::default(),
            call_gas_limit: U256::from(100_000u64),
            verification_gas_limit: U256::from(100_000u64),
            pre_verification_gas: U256::from(50_000u64),
            max_fee_per_gas: U256::from(1_000u64),
            max_priority_fee_per_gas: U256::from(100u64),
            paymaster_and_data: Default::default(),
            signature: Default::default(),
        };
        let hash = B256::repeat_byte(n);
        e.pool
            .add(PoolEntry {
                hash,
                op: op.clone(),
                added_at: unix_now(),
                valid_until: 0,
            })
            .unwrap();
        e.store.insert(
            hash,
            OpRecord {
                op,
                entry_point: Address::repeat_byte(0xee),
                status: OpStatus::Pending,
            },
        );
        hash
    }
    fn status(e: &Env, h: &UserOpHash) -> OpStatus {
        e.store.get(h).unwrap().status
    }
    fn fo(i: usize, r: &str) -> Result<u64, HandleOpsFailure> {
        Err(HandleOpsFailure::FailedOp {
            op_index: i,
            reason: r.into(),
        })
    }

    #[tokio::test]
    async fn bos_havuz_none() {
        let e = env(MockChain::new(vec![]));
        assert_eq!(e.b.bundle_once(0).await.unwrap(), None);
        assert!(e.chain.send_calls.lock().unwrap().is_empty());
        assert_eq!(e.wallets.pending(wallet()), Some(0));
    }

    #[tokio::test]
    async fn tek_basari_gaz_ve_ucret_kurali() {
        let e = env(MockChain::new(vec![]).est(vec![Ok(100_000)]));
        let h = add(&e, 1);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        assert_eq!(r.included, vec![h]);
        assert!(r.dropped.is_empty());
        assert_eq!(r.wallet, wallet());
        assert_eq!(r.tx_hash, B256::repeat_byte(0xaa));
        let (from, n, gas, max_fee, tip) = e.chain.send_calls.lock().unwrap()[0];
        assert_eq!((from, n), (wallet(), 1));
        assert_eq!(gas, 110_000); // %10 pay
        assert_eq!(tip, U256::from(2u64));
        assert_eq!(max_fee, U256::from(22u64)); // 2*10 + 2
        // havuzdan silinmez, cüzdan meşgul
        assert_eq!(e.pool.len(), 1);
        assert_eq!(e.wallets.pending(wallet()), Some(1));
    }

    #[tokio::test]
    async fn durum_gecisleri_pending_submitted_included() {
        let e = env(MockChain::new(vec![]));
        let h = add(&e, 1);
        assert_eq!(status(&e, &h), OpStatus::Pending);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        assert_eq!(status(&e, &h), OpStatus::Submitted { tx_hash: r.tx_hash });
        e.b.track(&r).await.unwrap();
        assert_eq!(
            status(&e, &h),
            OpStatus::Included {
                tx_hash: r.tx_hash,
                block_number: 77,
                block_hash: B256::repeat_byte(0xbb),
                success: true,
                actual_gas_used: U256::from(50_000u64),
                actual_gas_cost: U256::from(600_000u64),
            }
        );
    }

    #[tokio::test]
    async fn failed_op_ile_bir_islem_cikarilir_ve_tekrar_denenir() {
        let e = env(MockChain::new(vec![]).est(vec![fo(1, "AA21 prefund"), Ok(90_000)]));
        let (h1, h2) = (add(&e, 1), add(&e, 2));
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        // ücretler eşit olduğundan sıra deterministik değil: düşen, FailedOp indeksindeki işlemdir
        let calls = e.chain.estimate_calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].len(), 2);
        assert_eq!(calls[1].len(), 1);
        assert_eq!(r.included.len(), 1);
        assert_eq!(r.dropped.len(), 1);
        let (dropped_h, reason) = r.dropped[0].clone();
        assert_eq!(reason, "AA21 prefund");
        assert!([h1, h2].contains(&dropped_h));
        assert_ne!(dropped_h, r.included[0]);
        assert_eq!(
            status(&e, &dropped_h),
            OpStatus::Dropped {
                reason: "AA21 prefund".into()
            }
        );
        assert!(e.pool.get(&dropped_h).is_none());
        assert!(e.pool.get(&r.included[0]).is_some());
        assert_eq!(e.chain.send_calls.lock().unwrap()[0].1, 1);
        assert_eq!(e.chain.send_calls.lock().unwrap()[0].2, 99_000);
    }

    #[tokio::test]
    async fn tum_islemler_duserse_none() {
        let e = env(MockChain::new(vec![]).est(vec![fo(0, "AA23 reverted")]));
        let h = add(&e, 1);
        assert_eq!(e.b.bundle_once(0).await.unwrap(), None);
        assert_eq!(
            status(&e, &h),
            OpStatus::Dropped {
                reason: "AA23 reverted".into()
            }
        );
        assert!(e.pool.is_empty());
        assert_eq!(e.wallets.pending(wallet()), Some(0));
        assert!(e.chain.send_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn failed_op_tur_siniri() {
        let mut c = cfg();
        c.max_failed_op_rounds = 1;
        let e = env_with(
            MockChain::new(vec![]).est(vec![fo(0, "a"), fo(0, "b"), fo(0, "c")]),
            vec![wallet()],
            c,
        );
        for n in 1..=3 {
            add(&e, n);
        }
        let r = e.b.bundle_once(0).await;
        assert!(matches!(r, Err(BundlerError::Internal(_))));
        // yalnızca 1 işlem düşürüldü, kalan 2 havuzda
        assert_eq!(e.pool.len(), 2);
        assert_eq!(e.wallets.pending(wallet()), Some(0));
        assert!(e.chain.send_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn estimate_other_hatasinda_havuz_korunur() {
        let e =
            env(MockChain::new(vec![]).est(vec![Err(HandleOpsFailure::Other("rpc down".into()))]));
        let h = add(&e, 1);
        let r = e.b.bundle_once(0).await;
        assert!(matches!(r, Err(BundlerError::Internal(_))));
        assert_eq!(e.pool.len(), 1);
        assert_eq!(status(&e, &h), OpStatus::Pending);
        assert_eq!(e.wallets.pending(wallet()), Some(0));
    }

    #[tokio::test]
    async fn estimate_other_cuzdani_hatali_sayar() {
        // max_failures=3 varsayılan: 3 başarısız tur sonrası cüzdan soğumaya girer
        let e = env(MockChain::new(vec![]).est(vec![
            Err(HandleOpsFailure::Other("x".into())),
            Err(HandleOpsFailure::Other("x".into())),
            Err(HandleOpsFailure::Other("x".into())),
        ]));
        add(&e, 1);
        for _ in 0..3 {
            assert!(e.b.bundle_once(100).await.is_err());
        }
        assert_eq!(
            e.b.bundle_once(100).await,
            Err(BundlerError::Internal("no wallet".into()))
        );
    }

    #[tokio::test]
    async fn cuzdan_yok_havuz_korunur() {
        let e = env_with(MockChain::new(vec![]), vec![], cfg());
        let h = add(&e, 1);
        assert_eq!(
            e.b.bundle_once(0).await,
            Err(BundlerError::Internal("no wallet".into()))
        );
        assert_eq!(e.pool.len(), 1);
        assert_eq!(status(&e, &h), OpStatus::Pending);
        assert!(e.chain.estimate_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn gonderim_hatasi_cuzdani_birakir_havuz_korunur() {
        let e =
            env(MockChain::new(vec![])
                .snd(vec![Err(BundlerError::Internal("nonce too low".into()))]));
        let h = add(&e, 1);
        let r = e.b.bundle_once(0).await;
        assert_eq!(r, Err(BundlerError::Internal("nonce too low".into())));
        assert_eq!(e.wallets.pending(wallet()), Some(0));
        assert_eq!(e.pool.len(), 1);
        assert_eq!(status(&e, &h), OpStatus::Pending);
        // yolda sayılmaz: tekrar paketlenebilir
        assert!(e.b.bundle_once(0).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn yoldaki_islemler_yeniden_paketlenmez() {
        let e = env(MockChain::new(vec![]));
        add(&e, 1);
        assert!(e.b.bundle_once(0).await.unwrap().is_some());
        assert_eq!(e.b.bundle_once(0).await.unwrap(), None);
        assert_eq!(e.chain.send_calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn track_basari_havuzu_temizler_cuzdani_birakir() {
        let e = env(MockChain::new(vec![]));
        let h = add(&e, 1);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        e.b.track(&r).await.unwrap();
        assert!(e.pool.get(&h).is_none());
        assert_eq!(e.wallets.pending(wallet()), Some(0));
    }

    #[tokio::test]
    async fn track_makbuz_gelene_dek_bekler_gecici_hatalari_gecer() {
        let h = B256::repeat_byte(0xaa);
        let e = env(MockChain::new(vec![]).rcp(vec![
            Ok(None),
            Err(BundlerError::Internal("blip".into())),
            Ok(None),
            Ok(Some(rcp(h, true))),
        ]));
        add(&e, 1);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        e.b.track(&r).await.unwrap();
        assert!(e.chain.receipts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn track_zaman_asimi() {
        let mut c = cfg();
        c.receipt_timeout_secs = 0;
        let e = env_with(
            MockChain::new(vec![]).rcp(vec![Ok(None), Ok(None), Ok(None)]),
            vec![wallet()],
            c,
        );
        let h = add(&e, 1);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        let err = e.b.track(&r).await.unwrap_err();
        assert!(matches!(err, BundlerError::Internal(ref m) if m.contains("timeout")));
        // işlem havuzda kalır, nonce ilerlemediği için Pending; cüzdan bırakıldı; yeniden paketlenebilir
        assert!(e.pool.get(&h).is_some());
        assert_eq!(status(&e, &h), OpStatus::Pending);
        assert_eq!(e.wallets.pending(wallet()), Some(0));
        assert!(e.b.bundle_once(0).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn run_shutdown_ile_durur() {
        let e = env(MockChain::new(vec![wallet()]));
        let (tx, rx) = tokio::sync::watch::channel(false);
        let jh = tokio::spawn(e.b.clone().run(rx));
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!jh.is_finished());
        tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(2), jh)
            .await
            .expect("run kapanmalı")
            .unwrap();
    }

    #[tokio::test]
    async fn run_baslangicta_shutdown_true_ise_hemen_biter() {
        let e = env(MockChain::new(vec![]));
        let (_tx, rx) = tokio::sync::watch::channel(true);
        tokio::time::timeout(Duration::from_secs(2), e.b.clone().run(rx))
            .await
            .unwrap();
        assert!(e.chain.send_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn run_islemi_paketler_ve_izler() {
        let e = env(MockChain::new(vec![wallet()]));
        let h = add(&e, 1);
        let (tx, rx) = tokio::sync::watch::channel(false);
        let jh = tokio::spawn(e.b.clone().run(rx));
        let t0 = tokio::time::Instant::now();
        loop {
            if matches!(status(&e, &h), OpStatus::Included { .. }) {
                break;
            }
            assert!(
                t0.elapsed() < Duration::from_secs(3),
                "işlem dahil edilmedi"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(2), jh)
            .await
            .unwrap()
            .unwrap();
        assert!(e.pool.is_empty());
    }

    fn sonuc(h: B256, sender: u8, success: bool, gas: u64) -> UserOpResult {
        UserOpResult {
            user_op_hash: h,
            sender: Address::repeat_byte(sender),
            nonce: U256::from(sender as u64),
            success,
            actual_gas_cost: U256::from(gas * 3),
            actual_gas_used: U256::from(gas),
        }
    }

    #[tokio::test]
    async fn track_op_basina_sonuc_yazilir() {
        let c = MockChain::new(vec![]);
        *c.results.lock().unwrap() = vec![
            sonuc(B256::repeat_byte(2), 2, false, 111),
            sonuc(B256::repeat_byte(1), 1, true, 222),
        ];
        let e = env(c);
        let (h1, h2, h3) = (add(&e, 1), add(&e, 2), add(&e, 3));
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        e.b.track(&r).await.unwrap();
        let get = |h| match status(&e, &h) {
            OpStatus::Included {
                success,
                actual_gas_used,
                actual_gas_cost,
                ..
            } => (success, actual_gas_used, actual_gas_cost),
            s => panic!("{s:?}"),
        };
        assert_eq!(get(h1), (true, U256::from(222u64), U256::from(666u64)));
        assert_eq!(get(h2), (false, U256::from(111u64), U256::from(333u64)));
        // sonuçta olmayan op tx düzeyine düşer
        assert_eq!(
            get(h3),
            (true, U256::from(50_000u64), U256::from(600_000u64))
        );
    }

    #[tokio::test]
    async fn track_revert_nonce_girmediyse_havuzda_kalir_sonra_dropped() {
        let b = B256::repeat_byte(0xaa);
        let c = MockChain::new(vec![]).rcp(vec![Ok(Some(rcp(b, false))), Ok(Some(rcp(b, false)))]);
        let mut e = env(c);
        let bu = Arc::new(
            Bundler::new(
                e.chain.clone(),
                e.pool.clone(),
                e.store.clone(),
                e.wallets.clone(),
                cfg(),
            )
            .with_poll_interval_ms(5)
            .with_max_revert_retries(1),
        );
        e.b = bu;
        let h = add(&e, 1);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        e.b.track(&r).await.unwrap();
        // 1. revert: girmedi -> havuzda, Pending, yeniden paketlenebilir
        assert!(e.pool.get(&h).is_some());
        assert_eq!(status(&e, &h), OpStatus::Pending);
        assert_eq!(e.wallets.pending(wallet()), Some(0));
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        e.b.track(&r).await.unwrap();
        // 2. revert: sınır (1) aşıldı -> Dropped
        assert!(matches!(status(&e, &h), OpStatus::Dropped { .. }));
        assert!(e.pool.get(&h).is_none());
    }

    #[tokio::test]
    async fn track_revert_nonce_girdiyse_included_false() {
        let b = B256::repeat_byte(0xaa);
        let c = MockChain::new(vec![]).rcp(vec![Ok(Some(rcp(b, false)))]);
        c.nonces
            .lock()
            .unwrap()
            .insert(Address::repeat_byte(1), U256::from(2u64));
        let e = env(c);
        let h = add(&e, 1);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        e.b.track(&r).await.unwrap();
        match status(&e, &h) {
            OpStatus::Included { success, .. } => assert!(!success),
            s => panic!("{s:?}"),
        }
        assert!(e.pool.get(&h).is_none());
    }

    #[tokio::test]
    async fn zaman_asimi_nonce_gectiyse_dahil_sayilir() {
        let mut c = cfg();
        c.receipt_timeout_secs = 0;
        let ch = MockChain::new(vec![]).rcp(vec![Ok(None), Ok(None)]);
        ch.nonces
            .lock()
            .unwrap()
            .insert(Address::repeat_byte(1), U256::from(2u64));
        let e = env_with(ch, vec![wallet()], c);
        let h = add(&e, 1);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        assert!(e.b.track(&r).await.is_err());
        assert!(matches!(status(&e, &h), OpStatus::Included { .. }));
        assert!(e.pool.get(&h).is_none());
        assert_eq!(e.wallets.pending(wallet()), Some(0));
    }

    #[tokio::test]
    async fn zaman_asimi_ikinci_tur_makbuz_gec_gelirse_islenir() {
        let mut c = cfg();
        c.receipt_timeout_secs = 0;
        let h0 = B256::repeat_byte(0xaa);
        // ilk sorgu None, ikinci tur makbuz döner
        let e = env_with(
            MockChain::new(vec![]).rcp(vec![Ok(None), Ok(Some(rcp(h0, true)))]),
            vec![wallet()],
            c,
        );
        let h = add(&e, 1);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        e.b.track(&r).await.unwrap();
        assert!(matches!(
            status(&e, &h),
            OpStatus::Included { success: true, .. }
        ));
    }

    #[tokio::test]
    async fn rpc_zaman_asimi_receipt_cuzdan_sizmaz() {
        let mut ch = MockChain::new(vec![]);
        ch.hang_receipt = true;
        let mut c = cfg();
        c.receipt_timeout_secs = 0;
        let mut e = env_with(ch, vec![wallet()], c.clone());
        e.b = Arc::new(
            Bundler::new(
                e.chain.clone(),
                e.pool.clone(),
                e.store.clone(),
                e.wallets.clone(),
                c,
            )
            .with_rpc_timeout_ms(30),
        );
        let h = add(&e, 1);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        assert_eq!(e.wallets.pending(wallet()), Some(1));
        assert!(e.b.track(&r).await.is_err());
        assert_eq!(e.wallets.pending(wallet()), Some(0));
        assert_eq!(status(&e, &h), OpStatus::Pending);
    }

    #[tokio::test]
    async fn rpc_zaman_asimi_estimate_ve_send_cuzdan_sizmaz() {
        for (est, snd) in [(true, false), (false, true)] {
            let mut ch = MockChain::new(vec![]);
            ch.hang_estimate = est;
            ch.hang_send = snd;
            let mut e = env(ch);
            e.b = Arc::new(
                Bundler::new(
                    e.chain.clone(),
                    e.pool.clone(),
                    e.store.clone(),
                    e.wallets.clone(),
                    cfg(),
                )
                .with_rpc_timeout_ms(30),
            );
            let h = add(&e, 1);
            let r = tokio::time::timeout(Duration::from_secs(2), e.b.bundle_once(0))
                .await
                .expect("askıda kalmamalı");
            assert!(r.is_err());
            assert_eq!(e.wallets.pending(wallet()), Some(0));
            assert_eq!(e.pool.len(), 1);
            assert_eq!(status(&e, &h), OpStatus::Pending);
        }
    }

    #[tokio::test]
    async fn run_havuz_ttl_uygular() {
        let e = env_with(MockChain::new(vec![]), vec![], cfg());
        // süresi geçmiş işlem
        let h = add(&e, 1);
        let mut en = e.pool.get(&h).unwrap();
        e.pool.remove(&[h]);
        en.valid_until = 1; // çoktan geçti
        e.pool.add(en).unwrap();
        let (tx, rx) = tokio::sync::watch::channel(false);
        let jh = tokio::spawn(e.b.clone().run(rx));
        tokio::time::sleep(Duration::from_millis(80)).await;
        tx.send(true).unwrap();
        jh.await.unwrap();
        assert!(e.pool.is_empty());
        assert_eq!(
            status(&e, &h),
            OpStatus::Dropped {
                reason: "expired".into()
            }
        );
    }

    #[tokio::test]
    async fn yoldayken_suresi_dolan_op_submitted_kalmaz() {
        let mut c = cfg();
        c.receipt_timeout_secs = 0;
        let ch = MockChain::new(vec![]).rcp(vec![Ok(None), Ok(None)]);
        let e = env_with(ch, vec![wallet()], c);
        let h = add(&e, 1);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        e.pool.remove(&[h]); // run() içindeki expire gibi
        assert!(e.b.track(&r).await.is_err());
        assert_eq!(
            status(&e, &h),
            OpStatus::Dropped {
                reason: "expired".into()
            }
        );
    }

    #[test]
    fn varsayilan_yapilandirma_makul() {
        let c = BundlerConfig::default();
        assert!(c.max_bundle_size > 0 && c.interval_ms > 0 && c.gas_buffer_percent > 0);
    }

    #[test]
    fn saat_unix_zamani_verir() {
        assert!(unix_now() > 1_700_000_000);
    }

    #[tokio::test]
    async fn op_included_anahtar_ve_dizi_ayrimi() {
        let e = env(MockChain::new(vec![]));
        let h = add(&e, 1);
        let mut op = e.pool.get(&h).unwrap().op;
        // nonce: anahtar = 3, dizi = 1
        op.nonce = (U256::from(3u64) << 64) | U256::from(1u64);
        let zincir = |n: u64| {
            e.chain
                .nonces
                .lock()
                .unwrap()
                .insert(op.sender, U256::from(n));
        };
        zincir(1);
        assert_eq!(e.b.op_included(&op).await, Some(false));
        zincir(2);
        assert_eq!(e.b.op_included(&op).await, Some(true));
        assert_eq!(
            e.chain.nonce_keys.lock().unwrap().last(),
            Some(&U256::from(3u64))
        );
    }

    #[test]
    fn yoldaki_gondericinin_diger_islemi_secilmez() {
        let e = env(MockChain::new(vec![]));
        add(&e, 1);
        e.b.in_flight()
            .insert(B256::repeat_byte(0x99), Address::repeat_byte(1));
        assert!(e.b.select_batch(U256::from(10u64)).is_empty());
    }

    #[tokio::test]
    async fn zaman_asimi_son_makbuz_hatasini_bildirir() {
        let mut c = cfg();
        c.receipt_timeout_secs = 0;
        let hata = || Err(BundlerError::Internal("dugum kapali".into()));
        let e = env_with(
            MockChain::new(vec![]).rcp(vec![hata(), hata()]),
            vec![wallet()],
            c,
        );
        add(&e, 1);
        let r = e.b.bundle_once(0).await.unwrap().unwrap();
        let err = e.b.track(&r).await.unwrap_err();
        assert!(matches!(err, BundlerError::Internal(ref m) if m.contains("dugum kapali")));
    }

    #[tokio::test]
    async fn bakiye_yenileme_cuzdan_secimine_yansir() {
        // MockChain 100 ETH döner; yenilemeden önce 0 bakiyeli cüzdan seçilemez
        let e = env(MockChain::new(vec![wallet()]));
        e.wallets.set_balance(wallet(), U256::ZERO);
        assert!(e.wallets.acquire(0).is_none());
        e.b.refresh_balances().await;
        assert_eq!(e.wallets.acquire(0), Some(wallet()));
    }
}
