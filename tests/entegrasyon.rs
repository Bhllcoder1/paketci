//! Zincirsiz entegrasyon testleri: RPC + doğrulama + havuz + paketleyici + sahte zincir birlikte.
mod common;

use alloy_primitives::{B256, U256};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use paketci::chain::Chain;
use paketci::mempool::PoolConfig;
use paketci::rpc::{handle_rpc, router};
use paketci::types::*;
use serde_json::{Value, json};
use tower::ServiceExt;

fn sim_ok(valid_until: u64) -> SimulationOutcome {
    SimulationOutcome {
        pre_op_gas: U256::from(50_000u64),
        prefund: U256::from(1_000_000u64),
        sig_failed: false,
        valid_after: 0,
        valid_until,
    }
}

// ---------------------------------------------------------------------------
// (1) Tam akış: gönder -> havuz -> bundle_once -> track -> makbuz
// ---------------------------------------------------------------------------
#[tokio::test]
async fn tam_akis_gonder_paketle_izle_makbuz() {
    let o = Ortam::kur();
    let op = op_basit(gonderen(1), 0);
    let hash = o.gonder(&op).await.expect("kabul edilmeliydi");
    assert_eq!(
        hash,
        hash_of(&op),
        "RPC hash'i abi::user_op_hash ile aynı olmalı"
    );
    assert_eq!(o.havuz.len(), 1);

    // Henüz paketlenmedi: makbuz null, getByHash blok bilgisi null.
    let r = o
        .rpc("eth_getUserOperationReceipt", json!([format!("{hash:#x}")]))
        .await;
    assert!(r["result"].is_null() && r.get("error").is_none(), "{r}");
    let g = o
        .rpc("eth_getUserOperationByHash", json!([format!("{hash:#x}")]))
        .await;
    assert_eq!(
        g["result"]["userOperation"]["sender"]
            .as_str()
            .unwrap()
            .to_lowercase(),
        format!("{:#x}", op.sender)
    );
    assert!(g["result"]["blockNumber"].is_null());

    let rapor = o
        .bundler
        .bundle_once(NOW)
        .await
        .expect("bundle_once")
        .expect("havuz boş değildi");
    assert_eq!(rapor.included, vec![hash]);
    assert!(rapor.dropped.is_empty());
    assert!(o.zincir.wallet_addresses().contains(&rapor.wallet));

    let c = o.zincir.gonderilenler();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].ops, vec![op.clone()]);
    assert_eq!(c[0].tx_hash, rapor.tx_hash);
    assert_eq!(
        c[0].beneficiary,
        alloy_primitives::Address::repeat_byte(0xbe)
    );
    assert_eq!(c[0].from, rapor.wallet);

    o.bundler.track(&rapor).await.expect("track");
    assert!(o.havuz.is_empty(), "izlemeden sonra havuz temizlenmeli");
    assert!(
        o.cuzdanlar.pending(rapor.wallet).unwrap() == 0,
        "cüzdan serbest bırakılmalı"
    );

    let r = o
        .rpc("eth_getUserOperationReceipt", json!([format!("{hash:#x}")]))
        .await;
    let res = &r["result"];
    assert_eq!(res["userOpHash"].as_str().unwrap(), format!("{hash:#x}"));
    assert_eq!(res["success"], json!(true));
    assert_eq!(
        res["receipt"]["transactionHash"].as_str().unwrap(),
        format!("{:#x}", rapor.tx_hash)
    );
    let g = o
        .rpc("eth_getUserOperationByHash", json!([format!("{hash:#x}")]))
        .await;
    assert_eq!(
        g["result"]["transactionHash"].as_str().unwrap(),
        format!("{:#x}", rapor.tx_hash)
    );

    // Havuz boş: bir sonraki tur Ok(None).
    assert!(o.bundler.bundle_once(NOW + 1).await.unwrap().is_none());
}

