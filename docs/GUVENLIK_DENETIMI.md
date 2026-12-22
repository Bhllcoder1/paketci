# paketci güvenlik ve sağlamlık denetimi

Kapsam: yalnızca okuma tabanlı denetim. `src/` değiştirilmedi. Deneyler ayrı bir kopyada yapıldı:
`/tmp/claude-1000/s/674011726426/scratchpad/p`, `CARGO_TARGET_DIR=/mnt/m2data/paketci-sec-target`.
Denetlenen sürümün `src/` içeriği, deney kopyasıyla (yalnızca eklenen sonda probe testleri hariç) aynıdır.
Satır numaraları o anki `src/` anlık görüntüsüne aittir. Başka ajanlar dosyaları değiştirirse kayabilir.

Etiketler:
- **KANITLANDI**: kopyada yazılan testle gözlendi (PROBE kimliği verilir).
- **KOD İNCELEMESİ**: kodu okuyarak kesin sonuç, ayrı deney yok.
- **DOĞRULANMADI**: akla yatkın ama kanıtlanmadı. Kesin bilgi olarak okunmamalı.

## Düzeltme durumu (denetimden sonra)

Aşağıdaki özet tablo ve bölümler denetim anındaki bulguyu anlatır; düzeltmelerin güncel durumu burada.

| # | Durum | Ne yapıldı |
|---|-------|------------|
| 1 | KAPANDI | Döngü her turda `expire` çağırır; `validUntil` ve TTL uygulanır; ücret tabanı (çok düşük `maxFee` reddi) eklendi |
| 2 | KAPANDI | Tüm zincir çağrılarına zaman aşımı (`chain_alloy`, `bundler`); zaman aşımı testi `tests/duzeltme_rpc.rs` |
| 3 | AÇIK | ERC-7562 kuralları ve itibar/stake sistemi yok (bilinçli kapsam dışı, bkz. `BILINEN_SINIRLAR.md`) |
| 4 | KAPANDI | `initCode` ve `paymasterAndData` boyut sınırı |
| 5 | KAPANDI | Revert eden `handleOps` işleminde op'lar silinmez, `max_revert_retries` sonra `Dropped` |
| 6 | KAPANDI | Makbuz zaman aşımından sonra nonce kontrolü ile çift gönderim önlenir |
| 7 | KISMEN | Düşük `maxFee` reddi var; bundler'ın ödediği fiyatla op fiyatı arasındaki zarar riski tümüyle ortadan kalkmadı |
| 8 | KAPANDI | Batch öğesi başına jeton, IP tablosu taşmasında en eski girdi çıkarılır (`rpc.rs`); proxy arkasında tek kova sınırı AÇIK |
| 9, 10 | AÇIK | HTTP zaman aşımı/eşzamanlılık sınırı ve estimate kotası değişmedi |
| 11 | KISMEN | `success`, `actualGasUsed`, `actualGasCost` artık op başına `UserOperationEvent`'ten gelir (anvil E2E 17. adım kanıtlar); receipt `logs` alanı hâlâ boş |
| 12-17 | AÇIK | Düşük/koşullu bulgular, bkz. `BILINEN_SINIRLAR.md` |

Ek: havuz dolu iken ücreti en düşükten yüksek yeni op, en düşük ücretli op'u tahliye eder (`Mempool::add_with_eviction`, durum `Dropped{"evicted"}`).

---

## Özet tablo

