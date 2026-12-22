//! Bellek içi UserOperation havuzu + durum deposu. (AJAN B)
use crate::types::*;
use alloy_primitives::{Address, U256};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Mutex, MutexGuard};

#[derive(Debug, Clone)]
/// Havuz sınırları ve değiştirme politikası.
pub struct PoolConfig {
    /// Havuzdaki en fazla işlem sayısı.
    pub max_size: usize,
    /// Gönderen başına en fazla işlem sayısı.
    pub max_ops_per_sender: usize,
    /// Aynı (sender, nonce) için değiştirme: hem maxFee hem maxPriorityFee en az bu yüzde kadar artmalı (varsayılan 10).
    pub replacement_bump_percent: u64,
    /// Havuzda işlemin yaşam süresi (saniye).
    pub ttl_secs: u64,
}
impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            max_size: 5000,
            max_ops_per_sender: 4,
            replacement_bump_percent: 10,
            ttl_secs: 1800,
        }
    }
}

#[derive(Debug, Clone)]
/// Havuzdaki bir kayıt.
pub struct PoolEntry {
    /// İşlemin hash'i.
    pub hash: UserOpHash,
    /// İşlemin kendisi.
    pub op: UserOperation,
    /// unix saniye
    pub added_at: u64,
    /// 0 = süresiz
    pub valid_until: u64,
}

#[derive(Debug, Clone, PartialEq)]
/// `Mempool::add` başarı sonucu.
pub enum AddOutcome {
    /// Yeni işlem eklendi.
    Added,
    /// Eski bir işlemin yerine geçti (eski hash).
    Replaced(UserOpHash),
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
/// `Mempool::add` hata nedenleri.
pub enum PoolError {
    #[error("duplicate user operation")]
    /// Aynı işlem zaten havuzda.
    Duplicate,
    #[error("pool is full")]
    /// Havuz dolu.
    Full,
    #[error("too many operations from sender")]
    /// Gönderen başına sınıra ulaşıldı.
    SenderLimit,
    #[error(
        "replacement underpriced: need maxFeePerGas >= {required_max_fee}, maxPriorityFeePerGas >= {required_priority}"
    )]
    /// Değiştirme ücreti yetersiz.
    ReplacementUnderpriced {
        /// Gereken en düşük maxFeePerGas.
        required_max_fee: U256,
        /// Gereken en düşük maxPriorityFeePerGas.
        required_priority: U256,
    },
}

/// Zehirlenmiş (poisoned) kilidi de kabul et: havuz verisi her adımda tutarlı bırakıldığından güvenlidir.
fn kilitle<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Bir işlemin gazı: callGasLimit + verificationGasLimit + preVerificationGas.
fn toplam_gaz(op: &UserOperation) -> U256 {
    op.call_gas_limit
        .saturating_add(op.verification_gas_limit)
        .saturating_add(op.pre_verification_gas)
}

/// Efektif ücret: min(maxFeePerGas, baseFee + maxPriorityFeePerGas).
fn efektif_ucret(op: &UserOperation, base_fee: U256) -> U256 {
    op.max_fee_per_gas
        .min(base_fee.saturating_add(op.max_priority_fee_per_gas))
}

#[derive(Default)]
struct PoolInner {
    entries: HashMap<UserOpHash, PoolEntry>,
    /// gönderen -> (nonce -> hash), nonce'a göre artan sıra
    by_sender: HashMap<Address, BTreeMap<U256, UserOpHash>>,
}

impl PoolInner {
    fn sil(&mut self, hash: &UserOpHash) -> Option<PoolEntry> {
        let e = self.entries.remove(hash)?;
        if let Some(m) = self.by_sender.get_mut(&e.op.sender) {
            m.remove(&e.op.nonce);
            if m.is_empty() {
                self.by_sender.remove(&e.op.sender);
            }
        }
        Some(e)
    }
}

/// İş parçacığı güvenli işlem havuzu.
pub struct Mempool {
    cfg: PoolConfig,
    inner: Mutex<PoolInner>,
}

impl Mempool {
    /// Verilen yapılandırmayla boş bir havuz oluşturur.
    pub fn new(cfg: PoolConfig) -> Self {
        Self {
            cfg,
            inner: Mutex::new(PoolInner::default()),
        }
    }

