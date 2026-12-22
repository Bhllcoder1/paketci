//! Gerçek zincir uygulaması (alloy HTTP sağlayıcı + yerel imzalayıcılar). (AJAN D)
//!
//! Tüm JSON-RPC çağrıları `raw_request` ile yapılır; böylece düğümlerin revert verisini
//! (`error.data`) taşıma biçimindeki farklılıklar (düz hex ya da `{"data": "0x.."}`) elle ele alınabilir.
//! Özel anahtarlar yalnızca `PrivateKeySigner` içinde tutulur; ne hata iletilerine ne `Debug` çıktısına girer.
use crate::abi::{self, RevertDecoded};
use crate::chain::*;
use crate::error::BundlerError;
use crate::types::*;
use alloy::consensus::private::alloy_eips::eip2718::Encodable2718;
use alloy::consensus::{SignableTransaction, TxEip1559, TxEnvelope};
use alloy::network::TxSignerSync;
use alloy::providers::{Provider, RootProvider};
use alloy::signers::local::PrivateKeySigner;
use alloy::transports::RpcError;
use alloy::transports::http::reqwest::Url;
use alloy_primitives::{Address, B256, Bytes, TxKind, U256};
use async_trait::async_trait;
use serde_json::{Value, json};
use std::time::Duration;

/// Düğüm `eth_maxPriorityFeePerGas` vermezse kullanılacak varsayılan bahşiş (1 gwei).
const DEFAULT_PRIORITY_FEE: u64 = 1_000_000_000;
/// Son blokta base fee yoksa (EIP-1559 öncesi zincir) varsayılan (1 gwei).
const DEFAULT_BASE_FEE: u64 = 1_000_000_000;

/// Bağlantı kurma zaman aşımı.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Bir RPC çağrısının toplam zaman aşımı.
const TOTAL_TIMEOUT: Duration = Duration::from_secs(15);

/// `alloy` tabanlı gerçek JSON-RPC zincir uygulaması.
pub struct AlloyChain {
    provider: RootProvider,
    entry_point: Address,
    signers: Vec<PrivateKeySigner>,
    /// Hata iletilerinden sızdırılmaması için (URL anahtar içerebilir).
    rpc_url: String,
    /// Her RPC çağrısı için toplam üst süre.
    timeout: Duration,
}

impl std::fmt::Debug for AlloyChain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Anahtarlar ve URL bilerek yazılmaz.
        f.debug_struct("AlloyChain")
            .field("entry_point", &self.entry_point)
            .field("wallets", &self.wallet_addresses())
            .finish()
    }
}

impl AlloyChain {
    /// `private_keys`: 0x'li hex anahtarlar. Anahtarlar hata iletilerinde ve günlükte ASLA görünmemeli.
    pub fn new(
        rpc_url: &str,
        entry_point: Address,
        private_keys: &[String],
    ) -> Result<Self, BundlerError> {
        let url: Url = rpc_url
            .parse()
            .map_err(|_| BundlerError::Internal("invalid rpc url".into()))?;
        let mut signers = Vec::with_capacity(private_keys.len());
        for (i, k) in private_keys.iter().enumerate() {
            // Hata ayrıntısı bilerek atılır: yalnızca sıra numarası bildirilir.
            let s = k
                .trim()
                .parse::<PrivateKeySigner>()
                .map_err(|_| BundlerError::Internal(format!("invalid private key at index {i}")))?;
            signers.push(s);
        }
        // Yanıt vermeyen düğüm bundler'ı sonsuza dek bekletmesin: bağlantı 5 sn, toplam 15 sn.
        let client = alloy::transports::http::reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TOTAL_TIMEOUT)
            .build()
            .map_err(|_| BundlerError::Internal("http client".into()))?;
        let rpc_client = alloy::rpc::client::RpcClient::new(
            alloy::transports::http::Http::with_client(client, url),
            false,
        );
        Ok(Self {
            provider: RootProvider::new(rpc_client),
            entry_point,
            signers,
            rpc_url: rpc_url.to_string(),
            timeout: TOTAL_TIMEOUT,
        })
    }

    /// Çağrı başına toplam zaman aşımını değiştirir (yalnızca test/ayar için; varsayılan 15 sn).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    fn scrub(&self, msg: String) -> String {
        if self.rpc_url.is_empty() {
            msg
        } else {
            msg.replace(&self.rpc_url, "<rpc>")
        }
    }

    /// Ham JSON-RPC çağrısı; hata yanıtı ve taşıma hatası ayrıştırılmış döner.
    async fn req(&self, method: &'static str, params: Value) -> Result<Value, CallError> {
        let fut = self.provider.raw_request::<_, Value>(method.into(), params);
        let res = match tokio::time::timeout(self.timeout, fut).await {
            Ok(r) => r,
            Err(_) => return Err(CallError::Other("rpc timeout".into())),
        };
        match res {
            Ok(v) => Ok(v),
            Err(RpcError::ErrorResp(p)) => {
                let data = p
                    .data
                    .as_ref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw.get()).ok())
                    .and_then(|v| revert_hex_from(&v));
                Err(CallError::Node {
                    message: self.scrub(p.message.to_string()),
                    data,
                })
            }
            Err(e) => Err(CallError::Other(self.scrub(format!("{method}: {e}")))),
        }
    }

    async fn req_ok(&self, method: &'static str, params: Value) -> Result<Value, BundlerError> {
        self.req(method, params)
            .await
            .map_err(|e| e.into_bundler(method))
    }

    fn signer_for(&self, from: Address) -> Option<&PrivateKeySigner> {
        self.signers.iter().find(|s| s.address() == from)
    }
}