| # | Ciddiyet | Başlık | Durum |
|---|----------|--------|-------|
| 1 | Yüksek | `Mempool::expire` hiç çağrılmıyor, TTL ve `validUntil` uygulanmıyor, ücret tabanı yok: kalıcı havuz şişirme | KANITLANDI (PROBE4) + KOD İNCELEMESİ |
| 2 | Yüksek | Zincir (RPC) çağrılarında zaman aşımı yok: döngü donması ve cüzdan `pending` sızıntısı | KANITLANDI (PROBE6) |
| 3 | Yüksek (şartname) | ERC-7562 doğrulama kuralları ve itibar/stake yok: bundle revert/gaz kaybı DoS | KOD İNCELEMESİ; sömürü DOĞRULANMADI |
| 4 | Orta | `initCode` / `paymasterAndData` boyut sınırı yok: bellek şişirme | KANITLANDI (PROBE4), uçtan uca DOĞRULANMADI |
| 5 | Orta | Revert eden handleOps makbuzu op'ları "Included" yapıp havuzdan siliyor | KANITLANDI (PROBE1) |
| 6 | Orta | Makbuz zaman aşımından sonra aynı op'ların yeniden paketlenmesi (çift gönderim) | KANITLANDI (PROBE2) |
| 7 | Orta | Ekonomik: op fiyatı bundler'ın ödediği fiyatı karşılamıyor (zarar griefing) | KOD İNCELEMESİ + PROBE4 |
| 8 | Orta | Hız sınırı: batch öğesi başına sayılmıyor, taşma kovası paylaşımı, proxy arkasında tek kova | KANITLANDI (PROBE3) + KOD İNCELEMESİ |
| 9 | Orta | HTTP katmanında zaman aşımı ve eşzamanlılık sınırı yok (yavaş istemci) | KOD İNCELEMESİ; DOĞRULANMADI (deney yok) |
| 10 | Orta | `eth_estimateUserOperationGas` durumsuz kontrolsüz, her çağrı RPC kotası harcar | KOD İNCELEMESİ |
| 11 | Orta (şartname) | `eth_getUserOperationReceipt`: `success` ve gaz değerleri tx düzeyinde | KOD İNCELEMESİ |
| 12 | Orta (koşullu) | `HandleOpsFailure::Other` ile zehirli op sürekli en üstte kalır, cüzdanlar cezalanır | DOĞRULANMADI |
| 13 | Düşük | Başlangıç hata iletisinde ayrıntı yok ("Internal error") | KOD İNCELEMESİ |
| 14 | Düşük | Özel anahtarlar `Config` ve ortam değişkeninde süreç boyunca duruyor, zeroize yok | KOD İNCELEMESİ |
| 15 | Düşük | İşlem imzasındaki `chain_id` her gönderimde RPC'den alınıyor, başlangıçtakiyle karşılaştırılmıyor | KOD İNCELEMESİ |
| 16 | Düşük | `scrub()` yalnızca ham URL metnini siliyor (derinlemesine savunma) | Mevcut hâlde sızıntı YOK (PROBE5) |
| 17 | Düşük | Reorg/derinlik yok, kalıcılık yok, `validUntil` yorumu, estimate nonce varsayılanı, `banned_addresses` kapsamı | KOD İNCELEMESİ |

Olumlu sonuçlar (bulgu çıkmadı) en altta "Doğrulanan güvenli noktalar" bölümündedir.

---

## 1. Yüksek: TTL, `validUntil` ve ücret tabanı uygulanmıyor, havuz kalıcı olarak şişirilebilir

Konum:
- `src/mempool.rs:255` `Mempool::expire` tanımlı. Kod tabanında (testler hariç) hiçbir yerde çağrılmıyor.
  `grep -rn "expire(" src` yalnızca `mempool.rs` testlerini döndürüyor. `main.rs` ve `bundler.rs` çağırmıyor.
- `src/validation.rs:62-125` (`check_stateless`) ve `validate`: `maxFeePerGas` için alt sınır yok.
- `src/mempool.rs:213` (`take_batch`): `maxFee < base_fee` olan op'u seçmez ama havuzdan da silmez.