    /// Yenisinin kabul edilmesi için gereken en küçük değer: ceil(eski * (100 + yüzde) / 100).
    fn bump(&self, old: U256) -> U256 {
        let carpan = U256::from(100u64 + self.cfg.replacement_bump_percent);
        old.saturating_mul(carpan).saturating_add(U256::from(99u64)) / U256::from(100u64)
    }

    /// Havuza işlem ekler; gerekirse aynı (sender, nonce) kaydını değiştirir.
    /// Havuz doluysa `PoolError::Full` döner (tahliye yapmaz; bkz. `add_with_eviction`).
    pub fn add(&self, entry: PoolEntry) -> Result<AddOutcome, PoolError> {
        self.add_ic(entry, false).map(|(s, _)| s)
    }

    /// `add` gibidir, ancak havuz doluyken yeni işlemin `maxFeePerGas` değeri havuzdaki en düşük
    /// ücretli işlemden KESİNLİKLE yüksekse en kötüsünü çıkarıp yer açar (ücret tabanlı tahliye).
    ///
    /// Tahliye adayları yalnızca her göndericinin EN YÜKSEK nonce'lu işlemidir (böylece bir göndericinin
    /// nonce dizisinde boşluk açılmaz); aday sıralaması (maxFeePerGas, maxPriorityFeePerGas) artan, eşitlikte en
    /// yeni eklenen önce gider. Gönderen sınırı aşılıyorsa tahliye yapılmaz (`SenderLimit`).
    /// Yer açılırsa `Ok((Added, Some(tahliye_edilen_hash)))` döner; tahliye gerekmediyse `None`.
    /// Maliyet: yalnızca dolu havuzda O(gönderen sayısı) tarama.
    pub fn add_with_eviction(
        &self,
        entry: PoolEntry,
    ) -> Result<(AddOutcome, Option<UserOpHash>), PoolError> {
        self.add_ic(entry, true)
    }

    fn add_ic(
        &self,
        entry: PoolEntry,
        tahliye: bool,
    ) -> Result<(AddOutcome, Option<UserOpHash>), PoolError> {
        let mut g = kilitle(&self.inner);
        if g.entries.contains_key(&entry.hash) {
            return Err(PoolError::Duplicate);
        }
        let sender = entry.op.sender;
        let nonce = entry.op.nonce;
        let mevcut = g
            .by_sender
            .get(&sender)
            .and_then(|m| m.get(&nonce))
            .copied();
        if let Some(eski_hash) = mevcut {
            let eski = &g.entries[&eski_hash];
            let gereken_fee = self.bump(eski.op.max_fee_per_gas);
            let gereken_oncelik = self.bump(eski.op.max_priority_fee_per_gas);
            if entry.op.max_fee_per_gas < gereken_fee
                || entry.op.max_priority_fee_per_gas < gereken_oncelik
            {
                return Err(PoolError::ReplacementUnderpriced {
                    required_max_fee: gereken_fee,
                    required_priority: gereken_oncelik,
                });
            }
            // Değiştirme havuz doluluğuna ve gönderen limitine takılmaz (adet değişmez).
            g.sil(&eski_hash);
            g.by_sender
                .entry(sender)
                .or_default()
                .insert(nonce, entry.hash);
            g.entries.insert(entry.hash, entry);
            return Ok((AddOutcome::Replaced(eski_hash), None));
        }
        let dolu = g.entries.len() >= self.cfg.max_size;
        if dolu && !tahliye {
            return Err(PoolError::Full);
        }
        if g.by_sender.get(&sender).map_or(0, |m| m.len()) >= self.cfg.max_ops_per_sender {
            return Err(PoolError::SenderLimit);
        }
        let mut atilan = None;
        if dolu {
            // En kötü aday: göndericilerin kuyruk sonları arasında en düşük (maxFee, maxPriority), eşitte en yeni.
            let en_kotu = g
                .by_sender
                .values()
                .filter_map(|m| m.values().next_back())
                .filter_map(|h| g.entries.get(h))
                .min_by_key(|e| {
                    (
                        e.op.max_fee_per_gas,
                        e.op.max_priority_fee_per_gas,
                        std::cmp::Reverse(e.added_at),
                        e.hash,
                    )
                })
                .map(|e| (e.hash, e.op.max_fee_per_gas));
            match en_kotu {
                Some((h, ucret)) if entry.op.max_fee_per_gas > ucret => {
                    g.sil(&h);
                    atilan = Some(h);
                }
                _ => return Err(PoolError::Full),
            }
        }
        g.by_sender
            .entry(sender)
            .or_default()
            .insert(nonce, entry.hash);
        g.entries.insert(entry.hash, entry);
        Ok((AddOutcome::Added, atilan))
    }

