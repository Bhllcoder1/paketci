//! docs/API.md içindeki örnek istek/yanıtları üretir: `handle_rpc` ve `router` sahte zincirle çağrılır.
//! Çalıştırma: `cargo run --example api_ornekleri`
//! Ağ, anahtar ya da gerçek düğüm kullanılmaz. Yanıtlar kodun gerçek çıktısıdır.
#[path = "../tests/common/mod.rs"]
mod common;

use alloy_primitives::{Address, U256};
use axum::body::Body;
use axum::http::Request;
use common::*;
use http_body_util::BodyExt;
use paketci::rpc::{RpcState, handle_rpc, router};
use paketci::types::SimulationOutcome;
use serde_json::{Value, json};
use tower::ServiceExt;

/// Belgede okunabilsin diye imzayı kısa tutar (sahte zincir imzayı denetlemez).
fn op_k(sender: Address, nonce: u64) -> paketci::types::UserOperation {
    let mut o = op_basit(sender, nonce);
    o.signature = vec![0xaa, 0xaa].into();
    o
}
fn opy_k(sender: Address, nonce: u64, fee: u64, prio: u64) -> paketci::types::UserOperation {
    let mut o = op_yap(sender, nonce, fee, prio);
    o.signature = vec![0xaa, 0xaa].into();
    o
}

fn goster(baslik: &str, istek: &Value, yanit: &Value) {
    println!("### {baslik}");
    println!("istek:\n{}", serde_json::to_string_pretty(istek).unwrap());
    println!("yanit:\n{}\n", serde_json::to_string_pretty(yanit).unwrap());
}

async fn cagri(o: &Ortam, baslik: &str, istek: Value, now: u64) -> Value {
    let y = handle_rpc(&o.state, istek.clone(), now).await;
    goster(baslik, &istek, &y);
    y
}

fn rpc(id: i64, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

async fn http(app: &axum::Router, metot: &str, yol: &str, govde: Vec<u8>) -> (u16, String) {
    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .method(metot)
                .uri(yol)
                .header("content-type", "application/json")
                .body(Body::from(govde))
                .unwrap(),
        )
        .await
        .unwrap();
    let kod = r.status().as_u16();
    let b = r.into_body().collect().await.unwrap().to_bytes();
    (kod, String::from_utf8_lossy(&b).to_string())
}