Senaryo:
1. Saldırgan, `maxFeePerGas = 1 wei` ve `maxPriorityFeePerGas = 0` olan op'lar gönderir. Önfinansman (`prefund`) fiyatla orantılı olduğundan milyonlarca kat ucuzdur. Doğrulama geçer (PROBE4: `stateless_maxfee_1wei_ok=true`). `maxFee` ile `baseFee` karşılaştırması hiçbir yerde yapılmıyor.
2. Bu op'lar `take_batch` tarafından hep atlanır, hiç paketlenmez.
3. TTL (1800 sn) ve `validUntil` hiç uygulanmadığı için kayıtlar süresiz kalır.
4. Havuz (`pool_max_size`, varsayılan 5000) dolar ve meşru kullanıcılar `PoolRejected: pool is full` alır. Sayfa yeniden başlatılana kadar düzelmez.
5. `max_ops_per_sender = 4` sınırı gönderen başınadır. Kontrafaktüel (initCode'lu) hesap adresleri neredeyse bedavadır, dolayısıyla engel olmaz.

Etki: Servisin kalıcı reddi (DoS). Aynı yol, op'ların `validUntil` değeri geçtikten sonra da havuzda kalmasına neden olur. Süresi dolmuş op'lar her turda `FailedOp` (AA22) ile elenmeye çalışılır ve tur başına 3 op sınırı vardır (madde 12 ile ilgili).

Düzeltme:
- `bundler::run` döngüsünde (ya da ayrı bir görevde) `pool.expire(now)` çağırın. Dönen hash'ler için `store.set_status(.., Dropped{reason:"expired"})` yazın.
- `validate` içinde `maxFeePerGas >= base_fee * k` (örneğin güncel `base_fee`'in %100'ü veya daha fazlası) ve `maxPriorityFeePerGas >= min_tip` zorunlu kılın. `take_batch` seçemediği op'ları belirli bir süre sonra silsin.
- Havuz dolunca en düşük ücretli op'u atan bir tahliye (eviction) politikası ekleyin.

## 2. Yüksek: RPC çağrılarında zaman aşımı yok, bundler ve cüzdan havuzu kilitlenebilir

Konum:
- `src/chain_alloy.rs:65` `RootProvider::new_http(url)`: varsayılan reqwest istemcisi, zaman aşımı yok.
- Etkilenen çağrı noktaları: `bundler.rs:300` (`refresh_balances`, `run` döngüsünde sıralı bekleme), `bundler.rs:242` (`track` içinde `receipt`; zaman aşımı kontrolü yalnızca çağrı döndükten sonra yapılır), `rpc.rs` içinde her `validate` (3 sıralı zincir çağrısı).

Kanıt (PROBE6): kabul eden ama hiç yanıt vermeyen sahte bir RPC sunucusuna `entry_point_nonce` çağrısı 8 sn içinde dönmedi (`returned_within_8s=false`). Bu, sınırsız beklemeyi gösterir. Yalnızca 8 sn gözlendi, sınırsızlık reqwest varsayılanına dayanıyor.

Etki:
- `track()` içindeki `receipt()` askıda kalırsa `receipt_timeout_secs` (120 sn) hiç devreye girmez. `wallets.release()` hiç çağrılmaz, cüzdanın `pending` sayacı sızar. `max_pending = 3` ardışık askıdan sonra cüzdan kalıcı olarak kullanılamaz hâle gelir. Op'lar da `in_flight` içinde kalır, yeniden paketlenmez.
- `refresh_balances` veya `bundle_once` askıda kalırsa `run` döngüsünün tamamı durur.
- JSON-RPC işleyicilerinde askıdaki çağrı, istek işleyici görevini ve istemci bağlantısını süresiz tutar.
- RPC sağlayıcısının geçici donması bile kalıcı hasar bırakır (yeniden başlatma gerekir).

Düzeltme: `reqwest::Client::builder().timeout(..).connect_timeout(..)` ile istemci oluşturun (`alloy` HTTP taşıyıcısına `Http::with_client`). Ayrıca çağrı sarmalayıcıda `tokio::time::timeout` kullanın. `track` içinde her `receipt()` çağrısını kalan süreye göre sınırlayın.

## 3. Yüksek (şartname uyumu): ERC-7562 doğrulama kuralları ve itibar sistemi yok

Konum: `src/chain_alloy.rs:222-262` (`simulate_validation`) yalnızca düz `eth_call`. `debug_traceCall` / opcode ve depolama izleme yok (`grep trace src` boş). `Validator` factory/paymaster için stake, itibar ya da aynı paymaster/factory başına limit uygulamıyor.

Senaryo (DOĞRULANMADI, kod incelemesine dayanıyor): doğrulama aşamasında `TIMESTAMP`, `COINBASE`, başka hesapların depolaması gibi bundle içinde veya bloklar arasında değişebilen duruma bağlı çalışan bir hesap simülasyonu geçer. `estimate_handle_ops` ile `send_handle_ops` arasındaki aralıkta (veya madenciye düşene kadar) durum değiştirilirse `handleOps` revert olur. Bundler tüm işlem gazını öder, hiçbir ücret geri alınmaz. Aynı paymaster'ın tek depozitosuna yaslanan çok sayıda op her biri tek başına simülasyonu geçer ama birlikte FailedOp (AA31) üretir.

Etki: Tekrarlanan gaz kaybı ve bundle'ın tümü reddedilir (masum op'lar dahil). Bu, v0.6 bundler şartnamesinin (özellikle opcode/depolama kuralları ve reputation) amaçladığı saldırıdır.

Düzeltme: En azından (a) `debug_traceCall` tabanlı yasak opcode/depolama erişimi kontrolü, (b) paymaster/factory için stake ve op sayısı sınırı (reputation), (c) bundle gönderiminden hemen önce son simülasyon (zaten tahmin yapılıyor, ama durum penceresi kalıyor), (d) hızlı revert algılamasında o bundle'ın op'larını tek tek ayrıştırma. Bunlar uygulanana dek servisi yalnızca güvenilir istemcilere/özel RPC arkasında çalıştırın ve README'de belirtin.

## 4. Orta: `initCode` ve `paymasterAndData` için boyut sınırı yok

