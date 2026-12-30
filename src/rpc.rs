//! JSON-RPC sunucusu (axum): yöntemler, batch, hız sınırı, CORS.
//!
//! ERC-4337 JSON-RPC şartnamesine ve JSON-RPC 2.0 kurallarına göre yazılmıştır:
//! - `id` aynen yansıtılır (0, metin, null geçerli); `id` anahtarı yoksa istek bildirimdir ve yanıt üretilmez.
//! - Toplu istekte en fazla [`MAX_BATCH`] öğe; yanıt sırası istek sırasıyla aynıdır.
//! - `Internal` hatalarının ayrıntısı istemciye gitmez, yalnızca `tracing::error!` ile yazılır.
use crate::abi;
use crate::chain::Chain;
use crate::error::BundlerError;
use crate::mempool::{AddOutcome, Mempool, OpRecord, OpStore, PoolEntry};
use crate::types::{OpStatus, UserOperation};
use crate::validation::Validator;
use alloy_primitives::{Address, B256, U256};
use axum::{
    Json, Router,
    extract::{ConnectInfo, Request, State},
    http::{HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    net::SocketAddr,
    str::FromStr,
    sync::{Arc, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use tower_http::cors::{AllowOrigin, Any, CorsLayer};

/// Toplu istekte izin verilen en fazla öğe sayısı.
pub const MAX_BATCH: usize = 20;
/// HTTP gövde sınırı (bayt).
pub const MAX_BODY_BYTES: usize = 256 * 1024;
/// Hız sınırı tablosunda tutulan en fazla IP sayısı.
const MAX_TRACKED_IPS: usize = 10_000;
/// Hız sınırı penceresi (ms).
const WINDOW_MS: u64 = 60_000;

/// `eth_estimateUserOperationGas` için simülasyonda kullanılan doğrulama gazı üst sınırı.
const SIM_VERIFICATION_GAS: u64 = 5_000_000;
/// İmzasız tahmin isteğinde simülasyona konan biçimce geçerli ECDSA imzası: `recover` revert etmez.
const SIM_SIGNATURE: [u8; 65] = alloy_primitives::hex!(
    "fffffffffffffffffffffffffffffff0000000000000000000000000000000007aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa1c"
);
/// Tahmin edilen verificationGasLimit üst sınırı.
const MAX_VERIFICATION_GAS_ESTIMATE: u64 = 5_000_000;
/// Tahmin edilen callGasLimit üst sınırı.
const MAX_CALL_GAS_ESTIMATE: u64 = 10_000_000;
/// preVerificationGas: işlem taban maliyeti.
const TX_BASE_GAS: u64 = 21_000;
/// preVerificationGas: handleOps döngüsü, ödeme/iade ve bundle payı için sabit ek.
const PRE_VERIFICATION_FIXED_OVERHEAD: u64 = 5_000;

#[derive(Clone)]
/// RPC işleyicilerinin paylaştığı durum.
pub struct RpcState {
    /// Zincir erişimi.
    pub chain: Arc<dyn Chain>,
    /// İşlem havuzu.
    pub pool: Arc<Mempool>,
    /// İşlem kayıt deposu.
    pub store: Arc<OpStore>,
    /// Doğrulayıcı.
    pub validator: Arc<Validator>,
    /// Hedef EntryPoint adresi.
    pub entry_point: Address,
    /// Zincir kimliği.
    pub chain_id: u64,
    /// İzin verilen CORS kaynağı.
    pub cors_origin: String,
    /// IP başına dakikadaki en fazla istek.
    pub rate_limit_per_min: u32,
}

// ---------------------------------------------------------------------------
// JSON-RPC çekirdeği
// ---------------------------------------------------------------------------

/// Tek ya da toplu JSON-RPC gövdesini işler (HTTP'den bağımsız, test edilebilir). `now` unix saniye.
/// Yöntemler: eth_sendUserOperation([op, entryPoint]), eth_supportedEntryPoints, eth_chainId,
/// eth_getUserOperationByHash, eth_getUserOperationReceipt, eth_estimateUserOperationGas.
///
/// Dönüş `Value::Null` ise gönderilecek yanıt yoktur (yalnızca bildirimler).
pub async fn handle_rpc(state: &RpcState, body: Value, now: u64) -> Value {
    match body {
        Value::Array(items) => {
            if items.is_empty() {
                return error_response(Value::Null, &BundlerError::InvalidRequest);
            }
            if items.len() > MAX_BATCH {
                tracing::warn!(adet = items.len(), "batch sınırı aşıldı");
                return json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32600, "message": format!("Invalid Request: batch larger than {MAX_BATCH}") }
                });
            }
            // Sıralı işlenir: sıra korunur, havuz/depo yazmaları belirlenimli kalır.
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                if let Some(r) = handle_single(state, item, now).await {
                    out.push(r);
                }
            }
            if out.is_empty() {
                Value::Null
            } else {
                Value::Array(out)
            }
        }
        other => handle_single(state, other, now)
            .await
            .unwrap_or(Value::Null),
    }
}

fn error_response(id: Value, err: &BundlerError) -> Value {
    if let BundlerError::Internal(detail) = err {
        tracing::error!(ayrinti = %detail, "dahili hata");
    }
    json!({ "jsonrpc": "2.0", "id": id, "error": err.to_rpc_error() })
}

fn ok_response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// Tek bir istek nesnesini işler. Bildirimde (id yok) `None` döner.
async fn handle_single(state: &RpcState, req: Value, now: u64) -> Option<Value> {
    let Value::Object(obj) = req else {
        return Some(error_response(Value::Null, &BundlerError::InvalidRequest));
    };
    let id_field = obj.get("id");
    let is_notification = id_field.is_none();
    let id = match id_field {
        None | Some(Value::Null) => Value::Null,
        Some(v @ (Value::String(_) | Value::Number(_))) => v.clone(),
        Some(_) => return Some(error_response(Value::Null, &BundlerError::InvalidRequest)),
    };
    let method = match obj.get("method") {
        Some(Value::String(m)) if obj.get("jsonrpc").and_then(Value::as_str) == Some("2.0") => {
            m.as_str()
        }
        _ => {
            let r = error_response(id, &BundlerError::InvalidRequest);
            return if is_notification { None } else { Some(r) };
        }
    };
    let result = dispatch(state, method, obj.get("params"), now).await;
    if is_notification {
        return None;
    }
    Some(match result {
        Ok(v) => ok_response(id, v),
        Err(e) => error_response(id, &e),
    })
}

async fn dispatch(
    state: &RpcState,
    method: &str,
    params: Option<&Value>,
    now: u64,
) -> Result<Value, BundlerError> {
    const KNOWN: [&str; 6] = [
        "eth_sendUserOperation",
        "eth_supportedEntryPoints",
        "eth_chainId",
        "eth_getUserOperationByHash",
        "eth_getUserOperationReceipt",
        "eth_estimateUserOperationGas",
    ];
    if !KNOWN.contains(&method) {
        return Err(BundlerError::MethodNotFound(method.to_string()));
    }
    // params yoksa boş dizi sayılır; dizi dışındaki her şey -32602.
    let params: &[Value] = match params {
        None => &[],
        Some(Value::Array(a)) => a.as_slice(),
        Some(_) => {
            return Err(BundlerError::InvalidParams(
                "params must be an array".into(),
            ));
        }
    };
    match method {
        "eth_sendUserOperation" => send_user_operation(state, params, now).await,
        "eth_supportedEntryPoints" => Ok(json!([format!("{:#x}", state.entry_point)])),
        "eth_chainId" => Ok(json!(hex_quantity(state.chain_id))),
        "eth_getUserOperationByHash" => get_user_operation_by_hash(state, params),
        "eth_getUserOperationReceipt" => get_user_operation_receipt(state, params),
        _ => estimate_user_operation_gas(state, params).await,
    }
}