#[tokio::main]
async fn main() {
    let o = Ortam::kur();
    let ep = format!("{:#x}", ENTRY_POINT);
    let g = gonderen(1);
    let op = op_k(g, 0);

    println!("## UserOperation örneği");
    println!("{}\n", serde_json::to_string_pretty(&op).unwrap());

    cagri(&o, "eth_chainId", rpc(6, "eth_chainId", json!([])), NOW).await;
    cagri(
        &o,
        "eth_supportedEntryPoints",
        rpc(5, "eth_supportedEntryPoints", json!([])),
        NOW,
    )
    .await;
    cagri(
        &o,
        "eth_estimateUserOperationGas",
        rpc(2, "eth_estimateUserOperationGas", json!([op, ep])),
        NOW,
    )
    .await;
    let mut tahmin_op = serde_json::to_value(&op).unwrap();
    for k in [
        "callGasLimit",
        "verificationGasLimit",
        "preVerificationGas",
        "maxFeePerGas",
        "maxPriorityFeePerGas",
    ] {
        tahmin_op[k] = json!("0x0");
    }
    tahmin_op["signature"] = json!("0x");
    cagri(
        &o,
        "eth_estimateUserOperationGas (gaz alanları sıfır, imza boş)",
        rpc(2, "eth_estimateUserOperationGas", json!([tahmin_op, ep])),
        NOW,
    )
    .await;

    let y = cagri(
        &o,
        "eth_sendUserOperation",
        rpc(1, "eth_sendUserOperation", json!([op, ep])),
        NOW,
    )
    .await;
    let hash = y["result"].as_str().unwrap().to_string();

    cagri(
        &o,
        "eth_getUserOperationByHash (havuzda, Pending)",
        rpc(3, "eth_getUserOperationByHash", json!([hash])),
        NOW,
    )
    .await;
    cagri(
        &o,
        "eth_getUserOperationReceipt (havuzda)",
        rpc(4, "eth_getUserOperationReceipt", json!([hash])),
        NOW,
    )
    .await;
    cagri(
        &o,
        "eth_getUserOperationByHash (bilinmeyen hash)",
        rpc(
            3,
            "eth_getUserOperationByHash",
            json!([format!("0x{}", "00".repeat(32))]),
        ),
        NOW,
    )
    .await;

    // Paketle + izle (bundler), sonra Included durumunu oku.
    let rapor = o.bundler.bundle_once(NOW).await.unwrap().unwrap();
    o.bundler.track(&rapor).await.unwrap();
    cagri(
        &o,
        "eth_getUserOperationByHash (dahil edildi)",
        rpc(3, "eth_getUserOperationByHash", json!([hash])),
        NOW,
    )
    .await;
    cagri(
        &o,
        "eth_getUserOperationReceipt (dahil edildi)",
        rpc(4, "eth_getUserOperationReceipt", json!([hash])),
        NOW,
    )
    .await;

    // Hatalar
    let mut yuksek = op_k(gonderen(2), 0);
    yuksek.verification_gas_limit = U256::from(6_000_000u64);
    cagri(
        &o,
        "hata: verificationGasLimit sınırı",
        rpc(1, "eth_sendUserOperation", json!([yuksek, ep])),
        NOW,
    )
    .await;
    cagri(
        &o,
        "hata: nonce düşük",
        rpc(1, "eth_sendUserOperation", json!([op_k(g, 0), ep])),
        NOW,
    )
    .await;
    let imza = gonderen(3);
    o.zincir.set_sim(
        imza,
        SimulationOutcome {
            pre_op_gas: U256::from(50_000u64),
            prefund: U256::from(1u64),
            sig_failed: true,
            valid_after: 0,
            valid_until: 0,
        },
    );
    cagri(
        &o,
        "hata: imza geçersiz",
        rpc(1, "eth_sendUserOperation", json!([op_k(imza, 0), ep])),
        NOW,
    )
    .await;
    let kisa = gonderen(4);
    o.zincir.set_sim(
        kisa,
        SimulationOutcome {
            pre_op_gas: U256::from(50_000u64),
            prefund: U256::from(1u64),
            sig_failed: false,
            valid_after: 0,
            valid_until: NOW + 10,
        },
    );
    cagri(
        &o,
        "hata: kısa süre",
        rpc(1, "eth_sendUserOperation", json!([op_k(kisa, 0), ep])),
        NOW,
    )
    .await;
    let ilk = opy_k(gonderen(5), 0, 2 * GWEI, GWEI);
    cagri(
        &o,
        "eth_sendUserOperation (değiştirme için ilk işlem)",
        rpc(1, "eth_sendUserOperation", json!([ilk, ep])),
        NOW,
    )
    .await;
    cagri(
        &o,
        "hata: kopya",
        rpc(1, "eth_sendUserOperation", json!([ilk, ep])),
        NOW,
    )
    .await;
    let mut ucuz = ilk.clone();
    ucuz.call_data = vec![1u8, 2].into();
    cagri(
        &o,
        "hata: ücreti yetersiz değiştirme",
        rpc(1, "eth_sendUserOperation", json!([ucuz, ep])),
        NOW,
    )
    .await;
    let mut pahali = ilk.clone();
    pahali.call_data = vec![1u8, 2].into();
    pahali.max_fee_per_gas = U256::from(3 * GWEI);
    pahali.max_priority_fee_per_gas = U256::from(2 * GWEI);
    cagri(
        &o,
        "başarılı değiştirme (%10+ ücret)",
        rpc(1, "eth_sendUserOperation", json!([pahali, ep])),
        NOW,
    )
    .await;
    let eski_h = format!("{:#x}", hash_of(&ilk));
    cagri(
        &o,
        "eski (değiştirilen) işlemin durumu",
        rpc(3, "eth_getUserOperationByHash", json!([eski_h])),
        NOW,
    )
    .await;
    let mut ayni_adres = Address::ZERO;
    ayni_adres.0[19] = 0;
    cagri(
        &o,
        "hata: sıfır adres sender",
        rpc(1, "eth_sendUserOperation", json!([op_k(ayni_adres, 0), ep])),
        NOW,
    )
    .await;
    cagri(
        &o,
        "hata: yanlış entryPoint",
        rpc(
            1,
            "eth_sendUserOperation",
            json!([
                op_k(gonderen(6), 0),
                "0x1111111111111111111111111111111111111111"
            ]),
        ),
        NOW,
    )
    .await;
    let mut bilinmeyen = serde_json::to_value(op_k(gonderen(6), 0)).unwrap();
    bilinmeyen["foo"] = json!(1);
    cagri(
        &o,
        "hata: bilinmeyen alan",
        rpc(1, "eth_sendUserOperation", json!([bilinmeyen, ep])),
        NOW,
    )
    .await;
    cagri(
        &o,
        "hata: parametre eksik",
        rpc(1, "eth_sendUserOperation", json!([])),
        NOW,
    )
    .await;
    cagri(
        &o,
        "hata: params dizi değil",
        rpc(1, "eth_chainId", json!({})),
        NOW,
    )
    .await;
    cagri(
        &o,
        "hata: hash geçersiz",
        rpc(3, "eth_getUserOperationByHash", json!(["0x12"])),
        NOW,
    )
    .await;
    cagri(
        &o,
        "hata: bilinmeyen yöntem",
        rpc(7, "foo_bar", json!([])),
        NOW,
    )
    .await;
    cagri(
        &o,
        "hata: jsonrpc alanı yok",
        json!({"id":1,"method":"eth_chainId"}),
        NOW,
    )
    .await;
    cagri(
        &o,
        "id olarak metin",
        json!({"jsonrpc":"2.0","id":"abc","method":"eth_chainId"}),
        NOW,
    )
    .await;
    cagri(
        &o,
        "bildirim (id yok): yanıt yok (Null)",
        json!({"jsonrpc":"2.0","method":"eth_chainId"}),
        NOW,
    )
    .await;

    // Toplu
    cagri(
        &o,
        "toplu istek",
        json!([
            rpc(1, "eth_chainId", json!([])),
            rpc(2, "eth_supportedEntryPoints", json!([])),
            rpc(3, "foo", json!([]))
        ]),
        NOW,
    )
    .await;
    cagri(&o, "toplu: boş dizi", json!([]), NOW).await;
    let buyuk: Vec<Value> = (0..21).map(|i| rpc(i, "eth_chainId", json!([]))).collect();
    cagri(&o, "toplu: 21 öğe", Value::Array(buyuk), NOW).await;

    // HTTP katmanı
    println!("## HTTP katmanı");
    let app = router(o.state.clone());
    let (k, b) = http(&app, "GET", "/health", vec![]).await;
    println!("GET /health -> {k} {b}");
    let (k, b) = http(&app, "POST", "/", b"{bozuk".to_vec()).await;
    println!("POST / bozuk JSON -> {k} {b}");
    let (k, b) = http(
        &app,
        "POST",
        "/",
        serde_json::to_vec(&json!({"jsonrpc":"2.0","method":"eth_chainId"})).unwrap(),
    )
    .await;
    println!("POST / bildirim -> {k} {b:?}");
    let (k, b) = http(&app, "POST", "/", vec![b' '; 300 * 1024]).await;
    println!("POST / 300 KB gövde -> {k} {b}");
    let sinirli = router(RpcState {
        rate_limit_per_min: 2,
        ..o.state.clone()
    });
    let tek = serde_json::to_vec(&rpc(1, "eth_chainId", json!([]))).unwrap();
    for i in 1..=3 {
        let (k, b) = http(&sinirli, "POST", "/", tek.clone()).await;
        println!("hız sınırı 2/dk, istek {i} -> {k} {b}");
    }
}