Konum: `src/validation.rs:104-125` yalnızca alt sınır (20 bayt) kontrolü yapıyor. `callData` 24 576 bayt (`main.rs`), `signature` 4096 bayt ile sınırlı, ama `initCode` ve `paymasterAndData` yalnızca HTTP gövde sınırıyla (256 KiB, `rpc.rs` `MAX_BODY_BYTES`) sınırlı.

Kanıt (PROBE4): 200 000 baytlık `initCode` ve 200 000 baytlık `paymasterAndData` ile `check_stateless` başarılı (`stateless_big_initcode_paymaster_ok=true`).

Etki: Her kabul edilen op havuzda ve `OpStore` içinde tam kopya olarak tutulur. Havuz 5000 × ~250 KiB ≈ 1.2 GiB; `OpStore` (kapasite 50 000, `main.rs`) 50 000 × ~250 KiB ≈ 12 GiB'a kadar büyüyebilir. Op'un gerçek simülasyonu geçmesi gerekir (kontrol eden bir factory veya fazladan veriyi yok sayan bir paymaster). Bu uçtan uca DOĞRULANMADI, yalnızca durumsuz kontrolün sınır koymadığı kanıtlandı. Madde 1 ile birleşince süresiz bellek tutulur.

Düzeltme: `init_code.len()` ve `paymaster_and_data.len()` için sınır (ör. 4 KiB ve 4 KiB, ya da toplam op boyutu için `max_op_bytes`). `OpStore` kapasitesini bayt cinsinden sınırlayın veya durum kaydında op gövdesini tutmayın.

## 5. Orta: Revert eden `handleOps` işlemi op'ları "Included" yapıp havuzdan siliyor

Konum: `src/bundler.rs:260-278` (`track`). `receipt.success == false` olduğunda bile her op `OpStatus::Included{success:false,..}` yapılır, `pool.remove(&report.included)` çağrılır. Bu davranış `track_tx_revert_included_false` testinde bilinçli olarak kodlanmış.

Kanıt (PROBE1): revert eden makbuz sonrası `status=Included{..success:false..}` ve `pool_len=0`.

Neden sorun: `handleOps` işlemi revert ederse hiçbir UserOperation yürütülmemiştir, hesapların nonce'u artmamıştır. Dolayısıyla op'lar "dahil edilmiş" sayılmamalı. Zararsız op'lar tek bir kötü niyetli op yüzünden havuzdan atılır ve istemci `eth_getUserOperationReceipt` ile (başarısız ama dahil edilmiş) yanlış bilgi alır (bkz. madde 11). Madde 3'teki saldırıyla birlikte masum op'lar sessizce kaybolur.

Düzeltme: `receipt.success == false` durumunda op'ları havuzda bırakın (veya `Dropped{reason:"bundle reverted"}` yazıp istemciye anlamlı hata verin) ve yeniden tahmin/ayrıştırma ile tek tek eleyin. Op'ların gerçek sonucu için `UserOperationEvent` günlüklerini okuyun.

## 6. Orta: Makbuz zaman aşımından sonra aynı op'ların yeniden paketlenmesi

Konum: `src/bundler.rs:244-250` (`track` zaman aşımı dalı) ve `bundler.rs:211-225` (`select_batch`).

Kanıt (PROBE2): `receipt_timeout_secs = 0` ile ilk tx hâlâ madenlenmemişken (`track` hata döndü) op havuzda duruyor (`pool_len=1`), durum `Submitted`, ve `bundle_once` ikinci kez gönderim yaptı (`second_bundle_sent=true sends=2`).

Senaryo: Gönderilen tx düşük ücret veya tıkanıklık nedeniyle 120 sn içinde madenlenmez (bundler ücreti sabit `2*base+tip`, ücret artırma/değiştirme yok). Zaman aşımında `clear_in_flight` çağrılır ve aynı op'lar başka bir nonce ile yeniden gönderilir. İlk tx sonradan madenlenirse ikincisi `AA25 invalid account nonce` ile revert eder (bundler iki kez gaz öder; madde 5 nedeniyle ikinci tx'in op'ları "Included/failed" olur). Bundler gaz kaybeder, durum kayıtları tutarsız olur. Ayrıca ilk tx madenlendiğinde bu op'lar sonraki tahminde `FailedOp` ile `Dropped` yazılır, oysa gerçekte dahil edilmiştir.

Düzeltme: Zaman aşımında yeniden paketlemeden önce eski tx'in durumunu sorgulayın, ücret artırarak aynı nonce'u değiştirin (replace-by-fee) veya tx'i iptal edin. Gönderilmiş tx hash'lerini op ile ilişkilendirip makbuz geç gelirse durumu `Included` yapın.