#[tokio::test]
async fn temel_yontemler_chain_id_ve_entry_points() {
    let o = Ortam::kur();
    let r = o.rpc("eth_chainId", json!([])).await;
    assert_eq!(r["result"], json!(format!("0x{:x}", CHAIN_ID)));
    let r = o.rpc("eth_supportedEntryPoints", json!([])).await;
    assert_eq!(
        r["result"][0].as_str().unwrap().to_lowercase(),
        format!("{ENTRY_POINT:#x}")
    );
    let r = o.rpc("eth_bilinmeyenYontem", json!([])).await;
    assert_eq!(hata_kodu(&r), Some(-32601));
}

// ---------------------------------------------------------------------------
// (2) Aynı sender'dan iki işlem nonce sırasıyla tek pakette
// ---------------------------------------------------------------------------
#[tokio::test]
async fn ayni_gonderenden_iki_islem_nonce_sirasiyla_tek_paket() {
    let o = Ortam::kur();
    let s = gonderen(7);
    // Bilerek ters sırada gönder: havuz sıralamayı kendisi kurmalı.
    let op1 = op_basit(s, 1);
    let op0 = op_basit(s, 0);
    // Not: nonce 1, zincirdeki nonce 0'dan büyük olduğundan doğrulamadan geçer.
    o.gonder(&op1).await.unwrap();
    o.gonder(&op0).await.unwrap();
    assert_eq!(o.havuz.len(), 2);

    let rapor = o.bundler.bundle_once(NOW).await.unwrap().unwrap();
    assert_eq!(
        rapor.included,
        vec![hash_of(&op0), hash_of(&op1)],
        "nonce sırası korunmalı"
    );
    let c = o.zincir.gonderilenler();
    assert_eq!(c.len(), 1, "tek handleOps çağrısı");
    assert_eq!(
        c[0].ops.iter().map(|x| x.nonce).collect::<Vec<_>>(),
        vec![U256::from(0u64), U256::from(1u64)]
    );

    o.bundler.track(&rapor).await.unwrap();
    for op in [&op0, &op1] {
        let r = o
            .rpc(
                "eth_getUserOperationReceipt",
                json!([format!("{:#x}", hash_of(op))]),
            )
            .await;
        assert_eq!(r["result"]["success"], json!(true), "{r}");
    }
    assert!(o.havuz.is_empty());
}

// ---------------------------------------------------------------------------
// (3) FailedOp: bir işlem düşer, diğeri yine gider
// ---------------------------------------------------------------------------
#[tokio::test]
async fn failedop_islemi_dusurur_digeri_gider() {
    let o = Ortam::kur();
    let kotu = op_basit(gonderen(1), 0);
    let iyi = op_basit(gonderen(2), 0);
    // Kötü işlem daha yüksek ücretli olsun ki pakette önce gelsin (op_index = 0).
    let kotu = op_yap(kotu.sender, 0, 3 * GWEI, 2 * GWEI);
    o.gonder(&kotu).await.unwrap();
    o.gonder(&iyi).await.unwrap();
    o.zincir.hatali_gonderici_ekle(kotu.sender);

    let rapor = o
        .bundler
        .bundle_once(NOW)
        .await
        .unwrap()
        .expect("iyi işlem yine de gitmeli");
    assert_eq!(rapor.included, vec![hash_of(&iyi)]);
    assert_eq!(rapor.dropped.len(), 1);
    assert_eq!(rapor.dropped[0].0, hash_of(&kotu));
    assert!(
        rapor.dropped[0].1.contains("AA23"),
        "neden FailedOp metnini taşımalı: {}",
        rapor.dropped[0].1
    );

    let c = o.zincir.gonderilenler();
    assert_eq!(c.len(), 1);
    assert_eq!(
        c[0].ops,
        vec![iyi.clone()],
        "zincire yalnızca iyi işlem gitmeli"
    );

    // Düşen işlem havuzdan çıkmış ve durumu Dropped olmalı.
    assert!(o.havuz.get(&hash_of(&kotu)).is_none());
    match o.depo.get(&hash_of(&kotu)).unwrap().status {
        OpStatus::Dropped { reason } => assert!(reason.contains("AA23"), "{reason}"),
        s => panic!("Dropped bekleniyordu: {s:?}"),
    }
    o.bundler.track(&rapor).await.unwrap();
    assert!(o.havuz.is_empty());
    let r = o
        .rpc(
            "eth_getUserOperationReceipt",
            json!([format!("{:#x}", hash_of(&iyi))]),
        )
        .await;
    assert_eq!(r["result"]["success"], json!(true));
    let r = o
        .rpc(
            "eth_getUserOperationReceipt",
            json!([format!("{:#x}", hash_of(&kotu))]),
        )
        .await;
    assert!(r["result"].is_null(), "düşen işlemin makbuzu olmaz");
}

