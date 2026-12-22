//! Bundler cüzdan havuzu: seçim, bekleyen işlem sayısı, hata/soğuma. (AJAN D)
use alloy_primitives::{Address, U256};
use std::sync::Mutex;

#[derive(Debug, Clone)]
/// Cüzdan havuzu ayarları.
pub struct WalletConfig {
    /// Cüzdan başına en fazla bekleyen işlem.
    pub max_pending: usize,
    /// Soğumaya almadan önce izin verilen art arda hata sayısı.
    pub max_failures: u32,
    /// Hata sonrası soğuma süresi (saniye).
    pub cooldown_secs: u64,
    /// Cüzdanın kullanılabilmesi için en düşük bakiye.
    pub min_balance: U256,
}
impl Default for WalletConfig {
    fn default() -> Self {
        Self {
            max_pending: 3,
            max_failures: 3,
            cooldown_secs: 60,
            min_balance: U256::from(10_000_000_000_000_000u64),
        }
    }
}

/// Tek bir cüzdanın çalışma zamanı durumu.
#[derive(Debug, Clone)]
struct WalletState {
    address: Address,
    pending: usize,
    failures: u32,
    /// Bu unix saniyesine (hariç) kadar seçilmez.
    cooldown_until: u64,
    /// Bilinmiyorsa None (bilinmeyen bakiye kabul edilir).
    balance: Option<U256>,
}

/// Bundler cüzdanlarını seçen ve durumlarını izleyen havuz.
pub struct WalletPool {
    inner: Mutex<Vec<WalletState>>,
    cfg: WalletConfig,
}