    /// Verilen hash'li işlemleri havuzdan çıkarır.
    pub fn remove(&self, hashes: &[UserOpHash]) {
        let mut g = kilitle(&self.inner);
        for h in hashes {
            g.sil(h);
        }
    }

    /// Hash'e göre havuzdaki kaydı döndürür.
    pub fn get(&self, hash: &UserOpHash) -> Option<PoolEntry> {
        kilitle(&self.inner).entries.get(hash).cloned()
    }

    /// Havuzdaki işlem sayısı.
    pub fn len(&self) -> usize {
        kilitle(&self.inner).entries.len()
    }

    /// Havuz boş mu?
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Paketlemek için işlem seç: gönderen başına nonce sırasını koru (aynı sender'dan nonce'a göre artan), efektif ücrete göre
    /// (min(maxFee, baseFee+maxPriority)) azalan sırala, toplam gazı `max_gas` altında, adedi `max_ops` altında tut,
    /// efektif ücreti baseFee'nin altında kalanları (şimdilik) seçme. Seçilenleri havuzdan SİLMEZ.
    ///
    /// Yöntem: her gönderenin kuyruğunun başı (kalıcı `by_sender` yapısından, kuyruk kurmadan) bir `BinaryHeap`'e
    /// konur; en yüksek efektif ücretli seçilir, sonra o gönderenin sıradaki nonce'u (BTreeMap aralığıyla tembelce)
    /// yığına girer. Maliyet: O(gönderen) yığın kurulumu (tek geçiş, ayırma yok) + O(max_ops x log gönderen).
    /// Bir gönderenin başı seçilemezse (ücret baseFee altı ya da gaz sığmıyor) o gönderenin kalan işlemleri de
    /// atlanır (nonce sırası bozulmasın).
    pub fn take_batch(&self, max_ops: usize, max_gas: U256, base_fee: U256) -> Vec<PoolEntry> {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;
        use std::ops::Bound::{Excluded, Unbounded};
        if max_ops == 0 {
            return Vec::new();
        }
        let g = kilitle(&self.inner);
        // Yığın öğesi: (efektif ücret, Reverse(added_at), Reverse(hash), gönderen, nonce). Büyük olan önce çıkar.
        type Oge = (U256, Reverse<u64>, Reverse<UserOpHash>, Address, U256);
        let oge = |e: &PoolEntry| -> Oge {
            (
                efektif_ucret(&e.op, base_fee),
                Reverse(e.added_at),
                Reverse(e.hash),
                e.op.sender,
                e.op.nonce,
            )
        };
        let mut yigin: BinaryHeap<Oge> = g
            .by_sender
            .values()
            .filter_map(|m| m.values().next())
            .filter_map(|h| g.entries.get(h))
            .map(oge)
            .collect();
        let mut sonuc = Vec::new();
        let mut kalan_gaz = max_gas;
        while sonuc.len() < max_ops {
            let Some((u, _, Reverse(h), gonderen, nonce)) = yigin.pop() else {
                break;
            };
            let e = &g.entries[&h];
            let gaz = toplam_gaz(&e.op);
            if e.op.max_fee_per_gas < base_fee || u < base_fee || gaz > kalan_gaz {
                // Bu gönderenin başı seçilemez: kalan işlemlerini de bırak (yığına geri koyma).
                continue;
            }
            kalan_gaz -= gaz;
            sonuc.push(e.clone());
            let sonraki = g.by_sender.get(&gonderen).and_then(|m| {
                m.range((Excluded(nonce), Unbounded))
                    .next()
                    .and_then(|(_, h)| g.entries.get(h))
            });
            if let Some(n) = sonraki {
                yigin.push(oge(n));
            }
        }
        sonuc
    }