/// FailedOp'a düşen işlemin ardılı (aynı sender, nonce+1) tek başına gönderilmemeli:
/// nonce boşluğu yüzünden zincirde AA25 ile geri alınırdı.
#[tokio::test]
async fn failedop_dusen_islemin_ardili_nonce_bosluguyla_gonderilmez() {
    let o = Ortam::kur();
    let s = gonderen(3);
    let a0 = op_basit(s, 0);
    let a1 = op_basit(s, 1);
    let diger = op_basit(gonderen(4), 0);
    for op in [&a0, &a1, &diger] {
        o.gonder(op).await.unwrap();
    }
    // Yalnızca nonce 0'ı geri aldıran kurulum: gönderici tamamen hatalı sayılırsa a1 de FailedOp olur;
    // bu yüzden hatayı sahte zincirde nonce'a değil göndericiye bağlıyoruz ve a1'in de gitmediğini doğruluyoruz.
    o.zincir.hatali_gonderici_ekle(s);
    let rapor = o.bundler.bundle_once(NOW).await.unwrap().unwrap();
    assert_eq!(rapor.included, vec![hash_of(&diger)]);
    let droplar: Vec<_> = rapor.dropped.iter().map(|d| d.0).collect();
    assert!(droplar.contains(&hash_of(&a0)));
    // a1 gönderilmemiş olmalı (zincirdeki tüm çağrılara bak).
    let gonderilen = o.zincir.gonderilen_hashler();
    assert!(
        !gonderilen.contains(&hash_of(&a1)),
        "boşluklu nonce gönderilmemeli"
    );
    assert!(!gonderilen.contains(&hash_of(&a0)));
}

// ---------------------------------------------------------------------------
// (4) Ücret artırarak değiştirme (%10) RPC üzerinden
// ---------------------------------------------------------------------------
#[tokio::test]
async fn degistirme_yuzde_on_siniri() {
    let o = Ortam::kur();
    let s = gonderen(9);
    let eski = op_yap(s, 0, 2 * GWEI, GWEI);
    let h_eski = o.gonder(&eski).await.unwrap();

    // Aynı ücret (farklı callData): reddedilir, -32504.
    let mut ayni = eski.clone();
    ayni.call_data = vec![1, 2, 3].into();
    let e = o.gonder(&ayni).await.unwrap_err();
    assert_eq!(hata_kodu(&e), Some(-32504), "{e}");

    // Yalnızca maxFee %10 arttı, öncelik aynı: reddedilir.
    let yarim = op_yap(s, 0, 2_200_000_000, GWEI);
    assert_eq!(
        hata_kodu(&o.gonder(&yarim).await.unwrap_err()),
        Some(-32504)
    );

    // Sınırın bir wei altı: reddedilir.
    let sinir_alti = op_yap(s, 0, 2_199_999_999, 1_100_000_000);
    assert_eq!(
        hata_kodu(&o.gonder(&sinir_alti).await.unwrap_err()),
        Some(-32504)
    );

    // Tam %10: kabul.
    let yeni = op_yap(s, 0, 2_200_000_000, 1_100_000_000);
    let h_yeni = o.gonder(&yeni).await.expect("tam %10 artış kabul edilmeli");
    assert_ne!(h_eski, h_yeni);
    assert_eq!(o.havuz.len(), 1);
    assert!(o.havuz.get(&h_eski).is_none());
    assert!(o.havuz.get(&h_yeni).is_some());
    match o.depo.get(&h_eski).unwrap().status {
        OpStatus::Dropped { .. } => {}
        s => panic!("eski işlem Dropped olmalı: {s:?}"),
    }

    // Paketleyici yalnızca yeni olanı gönderir.
    let rapor = o.bundler.bundle_once(NOW).await.unwrap().unwrap();
    assert_eq!(rapor.included, vec![h_yeni]);
    assert_eq!(o.zincir.gonderilen_hashler(), vec![h_yeni]);
}