// ---------------------------------------------------------------------------
// Yardımcılar
// ---------------------------------------------------------------------------

fn hex_quantity(n: u64) -> String {
    format!("0x{n:x}")
}

fn hex_u256(n: U256) -> String {
    format!("0x{n:x}")
}

fn bad(msg: impl Into<String>) -> BundlerError {
    BundlerError::InvalidParams(msg.into())
}

/// `[op, entryPoint]` ya da yalnızca `[op]` (uyumluluk) kabul eder; entryPoint verilmişse desteklenenle eşleşmelidir
/// (büyük/küçük harfe duyarsız).
fn check_entry_point(state: &RpcState, params: &[Value]) -> Result<(), BundlerError> {
    match params.get(1) {
        None => Ok(()),
        Some(Value::String(s)) => {
            let ep = Address::from_str(s).map_err(|_| bad("invalid entryPoint address"))?;
            if ep == state.entry_point {
                Ok(())
            } else {
                Err(bad(format!("unsupported entryPoint: {s}")))
            }
        }
        Some(_) => Err(bad("entryPoint must be a string")),
    }
}

fn parse_hash(params: &[Value]) -> Result<B256, BundlerError> {
    let s = params
        .first()
        .and_then(Value::as_str)
        .ok_or_else(|| bad("userOpHash (string) required"))?;
    B256::from_str(s).map_err(|_| bad("invalid userOpHash"))
}

fn parse_op(v: &Value) -> Result<UserOperation, BundlerError> {
    if !v.is_object() {
        return Err(bad("userOperation must be an object"));
    }
    serde_json::from_value::<UserOperation>(v.clone())
        .map_err(|e| bad(format!("invalid UserOperation: {e}")))
}

// ---------------------------------------------------------------------------
// Yöntemler
// ---------------------------------------------------------------------------

async fn send_user_operation(
    state: &RpcState,
    params: &[Value],
    now: u64,
) -> Result<Value, BundlerError> {
    let op_val = params
        .first()
        .ok_or_else(|| bad("userOperation required"))?;
    let op = parse_op(op_val)?;
    check_entry_point(state, params)?;

    let validated = state.validator.validate(&op, now).await?;
    let hash = validated.hash;
    let entry = PoolEntry {
        hash,
        op: op.clone(),
        added_at: now,
        valid_until: validated.valid_until,
    };
    let (outcome, tahliye) = state
        .pool
        .add_with_eviction(entry)
        .map_err(|e| BundlerError::PoolRejected(e.to_string()))?;
    state.store.insert(
        hash,
        OpRecord {
            op,
            entry_point: state.entry_point,
            status: OpStatus::Pending,
        },
    );
    if let Some(atilan) = tahliye {
        state.store.set_status(
            &atilan,
            OpStatus::Dropped {
                reason: "evicted".into(),
            },
        );
    }
    if let AddOutcome::Replaced(old) = outcome {
        state.store.set_status(
            &old,
            OpStatus::Dropped {
                reason: "replaced".into(),
            },
        );
    }
    Ok(json!(format!("{hash:#x}")))
}

fn get_user_operation_by_hash(state: &RpcState, params: &[Value]) -> Result<Value, BundlerError> {
    let hash = parse_hash(params)?;
    let Some(rec) = state.store.get(&hash) else {
        return Ok(Value::Null);
    };
    let (block_number, block_hash, tx_hash) = match &rec.status {
        OpStatus::Included {
            tx_hash,
            block_number,
            block_hash,
            ..
        } => (
            json!(hex_quantity(*block_number)),
            json!(format!("{block_hash:#x}")),
            json!(format!("{tx_hash:#x}")),
        ),
        _ => (Value::Null, Value::Null, Value::Null),
    };
    let op = serde_json::to_value(&rec.op)
        .map_err(|e| BundlerError::Internal(format!("op serileştirme: {e}")))?;
    Ok(json!({
        "userOperation": op,
        "entryPoint": format!("{:#x}", rec.entry_point),
        "blockNumber": block_number,
        "blockHash": block_hash,
        "transactionHash": tx_hash,
    }))
}

fn get_user_operation_receipt(state: &RpcState, params: &[Value]) -> Result<Value, BundlerError> {
    let hash = parse_hash(params)?;
    let Some(rec) = state.store.get(&hash) else {
        return Ok(Value::Null);
    };
    let OpStatus::Included {
        tx_hash,
        block_number,
        block_hash,
        success,
        actual_gas_used,
        actual_gas_cost,
    } = rec.status
    else {
        return Ok(Value::Null);
    };
    // Paymaster: op'un paymasterAndData alanının ilk 20 baytı (yoksa sıfır adres). Zincirdeki
    // UserOperationEvent.paymaster ile aynıdır; uydurma değil, op'tan türetilir.
    let pm = rec.op.paymaster_and_data.as_ref();
    let paymaster = if pm.len() >= 20 {
        format!("0x{}", hex::encode(&pm[..20]))
    } else {
        format!("{:#x}", alloy_primitives::Address::ZERO)
    };
    // Not: `success`/`actualGasCost`/`actualGasUsed` OpStatus::Included'dan AYNEN yansıtılır (bundler
    // bunları UserOperationEvent'ten yazar). `logs` boş dizidir: op'a özgü günlükler saklanmıyor
    // (uydurulmaz). `receipt` yalnızca saklanan alanları taşır (transactionHash/blockNumber/blockHash);
    // `transactionIndex`, `gasUsed` vb. tam işlem makbuzu alanları bu durumda YOKTUR.
    Ok(json!({
        "userOpHash": format!("{hash:#x}"),
        "entryPoint": format!("{:#x}", rec.entry_point),
        "sender": format!("{:#x}", rec.op.sender),
        "nonce": hex_u256(rec.op.nonce),
        "paymaster": paymaster,
        "actualGasCost": hex_u256(actual_gas_cost),
        "actualGasUsed": hex_u256(actual_gas_used),
        "success": success,
        "logs": [],
        "receipt": {
            "transactionHash": format!("{tx_hash:#x}"),
            "blockNumber": hex_quantity(block_number),
            "blockHash": format!("{block_hash:#x}"),
        },
    }))
}

/// Gaz alanları ve isteğe bağlı alanlar boş/eksik/"0x" gelen op'u tahmin için kabul edilebilir kılar.
fn fill_estimate_defaults(v: &Value) -> Value {
    let Value::Object(m) = v else {
        return v.clone();
    };
    let mut m: Map<String, Value> = m.clone();
    let blank = |x: Option<&Value>| match x {
        None | Some(Value::Null) => true,
        Some(Value::String(s)) => s.is_empty() || s == "0x",
        _ => false,
    };
    for k in [
        "nonce",
        "callGasLimit",
        "verificationGasLimit",
        "preVerificationGas",
        "maxFeePerGas",
        "maxPriorityFeePerGas",
    ] {
        if blank(m.get(k)) {
            m.insert(k.into(), json!("0x0"));
        }
    }
    for k in ["initCode", "callData", "paymasterAndData", "signature"] {
        if matches!(m.get(k), None | Some(Value::Null))
            || m.get(k).and_then(Value::as_str) == Some("")
        {
            m.insert(k.into(), json!("0x"));
        }
    }
    Value::Object(m)
}