    /// Süresi dolanları (`added_at + ttl < now` ya da `valid_until != 0 && valid_until <= now`) siler, silinen hash'leri döndürür.
    pub fn expire(&self, now: u64) -> Vec<UserOpHash> {
        let mut g = kilitle(&self.inner);
        let ttl = self.cfg.ttl_secs;
        let silinecek: Vec<UserOpHash> = g
            .entries
            .values()
            .filter(|e| {
                e.added_at.saturating_add(ttl) < now || (e.valid_until != 0 && e.valid_until <= now)
            })
            .map(|e| e.hash)
            .collect();
        for h in &silinecek {
            g.sil(h);
        }
        silinecek
    }

    /// Havuzda işlemi bulunan gönderenler.
    pub fn senders(&self) -> Vec<Address> {
        kilitle(&self.inner).by_sender.keys().copied().collect()
    }
}

/// Bir işlemin durum kaydı (eth_getUserOperationByHash / Receipt için).
#[derive(Debug, Clone)]
pub struct OpRecord {
    /// İşlemin kendisi.
    pub op: UserOperation,
    /// İşlemin gönderildiği EntryPoint.
    pub entry_point: Address,
    /// İşlemin güncel durumu.
    pub status: OpStatus,
}

#[derive(Default)]
struct StoreInner {
    map: HashMap<UserOpHash, OpRecord>,
    /// ekleme sırası (en eski önde)
    order: VecDeque<UserOpHash>,
}