// ---------------------------------------------------------------------------
// (5) Hata kodları ve JSON-RPC biçim kuralları
// ---------------------------------------------------------------------------
#[tokio::test]
async fn imza_hatasi_32507() {
    let o = Ortam::kur();
    let op = op_basit(gonderen(1), 0);
    let mut sim = sim_ok(0);
    sim.sig_failed = true;
    o.zincir.set_sim(op.sender, sim);
    let e = o.gonder(&op).await.unwrap_err();
    assert_eq!(hata_kodu(&e), Some(-32507), "{e}");
    assert!(o.havuz.is_empty());
}

#[tokio::test]
async fn kisa_sure_32503() {
    let o = Ortam::kur();
    let op = op_basit(gonderen(1), 0);
    o.zincir.set_sim(op.sender, sim_ok(NOW + 10)); // < 30 sn
    let e = o.gonder(&op).await.unwrap_err();
    assert_eq!(hata_kodu(&e), Some(-32503), "{e}");
    // Yeterince uzun süre kabul edilir.
    let op2 = op_basit(gonderen(2), 0);
    o.zincir.set_sim(op2.sender, sim_ok(NOW + 3600));
    o.gonder(&op2).await.unwrap();
}

#[tokio::test]
async fn yanlis_entry_point_ve_bozuk_parametreler() {
    let o = Ortam::kur();
    let op = op_basit(gonderen(1), 0);
    let r = o
        .rpc(
            "eth_sendUserOperation",
            json!([op, "0x0000000000000000000000000000000000000001"]),
        )
        .await;
    assert_eq!(hata_kodu(&r), Some(-32602), "{r}");
    let r = o
        .rpc("eth_sendUserOperation", json!([op, "bu-adres-degil"]))
        .await;
    assert_eq!(hata_kodu(&r), Some(-32602), "{r}");
    // params dizi değil
    let r = o.rpc("eth_sendUserOperation", json!({"op": 1})).await;
    assert_eq!(hata_kodu(&r), Some(-32602));
    // Bilinmeyen alan (deny_unknown_fields)
    let mut v = serde_json::to_value(&op).unwrap();
    v["fazlalik"] = json!(1);
    let r = o
        .rpc("eth_sendUserOperation", json!([v, ENTRY_POINT]))
        .await;
    assert_eq!(hata_kodu(&r), Some(-32602));
    // Eksik alan
    let mut v = serde_json::to_value(&op).unwrap();
    v.as_object_mut().unwrap().remove("signature");
    let r = o
        .rpc("eth_sendUserOperation", json!([v, ENTRY_POINT]))
        .await;
    assert_eq!(hata_kodu(&r), Some(-32602));
    // Bozuk hash
    let r = o.rpc("eth_getUserOperationByHash", json!(["0x1234"])).await;
    assert_eq!(hata_kodu(&r), Some(-32602));
    // Hiçbiri havuza girmemeli.
    assert!(o.havuz.is_empty());
}