/// Calldata bayt maliyeti: sıfır bayt 4, sıfır olmayan bayt 16 gaz.
fn calldata_gas(data: &[u8]) -> u64 {
    data.iter()
        .map(|b| if *b == 0 { 4u64 } else { 16u64 })
        .sum()
}

/// preVerificationGas tahmini: handleOps([op]) çağrı verisinin bayt maliyeti + 21000 işlem tabanı + sabit ek (5000).
/// İmza boşsa 65 baytlık (ECDSA) yer tutucu kullanılır; böylece gerçek imza sonradan eklenince tahmin yetersiz kalmaz.
fn estimate_pre_verification_gas(op: &UserOperation) -> u64 {
    let mut o = op.clone();
    if o.signature.is_empty() {
        o.signature = vec![0xffu8; 65].into();
    }
    let data = abi::encode_handle_ops(&[o], Address::ZERO);
    calldata_gas(&data) + TX_BASE_GAS + PRE_VERIFICATION_FIXED_OVERHEAD
}

fn u256_to_u64(v: U256) -> u64 {
    u64::try_from(v).unwrap_or(u64::MAX)
}

/// eth_estimateUserOperationGas.
/// - preVerificationGas: [`estimate_pre_verification_gas`].
/// - verificationGasLimit: `simulate_validation().pre_op_gas` (= doğrulamada harcanan + preVerificationGas) değerinden
///   preVerificationGas çıkarılır, %20 pay ve 10000 sabit ek eklenir, [30000, 5M] aralığına kırpılır.
/// - callGasLimit: zincirde çağrı simülasyonu yapılamadığından sezgiseldir: calldata boşsa 21000 (düz transfer);
///   değilse 50000 + 16 * calldata baytı; [21000, 10M] aralığına kırpılır.
async fn estimate_user_operation_gas(
    state: &RpcState,
    params: &[Value],
) -> Result<Value, BundlerError> {
    let op_val = params
        .first()
        .ok_or_else(|| bad("userOperation required"))?;
    let mut op = parse_op(&fill_estimate_defaults(op_val))?;
    check_entry_point(state, params)?;

    let pvg = estimate_pre_verification_gas(&op);
    // Simülasyon için sıfır gaz alanlarını makul değerlerle doldur.
    let pvg_sim = if op.pre_verification_gas.is_zero() {
        pvg
    } else {
        u256_to_u64(op.pre_verification_gas)
    };
    op.pre_verification_gas = U256::from(pvg_sim);
    if op.signature.is_empty() {
        op.signature = SIM_SIGNATURE.to_vec().into();
    }
    if op.verification_gas_limit.is_zero() {
        op.verification_gas_limit = U256::from(SIM_VERIFICATION_GAS);
    }
    let sim = state.chain.simulate_validation(&op).await?;
    let used = u256_to_u64(sim.pre_op_gas).saturating_sub(pvg_sim);
    let verification = (used.saturating_mul(12) / 10)
        .saturating_add(10_000)
        .clamp(30_000, MAX_VERIFICATION_GAS_ESTIMATE);
    let call = if op.call_data.is_empty() {
        21_000
    } else {
        50_000u64.saturating_add(16 * op.call_data.len() as u64)
    }
    .clamp(21_000, MAX_CALL_GAS_ESTIMATE);
    Ok(json!({
        "preVerificationGas": hex_quantity(pvg),
        "verificationGasLimit": hex_quantity(verification),
        "callGasLimit": hex_quantity(call),
    }))
}

// ---------------------------------------------------------------------------
// Hız sınırı (IP başına kayan pencere sayacı)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Window {
    start_ms: u64,
    cur: u32,
    prev: u32,
}

/// Kayan pencere sayacı: önceki pencerenin sayacı, geçen süreye göre ağırlıklandırılarak güncelle eklenir.
struct RateLimiter {
    table: Mutex<HashMap<String, Window>>,
}

impl RateLimiter {
    fn new() -> Self {
        Self {
            table: Mutex::new(HashMap::new()),
        }
    }

    /// İstek serbestse `true`. `limit == 0` sınırsız demektir. `now_ms` monoton milisaniye.
    #[cfg_attr(not(test), allow(dead_code))]
    fn allow(&self, key: &str, limit: u32, now_ms: u64) -> bool {
        self.allow_n(key, limit, 1, now_ms)
    }

    /// `n` jeton ister (batch'te her öğe ayrı sayılır). Hepsi sığmazsa HİÇBİRİ düşülmez ve `false` döner.
    fn allow_n(&self, key: &str, limit: u32, n: u32, now_ms: u64) -> bool {
        if limit == 0 {
            return true;
        }
        let n = n.max(1);
        let mut t = self.table.lock().unwrap_or_else(|e| e.into_inner());
        if t.len() >= MAX_TRACKED_IPS && !t.contains_key(key) {
            // Tablo doldu: iki pencereden eski girdileri temizle.
            t.retain(|_, w| now_ms.saturating_sub(w.start_ms) < 2 * WINDOW_MS);
            // Hâlâ doluysa en eski girdiyi çıkar: kasıtlı doldurma saldırısı yeni (meşru)
            // istemcileri sürekli ortak bir kovada engelleyemesin; her istemci kendi kovasını alır.
            if t.len() >= MAX_TRACKED_IPS
                && let Some(eski) = t
                    .iter()
                    .min_by_key(|(_, w)| w.start_ms)
                    .map(|(k, _)| k.clone())
            {
                t.remove(&eski);
            }
        }
        let w = t.entry(key.to_string()).or_insert(Window {
            start_ms: now_ms,
            cur: 0,
            prev: 0,
        });
        let elapsed = now_ms.saturating_sub(w.start_ms);
        if elapsed >= 2 * WINDOW_MS {
            *w = Window {
                start_ms: now_ms,
                cur: 0,
                prev: 0,
            };
        } else if elapsed >= WINDOW_MS {
            *w = Window {
                start_ms: w.start_ms + WINDOW_MS,
                cur: 0,
                prev: w.cur,
            };
        }
        let into = now_ms.saturating_sub(w.start_ms).min(WINDOW_MS);
        let weighted_prev = (w.prev as u64 * (WINDOW_MS - into)) / WINDOW_MS;
        if weighted_prev + w.cur as u64 + n as u64 > limit as u64 {
            return false;
        }
        w.cur = w.cur.saturating_add(n);
        true
    }
}

// ---------------------------------------------------------------------------
// HTTP kabuğu
// ---------------------------------------------------------------------------