## 7. Orta: Ekonomik zarar (bundler'ın ödediği fiyat op'tan fazla olabilir)

Konum: `src/bundler.rs:175-179` (`max_fee = 2*base + tip`, `tip` ağdan alınan `eth_maxPriorityFeePerGas`), `src/mempool.rs:213+` seçim koşulu yalnızca `maxFee >= base_fee`.

Senaryo (KOD İNCELEMESİ, ekonomik sonuç sayısal olarak DOĞRULANMADI): EntryPoint v0.6, bundler'a op başına `min(maxFeePerGas, maxPriorityFeePerGas + block.basefee)` kadar öder. Bundler ise etkin olarak `baseFee + tip` öder. Op'un `maxPriorityFeePerGas`'ı sıfır ve `maxFeePerGas`'ı `baseFee`'e eşit/yakın seçilirse (doğrulama geçer, bkz. madde 1) bundler her op için `tip × kullanılan gaz` kadar zarar eder. Taban ücret, simülasyon/seçim ile dahil olma arasında yükselirse (blok başına en fazla %12,5) zarar artar. Saldırganın maliyeti yalnızca kendi op'unun önfinansmanıdır.

Düzeltme: Seçim ve doğrulamada op'un etkin fiyatını bundler'ın ödeyeceği fiyatla karşılaştırın (`min(maxFee, baseFee + opTip) >= baseFee + bundlerTip`, ya da yapılandırılabilir alt oran). Taban ücret payı için marj bırakın. Ayrıca `tip` ve `max_fee` için üst sınır (`MAX_FEE_CAP`) koyun, böylece bozuk bir RPC yanıtı cüzdanı boşaltmaz.

## 8. Orta: Hız sınırı atlatmaları ve kendi kendine DoS

Konum: `src/rpc.rs:555-562` (`post_rpc`), `rpc.rs:473-484` (`RateLimiter::allow`), `rpc.rs:32` (`MAX_BATCH = 20`).

a) Sayım HTTP isteği başınadır. Tek istekte 20 öğeli batch (her öğe 1-4 sıralı zincir RPC'si) dakikada 600 istek ile 12 000 öğe/dk/IP demektir. `eth_sendUserOperation` öğesi başına (`entry_point_nonce`, `code_size`, `simulate_validation`) 3 RPC çağrısı yapılır, yani IP başına ~36 000 RPC çağrısı/dk'ya kadar. Üst akış RPC kotasını tüketir.

b) Taşma kovası (KANITLANDI, PROBE3): tablo `MAX_TRACKED_IPS = 10 000` girişe ulaştığında, yeni IP'ler tek bir ortak `"__tasma__"` kovasını paylaşır. Testte 10 000 farklı anahtar sonrası `legitA` 600 isteği tüketti, ardından `legitB` reddedildi (`legitB_allowed_after=false`). Eski girişler yalnızca 2 dakikadan sonra temizlenir. IPv6'da tek bir /64 blok içinde 10 000 farklı adres üretmek kolaydır (anahtar IP metni, /64'e kısaltılmıyor). Saldırgan tabloyu doldurduğu sürece yeni meşru istemcilerin tamamı tek 600/dk kovasına düşer.

c) `X-Forwarded-For` ile atlatma YOK: kod yalnızca `ConnectInfo` kullanıyor, başlığı okumuyor (olumlu). Ancak ters vekil (reverse proxy) arkasında tüm istemciler aynı IP'den görünür ve tek kovayı paylaşır (kendi kendine DoS). Yapılandırılabilir güvenilir-proxy desteği yok.

Düzeltme: Öğe başına (batch içindeki her istek için) sayım yapın. IPv6'yı /64'e kısaltın. Taşma durumunda ortak kova yerine en eski girişi çıkarın veya yeni IP'leri daha düşük limitle ayrı ayrı sayın. İsteğe bağlı güvenilir `X-Forwarded-For` / PROXY protokolü desteği ekleyin.

## 9. Orta: HTTP katmanında istek zaman aşımı, bağlantı ve eşzamanlılık sınırı yok

Konum: `src/main.rs` (`axum::serve` doğrudan), `src/rpc.rs:555-580` (`to_bytes` ile gövde okuma).