/// `req` hata türü.
enum CallError {
    /// Düğüm JSON-RPC hata yanıtı döndü (varsa revert verisiyle).
    Node {
        message: String,
        data: Option<Bytes>,
    },
    /// Ağ/ayrıştırma vb.
    Other(String),
}
impl CallError {
    fn into_bundler(self, ctx: &str) -> BundlerError {
        match self {
            CallError::Node { message, .. } => BundlerError::Internal(format!("{ctx}: {message}")),
            CallError::Other(m) => BundlerError::Internal(m),
        }
    }
}

/// Hata `data` alanından revert baytlarını çıkarır: `"0x.."` ya da `{"data": "0x.."}` (ya da iç içe).
fn revert_hex_from(v: &Value) -> Option<Bytes> {
    match v {
        Value::String(s) => {
            let h = s.strip_prefix("0x").unwrap_or(s);
            if h.is_empty() {
                return None;
            }
            hex::decode(h).ok().map(Bytes::from)
        }
        Value::Object(m) => m.get("data").and_then(revert_hex_from),
        _ => None,
    }
}

fn hex_u64(v: &Value) -> Option<u64> {
    let s = v.as_str()?;
    u64::from_str_radix(s.strip_prefix("0x")?, 16).ok()
}

fn hex_u256(v: &Value) -> Option<U256> {
    let s = v.as_str()?;
    U256::from_str_radix(s.strip_prefix("0x")?, 16).ok()
}

fn call_obj(to: Address, data: &Bytes) -> Value {
    json!({ "to": format!("{to:#x}"), "data": format!("0x{}", hex::encode(data)) })
}

#[async_trait]
impl Chain for AlloyChain {
    async fn chain_id(&self) -> Result<u64, BundlerError> {
        let v = self.req_ok("eth_chainId", json!([])).await?;
        hex_u64(&v).ok_or_else(|| BundlerError::Internal("eth_chainId: bad response".into()))
    }

    async fn entry_point_nonce(&self, sender: Address, key: U256) -> Result<U256, BundlerError> {
        let data = abi::encode_get_nonce(sender, key);
        let v = self
            .req_ok(
                "eth_call",
                json!([call_obj(self.entry_point, &data), "latest"]),
            )
            .await?;
        let s = v
            .as_str()
            .ok_or_else(|| BundlerError::Internal("eth_call: bad response".into()))?;
        let bytes = hex::decode(s.strip_prefix("0x").unwrap_or(s))
            .map_err(|_| BundlerError::Internal("eth_call: bad hex".into()))?;
        abi::decode_nonce(&bytes)
            .ok_or_else(|| BundlerError::Internal("getNonce: cannot decode result".into()))
    }

    async fn balance(&self, a: Address) -> Result<U256, BundlerError> {
        let v = self
            .req_ok("eth_getBalance", json!([format!("{a:#x}"), "latest"]))
            .await?;
        hex_u256(&v).ok_or_else(|| BundlerError::Internal("eth_getBalance: bad response".into()))
    }

    async fn code_size(&self, a: Address) -> Result<usize, BundlerError> {
        let v = self
            .req_ok("eth_getCode", json!([format!("{a:#x}"), "latest"]))
            .await?;
        let s = v
            .as_str()
            .ok_or_else(|| BundlerError::Internal("eth_getCode: bad response".into()))?;
        let h = s.strip_prefix("0x").unwrap_or(s);
        Ok(h.len() / 2)
    }