struct App {
    rpc: RpcState,
    limiter: RateLimiter,
    started: Instant,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn cors_layer(origin: &str) -> CorsLayer {
    let layer = CorsLayer::new()
        .allow_methods([Method::POST, Method::GET, Method::OPTIONS])
        .allow_headers([header::CONTENT_TYPE]);
    let origin = origin.trim();
    if origin == "*" || origin.is_empty() {
        return layer.allow_origin(Any);
    }
    let list: Vec<HeaderValue> = origin
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter_map(|s| HeaderValue::from_str(s).ok())
        .collect();
    layer.allow_origin(AllowOrigin::list(list))
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn post_rpc(State(app): State<Arc<App>>, req: Request) -> Response {
    let ip = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0.ip().to_string())
        .unwrap_or_else(|| "bilinmeyen".to_string());
    let now_ms = app.started.elapsed().as_millis() as u64;
    let bytes = match axum::body::to_bytes(req.into_body(), MAX_BODY_BYTES).await {
        Ok(b) => b,
        Err(_) => {
            let body = json!({
                "jsonrpc": "2.0", "id": Value::Null,
                "error": { "code": -32600, "message": "Request body too large" }
            });
            return (StatusCode::PAYLOAD_TOO_LARGE, Json(body)).into_response();
        }
    };
    let value: Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            // Bozuk gövde de 1 jeton harcar (sınırı atlatmak için kullanılamasın).
            if !app
                .limiter
                .allow_n(&ip, app.rpc.rate_limit_per_min, 1, now_ms)
            {
                let body = error_response(Value::Null, &BundlerError::RateLimited);
                return (StatusCode::TOO_MANY_REQUESTS, Json(body)).into_response();
            }
            return Json(error_response(Value::Null, &BundlerError::ParseError)).into_response();
        }
    };
    // Hız sınırı: batch'te her öğe ayrı jeton harcar; sınır aşılırsa tüm batch 429 alır.
    let jeton = match &value {
        Value::Array(a) => a.len().max(1).min(u32::MAX as usize) as u32,
        _ => 1,
    };
    if !app
        .limiter
        .allow_n(&ip, app.rpc.rate_limit_per_min, jeton, now_ms)
    {
        let body = error_response(Value::Null, &BundlerError::RateLimited);
        return (StatusCode::TOO_MANY_REQUESTS, Json(body)).into_response();
    }
    match handle_rpc(&app.rpc, value, unix_now()).await {
        Value::Null => StatusCode::NO_CONTENT.into_response(),
        v => Json(v).into_response(),
    }
}

/// axum yönlendiricisi: POST / (JSON-RPC), GET /health. Hız sınırı (IP başına/dk), CORS, gövde sınırı 256 KB.
/// `into_make_service_with_connect_info::<SocketAddr>()` ile çalıştırılmalıdır; bağlantı bilgisi yoksa istekler
/// "bilinmeyen" kovasında sayılır. `rate_limit_per_min == 0` hız sınırını kapatır.
pub fn router(state: RpcState) -> axum::Router {
    let cors = cors_layer(&state.cors_origin);
    let app = Arc::new(App {
        rpc: state,
        limiter: RateLimiter::new(),
        started: Instant::now(),
    });
    Router::new()
        .route("/", post(post_rpc))
        .route("/health", get(health))
        .with_state(app)
        .layer(cors)
}