Senaryo (KOD İNCELEMESİ, DOĞRULANMADI, deney yapılmadı): axum/hyper varsayılanlarıyla başlık ve gövde okuma zaman aşımı, eşzamanlı bağlantı sınırı ve istek başına toplam süre sınırı yok (`tower-http` içindeki `limit` özelliği bağımlılıkta olmasına rağmen `TimeoutLayer`/`ConcurrencyLimitLayer` kullanılmıyor). Çok sayıda yavaş bağlantı (slowloris) dosya tanıtıcılarını ve bellek tamponlarını tüketebilir. Hız sınırı gövde okunmadan önce uygulanıyor (iyi), ama yalnızca IP başına ve istek açıldıktan sonra, bağlantı başına değil.

Düzeltme: `tower_http::timeout::TimeoutLayer`, `tower::limit::ConcurrencyLimitLayer`, hyper `header_read_timeout`, bağlantı sayısı sınırı (ör. `tower::limit` veya ters vekil).

## 10. Orta: `eth_estimateUserOperationGas` durumsuz kontrol yapmıyor

Konum: `src/rpc.rs:410-448`. `parse_op` sonrası `check_stateless` çağrılmıyor. Gaz alanları, `initCode` boyutu, yasaklı adresler denetlenmiyor. Tek istek 256 KiB'a kadar `initCode`/`callData` ile `simulateValidation` `eth_call`'una dönüşür; kullanıcı kontrollü `verificationGasLimit` doğrudan düğüme iletilir. Hız sınırı sınırlıdır (madde 8a), yani üst akış düğümü için ucuz bir CPU/kota tüketme yolu.

Düzeltme: Estimate yolunda da boyut/yasak adres kontrollerini uygulayın ve `verificationGasLimit` üst sınırını koruyun (`SIM_VERIFICATION_GAS` zaten var, ama kullanıcı sıfırdan büyük değer verirse atlanıyor).

## 11. Orta (şartname uyumu): `eth_getUserOperationReceipt` değerleri tx düzeyinde

Konum: `src/rpc.rs:322-340`; `bundler.rs:260-272`. `success` ve `actualGasUsed/actualGasCost` tüm `handleOps` işleminin sonucuna ve toplam gazına eşitlenir. Şartname bunları op'a özel `UserOperationEvent` (success, actualGasCost, actualGasUsed) ile tanımlar. Aynı bundle'daki 10 op'un her biri, tüm işlemin gazını kendi gazı gibi raporlar. Bir op'un `execution` revert'ü (tx başarılıyken op başarısız) `success:true` görünür. `receipt` alanında yalnızca üç alan var (tam makbuz ve günlükler yok).

Düzeltme: Makbuz günlüklerinden `UserOperationEvent` ayrıştırıp op başına değerleri yazın.

## 12. Orta (koşullu, DOĞRULANMADI): `HandleOpsFailure::Other` zehirli op ve cüzdan cezası

Konum: `src/bundler.rs:167-169`. `FailedOp` olmayan her tahmin hatası (`Other`) cüzdanı başarısız sayar (`release(.., false)`) ve op'ları havuzda bırakır. Sonraki tur aynı en yüksek ücretli op'u yeniden seçer. 3 ardışık hatadan sonra cüzdan 60 sn soğumaya girer (`wallets.rs:91`). Hata op'tan kaynaklanıyorsa (ör. `FailedOp` olarak çözümlenemeyen bir revert) bundler tüm havuz için sürekli tıkanır. Bunu gerçekten tetikleyen bir op bu denetimde üretilmedi; `FailedOp`'un her durumda yakalanıp yakalanmadığı düğüm istemcisine bağlıdır. Geçici ağ hataları da cüzdanı cezalandırır (hata sayacı).

Düzeltme: `Other` hatalarını geçici (ağ) ve kalıcı (op kaynaklı) diye ayırın, ikincisinde op'u tek tek simüle ederek eleyin. Ağ hatalarında cüzdan sayacını artırmayın.

## 13. Düşük: Başlangıç hata iletisi ayrıntı vermiyor

Konum: `src/error.rs:18` (`#[error("Internal error")]`), `src/main.rs` (`AlloyChain::new(...)?`). Geçersiz anahtar/URL durumunda `BundlerError::Internal("invalid private key at index 0")` oluşur, ancak `Display` yalnızca "Internal error" yazar ve `main` bunu `?` ile döndürür. Operatör neyin yanlış olduğunu göremez. Güvenlik açığı değil, ama sızıntıyı önleme tasarımının yan etkisi. Düzeltme: `main`'de `map_err(|e| anyhow!("{e:?}"))` yerine, ayrıntıyı anahtar içermeden sıra numarasıyla yazdırın (anahtar zaten ayrıntıda yok).

## 14. Düşük: Özel anahtarların bellekte ve ortamda kalması

