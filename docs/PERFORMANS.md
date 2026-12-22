# Performans Ölçümü

Bu belge paketci'nin **CPU-bağlı iç yollarının** mikro-benchmark sonuçlarını içerir. Gerçek ağ/zincir verimi hakkında bir iddia **içermez** (bkz. Sınırlamalar).

## Donanım ve ortam

- CPU: Intel Core Ultra 7 255HX (20 çekirdek); ölçüm sırasında `nice -n 10`, derleme `-j 6`, tokio runtime 4 işçi iş parçacığı.
- Linux 7.0, `cargo bench` (release/bench profili), Rust stable, criterion 0.8.
- Makine ölçüm sırasında başka işler de çalıştırıyordu (paylaşımlı, sessiz değil); mutlak rakamlar +-%10-20 oynayabilir.

## Yöntem

- `benches/abi_bench.rs`, `benches/mempool_bench.rs`, `benches/rpc_bench.rs`; ortak yardımcılar `benches/ortak/mod.rs` (gecikmesiz, durumsuz `HizliZincir`: her `Chain` çağrısı anında döner).
- Criterion; ısınma 0,5 sn, ölçüm 2-5 sn, 10-50 örnek (süreyi dakikalarda tutmak için kısa). Tabloda **medyan** verilir.
- Havuz yükü: n işlem, n/4 gönderen x 4 nonce, değişken ücret (çok gönderen). RPC/HTTP: her yinelemede taze durum, 1000 benzersiz UserOperation (256 bayt callData), kurulum ve gövde üretimi ölçüm dışı.
- Çalıştırma: `export CARGO_TARGET_DIR=/mnt/m2data/paketci-bench-target; cargo bench --benches`

## Sonuçlar (medyan)

### (a) ABI

| Ölçüm | Medyan |
|---|---|
| `user_op_hash` | 2,01 us |
| `encode_handle_ops`, 1 işlem | 0,16 us |
| `encode_handle_ops`, 10 işlem | 1,12 us |
| `encode_handle_ops`, 50 işlem | 5,59 us |

`encode_handle_ops` işlem sayısıyla doğrusal (~0,11 us/işlem). `user_op_hash` (iki keccak256 + ABI kodlama) tek işlem kodlamasından ~12 kat yavaş.

### (b) Mempool

| Ölçüm | 1k işlem | 5k işlem |
|---|---|---|
| `add` x n (toplam, boş havuzdan) | 418 us (~0,42 us/işlem) | 1,58 ms (~0,32 us/işlem) |
| `add`+`remove` tek işlem, dolu havuzda | 0,25 us | 0,24 us |
| `take_batch(10)` | 65 us -> 11,8 us | 424 us -> 62 us |
| `take_batch(50)` | 206 us -> 19,8 us | 1,30 ms -> 70 us |
| `take_batch(500)` | 1,63 ms -> 100 us | 9,76 ms -> 195 us |

(`take_batch`: gaz ve baseFee engel olmayacak şekilde; 1k = 250 gönderen, 5k = 1250 gönderen. `take_batch` satırlarında ok öncesi -> sonrası: yığın (BinaryHeap) tabanlı yeniden yazımdan sonraki ölçüm.)

### (c) `handle_rpc` eth_sendUserOperation tam yolu (sahte zincir)

| Ölçüm | 1000 istek | İstek başına |
|---|---|---|
| `handle_rpc`, ardışık | 4,62 ms | ~4,6 us (~216 bin istek/sn tek iş parçacığı) |

### (d) `router` üzerinden HTTP (tower `oneshot`, 1000 istek)

| Ölçüm | 1000 istek | İstek başına |
|---|---|---|
| eth_sendUserOperation, ardışık | 8,15 ms | ~8,2 us (~123 bin/sn) |
| eth_sendUserOperation, eşzamanlı (1000 görev, 4 işçi) | 3,23 ms | ~3,2 us (~309 bin/sn) |
| eth_chainId, ardışık (iş yükü yok, saf HTTP/JSON ek yükü) | 2,09 ms | ~2,1 us |

## Yorum

