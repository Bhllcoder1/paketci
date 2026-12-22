# Mutasyon testi

Araç: `cargo-mutants`. Kodda kasıtlı küçük hatalar üretilir; testler hatayı fark etmezse mutant "kaçtı" sayılır.

```bash
cargo mutants -j 4
```

## Sonuçlar

| Koşu | Mutant | Yakalanan | Kaçan | Zaman aşımı | Derlenemeyen |
|---|---|---|---|---|---|
| İlk (kısmi dosya kümesi) | 354 | 264 | 48 | 1 | 41 |
| Testler eklendikten sonra (tüm dosyalar) | 454 | 377 | 18 | 1 | 58 |

İkinci koşudan sonra `validation.rs`, `chain_alloy.rs`, `wallets.rs` ve `config.rs` için ek testler yazıldı; bu dört dosyanın tekrar koşusunda 146 mutanttan yalnızca 1 tanesi kaçtı. Aşağıdaki liste güncel kaçaklardır.

## Bilinen kaçaklar

- `main.rs`: `main` ve `PoolConfig` alanlarının kurulumu birim testiyle sınanmıyor.
- `bundler.rs` (`op_tip_toplam < tip`): yalnızca uyarı günlüğünü etkiler.
- `abi.rs` (`decode_revert` uzunluk sınırı) ve `mempool.rs` (`take_batch` koşulu): eşdeğer mutantlar, davranış değişmez.
- `chain.rs` (varsayılan `user_op_results`) ve `chain_alloy.rs` (`receipt` içinde `status: null`): testi yok.
- `bundler.rs` (`track` içindeki zaman aşımı karşılaştırması): testte sonsuz beklemeye yol açtığı için "zaman aşımı" görünür.
