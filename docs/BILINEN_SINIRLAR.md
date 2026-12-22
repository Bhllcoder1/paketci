# Bilinen sınırlar

paketci test ağı ve öğrenme amaçlıdır; mainnet için uygun değildir.

- **ERC-7562 yok:** opcode yasakları, depolama erişim kuralları, itibar (reputation), stake ve throttling/banning uygulanmıyor. Kötü niyetli bir op bundle'ı revert ettirip bundler'a gaz kaybettirebilir.
- **Receipt:** `logs` alanı boştur. Zaman aşımında nonce ilerlemiş ama olay ayrıntısı alınamamışsa `Included` durumu `success=false`, blok 0 ile yazılabilir; bu "ayrıntı bilinmiyor" demektir, revert değildir.
- **Hız sınırı:** proxy arkasında tüm istemciler tek IP kovasında görünebilir.
- **HTTP katmanı:** istek zaman aşımı ve eşzamanlı bağlantı sınırı yok; `eth_estimateUserOperationGas` her çağrıda RPC kotası harcar.
- **Kalıcılık yok:** havuz ve durum deposu bellektedir; yeniden başlatmada kaybolur. Reorg derinliği izlenmez.
- **`HandleOpsFailure::Other`:** `FailedOp` olarak çözümlenemeyen bir tahmin hatası aynı op'un sürekli seçilmesine yol açabilir (doğrulanmadı).
- **Anahtarlar:** özel anahtarlar süreç boyunca bellekte ve ortamda durur (zeroize yok).
- **Ekonomi:** bundler'ın ödediği gaz fiyatı op'un `maxFee` değerinden yüksek olabilir; düşük `maxFee` reddi yalnızca kaba bir koruma.