#[tokio::test]
async fn gecersiz_istek_bicimleri_ve_batch_kurallari() {
    let o = Ortam::kur();
    let st = &o.state;
    // Nesne olmayan istek
    let r = handle_rpc(st, json!(42), NOW).await;
    assert_eq!(hata_kodu(&r), Some(-32600));
    assert!(r["id"].is_null());
    // jsonrpc eksik
    let r = handle_rpc(st, json!({"id":1,"method":"eth_chainId"}), NOW).await;
    assert_eq!(hata_kodu(&r), Some(-32600));
    // method sayı
    let r = handle_rpc(st, json!({"jsonrpc":"2.0","id":1,"method":5}), NOW).await;
    assert_eq!(hata_kodu(&r), Some(-32600));
    // Boş batch
    let r = handle_rpc(st, json!([]), NOW).await;
    assert_eq!(hata_kodu(&r), Some(-32600));
    assert!(r.is_object(), "boş batch tek hata nesnesi döndürür");
    // Bildirim (id yok) yanıt üretmez
    let r = handle_rpc(st, json!({"jsonrpc":"2.0","method":"eth_chainId"}), NOW).await;
    assert!(r.is_null());
    // Karma batch: sıra ve id korunur, hatalı eleman yalnızca kendi yanıtını bozar.
    let r = handle_rpc(
        st,
        json!([
            {"jsonrpc":"2.0","id":"a","method":"eth_chainId"},
            7,
            {"jsonrpc":"2.0","id":3,"method":"yok_boyle_yontem"},
            {"jsonrpc":"2.0","method":"eth_chainId"},
            {"jsonrpc":"2.0","id":4,"method":"eth_supportedEntryPoints"}
        ]),
        NOW,
    )
    .await;
    let a = r.as_array().expect("batch dizi döner");
    assert_eq!(a.len(), 4, "bildirim yanıtsız: {r}");
    assert_eq!(a[0]["id"], json!("a"));
    assert_eq!(a[0]["result"], json!(format!("0x{:x}", CHAIN_ID)));
    assert_eq!(hata_kodu(&a[1]), Some(-32600));
    assert_eq!(a[2]["id"], json!(3));
    assert_eq!(hata_kodu(&a[2]), Some(-32601));
    assert_eq!(a[3]["id"], json!(4));
    // Yalnızca bildirimlerden oluşan batch yanıtsızdır.
    let r = handle_rpc(st, json!([{"jsonrpc":"2.0","method":"eth_chainId"}]), NOW).await;
    assert!(r.is_null());
    // Aşırı büyük batch reddedilir.
    let buyuk: Vec<Value> = (0..5000)
        .map(|i| json!({"jsonrpc":"2.0","id":i,"method":"eth_chainId"}))
        .collect();
    let r = handle_rpc(st, Value::Array(buyuk), NOW).await;
    assert_eq!(hata_kodu(&r), Some(-32600), "çok büyük batch reddedilmeli");
}

#[tokio::test]
async fn internal_hata_ayrintisi_sizmaz() {
    use paketci::error::BundlerError;
    let e = BundlerError::Internal("gizli bağlantı dizesi postgres://x".into());
    assert_eq!(e.code(), -32603);
    assert_eq!(e.public_message(), "Internal error");
    assert!(!e.to_rpc_error().to_string().contains("postgres"));
}