// ---------------------------------------------------------------------------
// Testler
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chain::HandleOpsFailure;
    use crate::mempool::PoolConfig;
    use crate::types::{FeeData, SimulationOutcome, TxReceiptInfo};
    use crate::validation::ValidationConfig;
    use async_trait::async_trait;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    const EP: &str = "0x5FF137D4b0FDCD49DcA30c7CF57E578a026d2789";

    /// Zinciri taklit eder; `sim` değiştirilerek simülasyon sonucu ayarlanır.
    struct MockChain {
        sim: Mutex<Result<SimulationOutcome, BundlerError>>,
    }

    impl MockChain {
        fn ok() -> Arc<Self> {
            Arc::new(Self {
                sim: Mutex::new(Ok(SimulationOutcome {
                    pre_op_gas: U256::from(150_000u64),
                    prefund: U256::from(1_000_000u64),
                    sig_failed: false,
                    valid_after: 0,
                    valid_until: 0,
                })),
            })
        }
    }

    #[async_trait]
    impl Chain for MockChain {
        async fn chain_id(&self) -> Result<u64, BundlerError> {
            Ok(1337)
        }
        async fn entry_point_nonce(&self, _s: Address, _k: U256) -> Result<U256, BundlerError> {
            Ok(U256::ZERO)
        }
        async fn balance(&self, _a: Address) -> Result<U256, BundlerError> {
            Ok(U256::from(10u128.pow(20)))
        }
        async fn code_size(&self, _a: Address) -> Result<usize, BundlerError> {
            Ok(100)
        }
        async fn fee_data(&self) -> Result<FeeData, BundlerError> {
            Ok(FeeData {
                base_fee: U256::from(1_000_000_000u64),
                max_priority_fee: U256::from(1_000_000_000u64),
            })
        }
        async fn simulate_validation(
            &self,
            _op: &UserOperation,
        ) -> Result<SimulationOutcome, BundlerError> {
            self.sim.lock().unwrap().clone()
        }
        async fn estimate_handle_ops(
            &self,
            _f: Address,
            _o: &[UserOperation],
            _b: Address,
        ) -> Result<u64, HandleOpsFailure> {
            Ok(500_000)
        }
        async fn send_handle_ops(
            &self,
            _f: Address,
            _o: &[UserOperation],
            _b: Address,
            _g: u64,
            _m: U256,
            _p: U256,
        ) -> Result<B256, BundlerError> {
            Ok(B256::ZERO)
        }
        async fn receipt(&self, _t: B256) -> Result<Option<TxReceiptInfo>, BundlerError> {
            Ok(None)
        }
        fn wallet_addresses(&self) -> Vec<Address> {
            vec![]
        }
    }

    fn state_with(chain: Arc<MockChain>, rate: u32, cors: &str) -> RpcState {
        let ep = Address::from_str(EP).unwrap();
        let dynchain: Arc<dyn Chain> = chain;
        RpcState {
            chain: dynchain.clone(),
            pool: Arc::new(Mempool::new(PoolConfig::default())),
            store: Arc::new(OpStore::new(1000)),
            validator: Arc::new(Validator::new(
                dynchain,
                ValidationConfig {
                    entry_point: ep,
                    chain_id: 1337,
                    max_verification_gas: U256::from(5_000_000u64),
                    max_bundle_gas: U256::from(12_000_000u64),
                    max_calldata_bytes: 24_576,
                    banned_addresses: Default::default(),
                    min_validity_secs: 30,
                },
            )),
            entry_point: ep,
            chain_id: 1337,
            cors_origin: cors.into(),
            rate_limit_per_min: rate,
        }
    }

    fn state() -> RpcState {
        state_with(MockChain::ok(), 1000, "*")
    }

    fn op_json(nonce: u64, fee: u64) -> Value {
        json!({
            "sender": "0x1111111111111111111111111111111111111111",
            "nonce": format!("0x{nonce:x}"),
            "initCode": "0x",
            "callData": "0xb61d27f6000000000000000000000000000000000000000000000000000000000000dead",
            "callGasLimit": "0x30d40",
            "verificationGasLimit": "0x30d40",
            "preVerificationGas": "0xc350",
            "maxFeePerGas": format!("0x{fee:x}"),
            "maxPriorityFeePerGas": format!("0x{:x}", fee / 2),
            "paymasterAndData": "0x",
            "signature": "0x"
        })
    }

    #[tokio::test]
    async fn dolu_havuzda_ucreti_yuksek_op_en_dusugu_tahliye_eder() {
        let mut s = state();
        s.pool = Arc::new(Mempool::new(PoolConfig {
            max_size: 2,
            ..PoolConfig::default()
        }));
        let gonder = |sender: &str, fee: u64| {
            let mut o = op_json(0, fee);
            o["sender"] = json!(sender);
            req(json!(1), "eth_sendUserOperation", json!([o, EP]))
        };
        let a = "0x1111111111111111111111111111111111111111";
        let b = "0x2222222222222222222222222222222222222222";
        let c = "0x3333333333333333333333333333333333333333";
        let d = "0x4444444444444444444444444444444444444444";
        let ha = call(&s, gonder(a, 2_000_000_000)).await["result"].clone();
        let hb = call(&s, gonder(b, 3_000_000_000)).await["result"].clone();
        assert!(ha.is_string() && hb.is_string());
        // ucuz op: havuz dolu, tahliye yok
        let r = call(&s, gonder(c, 1_000_000_000)).await;
        assert!(r["error"].is_object(), "{r}");
        // pahali op: en dusuk (a) tahliye edilir
        let r = call(&s, gonder(d, 5_000_000_000)).await;
        assert!(r["result"].is_string(), "{r}");
        let ha_h: B256 = ha.as_str().unwrap().parse().unwrap();
        assert_eq!(
            s.store.get(&ha_h).unwrap().status,
            OpStatus::Dropped {
                reason: "evicted".into()
            }
        );
        assert_eq!(s.pool.len(), 2);
    }

    fn req(id: Value, method: &str, params: Value) -> Value {
        json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    }

    async fn call(s: &RpcState, v: Value) -> Value {
        handle_rpc(s, v, 1_700_000_000).await
    }

    fn included(tx: u8) -> OpStatus {
        OpStatus::Included {
            tx_hash: B256::repeat_byte(tx),
            block_number: 255,
            block_hash: B256::repeat_byte(0xbb),
            success: true,
            actual_gas_used: U256::from(123_456u64),
            actual_gas_cost: U256::from(999u64),
        }
    }

    fn seed(s: &RpcState, h: u8, status: OpStatus) -> B256 {
        let hash = B256::repeat_byte(h);
        let op: UserOperation = serde_json::from_value(op_json(0, 2_000_000_000)).unwrap();
        s.store.insert(
            hash,
            OpRecord {
                op,
                entry_point: s.entry_point,
                status,
            },
        );
        hash
    }

    #[tokio::test]
    async fn receipt_op_ozgu_alanlari_ve_paymaster_yansir() {
        let s = state();
        let hash = B256::repeat_byte(0x51);
        let mut oj = op_json(0, 2_000_000_000);
        oj["paymasterAndData"] = json!(format!("0x{}{}", "ab".repeat(20), "cd".repeat(10)));
        s.store.insert(
            hash,
            OpRecord {
                op: serde_json::from_value(oj).unwrap(),
                entry_point: s.entry_point,
                status: OpStatus::Included {
                    tx_hash: B256::repeat_byte(1),
                    block_number: 7,
                    block_hash: B256::repeat_byte(2),
                    success: false,
                    actual_gas_used: U256::from(77u64),
                    actual_gas_cost: U256::from(88u64),
                },
            },
        );
        let h = format!("{hash:#x}");
        let r = call(&s, req(json!(1), "eth_getUserOperationReceipt", json!([h]))).await;
        let rr = &r["result"];
        assert_eq!(rr["success"], false);
        assert_eq!(rr["actualGasUsed"], "0x4d");
        assert_eq!(rr["actualGasCost"], "0x58");
        assert_eq!(rr["paymaster"], format!("0x{}", "ab".repeat(20)));
        assert!(rr["receipt"].get("gasUsed").is_none());
    }

    // --- Yöntemler ---

    #[tokio::test]
    async fn chain_id_hex() {
        let r = call(&state(), req(json!(1), "eth_chainId", json!([]))).await;
        assert_eq!(r, json!({"jsonrpc":"2.0","id":1,"result":"0x539"}));
    }

    #[tokio::test]
    async fn supported_entry_points() {
        let r = call(
            &state(),
            req(json!(1), "eth_supportedEntryPoints", json!([])),
        )
        .await;
        let eps = r["result"].as_array().unwrap();
        assert_eq!(eps.len(), 1);
        assert_eq!(
            Address::from_str(eps[0].as_str().unwrap()).unwrap(),
            Address::from_str(EP).unwrap()
        );
    }

    #[tokio::test]
    async fn send_success_and_status_pending() {
        let s = state();
        let r = call(
            &s,
            req(
                json!(7),
                "eth_sendUserOperation",
                json!([op_json(0, 2_000_000_000), EP]),
            ),
        )
        .await;
        let h = r["result"]
            .as_str()
            .unwrap_or_else(|| panic!("sonuç yok: {r}"));
        let hash = B256::from_str(h).unwrap();
        assert_eq!(s.store.get(&hash).unwrap().status, OpStatus::Pending);
        assert!(s.pool.get(&hash).is_some());
        // getByHash: dahil edilmedi -> blok alanları null
        let g = call(&s, req(json!(8), "eth_getUserOperationByHash", json!([h]))).await;
        assert!(g["result"]["blockNumber"].is_null() && g["result"]["transactionHash"].is_null());
        assert_eq!(g["result"]["userOperation"]["nonce"], json!("0x0"));
    }

    #[tokio::test]
    async fn send_single_param_accepted_and_entry_point_case_insensitive() {
        let s = state();
        let r = call(
            &s,
            req(
                json!(1),
                "eth_sendUserOperation",
                json!([op_json(0, 2_000_000_000)]),
            ),
        )
        .await;
        assert!(r["result"].is_string(), "{r}");
        let r2 = call(
            &s,
            req(
                json!(2),
                "eth_sendUserOperation",
                json!([op_json(1, 2_000_000_000), EP.to_lowercase()]),
            ),
        )
        .await;
        assert!(r2["result"].is_string(), "{r2}");
    }

    #[tokio::test]
    async fn send_wrong_entry_point() {
        let r = call(
            &state(),
            req(
                json!(1),
                "eth_sendUserOperation",
                json!([
                    op_json(0, 2_000_000_000),
                    "0x0000000000000000000000000000000000000001"
                ]),
            ),
        )
        .await;
        assert_eq!(r["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn send_bad_op_names_field() {
        let mut op = op_json(0, 2_000_000_000);
        op.as_object_mut().unwrap().remove("callData");
        let r = call(
            &state(),
            req(json!(1), "eth_sendUserOperation", json!([op, EP])),
        )
        .await;
        assert_eq!(r["error"]["code"], -32602);
        assert!(
            r["error"]["message"].as_str().unwrap().contains("callData"),
            "{r}"
        );
    }

    #[tokio::test]
    async fn send_duplicate_is_pool_rejected() {
        let s = state();
        let p = json!([op_json(0, 2_000_000_000), EP]);
        let a = call(&s, req(json!(1), "eth_sendUserOperation", p.clone())).await;
        assert!(a["result"].is_string(), "{a}");
        let b = call(&s, req(json!(2), "eth_sendUserOperation", p)).await;
        assert_eq!(b["error"]["code"], -32504, "{b}");
    }

    #[tokio::test]
    async fn send_replacement_marks_old_dropped() {
        let s = state();
        let a = call(
            &s,
            req(
                json!(1),
                "eth_sendUserOperation",
                json!([op_json(0, 2_000_000_000), EP]),
            ),
        )
        .await;
        let old = B256::from_str(a["result"].as_str().unwrap()).unwrap();
        let b = call(
            &s,
            req(
                json!(2),
                "eth_sendUserOperation",
                json!([op_json(0, 4_000_000_000), EP]),
            ),
        )
        .await;
        assert!(b["result"].is_string(), "{b}");
        assert_eq!(
            s.store.get(&old).unwrap().status,
            OpStatus::Dropped {
                reason: "replaced".into()
            }
        );
    }

    #[tokio::test]
    async fn send_validator_error_maps_to_code() {
        let chain = MockChain::ok();
        *chain.sim.lock().unwrap() =
            Err(BundlerError::RejectedByEntryPoint("AA23 reverted".into()));
        let s = state_with(chain, 1000, "*");
        let r = call(
            &s,
            req(
                json!(1),
                "eth_sendUserOperation",
                json!([op_json(0, 2_000_000_000), EP]),
            ),
        )
        .await;
        assert_eq!(r["error"]["code"], -32500, "{r}");
    }

    #[tokio::test]
    async fn get_by_hash_unknown_null_and_bad_param() {
        let s = state();
        let r = call(
            &s,
            req(
                json!(1),
                "eth_getUserOperationByHash",
                json!([format!("{:#x}", B256::repeat_byte(9))]),
            ),
        )
        .await;
        assert!(r["result"].is_null() && r.get("error").is_none());
        let r = call(
            &s,
            req(json!(1), "eth_getUserOperationByHash", json!(["0x1234"])),
        )
        .await;
        assert_eq!(r["error"]["code"], -32602);
        let r = call(&s, req(json!(1), "eth_getUserOperationByHash", json!([]))).await;
        assert_eq!(r["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn status_transitions_by_hash_and_receipt() {
        let s = state();
        let hash = seed(&s, 1, OpStatus::Pending);
        let h = format!("{hash:#x}");
        // Pending
        let g = call(&s, req(json!(1), "eth_getUserOperationByHash", json!([&h]))).await;
        assert!(g["result"]["blockHash"].is_null());
        assert!(
            call(
                &s,
                req(json!(2), "eth_getUserOperationReceipt", json!([&h]))
            )
            .await["result"]
                .is_null()
        );
        // Submitted: hâlâ makbuz yok
        s.store.set_status(
            &hash,
            OpStatus::Submitted {
                tx_hash: B256::repeat_byte(2),
            },
        );
        assert!(
            call(
                &s,
                req(json!(3), "eth_getUserOperationReceipt", json!([&h]))
            )
            .await["result"]
                .is_null()
        );
        // Dropped: makbuz yok
        s.store
            .set_status(&hash, OpStatus::Dropped { reason: "x".into() });
        assert!(
            call(
                &s,
                req(json!(4), "eth_getUserOperationReceipt", json!([&h]))
            )
            .await["result"]
                .is_null()
        );
        // Included
        s.store.set_status(&hash, included(0xaa));
        let g = call(&s, req(json!(5), "eth_getUserOperationByHash", json!([&h]))).await;
        assert_eq!(g["result"]["blockNumber"], "0xff");
        assert_eq!(
            g["result"]["transactionHash"],
            format!("{:#x}", B256::repeat_byte(0xaa))
        );
        let rc = call(
            &s,
            req(json!(6), "eth_getUserOperationReceipt", json!([&h])),
        )
        .await;
        let rr = &rc["result"];
        assert_eq!(rr["userOpHash"], json!(h));
        assert_eq!(rr["success"], true);
        assert_eq!(rr["actualGasUsed"], "0x1e240");
        assert_eq!(rr["actualGasCost"], "0x3e7");
        assert_eq!(rr["nonce"], "0x0");
        assert_eq!(rr["logs"], json!([]));
        assert_eq!(
            rr["paymaster"],
            format!("{:#x}", alloy_primitives::Address::ZERO)
        );
        assert_eq!(rr["receipt"]["blockNumber"], "0xff");
        assert_eq!(
            rr["receipt"]["transactionHash"],
            format!("{:#x}", B256::repeat_byte(0xaa))
        );
    }

    #[tokio::test]
    async fn estimate_with_zero_and_missing_gas_fields() {
        let s = state();
        let op = json!({
            "sender": "0x1111111111111111111111111111111111111111",
            "nonce": "0x0",
            "callData": "0xdeadbeef",
            "callGasLimit": "0x0"
        });
        let r = call(
            &s,
            req(json!(1), "eth_estimateUserOperationGas", json!([op, EP])),
        )
        .await;
        let res = &r["result"];
        let pvg = u64::from_str_radix(
            res["preVerificationGas"]
                .as_str()
                .unwrap()
                .trim_start_matches("0x"),
            16,
        )
        .unwrap();
        assert!(pvg > 26_000, "pvg {pvg}");
        let vgl = u64::from_str_radix(
            res["verificationGasLimit"]
                .as_str()
                .unwrap()
                .trim_start_matches("0x"),
            16,
        )
        .unwrap();
        // pre_op_gas=150000, pvg_sim=pvg -> (150000-pvg)*1.2+10000 aralıkta olmalı
        assert!((30_000..=5_000_000).contains(&vgl), "vgl {vgl}");
        assert_eq!(res["callGasLimit"], format!("0x{:x}", 50_000 + 16 * 4));
    }

    #[tokio::test]
    async fn estimate_bad_entry_point_and_sim_error() {
        let s = state();
        let r = call(
            &s,
            req(
                json!(1),
                "eth_estimateUserOperationGas",
                json!([op_json(0, 1), "0x0000000000000000000000000000000000000002"]),
            ),
        )
        .await;
        assert_eq!(r["error"]["code"], -32602);
        let chain = MockChain::ok();
        *chain.sim.lock().unwrap() = Err(BundlerError::RejectedByEntryPoint("AA13".into()));
        let s = state_with(chain, 1000, "*");
        let r = call(
            &s,
            req(
                json!(1),
                "eth_estimateUserOperationGas",
                json!([op_json(0, 1), EP]),
            ),
        )
        .await;
        assert_eq!(r["error"]["code"], -32500);
    }

    #[tokio::test]
    async fn internal_error_not_leaked() {
        let chain = MockChain::ok();
        *chain.sim.lock().unwrap() = Err(BundlerError::Internal(
            "gizli-db-parolasi postgres://x".into(),
        ));
        let s = state_with(chain, 1000, "*");
        let r = call(
            &s,
            req(
                json!(1),
                "eth_estimateUserOperationGas",
                json!([op_json(0, 1), EP]),
            ),
        )
        .await;
        assert_eq!(r["error"]["code"], -32603);
        assert!(!r.to_string().contains("gizli"), "{r}");
    }

    // --- JSON-RPC 2.0 kuralları ---

    #[tokio::test]
    async fn id_variants_echoed() {
        let s = state();
        for id in [json!(0), json!("abc"), Value::Null, json!(42)] {
            let r = call(&s, req(id.clone(), "eth_chainId", json!([]))).await;
            assert_eq!(r["id"], id);
            assert_eq!(r["jsonrpc"], "2.0");
        }
    }

    #[tokio::test]
    async fn notification_has_no_response() {
        let s = state();
        let r = call(
            &s,
            json!({"jsonrpc":"2.0","method":"eth_chainId","params":[]}),
        )
        .await;
        assert!(r.is_null());
        let b = call(&s, json!([{"jsonrpc":"2.0","method":"eth_chainId"}, req(json!(1), "eth_chainId", json!([]))])).await;
        assert_eq!(b.as_array().unwrap().len(), 1);
        assert_eq!(b[0]["id"], 1);
    }

    #[tokio::test]
    async fn invalid_request_unknown_method_params() {
        let s = state();
        assert_eq!(call(&s, json!("x")).await["error"]["code"], -32600);
        assert_eq!(
            call(&s, json!({"id":1,"method":"eth_chainId"})).await["error"]["code"],
            -32600
        ); // jsonrpc yok
        assert_eq!(
            call(&s, json!({"jsonrpc":"2.0","id":1})).await["error"]["code"],
            -32600
        );
        assert_eq!(
            call(&s, json!({"jsonrpc":"2.0","id":[1],"method":"eth_chainId"})).await["error"]["code"],
            -32600
        );
        assert_eq!(
            call(&s, req(json!(1), "nope", json!([]))).await["error"]["code"],
            -32601
        );
        assert_eq!(
            call(&s, req(json!(1), "eth_chainId", json!({"a":1}))).await["error"]["code"],
            -32602
        );
        // params yoksa boş dizi gibi
        assert!(
            call(&s, json!({"jsonrpc":"2.0","id":1,"method":"eth_chainId"})).await["result"]
                .is_string()
        );
    }

    #[tokio::test]
    async fn batch_order_mixed_errors_empty_and_too_large() {
        let s = state();
        let b = call(
            &s,
            json!([
                req(json!("a"), "eth_chainId", json!([])),
                req(json!(2), "nope", json!([])),
                json!(5),
                req(json!(4), "eth_supportedEntryPoints", json!([])),
            ]),
        )
        .await;
        let a = b.as_array().unwrap();
        assert_eq!(a.len(), 4);
        assert_eq!(a[0]["id"], "a");
        assert!(a[0]["result"].is_string());
        assert_eq!(a[1]["error"]["code"], -32601);
        assert_eq!(a[2]["error"]["code"], -32600);
        assert!(a[2]["id"].is_null());
        assert_eq!(a[3]["id"], 4);
        // boş
        assert_eq!(call(&s, json!([])).await["error"]["code"], -32600);
        // 20 serbest, 21 reddedilir
        let ok: Vec<Value> = (0..20)
            .map(|i| req(json!(i), "eth_chainId", json!([])))
            .collect();
        assert_eq!(
            call(&s, Value::Array(ok)).await.as_array().unwrap().len(),
            20
        );
        let many: Vec<Value> = (0..21)
            .map(|i| req(json!(i), "eth_chainId", json!([])))
            .collect();
        assert_eq!(call(&s, Value::Array(many)).await["error"]["code"], -32600);
    }

    // --- HTTP kabuğu ---

    fn addr(last: u8) -> SocketAddr {
        SocketAddr::from(([10, 0, 0, last], 5000))
    }

    fn post_req(body: impl Into<Body>, ip: Option<SocketAddr>) -> axum::http::Request<Body> {
        let mut r = axum::http::Request::builder()
            .method("POST")
            .uri("/")
            .header("content-type", "application/json")
            .body(body.into())
            .unwrap();
        if let Some(a) = ip {
            r.extensions_mut().insert(ConnectInfo(a));
        }
        r
    }

    async fn body_json(resp: Response) -> Value {
        let b = resp.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&b).unwrap()
    }

    #[tokio::test]
    async fn http_post_ok_health_and_no_connect_info() {
        let app = router(state());
        let body = req(json!(1), "eth_chainId", json!([])).to_string();
        let resp = app.clone().oneshot(post_req(body, None)).await.unwrap();
        assert_eq!(resp.status(), 200);
        assert_eq!(body_json(resp).await["result"], "0x539");
        let h = app
            .oneshot(
                axum::http::Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(h.status(), 200);
        assert_eq!(body_json(h).await, json!({"status":"ok"}));
    }

    #[tokio::test]
    async fn http_malformed_json_gives_parse_error() {
        let resp = router(state())
            .oneshot(post_req("{not json", Some(addr(1))))
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let v = body_json(resp).await;
        assert_eq!(v["error"]["code"], -32700);
        assert!(v["id"].is_null());
    }

    #[tokio::test]
    async fn http_body_too_large_413() {
        let big = format!("{{\"pad\":\"{}\"}}", "a".repeat(MAX_BODY_BYTES + 10));
        let resp = router(state())
            .oneshot(post_req(big, Some(addr(1))))
            .await
            .unwrap();
        assert_eq!(resp.status(), 413);
    }

    #[tokio::test]
    async fn http_notification_204() {
        let body = json!({"jsonrpc":"2.0","method":"eth_chainId"}).to_string();
        let resp = router(state())
            .oneshot(post_req(body, Some(addr(1))))
            .await
            .unwrap();
        assert_eq!(resp.status(), 204);
    }

    #[tokio::test]
    async fn http_cors_wildcard_and_list() {
        let mk = |origin: &str| {
            axum::http::Request::builder()
                .method("POST")
                .uri("/")
                .header("origin", origin)
                .header("content-type", "application/json")
                .body(Body::from(
                    req(json!(1), "eth_chainId", json!([])).to_string(),
                ))
                .unwrap()
        };
        let r = router(state())
            .oneshot(mk("https://a.example"))
            .await
            .unwrap();
        assert_eq!(r.headers().get("access-control-allow-origin").unwrap(), "*");
        let app = router(state_with(
            MockChain::ok(),
            1000,
            "https://a.example, https://b.example",
        ));
        let r = app.clone().oneshot(mk("https://b.example")).await.unwrap();
        assert_eq!(
            r.headers().get("access-control-allow-origin").unwrap(),
            "https://b.example"
        );
        let r = app.oneshot(mk("https://evil.example")).await.unwrap();
        assert!(r.headers().get("access-control-allow-origin").is_none());
    }

    #[tokio::test]
    async fn http_rate_limit_429_per_ip() {
        let app = router(state_with(MockChain::ok(), 2, "*"));
        let body = req(json!(1), "eth_chainId", json!([])).to_string();
        for _ in 0..2 {
            let r = app
                .clone()
                .oneshot(post_req(body.clone(), Some(addr(1))))
                .await
                .unwrap();
            assert_eq!(r.status(), 200);
        }
        let r = app
            .clone()
            .oneshot(post_req(body.clone(), Some(addr(1))))
            .await
            .unwrap();
        assert_eq!(r.status(), 429);
        assert_eq!(body_json(r).await["error"]["code"], -32029);
        // başka IP etkilenmez
        let r = app.oneshot(post_req(body, Some(addr(2)))).await.unwrap();
        assert_eq!(r.status(), 200);
    }

    // --- Hız sınırlayıcı birimi (zaman dışarıdan verilir) ---

    #[test]
    fn limiter_frees_after_window() {
        let l = RateLimiter::new();
        assert!(l.allow("ip", 3, 0));
        assert!(l.allow("ip", 3, 100));
        assert!(l.allow("ip", 3, 200));
        assert!(!l.allow("ip", 3, 300));
        assert!(!l.allow("ip", 3, 59_000));
        // iki pencere sonra tamamen serbest
        assert!(l.allow("ip", 3, 130_000));
        // sınırsız mod
        for _ in 0..100 {
            assert!(l.allow("x", 0, 5));
        }
    }

    #[test]
    fn limiter_sliding_partial_release() {
        let l = RateLimiter::new();
        for t in 0..4 {
            assert!(l.allow("ip", 4, t));
        }
        assert!(!l.allow("ip", 4, 10));
        // ikinci pencerenin ortasında önceki pencerenin yarısı ağırlıkta: 2 + cur(0) < 4
        assert!(l.allow("ip", 4, 90_000));
    }

    #[test]
    fn limiter_allow_n_hepsi_ya_da_hicbiri() {
        let l = RateLimiter::new();
        assert!(l.allow_n("ip", 5, 3, 0));
        // 3 + 3 > 5: reddedilir ve jeton düşülmez
        assert!(!l.allow_n("ip", 5, 3, 1));
        assert!(l.allow_n("ip", 5, 2, 2));
        assert!(!l.allow("ip", 5, 3));
        // limitten büyük batch hiç geçmez
        assert!(!l.allow_n("temiz", 5, 6, 0));
        assert!(l.allow_n("temiz", 5, 5, 0));
    }

    #[test]
    fn limiter_tablo_dolunca_yeni_istemci_en_eskiyi_atar() {
        let l = RateLimiter::new();
        // tabloyu aynı anda (temizlenemez) doldur; "ilk" en eski
        l.allow("ilk", 10, 0);
        for i in 0..(MAX_TRACKED_IPS - 1) {
            l.allow(&format!("ip{i}"), 10, 1);
        }
        assert_eq!(l.table.lock().unwrap().len(), MAX_TRACKED_IPS);
        // yeni istemci ortak kovaya düşmez, kendi kovasını alır; sınır sayacı bağımsızdır
        for _ in 0..10 {
            assert!(l.allow("yeni", 10, 2));
        }
        assert!(!l.allow("yeni", 10, 2));
        // başka bir yeni istemci "yeni"nin tükenmiş kovasından etkilenmez
        assert!(l.allow("yeni2", 10, 3));
        let t = l.table.lock().unwrap();
        assert!(t.len() <= MAX_TRACKED_IPS);
        assert!(!t.contains_key("ilk"));
        assert!(t.contains_key("yeni") && t.contains_key("yeni2"));
        assert!(!t.contains_key("__tasma__"));
    }

    #[tokio::test]
    async fn http_batch_her_oge_ayri_sayilir() {
        let app = router(state_with(MockChain::ok(), 5, "*"));
        let one = req(json!(1), "eth_chainId", json!([]));
        let batch = |n: usize| Value::Array(vec![one.clone(); n]).to_string();
        let r = app
            .clone()
            .oneshot(post_req(batch(3), Some(addr(1))))
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        // 3 + 3 > 5: tüm batch 429
        let r = app
            .clone()
            .oneshot(post_req(batch(3), Some(addr(1))))
            .await
            .unwrap();
        assert_eq!(r.status(), 429);
        // kalan 2 jeton hâlâ kullanılabilir
        let r = app
            .clone()
            .oneshot(post_req(batch(2), Some(addr(1))))
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        let r = app
            .oneshot(post_req(one.to_string(), Some(addr(1))))
            .await
            .unwrap();
        assert_eq!(r.status(), 429);
    }

    #[test]
    fn limiter_table_is_bounded() {
        let l = RateLimiter::new();
        for i in 0..(MAX_TRACKED_IPS + 500) {
            l.allow(&format!("ip{i}"), 10, 1);
        }
        assert!(l.table.lock().unwrap().len() <= MAX_TRACKED_IPS + 1);
        // eski girdiler zamanla temizlenir
        l.allow("yeni", 10, 10 * WINDOW_MS);
        assert!(l.table.lock().unwrap().len() < 100);
    }

    #[test]
    fn govde_siniri_256_kib() {
        assert_eq!(MAX_BODY_BYTES, 262_144);
    }

    #[test]
    fn tahmin_varsayilanlari_bos_alanlari_doldurur_doluyu_korur() {
        let r = fill_estimate_defaults(&json!({
            "nonce": "", "callGasLimit": "0x5",
            "initCode": "", "callData": "0xab", "signature": null
        }));
        assert_eq!(r["nonce"], "0x0");
        assert_eq!(r["callGasLimit"], "0x5");
        assert_eq!(r["initCode"], "0x");
        assert_eq!(r["callData"], "0xab");
        assert_eq!(r["signature"], "0x");
        assert_eq!(r["paymasterAndData"], "0x");
    }

    #[test]
    fn gaz_hesabi_yardimcilari() {
        assert_eq!(calldata_gas(&[0, 0, 1]), 4 + 4 + 16);
        assert_eq!(u256_to_u64(U256::from(42u64)), 42);
        assert_eq!(u256_to_u64(U256::MAX), u64::MAX);

        let mut op: UserOperation = serde_json::from_value(op_json(0, 2_000_000_000)).unwrap();
        op.signature = vec![0xffu8; 65].into();
        let data = abi::encode_handle_ops(&[op.clone()], Address::ZERO);
        assert_eq!(
            estimate_pre_verification_gas(&op),
            calldata_gas(&data) + 21_000 + 5_000
        );
    }

    #[tokio::test]
    async fn dogrulama_gazi_tahmini_tam_deger() {
        let s = state();
        let op = json!({
            "sender": "0x1111111111111111111111111111111111111111",
            "nonce": "0x0",
            "callData": "0x"
        });
        let r = call(
            &s,
            req(json!(1), "eth_estimateUserOperationGas", json!([op, EP])),
        )
        .await;
        let sayi = |k: &str| {
            u64::from_str_radix(
                r["result"][k].as_str().unwrap().trim_start_matches("0x"),
                16,
            )
            .unwrap()
        };
        let used = 150_000 - sayi("preVerificationGas");
        assert_eq!(sayi("verificationGasLimit"), used * 12 / 10 + 10_000);
    }

    #[test]
    fn hiz_siniri_tablo_dolmadan_temizlik_yapmaz() {
        let l = RateLimiter::new();
        assert!(l.allow("a", 10, 0));
        assert!(l.allow("b", 10, 10 * WINDOW_MS));
        assert_eq!(l.table.lock().unwrap().len(), 2);
    }

    fn dolu_tabloya_yeni_istemci(yas_ms: u64) -> usize {
        let l = RateLimiter::new();
        for i in 0..MAX_TRACKED_IPS {
            assert!(l.allow(&i.to_string(), 10, 0));
        }
        assert!(l.allow("yeni", 10, yas_ms));
        l.table.lock().unwrap().len()
    }

    #[test]
    fn hiz_siniri_eski_girdiler_iki_pencerede_temizlenir() {
        assert_eq!(dolu_tabloya_yeni_istemci(2 * WINDOW_MS), 1);
        assert_eq!(
            dolu_tabloya_yeni_istemci(WINDOW_MS * 3 / 2),
            MAX_TRACKED_IPS
        );
    }

    #[test]
    fn hiz_siniri_onceki_pencere_agirlikli_sayilir() {
        let l = RateLimiter::new();
        let t0 = 1_000;
        assert!(l.allow_n("a", 10, 10, t0));
        // bir buçuk pencere sonra: önceki 10'un yarısı (5) sayılır
        let t1 = t0 + WINDOW_MS * 3 / 2;
        assert!(!l.allow_n("a", 10, 6, t1));
        assert!(l.allow_n("a", 10, 5, t1));
    }

    #[test]
    fn saat_unix_zamani_verir() {
        assert!(unix_now() > 1_700_000_000);
    }
}