- **Darboğaz iç hesaplama değil**. Bir UserOperation'ı kabul etmek ~5 us CPU; bunun yaklaşık 2 us'si `user_op_hash` (keccak). HTTP/axum/JSON katmanı ~2-3 us ekler (chainId taban çizgisi 2,1 us). Gerçek dağıtımda süre, `simulateValidation`, `getNonce`, bakiye ve `code_size` gibi **zincir RPC gidiş-dönüşleri** (milisaniye mertebesi, yani bu rakamların 1000 katı) tarafından belirlenecektir; paketci'nin CPU maliyeti bunun yanında ihmal edilebilir.
- Eşzamanlı yol ardışığa göre ~2,5 kat hızlı: çok çekirdekten faydalanılıyor, ancak tam doğrusal ölçeklenmiyor (havuz ve hız sınırlayıcı tek `Mutex` altında, ayrıca 4 işçi).
- `encode_handle_ops` ve `add` önemsiz maliyette.

### Bulgu: `take_batch` O(max_ops x gönderen) + O(N) kurulum

`take_batch` her seçimde tüm gönderenlerin kuyruk başlarını doğrusal tarıyor (en iyi adayı bulmak için) ve her çağrıda tüm havuz için gönderen başına `VecDeque` üretiyor, tüm bunları havuz kilidi tutulurken yapıyor. Ölçümler bunu doğruluyor:

- Havuz 5 kat büyüyünce (1k -> 5k) `take_batch(10)` 6,5 kat, `take_batch(50)` 6,3 kat, `take_batch(500)` 6,0 kat yavaşladı: sabit `max_ops` için bile maliyet havuz boyutuyla büyüyor (O(N) kuyruk kurulumu + O(gönderen) tarama).
- `max_ops` büyüdükçe maliyet de doğrusal artıyor; yani toplam O(max_ops x gönderen). 5k havuzda 500 işlemlik paket 9,8 ms; kilit bu sürece boyunca `add`'i bloklar.

**Düzeltildi:** `take_batch` artık gönderen başına `VecDeque` kurmuyor; kalıcı `by_sender` yapısından her gönderenin başını `BinaryHeap`'e koyuyor ve sıradaki nonce'u `BTreeMap::range` ile tembelce alıyor (O(gönderen) tek geçiş + O(max_ops x log gönderen)). 5k havuzda 500'lük paket 9,76 ms -> 195 us (~50x), 10'luk paket 424 -> 62 us (~7x). Kalan maliyet, baş işlemleri toplamak için gönderen sayısıyla doğrusal tek geçiştir. Aşağıdaki paragraf düzeltme öncesi durumu anlatır.

Mevcut varsayılanlarla (paket ~10 işlem, havuz üst sınırı 5000, tick 50 ms) maliyet çağrı başına ~0,4 ms; yani **bugün sorun değil**, ancak havuz sınırı veya paket boyutu büyütülürse kuyruk başı seçimi `BinaryHeap` ile (O(max_ops x log gönderen)) ve gönderen kuyruklarının tembel kurulumu ile iyileştirilebilir. 

Diğer notlar: `Mempool::add` ve tek-op `remove` havuz boyutundan bağımsız (~0,25 us) - O(1) beklenen.

## Sınırlamalar

- **Sahte zincir**: `Chain` gecikmesiz ve durumsuz; simülasyon, nonce, bakiye çağrıları anında döner. Gerçek RPC gecikmesi, ağ, TLS, TCP kabul/bağlantı, çekirdek soket yükü ve gerçek EntryPoint simülasyon maliyeti **hiç ölçülmedi**.
- HTTP ölçümü `tower::oneshot` ile süreç içidir: gerçek soket, HTTP/1.1 ayrıştırma, `ConnectInfo`/IP başına hız sınırı kovası (hep "bilinmeyen" tek kova) ve istemci yükü yok. Bu nedenle **"gerçek verim (throughput)" iddiası yapılmaz**; rakamlar yalnızca paketci'nin kendi CPU maliyetinin üst sınırına yakın bir alt-tahminidir (en iyi durum).
- Yük gerçekçi olmayan ölçüde düzgündür (benzersiz gönderenler, hep geçerli işlemler); ret yolları, yeniden doğrulama, paketleme döngüsü (`Bundler`) ve gönderim/makbuz yolu ölçülmedi.
- Paylaşımlı makine, tek koşu: varyans payı bırakın. Criterion ham çıktısı `/mnt/m2data/paketci-bench-target/criterion/` altındadır.