// ---------------------------------------------------------------------------
// (6) Süresi dolan işlem havuzdan düşer
// ---------------------------------------------------------------------------
#[tokio::test]
async fn suresi_dolan_islem_havuzdan_duser() {
    let o = Ortam::kur();
    let kisa = op_basit(gonderen(1), 0);
    let uzun = op_basit(gonderen(2), 0);
    let suresiz = op_basit(gonderen(3), 0);
    o.zincir.set_sim(kisa.sender, sim_ok(NOW + 100));
    o.zincir.set_sim(uzun.sender, sim_ok(NOW + 100_000));
    for op in [&kisa, &uzun, &suresiz] {
        o.gonder(op).await.unwrap();
    }
    assert_eq!(o.havuz.len(), 3);

    // valid_until geçmeden hiçbir şey düşmez.
    assert!(o.havuz.expire(NOW + 50).is_empty());
    // valid_until geçti (TTL henüz dolmadı: 1800 sn).
    let dusen = o.havuz.expire(NOW + 100);
    assert_eq!(dusen, vec![hash_of(&kisa)]);
    assert_eq!(o.havuz.len(), 2);

    // Paketleyici düşen işlemi göndermez.
    let rapor = o.bundler.bundle_once(NOW + 101).await.unwrap().unwrap();
    assert!(!rapor.included.contains(&hash_of(&kisa)));
    assert_eq!(rapor.included.len(), 2);

    // TTL: eklenmeden 1800 sn sonra süresiz işlem de düşer.
    let o2 = Ortam::kur();
    let x = op_basit(gonderen(5), 0);
    o2.gonder(&x).await.unwrap();
    assert!(
        o2.havuz.expire(NOW + 1800).is_empty(),
        "tam TTL sınırında henüz düşmez"
    );
    assert_eq!(o2.havuz.expire(NOW + 1801), vec![hash_of(&x)]);
    assert!(o2.bundler.bundle_once(NOW + 1801).await.unwrap().is_none());
}

// ---------------------------------------------------------------------------
// (7) 200 işlem, 8 görevden eşzamanlı: kayıp yok, çift yok
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn iki_yuz_islem_sekiz_gorevden_eszamanli() {
    let o = std::sync::Arc::new(Ortam::kur_ile(OrtamAyar {
        pool: PoolConfig {
            max_size: 5000,
            max_ops_per_sender: 4,
            replacement_bump_percent: 10,
            ttl_secs: 1800,
        },
        max_bundle_size: 10,
        cuzdan_sayisi: 3,
        ..Default::default()
    }));
    let mut gorevler = Vec::new();
    for g in 0..8u32 {
        let o = o.clone();
        gorevler.push(tokio::spawn(async move {
            let mut hashler = Vec::new();
            // 200 işlem: görev g, i % 8 == g olan i'leri gönderir.
            for i in (0..200u32).filter(|i| i % 8 == g) {
                let op = op_basit(gonderen(1000 + i), 0);
                let h = o
                    .gonder(&op)
                    .await
                    .unwrap_or_else(|e| panic!("gönderilemedi {i}: {e}"));
                assert_eq!(h, hash_of(&op));
                hashler.push(h);
            }
            hashler
        }));
    }
    let mut hepsi: Vec<B256> = Vec::new();
    for g in gorevler {
        hepsi.extend(g.await.unwrap());
    }
    assert_eq!(hepsi.len(), 200);
    let tekil: std::collections::HashSet<_> = hepsi.iter().copied().collect();
    assert_eq!(tekil.len(), 200, "hash çakışması");
    assert_eq!(o.havuz.len(), 200, "hiçbir işlem kaybolmamalı");

    // Boşalt.
    let mut tur = 0;
    while let Some(rapor) = o.bundler.bundle_once(NOW).await.unwrap() {
        assert!(rapor.included.len() <= 10, "paket sınırı aşıldı");
        o.bundler.track(&rapor).await.unwrap();
        tur += 1;
        assert!(tur <= 200, "döngü sonlanmıyor");
    }
    assert!(o.havuz.is_empty());

    let gonderilen = o.zincir.gonderilen_hashler();
    assert_eq!(
        gonderilen.len(),
        200,
        "tam 200 işlem zincire gitmeli (çift/eksik yok)"
    );
    let g_set: std::collections::HashSet<_> = gonderilen.iter().copied().collect();
    assert_eq!(g_set.len(), 200, "bir işlem iki kez gönderildi");
    assert_eq!(g_set, tekil);
    for h in &hepsi {
        match o.depo.get(h).unwrap().status {
            OpStatus::Included { success, .. } => assert!(success),
            s => panic!("Included bekleniyordu: {s:?}"),
        }
    }
    // Tüm cüzdanlar serbest.
    for w in o.zincir.wallet_addresses() {
        assert_eq!(o.cuzdanlar.pending(w), Some(0));
    }
}