/// Sınırlı boyutlu (en eski silinir) durum deposu.
pub struct OpStore {
    capacity: usize,
    inner: Mutex<StoreInner>,
}
impl OpStore {
    /// Verilen kapasiteyle boş bir kayıt deposu oluşturur.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            inner: Mutex::new(StoreInner::default()),
        }
    }
    /// Kaydı ekler (kapasite aşılırsa en eskiler atılır).
    pub fn insert(&self, hash: UserOpHash, record: OpRecord) {
        let mut g = kilitle(&self.inner);
        if g.map.insert(hash, record).is_none() {
            g.order.push_back(hash);
            while g.map.len() > self.capacity {
                match g.order.pop_front() {
                    Some(eski) => {
                        g.map.remove(&eski);
                    }
                    None => break,
                }
            }
        }
    }
    /// İşlemin durumunu günceller.
    pub fn set_status(&self, hash: &UserOpHash, status: OpStatus) {
        if let Some(r) = kilitle(&self.inner).map.get_mut(hash) {
            r.status = status;
        }
    }
    /// Hash'e göre kaydı döndürür.
    pub fn get(&self, hash: &UserOpHash) -> Option<OpRecord> {
        kilitle(&self.inner).map.get(hash).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::{B256, Bytes};
    use std::sync::Arc;

    fn adres(n: u8) -> Address {
        Address::repeat_byte(n)
    }
    fn hash(n: u64) -> UserOpHash {
        B256::from(U256::from(n))
    }
    fn op(sender: u8, nonce: u64, max_fee: u64, prio: u64) -> UserOperation {
        UserOperation {
            sender: adres(sender),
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
    fn giris(h: u64, o: UserOperation) -> PoolEntry {
        PoolEntry {
            hash: hash(h),
            op: o,
            added_at: 1000,
            valid_until: 0,
        }
    }
    fn havuz() -> Mempool {
        Mempool::new(PoolConfig::default())
    }

    #[test]
    fn ayni_hash_tekrar_eklenemez() {
        let p = havuz();
        assert_eq!(p.add(giris(1, op(1, 0, 100, 10))), Ok(AddOutcome::Added));
        assert_eq!(
            p.add(giris(1, op(2, 0, 100, 10))),
            Err(PoolError::Duplicate)
        );
        assert_eq!(p.len(), 1);
        assert!(!p.is_empty());
    }

    #[test]
    fn degistirme_tam_yuzde_on_kabul() {
        let p = havuz();
        p.add(giris(1, op(1, 0, 100, 10))).unwrap();
        assert_eq!(
            p.add(giris(2, op(1, 0, 110, 11))),
            Ok(AddOutcome::Replaced(hash(1)))
        );
        assert!(p.get(&hash(1)).is_none());
        assert!(p.get(&hash(2)).is_some());
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn degistirme_yuzde_dokuz_red() {
        let p = havuz();
        p.add(giris(1, op(1, 0, 100, 10))).unwrap();
        let e = p.add(giris(2, op(1, 0, 109, 11))).unwrap_err();
        assert_eq!(
            e,
            PoolError::ReplacementUnderpriced {
                required_max_fee: U256::from(110u64),
                required_priority: U256::from(11u64)
            }
        );
        assert!(p.get(&hash(1)).is_some());
        assert!(p.get(&hash(2)).is_none());
    }

    #[test]
    fn degistirme_her_iki_alan_gerekli() {
        let p = havuz();
        p.add(giris(1, op(1, 0, 100, 10))).unwrap();
        // maxFee yeterli, öncelik ücreti yetersiz
        assert!(matches!(
            p.add(giris(2, op(1, 0, 200, 10))),
            Err(PoolError::ReplacementUnderpriced { .. })
        ));
        // öncelik yeterli, maxFee yetersiz
        assert!(matches!(
            p.add(giris(3, op(1, 0, 100, 50))),
            Err(PoolError::ReplacementUnderpriced { .. })
        ));
        assert_eq!(
            p.add(giris(4, op(1, 0, 110, 11))),
            Ok(AddOutcome::Replaced(hash(1)))
        );
    }

    #[test]
    fn degistirme_tavan_yuvarlama() {
        // 105 * %10 = 115.5 -> 116 gerekir
        let p = havuz();
        p.add(giris(1, op(1, 0, 105, 10))).unwrap();
        assert!(p.add(giris(2, op(1, 0, 115, 11))).is_err());
        assert!(p.add(giris(3, op(1, 0, 116, 11))).is_ok());
    }

    #[test]
    fn havuz_dolu() {
        let p = Mempool::new(PoolConfig {
            max_size: 2,
            ..PoolConfig::default()
        });
        p.add(giris(1, op(1, 0, 100, 10))).unwrap();
        p.add(giris(2, op(2, 0, 100, 10))).unwrap();
        assert_eq!(p.add(giris(3, op(3, 0, 100, 10))), Err(PoolError::Full));
        // değiştirme dolu havuza takılmaz
        assert_eq!(
            p.add(giris(4, op(1, 0, 200, 20))),
            Ok(AddOutcome::Replaced(hash(1)))
        );
        assert_eq!(p.len(), 2);
    }

    #[test]
    fn gonderen_limiti() {
        let p = Mempool::new(PoolConfig {
            max_ops_per_sender: 2,
            ..PoolConfig::default()
        });
        p.add(giris(1, op(1, 0, 100, 10))).unwrap();
        p.add(giris(2, op(1, 1, 100, 10))).unwrap();
        assert_eq!(
            p.add(giris(3, op(1, 2, 100, 10))),
            Err(PoolError::SenderLimit)
        );
        // başka gönderen etkilenmez
        assert!(p.add(giris(4, op(2, 0, 100, 10))).is_ok());
        // değiştirme limite takılmaz
        assert_eq!(
            p.add(giris(5, op(1, 1, 200, 20))),
            Ok(AddOutcome::Replaced(hash(2)))
        );
        assert_eq!(p.senders().len(), 2);
    }

    #[test]
    fn remove_ve_senders() {
        let p = havuz();
        p.add(giris(1, op(1, 0, 100, 10))).unwrap();
        p.add(giris(2, op(2, 0, 100, 10))).unwrap();
        p.remove(&[hash(1), hash(99)]);
        assert_eq!(p.len(), 1);
        assert_eq!(p.senders(), vec![adres(2)]);
        p.remove(&[hash(2)]);
        assert!(p.is_empty());
        assert!(p.senders().is_empty());
    }

    #[test]
    fn take_batch_ucret_sirasi_ve_silmez() {
        let p = havuz();
        p.add(giris(1, op(1, 0, 100, 10))).unwrap(); // efektif min(100, 50+10)=60
        p.add(giris(2, op(2, 0, 100, 40))).unwrap(); // min(100, 90)=90
        p.add(giris(3, op(3, 0, 70, 40))).unwrap(); // min(70, 90)=70
        let b = p.take_batch(10, U256::from(10_000u64), U256::from(50u64));
        let hashler: Vec<_> = b.iter().map(|e| e.hash).collect();
        assert_eq!(hashler, vec![hash(2), hash(3), hash(1)]);
        assert_eq!(p.len(), 3);
    }

    #[test]
    fn take_batch_nonce_sirasi_korunur() {
        let p = havuz();
        // gönderen 1: düşük nonce düşük ücret, yüksek nonce yüksek ücret; nonce'lar ardışık değil
        p.add(giris(1, op(1, 5, 100, 10))).unwrap();
        p.add(giris(2, op(1, 9, 1000, 900))).unwrap();
        p.add(giris(3, op(2, 0, 500, 400))).unwrap();
        let b = p.take_batch(10, U256::from(10_000u64), U256::from(0u64));
        let hashler: Vec<_> = b.iter().map(|e| e.hash).collect();
        assert_eq!(hashler, vec![hash(3), hash(1), hash(2)]);
        let i1 = hashler.iter().position(|h| *h == hash(1)).unwrap();
        let i2 = hashler.iter().position(|h| *h == hash(2)).unwrap();
        assert!(i1 < i2);
    }

    #[test]
    fn take_batch_adet_ve_gaz_siniri() {
        let p = havuz();
        for i in 0..5u8 {
            p.add(giris(i as u64 + 1, op(i + 1, 0, 100 + i as u64, 10)))
                .unwrap(); // her biri 300 gaz
        }
        assert_eq!(p.take_batch(3, U256::from(10_000u64), U256::ZERO).len(), 3);
        assert_eq!(p.take_batch(10, U256::from(900u64), U256::ZERO).len(), 3);
        assert_eq!(p.take_batch(10, U256::from(899u64), U256::ZERO).len(), 2);
        assert_eq!(p.take_batch(10, U256::from(299u64), U256::ZERO).len(), 0);
        assert!(
            p.take_batch(0, U256::from(10_000u64), U256::ZERO)
                .is_empty()
        );
    }

    #[test]
    fn take_batch_gaz_sigmayan_gondericinin_sonrakini_atlar() {
        let p = havuz();
        let mut buyuk = op(1, 0, 1000, 900);
        buyuk.call_gas_limit = U256::from(5_000u64);
        p.add(giris(1, buyuk)).unwrap();
        p.add(giris(2, op(1, 1, 2000, 1900))).unwrap(); // nonce 1, n=0 seçilemedi -> seçilmemeli
        p.add(giris(3, op(2, 0, 100, 10))).unwrap();
        let b = p.take_batch(10, U256::from(1_000u64), U256::ZERO);
        assert_eq!(b.iter().map(|e| e.hash).collect::<Vec<_>>(), vec![hash(3)]);
    }

    #[test]
    fn take_batch_base_fee_filtresi() {
        let p = havuz();
        p.add(giris(1, op(1, 0, 40, 40))).unwrap(); // maxFee < baseFee(50)
        p.add(giris(2, op(1, 1, 500, 500))).unwrap(); // önceki seçilemediği için bu da seçilmez
        p.add(giris(3, op(2, 0, 50, 0))).unwrap(); // tam baseFee: seçilir
        p.add(giris(4, op(3, 0, 500, 10))).unwrap();
        let b = p.take_batch(10, U256::from(10_000u64), U256::from(50u64));
        let hashler: Vec<_> = b.iter().map(|e| e.hash).collect();
        assert_eq!(hashler, vec![hash(4), hash(3)]);
    }

    #[test]
    fn expire_ttl_ve_valid_until() {
        let p = Mempool::new(PoolConfig {
            ttl_secs: 100,
            ..PoolConfig::default()
        });
        let mut e1 = giris(1, op(1, 0, 100, 10));
        e1.added_at = 1000;
        let mut e2 = giris(2, op(2, 0, 100, 10));
        e2.added_at = 1000;
        e2.valid_until = 1050;
        let mut e3 = giris(3, op(3, 0, 100, 10));
        e3.added_at = 1000;
        e3.valid_until = 5000;
        for e in [e1, e2, e3] {
            p.add(e).unwrap();
        }
        // sınırda: added_at + ttl == now -> henüz dolmadı (< değil)
        assert!(p.expire(1049).is_empty());
        assert_eq!(p.expire(1050), vec![hash(2)]); // valid_until <= now
        assert!(p.expire(1100).is_empty()); // 1000+100 < 1100 değil
        assert_eq!(p.expire(1101).len(), 2); // e1 ve e3 ttl'den düşer
        assert!(p.is_empty());
    }

    #[test]
    fn expire_ttl_gecenler_silinir() {
        let p = Mempool::new(PoolConfig {
            ttl_secs: 100,
            ..PoolConfig::default()
        });
        p.add(giris(1, op(1, 0, 100, 10))).unwrap();
        let mut yeni = giris(2, op(2, 0, 100, 10));
        yeni.added_at = 2000;
        p.add(yeni).unwrap();
        let silinen = p.expire(1101);
        assert_eq!(silinen, vec![hash(1)]);
        assert_eq!(p.len(), 1);
        assert_eq!(p.senders(), vec![adres(2)]);
    }

    #[test]
    fn opstore_tasma_en_eskiyi_siler() {
        let s = OpStore::new(2);
        let kayit = |n: u8| OpRecord {
            op: op(n, 0, 1, 1),
            entry_point: adres(0xee),
            status: OpStatus::Pending,
        };
        s.insert(hash(1), kayit(1));
        s.insert(hash(2), kayit(2));
        s.insert(hash(3), kayit(3));
        assert!(s.get(&hash(1)).is_none());
        assert!(s.get(&hash(2)).is_some());
        assert!(s.get(&hash(3)).is_some());
        // aynı hash'i yeniden eklemek sırayı/boyutu bozmaz
        s.insert(hash(3), kayit(4));
        assert!(s.get(&hash(2)).is_some());
        s.set_status(&hash(2), OpStatus::Dropped { reason: "x".into() });
        assert_eq!(
            s.get(&hash(2)).unwrap().status,
            OpStatus::Dropped { reason: "x".into() }
        );
        s.set_status(&hash(77), OpStatus::Pending); // yok: sessizce yoksay
    }

    #[test]
    fn eszamanli_ekleme_stresi() {
        let p = Arc::new(Mempool::new(PoolConfig {
            max_size: 100_000,
            max_ops_per_sender: 1000,
            ..PoolConfig::default()
        }));
        let mut isler = Vec::new();
        for t in 0..8u64 {
            let p = p.clone();
            isler.push(std::thread::spawn(move || {
                for i in 0..200u64 {
                    let h = t * 1000 + i + 1;
                    p.add(giris(h, op(t as u8 + 1, i, 100, 10))).unwrap();
                    let _ = p.take_batch(5, U256::from(10_000u64), U256::ZERO);
                }
            }));
        }
        for j in isler {
            j.join().unwrap();
        }
        assert_eq!(p.len(), 1600);
        assert_eq!(p.senders().len(), 8);
        let b = p.take_batch(1600, U256::from(u64::MAX), U256::ZERO);
        assert_eq!(b.len(), 1600);
        // her gönderen için nonce artan
        for s in 1..=8u8 {
            let n: Vec<_> = b
                .iter()
                .filter(|e| e.op.sender == adres(s))
                .map(|e| e.op.nonce)
                .collect();
            assert!(n.windows(2).all(|w| w[0] < w[1]));
        }
    }

    #[test]
    fn dolu_havuzda_tahliye_yalniz_kesin_yuksek_ucretle() {
        let p = Mempool::new(PoolConfig {
            max_size: 1,
            ..PoolConfig::default()
        });
        p.add(giris(1, op(1, 0, 100, 10))).unwrap();
        assert_eq!(
            p.add_with_eviction(giris(2, op(2, 0, 99, 10))),
            Err(PoolError::Full)
        );
        assert_eq!(
            p.add_with_eviction(giris(3, op(2, 0, 100, 10))),
            Err(PoolError::Full)
        );
        assert_eq!(
            p.add_with_eviction(giris(4, op(2, 0, 101, 10))),
            Ok((AddOutcome::Added, Some(hash(1))))
        );
        assert!(p.get(&hash(1)).is_none());
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn bos_yer_varken_tahliye_yapilmaz() {
        let p = havuz();
        p.add(giris(1, op(1, 0, 100, 10))).unwrap();
        assert_eq!(
            p.add_with_eviction(giris(2, op(2, 0, 200, 10))),
            Ok((AddOutcome::Added, None))
        );
        assert_eq!(p.len(), 2);
    }
}
