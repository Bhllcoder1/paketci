
## Bulgular

1. **`success` alanı (DÜZELTİLDİ).** İlk koşuda `receipt.success` yalnızca `handleOps` işleminin durumunu yansıtıyordu; iç çağrısı revert eden op için zincirde `UserOperationEvent.success=false` iken bundler `true` döndürüyordu. Artık `success`, `UserOperationEvent` olayından op başına okunur ve gaz değerleri de op'a özgüdür. Kanıt: yukarıdaki 17. adım (hesapta ETH yok, yalnızca EntryPoint deposu var; bundler.success=false, zincirdeki event.success=false).
2. Açık sınır: receipt'te `logs` alanı boştur (yalnızca op'a ait olay ayrıştırması yapılır). Zaman aşımında nonce ilerlemiş ama olay ayrıntısı alınamamışsa `Included(success=false, blok 0)` "ayrıntı bilinmiyor" anlamına gelir, revert demek değildir.
3. İlk koşuda iki adımın kalması test düzeneği hatasıydı (hesaba ETH gönderilmemişti), paketci hatası değil.