impl WalletPool {
    /// Adresler sıralanır ve tekilleştirilir (eşitlikte adres sırası belirleyici olsun diye).
    pub fn new(addresses: Vec<Address>, cfg: WalletConfig) -> Self {
        let mut addrs = addresses;
        addrs.sort();
        addrs.dedup();
        let states = addrs
            .into_iter()
            .map(|address| WalletState {
                address,
                pending: 0,
                failures: 0,
                cooldown_until: 0,
                balance: None,
            })
            .collect();
        Self {
            inner: Mutex::new(states),
            cfg,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<WalletState>> {
        // Zehirlenmiş kilit durumunda da veriyi kullan (sayaçlar tutarlı kalır).
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// En az bekleyen işlemi olan, soğumada olmayan ve bakiyesi yeterli cüzdanı seçip `pending`'i artırır.
    /// Eşitlikte en az hatalı, sonra en küçük adres seçilir.
    pub fn acquire(&self, now: u64) -> Option<Address> {
        let mut g = self.lock();
        let cfg = &self.cfg;
        let best = g
            .iter_mut()
            .filter(|w| {
                now >= w.cooldown_until
                    && w.pending < cfg.max_pending
                    && w.balance.is_none_or(|b| b >= cfg.min_balance)
            })
            .min_by_key(|w| (w.pending, w.failures, w.address))?;
        best.pending += 1;
        Some(best.address)
    }

    /// İşlem bitince: başarıda failures sıfırlanır; başarısızlıkta artar ve eşik aşılırsa soğumaya girer.
    pub fn release(&self, address: Address, success: bool, now: u64) {
        let mut g = self.lock();
        let Some(w) = g.iter_mut().find(|w| w.address == address) else {
            return;
        };
        w.pending = w.pending.saturating_sub(1);
        if success {
            w.failures = 0;
        } else {
            w.failures += 1;
            if w.failures >= self.cfg.max_failures {
                w.cooldown_until = now.saturating_add(self.cfg.cooldown_secs);
                w.failures = 0;
            }
        }
    }

    /// Hiçbir işlem gönderilmeden cüzdanı geri bırakır: yalnızca `pending` azalır, hata sayacı değişmez.
    pub fn cancel(&self, address: Address) {
        let mut g = self.lock();
        if let Some(w) = g.iter_mut().find(|w| w.address == address) {
            w.pending = w.pending.saturating_sub(1);
        }
    }

    /// Cüzdanın bilinen bakiyesini günceller.
    pub fn set_balance(&self, address: Address, balance: U256) {
        let mut g = self.lock();
        if let Some(w) = g.iter_mut().find(|w| w.address == address) {
            w.balance = Some(balance);
        }
    }

    /// Cüzdanın şu anki bekleyen işlem sayısı (tanılama/test).
    pub fn pending(&self, address: Address) -> Option<usize> {
        self.lock()
            .iter()
            .find(|w| w.address == address)
            .map(|w| w.pending)
    }

    /// Cüzdan sayısı.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Havuzda cüzdan yok mu?
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn a(n: u8) -> Address {
        Address::repeat_byte(n)
    }
    fn cfg() -> WalletConfig {
        WalletConfig {
            max_pending: 2,
            max_failures: 2,
            cooldown_secs: 100,
            min_balance: U256::from(10u64),
        }
    }

    #[test]
    fn bos_havuz_none_doner() {
        let p = WalletPool::new(vec![], cfg());
        assert_eq!(p.acquire(0), None);
        assert!(p.is_empty());
    }

    #[test]
    fn en_az_pendingli_secilir() {
        let p = WalletPool::new(vec![a(1), a(2)], cfg());
        assert_eq!(p.acquire(0), Some(a(1)));
        assert_eq!(p.acquire(0), Some(a(2)));
        assert_eq!(p.acquire(0), Some(a(1)));
        assert_eq!(p.pending(a(1)), Some(2));
        assert_eq!(p.pending(a(2)), Some(1));
    }

    #[test]
    fn esitlikte_adres_sirasi() {
        let p = WalletPool::new(vec![a(9), a(3), a(5)], cfg());
        assert_eq!(p.acquire(0), Some(a(3)));
    }

    #[test]
    fn esitlikte_en_az_hatali() {
        let p = WalletPool::new(vec![a(1), a(2)], cfg());
        let w = p.acquire(0).unwrap();
        assert_eq!(w, a(1));
        p.release(w, false, 0); // a(1): failures=1, pending=0
        assert_eq!(p.acquire(0), Some(a(2)));
    }

    #[test]
    fn max_pending_asilmaz() {
        let p = WalletPool::new(vec![a(1)], cfg());
        assert!(p.acquire(0).is_some());
        assert!(p.acquire(0).is_some());
        assert_eq!(p.acquire(0), None);
        p.release(a(1), true, 0);
        assert_eq!(p.acquire(0), Some(a(1)));
    }

    #[test]
    fn hata_esigi_soguma_baslatir() {
        let p = WalletPool::new(vec![a(1)], cfg());
        for _ in 0..2 {
            let w = p.acquire(10).unwrap();
            p.release(w, false, 10);
        }
        assert_eq!(p.acquire(10), None);
        assert_eq!(p.acquire(109), None);
        assert_eq!(p.acquire(110), Some(a(1)));
    }

    #[test]
    fn soguma_sonrasi_failures_sifirlanmis_olur() {
        let p = WalletPool::new(vec![a(1)], cfg());
        for _ in 0..2 {
            let w = p.acquire(0).unwrap();
            p.release(w, false, 0);
        }
        // soğuma bitti; tek hata yeniden soğutmaz
        let w = p.acquire(100).unwrap();
        p.release(w, false, 100);
        assert_eq!(p.acquire(100), Some(a(1)));
    }

    #[test]
    fn basari_failures_sifirlar() {
        let p = WalletPool::new(vec![a(1)], cfg());
        let w = p.acquire(0).unwrap();
        p.release(w, false, 0);
        let w = p.acquire(0).unwrap();
        p.release(w, true, 0); // sıfırlandı
        let w = p.acquire(0).unwrap();
        p.release(w, false, 0); // tek hata: soğuma yok
        assert_eq!(p.acquire(0), Some(a(1)));
    }

    #[test]
    fn dusuk_bakiye_elenir_bilinmeyen_kabul() {
        let p = WalletPool::new(vec![a(1), a(2)], cfg());
        p.set_balance(a(1), U256::from(5u64));
        assert_eq!(p.acquire(0), Some(a(2)));
        assert_eq!(p.acquire(0), Some(a(2)));
        assert_eq!(p.acquire(0), None);
        p.set_balance(a(1), U256::from(10u64));
        assert_eq!(p.acquire(0), Some(a(1)));
    }

    #[test]
    fn bilinmeyen_adres_release_yoksayilir() {
        let p = WalletPool::new(vec![a(1)], cfg());
        p.release(a(7), false, 0);
        p.set_balance(a(7), U256::ZERO);
        assert_eq!(p.acquire(0), Some(a(1)));
    }

    #[test]
    fn cancel_hata_sayacina_dokunmaz() {
        let p = WalletPool::new(vec![a(1)], cfg());
        let w = p.acquire(0).unwrap();
        p.release(w, false, 0); // failures=1
        let w = p.acquire(0).unwrap();
        p.cancel(w);
        assert_eq!(p.pending(a(1)), Some(0));
        let w = p.acquire(0).unwrap();
        p.release(w, false, 0); // failures=2 -> soğuma
        assert_eq!(p.acquire(0), None);
    }

    #[test]
    fn release_pending_sifirin_altina_inmez() {
        let p = WalletPool::new(vec![a(1)], cfg());
        p.release(a(1), true, 0);
        assert_eq!(p.pending(a(1)), Some(0));
    }

    #[test]
    fn es_zamanli_acquire_siniri_asmaz() {
        let p = Arc::new(WalletPool::new(
            vec![a(1), a(2)],
            WalletConfig {
                max_pending: 5,
                ..cfg()
            },
        ));
        let mut hs = vec![];
        for _ in 0..8 {
            let p = p.clone();
            hs.push(std::thread::spawn(move || {
                (0..5).filter(|_| p.acquire(0).is_some()).count()
            }));
        }
        let total: usize = hs.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(total, 10);
    }

    #[test]
    fn uzunluk_ve_bosluk() {
        let dolu = WalletPool::new(
            vec![Address::repeat_byte(1), Address::repeat_byte(2)],
            WalletConfig::default(),
        );
        assert_eq!(dolu.len(), 2);
        assert!(!dolu.is_empty());
        let bos = WalletPool::new(vec![], WalletConfig::default());
        assert_eq!(bos.len(), 0);
        assert!(bos.is_empty());
    }
}
