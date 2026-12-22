# paketci

> **Rust ile yazılmış ERC-4337 (EntryPoint v0.6) bundler.** Hesap soyutlaması işlemlerini (UserOperation) alır, doğrular, havuzda tutar, paketleyip zincire gönderir.

![Lisans: MIT](https://img.shields.io/badge/lisans-MIT-blue)
![Rust 2024](https://img.shields.io/badge/rust-2024-orange)
![EntryPoint v0.6](https://img.shields.io/badge/ERC--4337-EntryPoint%20v0.6-6f42c1)
![Durum: test a%C4%9F%C4%B1](https://img.shields.io/badge/durum-test%20a%C4%9F%C4%B1-yellow)

## Öne çıkanlar

- **JSON-RPC sunucusu** (axum): `eth_sendUserOperation`, `eth_estimateUserOperationGas`, `eth_getUserOperationByHash`, `eth_getUserOperationReceipt`, `eth_supportedEntryPoints`, `eth_chainId`; toplu (batch) istek, CORS, IP başına hız sınırı, gövde boyut sınırı.
- **İşlem havuzu:** ücret artırarak değiştirme (%10), gönderen başına nonce sırası, TTL, ücrete göre paket seçimi.
- **Doğrulama:** durumsuz kurallar + zincir üzerinde `simulateValidation`, nonce, imza ve zaman aralığı denetimi.
- **Paketleyici:** çoklu cüzdan seçimi, gaz tahmini, `FailedOp` ile bozuk işlemi paketten çıkarıp yeniden deneme, makbuz izleme.
- **Doğrulama yöntemi:** `userOpHash` ve ABI kodlaması viem ile bayt bayt çapraz doğrulandı; birim, entegrasyon ve özellik (proptest) testleri; anvil üzerinde gerçek zincir uçtan uca testi (`e2e/`).
- **Güvenlik notları:** özel anahtarlar yalnızca ortam değişkeninde, günlüğe yazılmaz; iç hata ayrıntıları istemciye sızdırılmaz. Bağımsız bir güvenlik denetimi belgesi: [docs/GUVENLIK_DENETIMI.md](docs/GUVENLIK_DENETIMI.md).

## Hızlı başlangıç

```bash
cargo build --release
export RPC_URL=https://...                 # Base Sepolia vb. test ağı
export BUNDLER_PRIVATE_KEYS=0x...          # yalnızca test anahtarı; komut satırına yazma
./target/release/paketci --listen 127.0.0.1:3000
curl -s localhost:3000 -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"eth_supportedEntryPoints","params":[]}'
```

> **Uyarı:** test ağı ve öğrenme amaçlıdır; mainnet için uygun değildir (ERC-7562 kuralları, itibar sistemi ve stake kontrolü yok).

**paketci**, Rust ile yazılmış bir ERC-4337 (EntryPoint **v0.6**) bundler'ıdır. İstemcilerden JSON-RPC ile `UserOperation` alır, doğrular, bellek içi bir havuzda tutar, gruplayıp EntryPoint'in `handleOps` fonksiyonuyla zincire gönderir ve sonucu izler.

Proje, ERC-4337 şartnamesine göre Rust'ta sıfırdan yazıldı. Ayrıntılı tasarım için [docs/MIMARI.md](docs/MIMARI.md), RPC örnekleri için [docs/API.md](docs/API.md) dosyalarına bakın.

## Neden Rust?

- Bundler uzun süre açık kalan, ağdan veri alan bir servistir; bellek güvenliği ve açık hata türleri (`Result`, `thiserror`) burada işe yarar.
- Havuz, cüzdanlar ve paketleme döngüsü aynı anda çalışır. Rust'ın `Send`/`Sync` kuralları ortak durumun yanlış paylaşılmasını derleme aşamasında yakalar.
- `alloy` ile ABI kodlama ve zincir çağrıları tip güvenli yapılır; tek bir ikili dosya olarak dağıtılabilir.

## Durum (lütfen okuyun)

Bu proje **öğrenme ve test ağı amaçlıdır; mainnet için uygun DEĞİLDİR.**

- ERC-7562 (eski adıyla ERC-4337 doğrulama kapsamı kuralları) uygulanmıyor: opcode yasakları, depolama erişim kuralları, itibar (reputation) ve kısıtlama (throttling/banning) sistemi yok.
- Paymaster ve factory için stake/unstake gecikmesi kontrolü yok.
- Doğrulama yalnızca `simulateValidation` sonucuna dayanır; simülasyon ile gerçek yürütme arasında durum değişirse (ör. doğrulama sırasında okunan bir değerin değişmesi) bundler zarar edebilir, yani gaz harcayıp ücret alamayabilir.
- Aggregator (imza toplayıcı) desteklenmiyor.
- Havuz yalnızca bellektedir; süreç kapanınca bekleyen işlemler kaybolur.
- `eth_estimateUserOperationGas` sezgiseldir (bkz. [docs/API.md](docs/API.md)); `callGasLimit` zincirde simüle edilmez.
- Makbuzda `success` / `actualGasUsed` / `actualGasCost` op başına `UserOperationEvent`'ten gelir; `logs` alanı yoktur. Makbuz zaman aşımında nonce ilerlemişse `success=false`, blok 0 'ayrıntı bilinmiyor' anlamındadır, revert değildir.
- Güvenlik denetimi bulgularının güncel durumu [docs/GUVENLIK_DENETIMI.md](docs/GUVENLIK_DENETIMI.md) başındaki tabloda, kalan sınırlar [docs/BILINEN_SINIRLAR.md](docs/BILINEN_SINIRLAR.md) içindedir.

Tüm modüller yazılmıştır (`src/` içinde `todo!()` yoktur) ve bu belgeler gerçek koda göre doğrulanmıştır. `docs/API.md` içindeki yanıtlar `examples/api_ornekleri.rs` çalıştırılarak elde edilmiştir. Ölçüm yapılmamış ya da gerçek bir ağda denenmemiş yerler ilgili bölümde açıkça belirtilir.

## Mimari özet

```
 istemci (cüzdan / dApp)
        |  JSON-RPC (POST /)
        v
 +-------------+     +--------------+     +-----------+
 |  rpc.rs     | --> | validation.rs| --> | mempool.rs|
 | (axum, hız  |     | durumsuz +   |     | havuz +   |
 |  sınırı,    |     | simülasyon   |     | OpStore   |
 |  CORS)      |     +------+-------+     +-----+-----+
 +------+------+            |                   |
        ^                   v                   v
        |             +-----------+       +-----------+      +-----------+
        +-------------| chain.rs  | <---- | bundler.rs| ---> | wallets.rs|
   durum sorguları    | (Chain)   |       | döngü     |      | cüzdan    |
                      +-----+-----+       +-----------+      | seçimi    |
                            |                                +-----------+
                            v
                  chain_alloy.rs  --HTTP-->  Ethereum düğümü (EntryPoint v0.6)
```

Akış: `eth_sendUserOperation` -> doğrulama -> havuz -> periyodik paketleme -> `handleOps` işlemi -> makbuz izleme -> `eth_getUserOperationReceipt`.

## Kurulum ve çalıştırma

Gereksinimler: Rust (edition 2024 desteği olan güncel bir sürüm) ve bir EVM düğümünün HTTP RPC adresi (EntryPoint v0.6 o ağda dağıtılmış olmalı).

```bash
cargo build --release     # ya da: make build
```

Makefile hedefleri: `build`, `test`, `run`, `e2e`, `fmt`, `lint`, `docker` (`make help` listeler). Docker ile çalıştırma için aşağıdaki "Docker" bölümüne bakın.

Çalıştırma örneği (adresler ve anahtar **örnektir**):

```bash
export RPC_URL="https://sepolia.example/rpc"        # örnek adres
export BUNDLER_PRIVATE_KEYS="0x<ornek-gizli-anahtar>"  # virgülle birden fazla olabilir
export LISTEN="127.0.0.1:3000"
export RUST_LOG=info
./target/release/paketci
```

> **Uyarı:** Özel anahtarları komut satırı bayrağı olarak (`--private-keys ...`) vermeyin; kabuk geçmişinde ve `ps` çıktısında görünürler. Yalnızca ortam değişkeni kullanın (ya da izinleri kısıtlı bir `.env` dosyasını kabuğa yükleyin) ve yalnızca test ağı için ayrılmış, az bakiyeli anahtarlar kullanın. En az bir anahtar verilmezse program başlamaz.

Başlangıçta paketci zincir kimliğini düğümden okur (okunamazsa çıkar) ve cüzdan **sayısını**, zincir kimliğini ve EntryPoint adresini günlüğe yazar (anahtarları yazmaz). `BENEFICIARY` verilmezse `handleOps` ücreti `BUNDLER_PRIVATE_KEYS` içindeki ilk anahtarın adresine gider. Ctrl-C ile düzgün kapanır.

## Docker

```bash
docker build -t paketci .
docker run --rm -p 3000:3000 \
  -e RPC_URL=https://sepolia.example/rpc \
  -e LISTEN=0.0.0.0:3000 \
  -e BUNDLER_PRIVATE_KEYS \
  paketci
```

`BUNDLER_PRIVATE_KEYS` değerini kabukta önceden dışa aktarın (`-e ADI` biçimi değeri komut satırına yazmaz); ya da izinleri kısıtlı bir dosyadan `--env-file` ile verin (bkz. `.env.example`; gerçek anahtarı örnek dosyaya yazmayın, `.env` dosyası `.gitignore` ve `.dockerignore` ile dışlanmıştır). Kapsayıcıda `LISTEN` mutlaka `0.0.0.0:3000` olmalıdır; varsayılan `127.0.0.1` dışarıdan erişilemez. Kapsayıcı root olmayan kullanıcıyla çalışır.

## Yapılandırma

Her ayar hem komut satırı bayrağıyla (`--rpc-url`) hem ortam değişkeniyle verilebilir. Değerler `src/config.rs` içindeki tanımlardan alınmıştır.

| Ortam değişkeni | Bayrak | Varsayılan | Açıklama |
|---|---|---|---|
| `RPC_URL` | `--rpc-url` | (zorunlu) | Ethereum düğümü HTTP RPC adresi |
| `ENTRY_POINT_ADDRESS` | `--entry-point` | `0x5FF137D4b0FDCD49DcA30c7CF57E578a026d2789` | EntryPoint v0.6 adresi |
| `BUNDLER_PRIVATE_KEYS` | `--private-keys` | (zorunlu) | Virgülle ayrılmış bundler özel anahtarları |
| `BENEFICIARY` | `--beneficiary` | ilk cüzdan | `handleOps` ücretinin gideceği adres |
| `LISTEN` | `--listen` | `127.0.0.1:3000` | Dinlenecek adres |
| `CORS_ORIGIN` | `--cors-origin` | `*` | İzin verilen CORS kaynağı |
| `RATE_LIMIT_PER_MIN` | `--rate-limit-per-min` | `600` | IP başına dakikada en fazla istek |
| `MAX_BUNDLE_SIZE` | `--max-bundle-size` | `10` | Bir pakette en fazla işlem sayısı |
| `BUNDLE_INTERVAL_MS` | `--bundle-interval-ms` | `2000` | Paketleme döngüsü aralığı (ms) |
| `POOL_MAX_SIZE` | `--pool-max-size` | `5000` | Havuzdaki toplam işlem sınırı |
| `POOL_MAX_PER_SENDER` | `--pool-max-per-sender` | `4` | Bir gönderenden havuzda tutulacak en fazla işlem |
| `POOL_TTL_SECS` | `--pool-ttl-secs` | `1800` | Havuzda bekleme süresi (sn) |
| `MAX_VERIFICATION_GAS` | `--max-verification-gas` | `5000000` | `verificationGasLimit` üst sınırı |
| `MAX_BUNDLE_GAS` | `--max-bundle-gas` | `12000000` | Bir paketin (ve tek işlemin) toplam gaz sınırı |
| `BANNED_ADDRESSES` | `--banned-addresses` | boş | Virgülle ayrılmış yasaklı adresler (sender, factory, paymaster) |
| `RUST_LOG` | - | `info` | Günlük düzeyi (`tracing` süzgeci) |

Kodda sabit olan değerler (bayrağı yok): havuzda değiştirme artışı %10, doğrulamada en az geçerlilik süresi 30 sn, `callData` üst sınırı 24576 bayt, durum deposu kapasitesi 50000, FailedOp ile yeniden deneme turu 3, makbuz zaman aşımı 120 sn, gaz payı %10, cüzdan başına en fazla 3 bekleyen işlem.

## JSON-RPC yöntemleri

Sunucu `POST /` üzerinde JSON-RPC 2.0 (tekli ve toplu istek, en çok 20 öğe) konuşur; `GET /health` sağlık denetimi içindir (`{"status":"ok"}`). Yanıt biçimleri `src/rpc.rs` ve `examples/api_ornekleri.rs` ile doğrulanmıştır.

| Yöntem | Parametreler | Dönüş |
|---|---|---|
| `eth_sendUserOperation` | `[userOp, entryPoint]` | `userOpHash` |
| `eth_estimateUserOperationGas` | `[userOp, entryPoint]` | gaz tahminleri |
| `eth_getUserOperationByHash` | `[userOpHash]` | `{userOperation, entryPoint, blockNumber, blockHash, transactionHash}` (dahil edilmediyse son üçü `null`), kayıt yoksa `null` |
| `eth_getUserOperationReceipt` | `[userOpHash]` | yalnızca dahil edilmiş işlemler için makbuz, aksi halde `null` |
| `eth_supportedEntryPoints` | `[]` | `[entryPoint]` |
| `eth_chainId` | `[]` | zincir kimliği (hex) |

Örnek istek/yanıtlar için [docs/API.md](docs/API.md).

## Hata kodları

`src/error.rs` içindeki `BundlerError` türünden:

| Kod | Ad | Ne zaman |
|---|---|---|
| -32700 | Parse error | Gövde geçerli JSON değil |
| -32600 | Invalid Request | Geçerli bir JSON-RPC isteği değil |
| -32601 | Method not found | Bilinmeyen yöntem |
| -32602 | Invalid params | Parametre/alan hatası, yanlış entryPoint, nonce düşük, gaz sınırı aşımı, yasaklı adres, sender kodu ile initCode uyumsuzluğu, `validAfter` çok ileride vb. |
| -32603 | Internal error | Sunucu içi hata; ayrıntı istemciye verilmez |
| -32500 | Rejected by EntryPoint's simulateValidation | Simülasyon doğrulamayı reddetti (`FailedOp`) |
| -32501 | Rejected by paymaster | Paymaster reddetti (`FailedOp` nedeni `AA3` ile başlıyorsa) |
| -32503 | Short deadline | İşlemin geçerlilik süresi çok kısa |
| -32504 | Already known / underpriced replacement | Havuz reddetti (kopya, dolu havuz, gönderen sınırı, yetersiz ücret artışı) |
| -32506 | Unsupported signature aggregator | `simulateValidation` aggregator'lı sonuç (`ValidationResultWithAggregation`) ya da `SignatureValidationFailed` ile geri alırsa; gerçek düğümde denenmedi |
| -32507 | Invalid signature | Simülasyonda imza geçersiz |
| -32029 | Too many requests | Hız sınırı aşıldı (HTTP 429) |

## Testler

```bash
cargo test
```

Birim testleri modüllerin içindedir (havuz, doğrulama, cüzdan seçimi, paketleyici ve `rpc` sahte `Chain` uygulamalarıyla çalışır); `tests/entegrasyon.rs` ve `tests/ozellik.rs` tüm yığını bellek içi sahte zincirle sınar (`ozellik.rs` özellik tabanlı/`proptest`). ABI kodlama testleri `tests/vectors/abi_vectors.json` dosyasındaki, bağımsız bir referans (viem) ile üretilmiş vektörleri kullanır; üretici betik `tools/viem_vectors.mjs`. Bu belge yazılırken `cargo test` yeşildir (toplam 201 test: 172 birim + 15 entegrasyon + 8 özellik + 6 düzeltme testi).

Uçtan uca test: `e2e/run.mjs` yerel bir `anvil` düğümüne gerçek EntryPoint v0.6 dağıtır, `paketci` ikilisini başlatır ve gerçek UserOperation gönderir (`make e2e`; Node, `anvil` ve `e2e/` içinde `npm install` gerekir; yalnızca anvil'in herkese açık test anahtarlarını kullanır). Sonuçlar `e2e/SONUC.md` dosyasındadır; bu dosya her çalıştırmada yeniden yazılır, güncel durum için oraya bakın. Herkese açık bir test ağında ya da mainnet'te deneme yapılmadı.

`examples/api_ornekleri.rs` (`cargo run --example api_ornekleri`) docs/API.md örneklerini üretir.

## Güvenlik notları

- Özel anahtarlar yalnızca `BUNDLER_PRIVATE_KEYS` ortam değişkeninden okunur, bellekte imzalayıcı nesnesinde tutulur; günlüğe, hata iletilerine ve `Debug` çıktısına girmemesi hedeflenmiştir. Ortam değişkeni değeri yardım çıktısında da gizlenir.
- `Internal` hatalarının ayrıntısı istemciye sızdırılmaz; istemci yalnızca `Internal error` görür, ayrıntı günlüğe yazılır.
- Hız sınırı (varsayılan IP başına 600 istek/dk, kayan pencere) ve gövde boyutu sınırı (256 KB, aşılırsa HTTP 413) `src/rpc.rs` içinde uygulanmıştır ve örnek programda gözlenmiştir. Hız sınırı bağlantı IP'sine dayanır; bir ters vekil arkasında tüm istekler vekilin IP'si altında sayılır (`X-Forwarded-For` okunmaz).
- CORS varsayılanı `*`'dir. Herkese açık bir ortamda `CORS_ORIGIN` ile kısıtlayın. Varsayılan dinleme adresi yalnızca yerel (`127.0.0.1`) olduğundan servisi dışarı açmadan önce bir ters vekil ve kimlik doğrulama düşünün.
- Bundler cüzdanlarına yalnızca gaz için gereken kadar bakiye koyun.

## Bilinen sınırlar ve yol haritası

Sınırlar: yukarıdaki "Durum" bölümüne ek olarak, havuz ve durum deposu kalıcı değil; tek zincir/tek EntryPoint; EntryPoint v0.7+ yok; gerçek ağ verimi ölçülmedi (yalnızca CPU-bağlı iç yolların mikro-benchmark'ı var: [docs/PERFORMANS.md](docs/PERFORMANS.md)).

Yol haritası (hepsi henüz yapılmadı, sıra kesin değil):

1. Herkese açık bir test ağında deneme.
2. ERC-7562 kurallarının bir kısmı: opcode ve depolama kuralları, itibar sistemi.
3. Paymaster/factory stake kontrolü.
4. Kalıcı depolama, ölçüm (metrics) ve yapılandırılmış günlük; receipt `logs` alanı.

## Kaynaklar

- ERC-4337 şartnamesi: https://eips.ethereum.org/EIPS/eip-4337
- EntryPoint v0.6 referans gerçeklemesi: GitHub deposu `eth-infinitism/account-abstraction`

## Lisans

[MIT](LICENSE). Telif: © 2026 Bhllcoder1.
