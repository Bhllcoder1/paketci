# paketci E2E sonuçları

Tarih: 2026-12-22T12:22:30.689Z
Ortam: anvil (yerel devnet, chain-id 31337), EntryPoint v0.6 (@account-abstraction/contracts@0.6.0)

Özet: 17/17 adım geçti.

| # | Adım | Sonuç | Ayrıntı |
|---|------|-------|---------|
| 1 | paketci ikilisi derlendi | GEÇTİ | /mnt/m2data/paketci-main-target/release/paketci |
| 2 | anvil başlatıldı (chain-id 31337) | GEÇTİ |  |
| 3 | EntryPoint + SimpleAccountFactory deploy edildi | GEÇTİ | EP=0x5fbdb2315678afecb367f032d93f642f64180aa3 FAC=0xe7f1725e7734ce288f8367e1bb143e90bb3f0512 |
| 4 | hesap fonlandı, UserOp#1 (initCode, nonce 0) imzalandı | GEÇTİ | hesap=0xd2264C003b8c4D4761284b697CAA80ABb0BB1Cd3 userOpHash=0x70c8687834397c97a960648bcdc39c11c479bacc7db158a9de07430c332f388a |
| 5 | paketci başladı, eth_supportedEntryPoints | GEÇTİ | ["0x5fbdb2315678afecb367f032d93f642f64180aa3"] |
| 6 | eth_chainId | GEÇTİ | {"id":1,"jsonrpc":"2.0","result":"0x7a69"} |
| 7 | eth_sendUserOperation #1 userOpHash döndü | GEÇTİ | {"id":1,"jsonrpc":"2.0","result":"0x70c8687834397c97a960648bcdc39c11c479bacc7db158a9de07430c332f388a"} |
| 8 | eth_getUserOperationReceipt #1 dahil edildi | GEÇTİ | block=0x5 tx=0x36966e7453732dbd0b59fae27929c5acb52836d2192690f817909308d466a3e4 success=true actualGasUsed=0x64558 |
| 9 | zincirdeki UserOperationEvent.success (bağımsız doğrulama) | GEÇTİ | event.success=true bundler.success=true |
| 10 | hedefe ETH ulaştı (0.01) | GEÇTİ | artış=10000000000000000 wei |
| 11 | hesap nonce artışı (0 -> 1) | GEÇTİ | nonce=1 |
| 12 | UserOp#2 (nonce 1) dahil edildi | GEÇTİ | send={"id":1,"jsonrpc":"2.0","result":"0x52935e1f9463a7cb0e24825a1f16fc35020dfae76540c4aafaa57ed32d8dce8d"} tx=0x021f99b214e7ce78646e23b054984727b36618b78ec7cf652e11a67fe6c98e94 nonce=2 |
| 13 | bozuk imzalı UserOp reddedildi (-32507 veya -32500) | GEÇTİ | {"error":{"code":-32507,"message":"Invalid UserOperation signature"},"id":1,"jsonrpc":"2.0"} |
| 14 | reddedilen işlem zincire girmedi (hesap2 henüz dağıtılmadı) | GEÇTİ |  |
| 15 | iki eşzamanlı UserOp tek handleOps işleminde | GEÇTİ | A={"id":1,"jsonrpc":"2.0","result":"0x57477879fcb559f9e0473aa41ffa38573305d008ff9f077f5e5a48d8e2fca0f3"} B={"id":1,"jsonrpc":"2.0","result":"0xea7e0e78186e57d09ef999e609c5525dbfe86c7d6cc14a276c36a27cdb385d28"} txA=0xc42731213ecf07787c2e312c8f5295b0bf670c0e9be7a6db2dcea39001f90c2c txB=0xc42731213ecf07787c2e312c8f5295b0bf670c0e9be7a6db2dcea39001f90c2c |
| 16 | eşzamanlı işlemlerin ETH transferi (0.02) | GEÇTİ | bakiye=20000000000000000 |
| 17 | iç çağrısı revert eden op: receipt success=false (zincirdeki event.success=false ile uyumlu) | GEÇTİ | send={"id":1,"jsonrpc":"2.0","result":"0xe262bb13ba50c515f8bf737e1cc939406adbc1db615315e6183bbe007347fa81"} bundler.success=false event.success=false hedef bakiye=0 |


## Bulgular

1. **`success` alanı (DÜZELTİLDİ).** İlk koşuda `receipt.success` yalnızca `handleOps` işleminin durumunu yansıtıyordu; iç çağrısı revert eden op için zincirde `UserOperationEvent.success=false` iken bundler `true` döndürüyordu. Artık `success`, `UserOperationEvent` olayından op başına okunur ve gaz değerleri de op'a özgüdür. Kanıt: yukarıdaki 17. adım (hesapta ETH yok, yalnızca EntryPoint deposu var; bundler.success=false, zincirdeki event.success=false).
2. Açık sınır: receipt'te `logs` alanı boştur (yalnızca op'a ait olay ayrıştırması yapılır). Zaman aşımında nonce ilerlemiş ama olay ayrıntısı alınamamışsa `Included(success=false, blok 0)` "ayrıntı bilinmiyor" anlamına gelir, revert demek değildir.
3. İlk koşuda iki adımın kalması test düzeneği hatasıydı (hesaba ETH gönderilmemişti), paketci hatası değil.