    async fn fee_data(&self) -> Result<FeeData, BundlerError> {
        let block = self
            .req_ok("eth_getBlockByNumber", json!(["latest", false]))
            .await?;
        let base_fee = block
            .get("baseFeePerGas")
            .and_then(hex_u256)
            .unwrap_or(U256::from(DEFAULT_BASE_FEE));
        // Bahşiş çağrısı başarısız olursa (düğüm desteklemiyor) makul varsayılan.
        let max_priority_fee = match self.req("eth_maxPriorityFeePerGas", json!([])).await {
            Ok(v) => hex_u256(&v).unwrap_or(U256::from(DEFAULT_PRIORITY_FEE)),
            Err(_) => U256::from(DEFAULT_PRIORITY_FEE),
        };
        Ok(FeeData {
            base_fee,
            max_priority_fee,
        })
    }

    async fn simulate_validation(
        &self,
        op: &UserOperation,
    ) -> Result<SimulationOutcome, BundlerError> {
        let data = abi::encode_simulate_validation(op);
        match self
            .req(
                "eth_call",
                json!([call_obj(self.entry_point, &data), "latest"]),
            )
            .await
        {
            // simulateValidation her zaman revert eder; başarı beklenmeyen bir durumdur.
            Ok(_) => Err(BundlerError::Internal(
                "simulateValidation did not revert".into(),
            )),
            Err(CallError::Node { message, data }) => {
                let Some(data) = data else {
                    return Err(BundlerError::Internal(format!("eth_call: {message}")));
                };
                match abi::decode_revert(&data) {
                    RevertDecoded::ValidationResult(o) => Ok(o),
                    RevertDecoded::FailedOp { reason, .. } => {
                        if reason.starts_with("AA3") {
                            Err(BundlerError::RejectedByPaymaster(reason))
                        } else {
                            Err(BundlerError::RejectedByEntryPoint(reason))
                        }
                    }
                    RevertDecoded::Aggregator(_) => Err(BundlerError::UnsupportedAggregator),
                    RevertDecoded::ErrorString(s) => {
                        Err(BundlerError::RejectedByEntryPoint(format!("revert: {s}")))
                    }
                    RevertDecoded::Unknown(_) => Err(BundlerError::Internal(format!(
                        "eth_call: unrecognized revert: {message}"
                    ))),
                }
            }
            Err(CallError::Other(m)) => Err(BundlerError::Internal(m)),
        }
    }

    async fn estimate_handle_ops(
        &self,
        from: Address,
        ops: &[UserOperation],
        beneficiary: Address,
    ) -> Result<u64, HandleOpsFailure> {
        let data = abi::encode_handle_ops(ops, beneficiary);
        let mut tx = call_obj(self.entry_point, &data);
        tx["from"] = json!(format!("{from:#x}"));
        match self.req("eth_estimateGas", json!([tx])).await {
            Ok(v) => hex_u64(&v)
                .ok_or_else(|| HandleOpsFailure::Other("eth_estimateGas: bad response".into())),
            Err(CallError::Node { message, data }) => {
                if let Some(d) = data
                    && let RevertDecoded::FailedOp { op_index, reason } = abi::decode_revert(&d)
                {
                    return Err(HandleOpsFailure::FailedOp { op_index, reason });
                }
                Err(HandleOpsFailure::Other(format!(
                    "eth_estimateGas: {message}"
                )))
            }
            Err(CallError::Other(m)) => Err(HandleOpsFailure::Other(m)),
        }
    }

    async fn send_handle_ops(
        &self,
        from: Address,
        ops: &[UserOperation],
        beneficiary: Address,
        gas_limit: u64,
        max_fee_per_gas: U256,
        max_priority_fee_per_gas: U256,
    ) -> Result<B256, BundlerError> {
        let signer = self
            .signer_for(from)
            .ok_or_else(|| BundlerError::Internal("no signer for wallet".into()))?;
        let max_fee: u128 = max_fee_per_gas
            .try_into()
            .map_err(|_| BundlerError::Internal("maxFeePerGas overflow".into()))?;
        let tip: u128 = max_priority_fee_per_gas
            .try_into()
            .map_err(|_| BundlerError::Internal("maxPriorityFeePerGas overflow".into()))?;
        let chain_id = self.chain_id().await?;
        let nonce_v = self
            .req_ok(
                "eth_getTransactionCount",
                json!([format!("{from:#x}"), "pending"]),
            )
            .await?;
        let nonce = hex_u64(&nonce_v).ok_or_else(|| {
            BundlerError::Internal("eth_getTransactionCount: bad response".into())
        })?;
        let mut tx = TxEip1559 {
            chain_id,
            nonce,
            gas_limit,
            max_fee_per_gas: max_fee,
            max_priority_fee_per_gas: tip,
            to: TxKind::Call(self.entry_point),
            value: U256::ZERO,
            input: abi::encode_handle_ops(ops, beneficiary),
            access_list: Default::default(),
        };
        let sig = signer
            .sign_transaction_sync(&mut tx)
            .map_err(|_| BundlerError::Internal("signing failed".into()))?;
        let envelope = TxEnvelope::from(tx.into_signed(sig));
        let raw = envelope.encoded_2718();
        let v = self
            .req_ok(
                "eth_sendRawTransaction",
                json!([format!("0x{}", hex::encode(raw))]),
            )
            .await?;
        v.as_str()
            .and_then(|s| s.parse::<B256>().ok())
            .ok_or_else(|| BundlerError::Internal("eth_sendRawTransaction: bad response".into()))
    }

