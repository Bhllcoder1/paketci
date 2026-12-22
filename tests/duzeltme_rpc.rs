//! Düzeltme testleri (genel API üzerinden): UserOperationEvent çözümü ve RPC zaman aşımı.
use alloy_primitives::{Address, B256};
use paketci::abi::decode_user_op_events;
use paketci::chain::Chain;
use paketci::chain_alloy::AlloyChain;
use paketci::error::BundlerError;
use serde_json::Value;
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

#[test]
fn viem_olay_vektorleri_genel_api() {
    let v: Value = serde_json::from_str(include_str!("vectors/abi_vectors.json")).unwrap();
    let evs = &v["userOpEvents"];
    let ep: Address = evs["entryPoint"].as_str().unwrap().parse().unwrap();
    let logs: Vec<Value> = evs["cases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| serde_json::json!({"address": evs["entryPoint"], "topics": c["topics"], "data": c["data"]}))
        .collect();
    let got = decode_user_op_events(&logs, ep);
    assert_eq!(got.len(), 3);
    assert!(got[0].success && !got[1].success && got[2].success);
    // başka EntryPoint adresi için hiçbiri eşleşmez
    assert!(decode_user_op_events(&logs, Address::repeat_byte(1)).is_empty());
}

#[tokio::test]
async fn yanit_vermeyen_dugum_zaman_asimina_dusar() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        let mut tut = Vec::new();
        while let Ok((s, _)) = l.accept().await {
            tut.push(s);
        }
    });
    let c = AlloyChain::new(&url, Address::repeat_byte(0xee), &[])
        .unwrap()
        .with_timeout(Duration::from_millis(300));
    let t0 = Instant::now();
    let e = c.user_op_results(B256::ZERO).await.unwrap_err();
    assert!(t0.elapsed() < Duration::from_secs(5));
    assert!(matches!(e, BundlerError::Internal(m) if m == "rpc timeout"));
}