Konum: `src/config.rs` (`private_keys: Vec<String>`), `src/main.rs` (`cfg` süreç boyunca yaşıyor). Anahtarlar düz `String` olarak kalır, `zeroize` yok, ortam değişkeni `/proc/<pid>/environ` içinde süreç boyunca okunabilir (aynı kullanıcı/root). `Config` türünde `Debug` türetilmemiş (olumlu), `hide_env_values = true` (yalnızca `--help`'te). Düzeltme: imzalayıcılar oluşturulduktan sonra `cfg.private_keys` boşaltılıp sıfırlansın, `std::env::remove_var` (Rust 2024'te `unsafe`) veya anahtarı dosyadan/sır yöneticisinden okuma desteği. `--private-keys` bayrağı CLI'dan kabul ediliyor (`ps`'te görünür); README uyarıyor ama bayrak reddedilmiyor.

## 15. Düşük: İşlem imzasındaki `chain_id` her gönderimde RPC'den

Konum: `src/chain_alloy.rs:309`. `TxEip1559.chain_id` her `send_handle_ops` çağrısında `eth_chainId` ile alınıyor, başlangıçta `main.rs` tarafından alınan ve `userOpHash` hesabında kullanılan değerle karşılaştırılmıyor. Bir yük dengeleyici/failover farklı ağa düşerse bundler başka ağ için imzalar (EIP-1559 `chain_id` tekrar oynatmayı o ağda önler ama istenmeyen bir ağa tx gönderir). Düzeltme: başlangıç değerini saklayıp her çağrıda eşleşmeyi zorunlu kılın (ve fazladan RPC'yi kaldırın).

## 16. Düşük: `scrub()` ve URL/anahtar sızıntısı (mevcut hâlde sızıntı yok)

Konum: `src/chain_alloy.rs:72-78`. Sızıntıyı yalnızca ham `rpc_url` metnini `<rpc>` ile değiştirerek önlemeyi hedefler.

Deney (PROBE5): bağlanamayan hedefle `chain_id()` çağrıldı, URL içinde `SECRETKEY`/`SECRETPW` olan 7 biçim denendi (sondaki satır sonu, baştaki boşluk, büyük harfli şema/host, kullanıcı:parola, yüzde kodlama, `..` segmenti). Hiçbirinde ileti URL'yi içermedi (`msg=eth_chainId: error sending request`). Yani bugünkü reqwest sürümü hata metnine URL'yi yazmıyor ve `scrub` ikinci savunma hattı. Sızıntı bulunmadı.

Kalan risk (DOĞRULANMADI): HTTP durum kodu hataları (örn. 401/429 gövdesi) veya reqwest/alloy sürüm yükseltmesi sonrası hata metni URL içerebilir. `scrub` ham metin eşleştirdiği için normalleştirilmiş biçimleri (büyük/küçük harf, varsayılan port, yüzde kodlama, boşluk) kaçırır. Hatalar yalnızca günlüğe gider, istemciye `Internal error` döner (bkz. `error.rs:66`, `rpc.rs` `error_response`). `RUST_LOG=trace/debug` ile hyper/reqwest günlükleri yönlendirmede tam URL yazabilir (DOĞRULANMADI). Düzeltme: `scrub`'ı `Url` nesnesinin normalleştirilmiş metni, yol ve sorgu bileşenleriyle de çalıştırın; üretimde `RUST_LOG`'u `info` ile sınırlayın.

## 17. Düşük: Diğer gözlemler

- Reorg/onay derinliği yok (`bundler.rs` `track`): makbuz ilk görüldüğünde `Included` yazılır. Reorg'da durum güncellenmez. KOD İNCELEMESİ.
- Kalıcılık yok: havuz ve durum deposu bellekte. Yeniden başlatmada bekleyen op'lar ve gönderilmiş tx'lerin izi kaybolur. KOD İNCELEMESİ.
- `SimulationOutcome.valid_until` yorumu "0 = süresiz" diyor (`types.rs`). v0.6 `EntryPoint` ayrıştırması `validUntil == 0` değerini `type(uint48).max` yapar, dolayısıyla simülasyondan gelen değer büyük olasılıkla 0 olmayacak. Davranış her iki durumda da doğru (`validation.rs:171`, `mempool.rs:255`), yalnızca yorum yanıltıcı olabilir. DOĞRULANMADI (gerçek EntryPoint ile denenmedi).
- `eth_estimateUserOperationGas` için boş `nonce` sıfır kabul edilir (`rpc.rs:fill_estimate_defaults`); mevcut bir hesap için AA25 dönebilir. Kullanılabilirlik.
- `banned_addresses` yalnızca `sender`, `factory`, `paymaster` için uygulanıyor (`validation.rs:122-140`). `config.rs`'deki açıklama "yasaklı hedef sözleşmeler" diyor, `callData` hedefleri kontrol edilmiyor.
- `send_handle_ops` nonce'u `eth_getTransactionCount("pending")` ile alıyor (`chain_alloy.rs:313`). `bundle_once` seri çalıştığı için tek düğümde nonce çakışması yok. Birden çok düğüme dağılan yük dengeleyicide `pending` sayısı geride kalırsa çakışma olabilir (DOĞRULANMADI).
- Gaz limiti, cüzdan bakiyesi ile karşılaştırılmıyor (`min_balance` sabit 0,01 ETH, `wallets.rs`).
- Zehirli/kötü op'lar FailedOp turlarında tur başına en çok 3 tane elenir (`max_failed_op_rounds`, `bundler.rs:148`); her turda 4 tahmin RPC'si harcanır. Düşük.

---

## Doğrulanan güvenli noktalar (bulgu çıkmadı)

- **Özel anahtar sızıntısı**: `Config` `Debug` türetmiyor, `AlloyChain` özel `Debug` (anahtar ve URL yazmıyor, `chain_alloy.rs:34`). Anahtar ayrıştırma hataları `invalid private key at index N` ile ayrıntıyı atıyor (`chain_alloy.rs:57-61`). `tracing` çağrıları (main.rs, rpc.rs, bundler.rs) yalnızca adres, tx hash, sayaç yazıyor. Havuz ve dizin içinde sabit kodlanmış gizli anahtar bulunmadı (`grep` 64 hanelik hex: yalnızca belgelerdeki örnek hash'ler). İstemciye `Internal` ayrıntısı gönderilmiyor (`error.rs:66`).
- **Panik taraması** (okuma ile): üretim kodunda istemci girdisiyle tetiklenebilen `unwrap/expect` bulunmadı. İndeksleme `g.entries[&eski_hash]` (`mempool.rs`) havuz değişmezi ile güvenli (`by_sender` yalnızca `entries` içinde olan hash'leri tutuyor). `kuyruklar[j].front().unwrap()` (take_batch) güvenli. `wallets_addrs[0]` boş olmama kontrolünden sonra. Sayısal dönüşümler: `U256`'dan `u64`'e `u256_to_u64` doygunluklu, `ri.validAfter.to::<u64>()` uint48 olduğu için güvenli, `usize::try_from(opIndex)`, `saturating_*` yaygın. `op_index >= entries.len()` kontrolü var (`bundler.rs`). Fuzz/proptest ile deneysel doğrulama YAPILMADI. serde derinlik sınırı varsayılan (128).
- **Cüzdan acquire/release**: `bundle_once` içinde her çıkış yolu `release` veya `cancel` çağırıyor (boş giriş listesi, FailedOp tur sınırı, `Other`, gönderim hatası, başarı → `track`). Sızıntı yalnızca RPC askıda kalırsa (madde 2).
- **Nonce anahtarı**: `validate` anahtarı `nonce >> 64`, dizi `& u64::MAX` ile ayırıyor ve `getNonce(sender, key)` ile karşılaştırıyor (`validation.rs`). `encode_get_nonce` anahtarı 192 bite maskeliyor.
- **Hash ve imzalama**: `userOpHash` ayrı bir viem test vektör kümesi ile eşleşiyor (testlerde). İşlem EIP-1559 (`TxEip1559`) ve `chain_id` içeriyor, bu nedenle EIP-155 tekrar oynatma koruması var. Aggregator'lı sonuçlar `UnsupportedAggregator` ile reddediliyor, `sigFailed` reddediliyor, `validAfter`/`validUntil` marjları (30 sn) uygulanıyor.
- **X-Forwarded-For**: kullanılmıyor, sahtecilik ile hız sınırı atlatılamaz.
- **Gövde boyutu**: 256 KiB sınırı gövde okunurken uygulanıyor, batch en çok 20 öğe.
- **Aynı op çift ekleme**: havuzda `hash` tekrarı reddediliyor, `(sender, nonce)` yerine koyma için %10 artış her iki ücrette zorunlu.

## Yeniden üretme

Kopyada: `cd /tmp/claude-1000/s/674011726426/scratchpad/p && CARGO_TARGET_DIR=/mnt/m2data/paketci-sec-target nice -n 10 cargo test --offline --test sec_probe -- --nocapture --test-threads=1` ve `cargo test --offline --lib sec_probe -- --nocapture`. Probe testleri gerçek depoya eklenmedi.