    async fn receipt(&self, tx_hash: B256) -> Result<Option<TxReceiptInfo>, BundlerError> {
        let v = self
            .req_ok(
                "eth_getTransactionReceipt",
                json!([format!("{tx_hash:#x}")]),
            )
            .await?;
        if v.is_null() {
            return Ok(None);
        }
        let bad = || BundlerError::Internal("eth_getTransactionReceipt: bad response".into());
        // Byzantium öncesi `status` yoktur; varsa 0x1 başarı.
        let success = match v.get("status") {
            Some(s) if !s.is_null() => hex_u64(s).ok_or_else(bad)? == 1,
            _ => true,
        };
        Ok(Some(TxReceiptInfo {
            tx_hash,
            block_number: v.get("blockNumber").and_then(hex_u64).ok_or_else(bad)?,
            block_hash: v
                .get("blockHash")
                .and_then(Value::as_str)
                .and_then(|s| s.parse().ok())
                .ok_or_else(bad)?,
            success,
            gas_used: v.get("gasUsed").and_then(hex_u64).ok_or_else(bad)?,
            effective_gas_price: v
                .get("effectiveGasPrice")
                .and_then(hex_u256)
                .unwrap_or(U256::ZERO),
        }))
    }

    async fn user_op_results(&self, tx_hash: B256) -> Result<Vec<UserOpResult>, BundlerError> {
        let v = self
            .req_ok(
                "eth_getTransactionReceipt",
                json!([format!("{tx_hash:#x}")]),
            )
            .await?;
        // Makbuz yoksa ya da günlük yoksa "bilinmiyor" (boş).
        let logs = v
            .get("logs")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        Ok(abi::decode_user_op_events(logs, self.entry_point))
    }