// ---------------------------------------------------------------------------
// (8) HTTP router, tower::oneshot ile uçtan uca
// ---------------------------------------------------------------------------
async fn http_post(app: axum::Router, govde: Vec<u8>) -> (StatusCode, Vec<u8>) {
    let req = Request::builder()
        .method("POST")
        .uri("/")
        .header("content-type", "application/json")
        .body(Body::from(govde))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let st = resp.status();
    let b = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    (st, b)
}

#[tokio::test]
async fn router_uctan_uca() {
    let o = Ortam::kur();
    let app = router(o.state.clone());

    // /health
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Gönder (gerçek saat kullanılır; simülasyon süresiz).
    let op = op_basit(gonderen(1), 0);
    let govde = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":7,"method":"eth_sendUserOperation","params":[op, ENTRY_POINT]})).unwrap();
    let (st, b) = http_post(app.clone(), govde).await;
    assert_eq!(st, StatusCode::OK);
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["id"], json!(7));
    assert_eq!(
        v["result"].as_str().unwrap(),
        format!("{:#x}", hash_of(&op))
    );

    // Paketle + izle, sonra HTTP'den makbuz.
    let rapor = o.bundler.bundle_once(NOW).await.unwrap().unwrap();
    o.bundler.track(&rapor).await.unwrap();
    let govde = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":8,"method":"eth_getUserOperationReceipt","params":[format!("{:#x}", hash_of(&op))]})).unwrap();
    let (st, b) = http_post(app.clone(), govde).await;
    assert_eq!(st, StatusCode::OK);
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v["result"]["success"], json!(true), "{v}");

    // Batch
    let govde = serde_json::to_vec(&json!([
        {"jsonrpc":"2.0","id":1,"method":"eth_chainId"},
        {"jsonrpc":"2.0","id":2,"method":"eth_supportedEntryPoints"}
    ]))
    .unwrap();
    let (st, b) = http_post(app.clone(), govde).await;
    assert_eq!(st, StatusCode::OK);
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(v.as_array().unwrap().len(), 2);

    // Bozuk JSON -> -32700
    let (_st, b) = http_post(app.clone(), b"{bozuk json".to_vec()).await;
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(hata_kodu(&v), Some(-32700), "{v}");

    // Boş batch -> -32600
    let (_st, b) = http_post(app.clone(), b"[]".to_vec()).await;
    let v: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(hata_kodu(&v), Some(-32600));

    // Bildirim -> yanıt gövdesi yok
    let govde = serde_json::to_vec(&json!({"jsonrpc":"2.0","method":"eth_chainId"})).unwrap();
    let (st, b) = http_post(app.clone(), govde).await;
    assert!(b.is_empty(), "bildirim gövdesiz: {st}");

    // 256 KB üstü gövde -> 413
    let dolgu = "a".repeat(300 * 1024);
    let govde = serde_json::to_vec(
        &json!({"jsonrpc":"2.0","id":1,"method":"eth_chainId","params":[dolgu]}),
    )
    .unwrap();
    let (st, _) = http_post(app.clone(), govde).await;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);

    // Bilinmeyen yol 404
    let resp = app
        .clone()
        .oneshot(Request::builder().uri("/yok").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn router_hiz_siniri_429() {
    let o = Ortam::kur_ile(OrtamAyar {
        rate_limit: 3,
        ..Default::default()
    });
    let app = router(o.state.clone());
    let govde =
        serde_json::to_vec(&json!({"jsonrpc":"2.0","id":1,"method":"eth_chainId"})).unwrap();
    let mut kodlar = Vec::new();
    for _ in 0..6 {
        let (st, _) = http_post(app.clone(), govde.clone()).await;
        kodlar.push(st);
    }
    assert_eq!(&kodlar[..3], &[StatusCode::OK; 3]);
    assert!(
        kodlar[3..]
            .iter()
            .all(|s| *s == StatusCode::TOO_MANY_REQUESTS),
        "{kodlar:?}"
    );
}
