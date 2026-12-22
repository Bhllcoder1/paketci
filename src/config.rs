use alloy_primitives::{Address, U256};
use clap::Parser;

/// Komut satırı / ortam değişkeni yapılandırması. Özel anahtarlar asla günlüğe yazılmaz.
#[derive(Parser, Clone)]
#[command(name = "paketci", about = "ERC-4337 (EntryPoint v0.6) bundler")]
pub struct Config {
    #[arg(long, env = "RPC_URL")]
    /// Zincir düğümünün JSON-RPC adresi.
    pub rpc_url: String,
    #[arg(
        long,
        env = "ENTRY_POINT_ADDRESS",
        default_value = "0x5FF137D4b0FDCD49DcA30c7CF57E578a026d2789"
    )]
    /// EntryPoint v0.6 sözleşme adresi.
    pub entry_point: Address,
    /// Virgülle ayrılmış özel anahtarlar (yalnızca ortam değişkeninden okunması önerilir).
    #[arg(
        long,
        env = "BUNDLER_PRIVATE_KEYS",
        hide_env_values = true,
        value_delimiter = ','
    )]
    pub private_keys: Vec<String>,
    /// handleOps ücretinin gideceği adres (boşsa ilk cüzdan).
    #[arg(long, env = "BENEFICIARY")]
    pub beneficiary: Option<Address>,
    #[arg(long, env = "LISTEN", default_value = "127.0.0.1:3000")]
    /// Dinlenecek adres (host:port).
    pub listen: String,
    #[arg(long, env = "CORS_ORIGIN", default_value = "*")]
    /// İzin verilen CORS kaynağı (`*` hepsi).
    pub cors_origin: String,
    /// IP başına dakikada en fazla istek.
    #[arg(long, env = "RATE_LIMIT_PER_MIN", default_value_t = 600)]
    pub rate_limit_per_min: u32,
    #[arg(long, env = "MAX_BUNDLE_SIZE", default_value_t = 10)]
    /// Bir pakette en fazla işlem sayısı.
    pub max_bundle_size: usize,
    #[arg(long, env = "BUNDLE_INTERVAL_MS", default_value_t = 2000)]
    /// Paketleme aralığı (milisaniye).
    pub bundle_interval_ms: u64,
    #[arg(long, env = "POOL_MAX_SIZE", default_value_t = 5000)]
    /// Havuzdaki en fazla işlem sayısı.
    pub pool_max_size: usize,
    #[arg(long, env = "POOL_MAX_PER_SENDER", default_value_t = 4)]
    /// Gönderen başına havuzdaki en fazla işlem.
    pub pool_max_per_sender: usize,
    #[arg(long, env = "POOL_TTL_SECS", default_value_t = 1800)]
    /// Havuzda işlemin yaşam süresi (saniye).
    pub pool_ttl_secs: u64,
    #[arg(long, env = "MAX_VERIFICATION_GAS", default_value_t = 5_000_000)]
    /// İşlem başına en fazla doğrulama gazı.
    pub max_verification_gas: u64,
    #[arg(long, env = "MAX_BUNDLE_GAS", default_value_t = 12_000_000)]
    /// Paket başına en fazla toplam gaz.
    pub max_bundle_gas: u64,
    /// Yasaklı hedef sözleşmeler (virgülle).
    #[arg(long, env = "BANNED_ADDRESSES", value_delimiter = ',')]
    pub banned_addresses: Vec<Address>,
}

impl Config {
    /// `max_verification_gas` değerini `U256` olarak verir.
    pub fn max_verification_gas_u256(&self) -> U256 {
        U256::from(self.max_verification_gas)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn dogrulama_gazi_u256_ayni_degeri_verir() {
        let mut c =
            Config::try_parse_from(["paketci", "--rpc-url", "http://x", "--private-keys", "0x01"])
                .unwrap_or_else(|e| panic!("{e}"));
        c.max_verification_gas = 1234;
        assert_eq!(c.max_verification_gas_u256(), U256::from(1234u64));
    }
}