    fn wallet_addresses(&self) -> Vec<Address> {
        self.signers.iter().map(|s| s.address()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::abi::ep;
    use alloy::consensus::Transaction;
    use alloy::consensus::private::alloy_eips::eip2718::Decodable2718;
    use alloy_sol_types::SolError;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// (kod, ileti, data)
    type RpcErr = (i64, String, Option<Value>);
    type Handler = Arc<dyn Fn(&str, &Value) -> Result<Value, RpcErr> + Send + Sync>;

    fn handle_one(h: &Handler, req: &Value) -> Value {
        let id = req["id"].clone();
        let method = req["method"].as_str().unwrap_or("");
        match h(method, &req["params"]) {
            Ok(r) => json!({"jsonrpc":"2.0","id":id,"result":r}),
            Err((code, message, data)) => {
                let mut e = json!({"code":code,"message":message});
                if let Some(d) = data {
                    e["data"] = d;
                }
                json!({"jsonrpc":"2.0","id":id,"error":e})
            }
        }
    }

    /// Yerel sahte JSON-RPC sunucusu; URL döndürür.
    async fn spawn_mock(h: Handler) -> String {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = l.accept().await else {
                    break;
                };
                let h = h.clone();
                tokio::spawn(async move {
                    let mut buf: Vec<u8> = Vec::new();
                    let mut tmp = [0u8; 4096];
                    loop {
                        // başlık sonuna kadar oku
                        let hdr_end = loop {
                            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break p + 4;
                            }
                            match sock.read(&mut tmp).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                            }
                        };
                        let head = String::from_utf8_lossy(&buf[..hdr_end]).to_lowercase();
                        let len: usize = head
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length:"))
                            .and_then(|v| v.trim().parse().ok())
                            .unwrap_or(0);
                        while buf.len() < hdr_end + len {
                            match sock.read(&mut tmp).await {
                                Ok(0) | Err(_) => return,
                                Ok(n) => buf.extend_from_slice(&tmp[..n]),
                            }
                        }
                        let body: Value =
                            serde_json::from_slice(&buf[hdr_end..hdr_end + len]).unwrap();
                        buf.drain(..hdr_end + len);
                        let resp = match &body {
                            Value::Array(a) => {
                                Value::Array(a.iter().map(|r| handle_one(&h, r)).collect())
                            }
                            r => handle_one(&h, r),
                        };
                        let out = resp.to_string();
                        let msg = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                            out.len(),
                            out
                        );
                        if sock.write_all(msg.as_bytes()).await.is_err() {
                            return;
                        }
                    }
                });
            }
        });
        url
    }

    fn key_hex(s: &PrivateKeySigner) -> String {
        format!("0x{}", hex::encode(s.to_bytes()))
    }
    fn ep_addr() -> Address {
        Address::repeat_byte(0xee)
    }
    fn op() -> UserOperation {
        UserOperation {
            sender: Address::repeat_byte(1),
            nonce: U256::from(7u64),
            init_code: Bytes::new(),
            call_data: Bytes::from(vec![1, 2, 3]),
            call_gas_limit: U256::from(100_000u64),
            verification_gas_limit: U256::from(200_000u64),
            pre_verification_gas: U256::from(50_000u64),
            max_fee_per_gas: U256::from(10u64),
            max_priority_fee_per_gas: U256::from(1u64),
            paymaster_and_data: Bytes::new(),
            signature: Bytes::from(vec![0xaa; 65]),
        }
    }
    fn hx(b: &[u8]) -> String {
        format!("0x{}", hex::encode(b))
    }
    fn revert(data: Vec<u8>) -> RpcErr {
        (3, "execution reverted".into(), Some(json!(hx(&data))))
    }
    fn failed_op(i: u64, r: &str) -> Vec<u8> {
        ep::FailedOp {
            opIndex: U256::from(i),
            reason: r.into(),
        }
        .abi_encode()
    }
    async fn chain_with(h: Handler, keys: &[String]) -> AlloyChain {
        let url = spawn_mock(h).await;
        AlloyChain::new(&url, ep_addr(), keys).unwrap()
    }
    fn handler<F>(f: F) -> Handler
    where
        F: Fn(&str, &Value) -> Result<Value, RpcErr> + Send + Sync + 'static,
    {
        Arc::new(f)
    }

    #[test]
    fn gecersiz_anahtar_iletide_gorunmez() {
        let bad = "0xdeadbeefSECRETPART".to_string();
        let e = AlloyChain::new("http://127.0.0.1:1", ep_addr(), &[bad])
            .err()
            .unwrap();
        let BundlerError::Internal(m) = &e else {
            panic!("beklenmeyen {e:?}")
        };
        assert!(!m.contains("deadbeef") && !m.contains("SECRETPART"), "{m}");
        assert!(m.contains("index 0"));
    }

    #[test]
    fn gecersiz_url_reddedilir() {
        assert!(AlloyChain::new("not a url", ep_addr(), &[]).is_err());
    }

    #[test]
    fn debug_anahtar_sizdirmaz_ve_adresler_dogru() {
        let s = PrivateKeySigner::random();
        let k = key_hex(&s);
        let c = AlloyChain::new(
            "http://127.0.0.1:1/secret-path",
            ep_addr(),
            std::slice::from_ref(&k),
        )
        .unwrap();
        let d = format!("{c:?}");
        assert!(!d.contains(&k[2..]) && !d.contains("secret-path"));
        assert_eq!(c.wallet_addresses(), vec![s.address()]);
    }

    #[tokio::test]
    async fn chain_id_balance_code_size() {
        let c = chain_with(
            handler(|m, p| match m {
                "eth_chainId" => Ok(json!("0x7a69")),
                "eth_getBalance" => {
                    assert_eq!(p[1], "latest");
                    Ok(json!("0xde0b6b3a7640000"))
                }
                "eth_getCode" => Ok(json!("0x6080604052")),
                _ => Err((-32601, "no".into(), None)),
            }),
            &[],
        )
        .await;
        assert_eq!(c.chain_id().await.unwrap(), 31337);
        assert_eq!(
            c.balance(Address::ZERO).await.unwrap(),
            U256::from(10u64).pow(U256::from(18u64))
        );
        assert_eq!(c.code_size(Address::ZERO).await.unwrap(), 5);
    }

    #[tokio::test]
    async fn code_size_bos_hesap_sifir() {
        let c = chain_with(handler(|_, _| Ok(json!("0x"))), &[]).await;
        assert_eq!(c.code_size(Address::ZERO).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn rpc_hatasi_internal_olur() {
        let c = chain_with(handler(|_, _| Err((-32000, "boom".into(), None))), &[]).await;
        assert!(matches!(c.chain_id().await, Err(BundlerError::Internal(_))));
    }

    #[tokio::test]
    async fn baglanti_hatasinda_url_sizmaz() {
        // kapalı port
        let c = AlloyChain::new("http://127.0.0.1:1/anahtar-yolu", ep_addr(), &[]).unwrap();
        let BundlerError::Internal(m) = c.chain_id().await.unwrap_err() else {
            panic!()
        };
        assert!(!m.contains("anahtar-yolu"), "{m}");
    }

    #[tokio::test]
    async fn entry_point_nonce_cozulur() {
        let expected = abi::encode_get_nonce(Address::repeat_byte(1), U256::from(5u64));
        let c = chain_with(
            handler(move |m, p| {
                assert_eq!(m, "eth_call");
                assert_eq!(p[0]["to"], format!("{:#x}", ep_addr()));
                assert_eq!(p[0]["data"], hx(&expected));
                Ok(json!(hx(&U256::from(42u64).to_be_bytes::<32>())))
            }),
            &[],
        )
        .await;
        let n = c
            .entry_point_nonce(Address::repeat_byte(1), U256::from(5u64))
            .await
            .unwrap();
        assert_eq!(n, U256::from(42u64));
    }

    fn validation_result() -> Vec<u8> {
        let si = ep::StakeInfo {
            stake: U256::ZERO,
            unstakeDelaySec: U256::ZERO,
        };
        ep::ValidationResult {
            returnInfo: ep::ReturnInfo {
                preOpGas: U256::from(123u64),
                prefund: U256::from(456u64),
                sigFailed: false,
                validAfter: 0u64.try_into().unwrap(),
                validUntil: 99u64.try_into().unwrap(),
                paymasterContext: Bytes::new(),
            },
            senderInfo: si.clone(),
            factoryInfo: si.clone(),
            paymasterInfo: si,
        }
        .abi_encode()
    }

    #[tokio::test]
    async fn simulate_validation_sonuc_cozulur() {
        let c = chain_with(handler(|_, _| Err(revert(validation_result()))), &[]).await;
        let o = c.simulate_validation(&op()).await.unwrap();
        assert_eq!(o.pre_op_gas, U256::from(123u64));
        assert_eq!(o.prefund, U256::from(456u64));
        assert_eq!(o.valid_until, 99);
        assert!(!o.sig_failed);
    }

    #[tokio::test]
    async fn simulate_validation_data_nesne_bicimi() {
        let d = validation_result();
        let c = chain_with(
            handler(move |_, _| Err((3, "reverted".into(), Some(json!({"data": hx(&d)}))))),
            &[],
        )
        .await;
        assert!(c.simulate_validation(&op()).await.is_ok());
    }

    #[tokio::test]
    async fn simulate_validation_failed_op_ve_paymaster() {
        let c = chain_with(
            handler(|_, _| Err(revert(failed_op(0, "AA23 reverted")))),
            &[],
        )
        .await;
        assert_eq!(
            c.simulate_validation(&op()).await,
            Err(BundlerError::RejectedByEntryPoint("AA23 reverted".into()))
        );
        let c = chain_with(
            handler(|_, _| Err(revert(failed_op(0, "AA33 reverted")))),
            &[],
        )
        .await;
        assert_eq!(
            c.simulate_validation(&op()).await,
            Err(BundlerError::RejectedByPaymaster("AA33 reverted".into()))
        );
    }

    #[tokio::test]
    async fn simulate_validation_aggregator() {
        let data = ep::SignatureValidationFailed {
            aggregator: Address::repeat_byte(9),
        }
        .abi_encode();
        let c = chain_with(handler(move |_, _| Err(revert(data.clone()))), &[]).await;
        assert_eq!(
            c.simulate_validation(&op()).await,
            Err(BundlerError::UnsupportedAggregator)
        );
    }

    #[tokio::test]
    async fn simulate_validation_verisiz_hata_internal() {
        let c = chain_with(handler(|_, _| Err((-32000, "nope".into(), None))), &[]).await;
        assert!(matches!(
            c.simulate_validation(&op()).await,
            Err(BundlerError::Internal(_))
        ));
    }

    #[tokio::test]
    async fn estimate_basari_ve_from() {
        let w = Address::repeat_byte(5);
        let c = chain_with(
            handler(move |m, p| {
                assert_eq!(m, "eth_estimateGas");
                assert_eq!(p[0]["from"], format!("{w:#x}"));
                Ok(json!("0x30d40"))
            }),
            &[],
        )
        .await;
        assert_eq!(
            c.estimate_handle_ops(w, &[op()], Address::repeat_byte(6))
                .await,
            Ok(200_000)
        );
    }

    #[tokio::test]
    async fn estimate_failed_op_ve_diger() {
        let c = chain_with(
            handler(|_, _| Err(revert(failed_op(2, "AA21 didn't pay prefund")))),
            &[],
        )
        .await;
        assert_eq!(
            c.estimate_handle_ops(Address::ZERO, &[op()], Address::ZERO)
                .await,
            Err(HandleOpsFailure::FailedOp {
                op_index: 2,
                reason: "AA21 didn't pay prefund".into()
            })
        );
        let c = chain_with(
            handler(|_, _| Err((-32000, "insufficient funds".into(), None))),
            &[],
        )
        .await;
        assert!(matches!(
            c.estimate_handle_ops(Address::ZERO, &[op()], Address::ZERO)
                .await,
            Err(HandleOpsFailure::Other(_))
        ));
    }

    #[tokio::test]
    async fn fee_data_ve_varsayilanlar() {
        let c = chain_with(
            handler(|m, _| match m {
                "eth_getBlockByNumber" => Ok(json!({"baseFeePerGas": "0x3b9aca00"})),
                "eth_maxPriorityFeePerGas" => Ok(json!("0x5")),
                _ => Err((-32601, "no".into(), None)),
            }),
            &[],
        )
        .await;
        let f = c.fee_data().await.unwrap();
        assert_eq!(f.base_fee, U256::from(1_000_000_000u64));
        assert_eq!(f.max_priority_fee, U256::from(5u64));
        // bahşiş desteklenmiyor + base fee yok
        let c = chain_with(
            handler(|m, _| match m {
                "eth_getBlockByNumber" => Ok(json!({})),
                _ => Err((-32601, "no".into(), None)),
            }),
            &[],
        )
        .await;
        let f = c.fee_data().await.unwrap();
        assert_eq!(f.base_fee, U256::from(DEFAULT_BASE_FEE));
        assert_eq!(f.max_priority_fee, U256::from(DEFAULT_PRIORITY_FEE));
    }

    #[tokio::test]
    async fn send_handle_ops_imzali_islem() {
        let signer = PrivateKeySigner::random();
        let raws: Arc<Mutex<Vec<String>>> = Arc::default();
        let r2 = raws.clone();
        let c = chain_with(
            handler(move |m, p| match m {
                "eth_chainId" => Ok(json!("0x7a69")),
                "eth_getTransactionCount" => {
                    assert_eq!(p[1], "pending");
                    Ok(json!("0x9"))
                }
                "eth_sendRawTransaction" => {
                    r2.lock().unwrap().push(p[0].as_str().unwrap().to_string());
                    Ok(json!(format!("0x{}", "ab".repeat(32))))
                }
                _ => Err((-32601, "no".into(), None)),
            }),
            &[key_hex(&signer)],
        )
        .await;
        let ops = [op()];
        let ben = Address::repeat_byte(6);
        let h = c
            .send_handle_ops(
                signer.address(),
                &ops,
                ben,
                500_000,
                U256::from(30u64),
                U256::from(2u64),
            )
            .await
            .unwrap();
        assert_eq!(h, B256::repeat_byte(0xab));
        let raw = raws.lock().unwrap()[0].clone();
        let bytes = hex::decode(raw.trim_start_matches("0x")).unwrap();
        let env = TxEnvelope::decode_2718(&mut &bytes[..]).unwrap();
        let signed = env.as_eip1559().expect("EIP-1559 işlem olmalı");
        let rec = signed
            .signature()
            .recover_address_from_prehash(&signed.signature_hash())
            .unwrap();
        assert_eq!(rec, signer.address());
        assert_eq!(env.chain_id(), Some(31337));
        assert_eq!(env.nonce(), 9);
        assert_eq!(env.gas_limit(), 500_000);
        assert_eq!(env.max_fee_per_gas(), 30);
        assert_eq!(env.max_priority_fee_per_gas(), Some(2));
        assert_eq!(env.to(), Some(ep_addr()));
        assert_eq!(
            env.input().to_vec(),
            abi::encode_handle_ops(&ops, ben).to_vec()
        );
    }

    #[tokio::test]
    async fn send_bilinmeyen_cuzdan_hatasi() {
        let c = chain_with(handler(|_, _| Ok(json!("0x1"))), &[]).await;
        let r = c
            .send_handle_ops(
                Address::repeat_byte(3),
                &[op()],
                Address::ZERO,
                1,
                U256::ZERO,
                U256::ZERO,
            )
            .await;
        assert!(matches!(r, Err(BundlerError::Internal(_))));
    }

    #[tokio::test]
    async fn receipt_yok_basari_ve_revert() {
        let bh = format!("0x{}", "cd".repeat(32));
        let bh2 = bh.clone();
        let c = chain_with(
            handler(move |_, p| {
                let which = p[0].as_str().unwrap().to_string();
                if which == format!("0x{}", "01".repeat(32)) {
                    Ok(Value::Null)
                } else if which == format!("0x{}", "02".repeat(32)) {
                    Ok(json!({"status":"0x1","blockNumber":"0x10","blockHash":bh2,"gasUsed":"0x5208","effectiveGasPrice":"0x14"}))
                } else {
                    Ok(json!({"status":"0x0","blockNumber":"0x11","blockHash":bh2,"gasUsed":"0x1","effectiveGasPrice":"0x1"}))
                }
            }),
            &[],
        )
        .await;
        assert_eq!(c.receipt(B256::repeat_byte(1)).await.unwrap(), None);
        let r = c.receipt(B256::repeat_byte(2)).await.unwrap().unwrap();
        assert!(r.success);
        assert_eq!(r.block_number, 16);
        assert_eq!(r.gas_used, 21_000);
        assert_eq!(r.effective_gas_price, U256::from(20u64));
        assert_eq!(r.block_hash, B256::repeat_byte(0xcd));
        let r = c.receipt(B256::repeat_byte(3)).await.unwrap().unwrap();
        assert!(!r.success);
    }

    #[tokio::test]
    async fn user_op_results_gunluklerden_cozulur() {
        // Gerçek (viem) vektöründen: EntryPoint günlüğü + yabancı adresin sahte günlüğü.
        let vec: Value =
            serde_json::from_str(include_str!("../tests/vectors/abi_vectors.json")).unwrap();
        let evs = &vec["userOpEvents"];
        let ep: Address = evs["entryPoint"].as_str().unwrap().parse().unwrap();
        let c0 = &evs["cases"][1];
        let ep_s = evs["entryPoint"].clone();
        let logs = json!([
            {"address": "0x000000000000000000000000000000000000dead", "topics": c0["topics"], "data": c0["data"]},
            {"address": ep_s, "topics": c0["topics"], "data": c0["data"]},
        ]);
        let url = spawn_mock(handler(move |_, _| Ok(json!({"status":"0x1","logs":logs})))).await;
        let c = AlloyChain::new(&url, ep, &[]).unwrap();
        let r = c.user_op_results(B256::repeat_byte(1)).await.unwrap();
        assert_eq!(r.len(), 1);
        assert!(!r[0].success);
        assert_eq!(r[0].actual_gas_used, U256::from(21_000u64));
        // makbuz yok -> bilinmiyor (boş)
        let url = spawn_mock(handler(|_, _| Ok(Value::Null))).await;
        let c = AlloyChain::new(&url, ep, &[]).unwrap();
        assert!(
            c.user_op_results(B256::repeat_byte(1))
                .await
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn yanit_vermeyen_sunucuda_zaman_asimi() {
        // Bağlantıyı kabul edip hiç yanıt vermeyen sahte sunucu.
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            let mut tut = Vec::new();
            while let Ok((s, _)) = l.accept().await {
                tut.push(s); // açık tut, cevap verme
            }
        });
        let c = AlloyChain::new(&url, ep_addr(), &[])
            .unwrap()
            .with_timeout(Duration::from_millis(300));
        let t0 = std::time::Instant::now();
        let e = c.chain_id().await.unwrap_err();
        assert!(t0.elapsed() < Duration::from_secs(5));
        match e {
            BundlerError::Internal(m) => assert_eq!(m, "rpc timeout"),
            o => panic!("beklenmeyen: {o:?}"),
        }
    }

    #[test]
    fn rpc_adresi_hata_iletisinden_ve_debug_ciktisindan_gizlenir() {
        let url = "http://127.0.0.1:1/gizli-anahtar";
        let c = AlloyChain::new(url, Address::ZERO, &[]).unwrap();
        assert_eq!(c.scrub(format!("hata: {url} yok")), "hata: <rpc> yok");
        let d = format!("{c:?}");
        assert!(d.contains("AlloyChain"));
        assert!(!d.contains("gizli-anahtar"));
    }
}
