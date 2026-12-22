# paketci mimarisi

Bu belge `src/` altındaki modüllerin görevini ve aralarındaki akışı anlatır. Tüm modüller yazılmıştır; anlatılanlar `src/` içindeki gerçek koda göre doğrulanmıştır (`todo!()` kalmadı). Kodda bulunmayan ya da yarım kalan davranışlar ilgili yerde açıkça belirtilir.

## Modüller

| Modül | Görev |
|---|---|
| `config.rs` | Komut satırı / ortam değişkeni yapılandırması (`clap`). Özel anahtarlar `hide_env_values` ile gizlenir. |
| `types.rs` | `UserOperation` (v0.6, camelCase JSON, bilinmeyen alana izin yok), `SimulationOutcome`, `TxReceiptInfo`, `OpStatus` yaşam döngüsü. |
| `error.rs` | `BundlerError` ve JSON-RPC hata kodlarına eşleme. `Internal` ayrıntısı dışarı verilmez. |
| `abi.rs` | EntryPoint v0.6 ABI'si: `userOpHash`, `handleOps`/`simulateValidation`/`getNonce` kodlama, revert verisi çözme (`FailedOp`, `ValidationResult` vb.), `validationData` ayrıştırma. |
| `chain.rs` | `Chain` trait'i: zincire erişim sözleşmesi. Testlerde sahte uygulama kullanılır. |
| `chain_alloy.rs` | `Chain`'in gerçek uygulaması: `alloy` HTTP sağlayıcı ve yerel imzalayıcılar. Çağrılar `raw_request` ile yapılır; düğümlerin revert verisini farklı biçimlerde taşımasına karşı elle ayrıştırılır. |
| `validation.rs` | `Validator`: durumsuz kurallar (`check_stateless`) ve zincir üstü doğrulama (`validate`). |
| `mempool.rs` | `Mempool` (bekleyen işlemler) ve `OpStore` (hash -> işlem + durum, sınırlı kapasite). |
| `wallets.rs` | `WalletPool`: bundler cüzdanları arasında seçim, bekleyen işlem sayacı, hata/soğuma. |
| `bundler.rs` | `Bundler`: `bundle_once` (seç, tahmin et, gönder), `track` (makbuz izleme), `run` (arka plan döngüsü). Gönderilmiş işlemleri `in_flight` tablosunda tutar; bunlar ve aynı göndericinin sonraki işlemleri yeniden paketlenmez. |
| `rpc.rs` | axum tabanlı JSON-RPC sunucusu: `handle_rpc` (HTTP'den bağımsız çekirdek), `router` (POST `/`, GET `/health`), IP başına hız sınırı, CORS, 256 KB gövde sınırı, toplu istek (en çok 20). |
| `main.rs` | Hepsini bağlar: yapılandırma, zincir kimliği, havuz, doğrulayıcı, cüzdanlar, paketleyici, sunucu, düzgün kapanış. |

Bağımlılık yönü: `rpc` -> `validation`, `mempool`, `chain`; `bundler` -> `chain`, `mempool`, `wallets`; `validation` -> `chain`, `abi`. Zincire erişen her modül `Arc<dyn Chain>` kullanır, bu yüzden hepsi gerçek düğüm olmadan test edilebilir.

## Veri akışı

```
gönder        doğrula                    havuz            paketle                  izle
------        -------                    -----            -------                  ----
eth_send  ->  check_stateless        ->  Mempool.add  ->  take_batch          ->  receipt
UserOp        nonce, kod/initCode,       OpStore.insert    tahmin (FailedOp       OpStatus:
              simulateValidation,        (Pending)         ile çıkar)              Included /
              imza, zaman aralığı                          send_handle_ops         Dropped
                                                           (Submitted)
```

1. **Gönder.** İstemci `eth_sendUserOperation([op, entryPoint])` çağırır. `entryPoint` verilmişse yapılandırılandan farklı olması -32602 ile reddedilir (parametre atlanabilir).
2. **Doğrula.** `Validator::validate` sırayla:
   - `check_stateless`: sender sıfır adres olamaz; `verificationGasLimit` <= `MAX_VERIFICATION_GAS`; `callGasLimit + verificationGasLimit + preVerificationGas` <= `MAX_BUNDLE_GAS`; `callData` <= 24576 bayt; `maxPriorityFeePerGas` <= `maxFeePerGas`; `preVerificationGas` sıfırdan büyük ve en çok 5.000.000; `initCode` ve `paymasterAndData` boşsa ya da en az 20 bayt (adres); imza <= 4096 bayt; sender, factory ve paymaster yasaklı listede olamaz.
   - Nonce: üst 192 bit anahtar, alt 64 bit dizidir. İşlemin dizisi zincirdeki `getNonce`'tan küçükse "nonce too low".
   - Sender kodu ile `initCode` tutarlı olmalı: kod yok ve `initCode` boşsa ya da kod var ve `initCode` doluysa red.
   - `simulateValidation`: imza hatası `InvalidSignature` (-32507); geçerlilik penceresi çok yakında bitiyorsa (en az 30 sn kalmalı) ya da `validAfter` 30 sn'den fazla ilerideyse `ShortDeadline` (-32503); simülasyon reddederse -32500/-32501.
   - Sonuç olarak `userOpHash`, `validUntil` ve `prefund` döner.
3. **Havuz.** `Mempool::add` kuralları aşağıda. Başarılıysa `OpStore`'a `Pending` olarak yazılır ve istemciye hash döner. Bir işlem değiştirildiyse eski işlemin durumu `Dropped("replaced")` olur (kaydı depoda kalır).
4. **Paketle.** Arka plan döngüsü her `BUNDLE_INTERVAL_MS`'de (önce cüzdan bakiyelerini yenileyerek) `bundle_once` çalıştırır: ağ ücretini okur, yolda olmayan işlemler arasından `take_batch` ile seçer, cüzdan seçer, `handleOps` için gaz tahmin eder ve işlemi gönderir; durum `Submitted { tx_hash }` olur. Gaz limiti `tahmin * 110 / 100` (`gas_buffer_percent` = 10); `maxPriorityFeePerGas` = ağın önerdiği bahşiş, `maxFeePerGas` = `2 * baseFee + bahşiş`. Paket sonucu beklenmeden döngü sürer; her paket için ayrı bir görevde `track` çalışır.
5. **İzle.** `track`, makbuz gelene ya da zaman aşımına (kodda 120 sn) kadar bekler; makbuz gelince her işlem için `UserOperationEvent` (userOpHash ile eşleşen) okunur ve `Included` olur (blok; `success`, `actualGasUsed`, `actualGasCost` **op başına** zincir olayından; olay bulunamazsa işlem makbuzuna düşülür) ve havuzdan silinir. `handleOps` işlemi revert ederse op'lar zincire girmemiştir: nonce kontrolüyle girenler `Included{success:false}` olur, girmeyenler havuzda kalır ve `max_revert_retries` sonra `Dropped` olur. Makbuz zaman aşımında son bir sorgu yapılır; hâlâ yoksa her op için EntryPoint nonce'una bakılır: nonce ilerlediyse op `Included` (blok 0, `success=false`: bu **'ayrıntı bilinmiyor'** demektir, revert değildir) olur; ilerlemediyse havuzda kalır ve yeniden paketlenebilir (çift gönderim önlenir). `Dropped { reason }`: `FailedOp`, değiştirme (`replaced`), tahliye (`evicted`), süre dolumu (`expired`) ve tekrarlı revert durumlarında yazılır. Tüm zincir çağrılarının zaman aşımı vardır. Döngü her turda TTL'si dolanları (`expire`) düşürür. İstemci sonucu `eth_getUserOperationReceipt` ile okur.

`Mempool::expire(now)` süresi dolanları (TTL ya da `validUntil`) siler, ve paketleme döngüsü bunu her turda çağırır; TTL ve `validUntil` süresi dolumu uygulanır (durum `Dropped{"expired"}`). Havuz sınırları (`POOL_MAX_SIZE`, `POOL_MAX_PER_SENDER`) ise `add` içinde uygulanır.

## Havuz kuralları

- **Kopya.** Aynı hash ikinci kez eklenemez (`Duplicate`).
- **Değiştirme (replacement).** Aynı `(sender, nonce)` için yeni işlem, hem `maxFeePerGas` hem `maxPriorityFeePerGas` değerini eskisine göre **en az %10** artırmalıdır (`ceil(eski * 110 / 100)`). Biri bile yetersizse `ReplacementUnderpriced` döner ve hata, gereken en düşük değerleri taşır. Değiştirme adet değiştirmediği için havuz doluluğuna ve gönderen limitine takılmaz.
- **Sınırlar.** Toplam `POOL_MAX_SIZE`, gönderen başına `POOL_MAX_PER_SENDER`; aşılırsa `Full` ya da `SenderLimit`. Bunlar RPC'de -32504 olarak görünür.
- **Nonce sırası.** İşlemler gönderen başına nonce'a göre sıralı tutulur. `take_batch` bir gönderenin işlemlerini her zaman artan nonce sırasıyla seçer; sıradaki işlem seçilemezse (ücret baseFee altında ya da gaz sığmıyor) o gönderenin kalan işlemleri de atlanır, böylece sıra bozulmaz.
- **Seçim.** Adaylar gönderen kuyruklarının başlarıdır; efektif ücreti `min(maxFeePerGas, baseFee + maxPriorityFeePerGas)` en yüksek olan seçilir. Eşitlikte önce eklenen kazanır, sonra hash sırası belirler. Toplam gaz `max_bundle_gas` altında, adet `max_bundle_size` altında kalır. `take_batch` seçilenleri havuzdan silmez; silme paket sonucu bilindikten sonra yapılır.
- **TTL.** `added_at + POOL_TTL_SECS < now` ya da `validUntil` dolmuşsa işlem silinir.
- **Durum deposu.** `OpStore` en çok 50000 kayıt tutar; dolunca en eski kayıt düşer. Bellek içindir, kalıcı değildir.

## Cüzdan seçimi

`WalletPool::acquire(now)` şu cüzdanları dışlar: soğumada olanlar, bekleyen işlem sayısı `max_pending` (3) olanlar, bilinen bakiyesi `min_balance` altında olanlar (varsayılan 0,01 ETH; bakiye bilinmiyorsa dışlanmaz). Kalanlar arasından `(bekleyen sayısı, hata sayısı, adres)` sırasına göre en küçüğü seçilir; yani en az meşgul, sonra en az hatalı, sonra deterministik olarak en küçük adres. Seçimde bekleyen sayacı artar.

`release(adres, başarı, now)` sayacı düşürür. Başarıda hata sayacı sıfırlanır; ardışık `max_failures` (3) başarısızlıkta cüzdan `cooldown_secs` (60) süre soğumaya alınır. Aynı anda birden fazla cüzdan, farklı paketleri paralel gönderebilir.

## Hata yönetimi

- Tüm hatalar `BundlerError` ile taşınır; `code()` JSON-RPC koduna, `public_message()` istemciye gösterilen metne çevirir. `Internal(ayrıntı)` için ayrıntı yalnızca günlüğe gider.
- `chain_alloy.rs` düğümden gelen revert verisini (`error.data`, düz hex ya da `{"data": ...}`) çözer; bilinmeyen/bozuk veri panik değil `Unknown` üretir.
- **FailedOp ile işlem çıkarma.** `Chain::estimate_handle_ops` başarısızlığı `HandleOpsFailure` olarak verir: `FailedOp { op_index, reason }` ya da `Other(metin)`. `FailedOp` gelirse paketleyici `op_index`'teki işlemi paketten çıkarır, `Dropped { reason }` yapıp havuzdan siler ve kalan işlemlerle yeniden tahmin eder; en çok `max_failed_op_rounds` (3) tur, sınır aşılırsa ya da indeks geçersizse `bundle_once` `Internal` hata verir ve kalan işlemler havuzda kalır. Tüm işlemler düşerse `Ok(None)` döner. `Other` durumunda paket gönderilmez, cüzdan başarısız sayılır ve işlemler havuzda kalır.
- Havuz kilitleri zehirlenmiş (poisoned) olsa da veri kullanılır, çünkü her adımda tutarlı bırakılır; bir iş parçacığının çökmesi tüm servisi düşürmez.

## Eşzamanlılık modeli

- `tokio` çok iş parçacıklı çalışma zamanı. Ana görev axum sunucusunu çalıştırır; ayrı bir görev `Bundler::run` döngüsünü yürütür.
- Ortak durum `Arc` ile paylaşılır: `Mempool`, `OpStore`, `WalletPool` içlerinde `std::sync::Mutex` bulunur. Kilitler kısa tutulur ve `await` boyunca elde tutulmaz (kritik bölümler senkron koddur).
- Zincir çağrıları `async` olan `Chain` trait'i üzerindendir; I/O sırasında hiçbir havuz kilidi tutulmaz.
- Kapanış: Ctrl-C ile sunucu düzgün kapanır, sonra `watch` kanalı üzerinden paketleyiciye durma sinyali gider ve görevin bitmesi beklenir.
- Hız sınırı IP başına kayan pencere sayacıdır (`rpc.rs`; en çok 10000 IP izlenir, tablo dolunca yeni IP'ler ortak bir kovayı paylaşır). Bağlantı IP'si kullanılır, `X-Forwarded-For` okunmaz.
