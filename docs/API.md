# JSON-RPC API

Uç nokta: `POST /` (JSON-RPC 2.0, tekli ya da toplu istek). `GET /health` sağlık denetimidir ve `{"status":"ok"}` döner. Varsayılan adres `http://127.0.0.1:3000`.

Bu belgedeki **tüm istek ve yanıtlar gerçek koddan alınmıştır**: `examples/api_ornekleri.rs`, `handle_rpc` ve `router` işlevlerini bellek içi sahte bir zincirle (`tests/common/mod.rs` içindeki `SahteZincir`) çağırır ve yanıtları yazdırır:

```bash
export CARGO_TARGET_DIR=/mnt/m2data/paketci-target
cargo run --example api_ornekleri
```

Sahte zincir nedeniyle şu değerler örneğe özgüdür: zincir kimliği 1337 (`0x539`), blok numarası ve blok/işlem hash'leri, gaz kullanımı, `simulateValidation` sonucu. Adresler ve imza uydurmadır. Gerçek bir düğümde bu değerler farklı olur; **biçim** aynıdır. Not: yanıt nesnelerindeki anahtarlar `serde_json` nedeniyle alfabetik sıradadır (JSON'da sıra anlamsızdır).

Adresler yanıtlarda **küçük harfli** döner (`0x5ff1...`); isteklerde büyük/küçük harf fark etmez.

## UserOperation (v0.6)

Alanlar camelCase, nicelikler `0x` önekli hex'tir. Bilinmeyen alan reddedilir (`deny_unknown_fields`). `eth_sendUserOperation` için tüm alanlar zorunludur; `eth_estimateUserOperationGas` için bazı alanlar boş bırakılabilir (aşağıya bakın).

| Alan | Tür |
|---|---|
| `sender` | adres |
| `nonce` | hex nicelik (üst 192 bit anahtar, alt 64 bit dizi) |
| `initCode` | hex bayt (`"0x"` = boş) |
| `callData` | hex bayt |
| `callGasLimit` | hex nicelik |
| `verificationGasLimit` | hex nicelik |
| `preVerificationGas` | hex nicelik |
| `maxFeePerGas` | hex nicelik (wei) |
| `maxPriorityFeePerGas` | hex nicelik (wei) |
| `paymasterAndData` | hex bayt (`"0x"` = yok) |
| `signature` | hex bayt |

Aşağıdaki örneklerde kullanılan işlem:

```json
{
  "sender": "0xaa00000000000000000000000000000000000001",
  "nonce": "0x0",
  "initCode": "0x",
  "callData": "0xdead00",
  "callGasLimit": "0x186a0",
  "verificationGasLimit": "0x249f0",
  "preVerificationGas": "0x5208",
  "maxFeePerGas": "0x77359400",
  "maxPriorityFeePerGas": "0x3b9aca00",
  "paymasterAndData": "0x",
  "signature": "0xaaaa"
}
```

Aşağıda `OP` bu nesneyi, `EP` ise `0x5ff137d4b0fdcd49dca30c7cf57e578a026d2789` adresini gösterir (kısaltma yalnızca bu belgede; gerçek istekte tam nesne gönderilir).

## Genel kurallar

