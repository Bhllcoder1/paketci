use serde_json::{Value, json};

/// JSON-RPC'ye çevrilebilen bundler hataları (ERC-4337 hata kodlarıyla).
#[derive(Debug, thiserror::Error, Clone, PartialEq)]
pub enum BundlerError {
    #[error("Parse error")]
    /// JSON ayrıştırma hatası (-32700).
    ParseError,
    #[error("Invalid Request")]
    /// Geçersiz JSON-RPC isteği (-32600).
    InvalidRequest,
    #[error("Method not found: {0}")]
    /// Bilinmeyen RPC yöntemi.
    MethodNotFound(String),
    #[error("Invalid params: {0}")]
    /// Geçersiz parametreler.
    InvalidParams(String),
    #[error("Internal error")]
    /// Dahili hata.
    Internal(String), // ayrıntı istemciye sızdırılmaz, yalnızca günlüğe yazılır
    #[error("Rejected by EntryPoint's simulateValidation: {0}")]
    /// EntryPoint işlemi reddetti.
    RejectedByEntryPoint(String),
    #[error("Rejected by paymaster: {0}")]
    /// Paymaster işlemi reddetti.
    RejectedByPaymaster(String),
    #[error("Short deadline: operation expires too soon")]
    /// İşlemin geçerlilik süresi çok kısa.
    ShortDeadline,
    #[error("Unsupported signature aggregator")]
    /// Desteklenmeyen aggregator.
    UnsupportedAggregator,
    #[error("Invalid UserOperation signature")]
    /// Geçersiz imza.
    InvalidSignature,
    #[error("UserOperation already known or underpriced replacement: {0}")]
    /// Havuz işlemi reddetti.
    PoolRejected(String),
    #[error("Too many requests")]
    /// İstek hız sınırı aşıldı.
    RateLimited,
}

impl BundlerError {
    /// Hataya karşılık gelen JSON-RPC hata kodu.
    pub fn code(&self) -> i64 {
        use BundlerError::*;
        match self {
            ParseError => -32700,
            InvalidRequest => -32600,
            MethodNotFound(_) => -32601,
            InvalidParams(_) => -32602,
            Internal(_) => -32603,
            RejectedByEntryPoint(_) => -32500,
            RejectedByPaymaster(_) => -32501,
            ShortDeadline => -32503,
            UnsupportedAggregator => -32506,
            InvalidSignature => -32507,
            PoolRejected(_) => -32504,
            RateLimited => -32029,
        }
    }
    /// İstemciye gösterilecek ileti (Internal ayrıntıyı gizler).
    pub fn public_message(&self) -> String {
        match self {
            BundlerError::Internal(_) => "Internal error".into(),
            other => other.to_string(),
        }
    }
    /// İstemciye dönecek JSON-RPC hata nesnesi (`code` + `message`).
    pub fn to_rpc_error(&self) -> Value {
        json!({ "code": self.code(), "message": self.public_message() })
    }
}

#[cfg(test)]
mod tests {
    use super::BundlerError::*;

    #[test]
    fn json_rpc_kodlari() {
        let m = || String::new();
        assert_eq!(ParseError.code(), -32700);
        assert_eq!(InvalidRequest.code(), -32600);
        assert_eq!(MethodNotFound(m()).code(), -32601);
        assert_eq!(InvalidParams(m()).code(), -32602);
        assert_eq!(Internal(m()).code(), -32603);
        assert_eq!(RejectedByEntryPoint(m()).code(), -32500);
        assert_eq!(RejectedByPaymaster(m()).code(), -32501);
        assert_eq!(ShortDeadline.code(), -32503);
        assert_eq!(PoolRejected(m()).code(), -32504);
        assert_eq!(UnsupportedAggregator.code(), -32506);
        assert_eq!(InvalidSignature.code(), -32507);
        assert_eq!(RateLimited.code(), -32029);
    }
}