- `id` aynen yansıtılır (sayı, metin, `null`). `id` anahtarı yoksa istek bildirimdir ve yanıt üretilmez (HTTP'de `204 No Content`, gövdesiz).
- `"jsonrpc": "2.0"` ve metin türünde `method` zorunludur; yoksa -32600.
- `params` verilmezse boş dizi sayılır; dizi dışındaki bir değer -32602 verir.
- Desteklenen yöntemler: `eth_sendUserOperation`, `eth_estimateUserOperationGas`, `eth_getUserOperationByHash`, `eth_getUserOperationReceipt`, `eth_supportedEntryPoints`, `eth_chainId`. `GET /health` ayrıca vardır.
- İkinci parametre `entryPoint` verilmişse yapılandırılan adresle eşleşmelidir (büyük/küçük harfe duyarsız); aksi halde -32602. `eth_sendUserOperation` ve `eth_estimateUserOperationGas` için `entryPoint` atlanabilir (yalnızca `[userOp]` kabul edilir).

## eth_sendUserOperation

Parametreler: `[userOp, entryPoint]`. Başarıda `userOpHash` döner (`keccak256(abi.encode(keccak256(pack(op)), entryPoint, chainId))`; imza hash'e dahil değildir). İşlem doğrulanır, havuza eklenir ve durum deposuna `Pending` olarak yazılır. Paketleme arka planda yapılır; yanıt işlemin zincire girdiği anlamına gelmez.

```json
{ "jsonrpc": "2.0", "id": 1, "method": "eth_sendUserOperation", "params": [ OP, EP ] }
```

```json
{ "id": 1, "jsonrpc": "2.0",
  "result": "0x24d401c0abea92b64746c154f841fadae7142b4738bd5861c2bcb96141a956f5" }
```

Aynı `(sender, nonce)` için daha önce kabul edilmiş bir işlem varsa, yenisi hem `maxFeePerGas` hem `maxPriorityFeePerGas` değerini en az %10 artırmalıdır; kabul edilirse eski işlemin durumu `Dropped("replaced")` olur.

Olası hatalar: -32602 (alan/gaz/nonce/yasaklı adres/entryPoint), -32500, -32501, -32503, -32504, -32507. (-32506, `simulateValidation` aggregator'lı bir sonuçla geri alırsa üretilir; aggregator desteği yoktur, bu yol gerçek düğümde denenmedi.)

## eth_estimateUserOperationGas

Parametreler: `[userOp, entryPoint]`. Gaz alanları (`callGasLimit`, `verificationGasLimit`, `preVerificationGas`, `maxFeePerGas`, `maxPriorityFeePerGas`, `nonce`) eksik, `null`, boş metin ya da `"0x"` ise `0x0` sayılır; `initCode`, `callData`, `paymasterAndData`, `signature` eksikse `"0x"` sayılır. `sender` zorunludur.

Tahmin **sezgiseldir ve ölçülmemiştir**:

- `preVerificationGas`: `handleOps([op])` çağrı verisinin bayt maliyeti (sıfır bayt 4, diğerleri 16 gaz) + 21000 + 5000. İmza boşsa 65 baytlık yer tutucu kullanılır.
- `verificationGasLimit`: `simulateValidation` sonucundaki `preOpGas` değerinden `preVerificationGas` çıkarılır, %20 ve 10000 eklenir, `[30000, 5000000]` aralığına kırpılır.
- `callGasLimit`: zincirde çağrı simüle edilmez. `callData` boşsa 21000, değilse `50000 + 16 * callData bayt sayısı`; `[21000, 10000000]` aralığına kırpılır.

Bu yöntem doğrulama sırasında imza, nonce ya da sender kodu denetimi yapmaz. Yanıttaki değerler tavsiye niteliğindedir; gerçek bir hesap için `callGasLimit` yetersiz kalabilir. Ağ bağlantılı ölçüm yapılmadı.

```json
{ "jsonrpc": "2.0", "id": 2, "method": "eth_estimateUserOperationGas", "params": [ OP, EP ] }
```

```json
{ "id": 2, "jsonrpc": "2.0",
  "result": { "callGasLimit": "0xc380", "preVerificationGas": "0x71dc", "verificationGasLimit": "0xaf00" } }
```

Gaz alanları sıfır ve imza boş bir istekle (aynı `callData`), `preVerificationGas` daha küçük çıkar (yer tutucu imza kullanılır):

```json
{ "id": 2, "jsonrpc": "2.0",
  "result": { "callGasLimit": "0xc380", "preVerificationGas": "0x7528", "verificationGasLimit": "0x84d9" } }
```

(Bu iki `verificationGasLimit` farkı sahte zincirin sabit `preOpGas` değerinden gelir.)

## eth_getUserOperationByHash

Parametreler: `[userOpHash]`. Durum deposunda kayıt yoksa `result: null`. Kayıt varsa **durumdan bağımsız olarak** aynı nesne döner; dahil edilmemişse `blockNumber`, `blockHash` ve `transactionHash` `null` olur. Bu yöntem durumu (Pending/Submitted/Dropped) ayrıca bildirmez: düşürülmüş (ör. değiştirilmiş) bir işlem de aynı biçimde, blok alanları `null` olarak görünür.

Havuzda bekleyen işlem:

```json
{ "id": 3, "jsonrpc": "2.0",
  "result": {
    "blockHash": null,
    "blockNumber": null,
    "entryPoint": "0x5ff137d4b0fdcd49dca30c7cf57e578a026d2789",
    "transactionHash": null,
    "userOperation": OP
  } }
```

Zincire dahil edildikten sonra:

```json
{ "id": 3, "jsonrpc": "2.0",
  "result": {
    "blockHash": "0x6c31fc15422ebad28aaf9089c306702f67540b53c7eea8b7d2941044b027100f",
    "blockNumber": "0x1",
    "entryPoint": "0x5ff137d4b0fdcd49dca30c7cf57e578a026d2789",
    "transactionHash": "0x147723879447a31783b4da2c25981890e0a42ad2a0cc9d1b2c82e1193131c951",
    "userOperation": OP
  } }
```

Bilinmeyen hash (`0x00...00`) için `"result": null`. Geçersiz hash biçimi (ör. `"0x12"`) -32602 `Invalid params: invalid userOpHash` verir.

Durum deposu bellek içi ve sınırlıdır (en çok 50000 kayıt, dolunca en eski düşer); yeniden başlatmada kaybolur.

## eth_getUserOperationReceipt

Parametreler: `[userOpHash]`. Yalnızca zincire **dahil edilmiş** (`Included`) işlemler için nesne döner; bilinmeyen, havuzda bekleyen, gönderilmiş ama makbuzsuz ya da düşürülmüş işlemler için `result: null`.

Havuzdaki işlem için: `{ "id": 4, "jsonrpc": "2.0", "result": null }`.

Dahil edilmiş işlem:

```json
{ "id": 4, "jsonrpc": "2.0",
  "result": {
    "actualGasCost": "0x5af3107a4000",
    "actualGasUsed": "0x186a0",
    "entryPoint": "0x5ff137d4b0fdcd49dca30c7cf57e578a026d2789",
    "nonce": "0x0",
    "receipt": {
      "blockHash": "0x6c31fc15422ebad28aaf9089c306702f67540b53c7eea8b7d2941044b027100f",
      "blockNumber": "0x1",
      "transactionHash": "0x147723879447a31783b4da2c25981890e0a42ad2a0cc9d1b2c82e1193131c951"
    },
    "sender": "0xaa00000000000000000000000000000000000001",
    "success": true,
    "userOpHash": "0x24d401c0abea92b64746c154f841fadae7142b4738bd5861c2bcb96141a956f5"
  } }
```

Dikkat, şartnameden farklar:

- `success`, `actualGasUsed` ve `actualGasCost` ilgili op'un zincirdeki `UserOperationEvent` kaydından alınır; iç çağrısı revert eden op için `success: false` döner (anvil E2E 17. adımda zincir olayıyla doğrulandı). Olay okunamazsa işlem makbuzuna düşülür. Makbuz zaman aşımında nonce ilerlemişse ayrıntı bilinmez: `success: false` ve blok 0 gelir, bu revert anlamına gelmez.
- `paymaster` alanı op'un `paymasterAndData` ilk 20 baytından türetilir. `reason` ve `logs` alanları yoktur (`logs` boş bir sınır, bkz. `docs/BILINEN_SINIRLAR.md`); `receipt` yalnızca `transactionHash`, `blockNumber`, `blockHash` içerir.

## eth_supportedEntryPoints

```json
{ "jsonrpc": "2.0", "id": 5, "method": "eth_supportedEntryPoints", "params": [] }
```

```json
{ "id": 5, "jsonrpc": "2.0", "result": [ "0x5ff137d4b0fdcd49dca30c7cf57e578a026d2789" ] }
```

Adres, `ENTRY_POINT_ADDRESS` ayarıdır (küçük harfle yazılır).

## eth_chainId

```json
{ "jsonrpc": "2.0", "id": 6, "method": "eth_chainId", "params": [] }
```

```json
{ "id": 6, "jsonrpc": "2.0", "result": "0x539" }
```

(`0x539` = 1337, sahte zincirin kimliği. Gerçek çalışmada değer, başlangıçta düğümden okunan zincir kimliğidir; yerel anvil için `0x7a69`.)

## Toplu istek

Gövde bir diziyse her öğe **sırayla** işlenir ve yanıt dizisi istek sırasıyla döner. Bildirimler (id'siz) yanıt dizisinde yer almaz; hepsi bildirimse yanıt yoktur (`204`). En çok 20 öğe; boş dizi ve 20'den büyük dizi tek bir `-32600` hata nesnesi döndürür (dizi değil).

```json
[ { "jsonrpc": "2.0", "id": 1, "method": "eth_chainId", "params": [] },
  { "jsonrpc": "2.0", "id": 2, "method": "eth_supportedEntryPoints", "params": [] },
  { "jsonrpc": "2.0", "id": 3, "method": "foo", "params": [] } ]
```

```json
[ { "id": 1, "jsonrpc": "2.0", "result": "0x539" },
  { "id": 2, "jsonrpc": "2.0", "result": [ "0x5ff137d4b0fdcd49dca30c7cf57e578a026d2789" ] },
  { "error": { "code": -32601, "message": "Method not found: foo" }, "id": 3, "jsonrpc": "2.0" } ]
```

Boş dizi (`[]`):

```json
{ "error": { "code": -32600, "message": "Invalid Request" }, "id": null, "jsonrpc": "2.0" }
```

21 öğeli dizi:

```json
{ "error": { "code": -32600, "message": "Invalid Request: batch larger than 20" }, "id": null, "jsonrpc": "2.0" }
```

## Hata biçimi ve örnekleri

Hata gövdesi `{ "code": ..., "message": ... }` biçimindedir (`BundlerError::to_rpc_error`). `data` alanı yoktur. `Internal` hatası için ayrıntı istemciye hiçbir zaman dönmez (yalnızca `Internal error`, ayrıntı günlüğe yazılır). Tüm hatalar HTTP `200` ile döner; istisnalar hız sınırı (429) ve gövde sınırıdır (413), aşağıya bakın.

Gaz sınırı aşımı (-32602):

```json
{ "error": { "code": -32602, "message": "Invalid params: verificationGasLimit 6000000 exceeds maximum 5000000" }, "id": 1, "jsonrpc": "2.0" }
```

Nonce düşük (-32602), işlem yukarıda dahil edildikten sonra aynı nonce ile gönderilince:

```json
{ "error": { "code": -32602, "message": "Invalid params: nonce too low" }, "id": 1, "jsonrpc": "2.0" }
```

İmza geçersiz (-32507):

```json
{ "error": { "code": -32507, "message": "Invalid UserOperation signature" }, "id": 1, "jsonrpc": "2.0" }
```

Geçerlilik süresi çok kısa (-32503):

```json
{ "error": { "code": -32503, "message": "Short deadline: operation expires too soon" }, "id": 1, "jsonrpc": "2.0" }
```

Kopya (-32504):

```json
{ "error": { "code": -32504, "message": "UserOperation already known or underpriced replacement: duplicate user operation" }, "id": 1, "jsonrpc": "2.0" }
```

Ücreti yetersiz değiştirme (-32504; `maxFeePerGas` 2 gwei ve `maxPriorityFeePerGas` 1 gwei olan işlemin değiştirilmesi için en az 2.2 / 1.1 gwei gerekir):

```json
{ "error": { "code": -32504, "message": "UserOperation already known or underpriced replacement: replacement underpriced: need maxFeePerGas >= 2200000000, maxPriorityFeePerGas >= 1100000000" }, "id": 1, "jsonrpc": "2.0" }
```

Havuz dolu ve gönderen sınırı için ileti sonları `pool is full` ve `too many operations from sender` olur (aynı -32504 kodu).

Sıfır adres gönderen (-32602):

```json
{ "error": { "code": -32602, "message": "Invalid params: sender must not be the zero address" }, "id": 1, "jsonrpc": "2.0" }
```

Yanlış entryPoint (-32602):

```json
{ "error": { "code": -32602, "message": "Invalid params: unsupported entryPoint: 0x1111111111111111111111111111111111111111" }, "id": 1, "jsonrpc": "2.0" }
```

Bilinmeyen alan (-32602):

```json
{ "error": { "code": -32602, "message": "Invalid params: invalid UserOperation: unknown field `foo`, expected one of `sender`, `nonce`, `initCode`, `callData`, `callGasLimit`, `verificationGasLimit`, `preVerificationGas`, `maxFeePerGas`, `maxPriorityFeePerGas`, `paymasterAndData`, `signature`" }, "id": 1, "jsonrpc": "2.0" }
```

Parametre eksik (`params: []`) (-32602):

```json
{ "error": { "code": -32602, "message": "Invalid params: userOperation required" }, "id": 1, "jsonrpc": "2.0" }
```

`params` dizi değil (-32602):

```json
{ "error": { "code": -32602, "message": "Invalid params: params must be an array" }, "id": 1, "jsonrpc": "2.0" }
```

Bilinmeyen yöntem (-32601):

```json
{ "error": { "code": -32601, "message": "Method not found: foo_bar" }, "id": 7, "jsonrpc": "2.0" }
```

`jsonrpc` alanı eksik (-32600; `id` yansıtılır):

```json
{ "error": { "code": -32600, "message": "Invalid Request" }, "id": 1, "jsonrpc": "2.0" }
```

Sunucu içi hata (-32603), ayrıntı gizli (biçim `BundlerError::Internal` tanımından; örnek programda tetiklenmedi):

```json
{ "jsonrpc": "2.0", "id": 1, "error": { "code": -32603, "message": "Internal error" } }
```

-32500 ve -32501 (simülasyon / paymaster reddi) iletileri düğümden gelen metni taşır ve gerçek bir düğüm olmadan örneklenmedi; kod biçimi `Rejected by EntryPoint's simulateValidation: <metin>` ve `Rejected by paymaster: <metin>` şeklindedir.

Hata kodlarının tam listesi için README'deki "Hata kodları" tablosuna bakın.

## HTTP katmanı

`router` ile elde edilen, örnek programda çağrılan davranışlar:

| İstek | HTTP | Gövde |
|---|---|---|
| `GET /health` | 200 | `{"status":"ok"}` |
| `POST /` geçersiz JSON | 200 | `{"error":{"code":-32700,"message":"Parse error"},"id":null,"jsonrpc":"2.0"}` |
| `POST /` bildirim (id yok) | 204 | (boş) |
| `POST /` gövde > 256 KB | 413 | `{"error":{"code":-32600,"message":"Request body too large"},"id":null,"jsonrpc":"2.0"}` |
| Hız sınırı aşıldı (örnekte `RATE_LIMIT_PER_MIN=2`, 3. istek) | 429 | `{"error":{"code":-32029,"message":"Too many requests"},"id":null,"jsonrpc":"2.0"}` |

Hız sınırı IP başına kayan pencere sayacıdır (`RATE_LIMIT_PER_MIN`; `0` = kapalı). Örnek programda bağlantı bilgisi olmadığından tüm istekler tek bir "bilinmeyen" kovasında sayılmıştır; gerçek sunucuda anahtar istemci IP'sidir. CORS yanıt başlıkları `CORS_ORIGIN` ile belirlenir (`*` ya da virgülle ayrılmış kaynak listesi); izin verilen yöntemler POST, GET, OPTIONS; izin verilen başlık `Content-Type`.
