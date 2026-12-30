use alloy_primitives::U256;
use clap::Parser;
use paketci::{
    bundler::{Bundler, BundlerConfig},
    chain::Chain,
    chain_alloy::AlloyChain,
    config::Config,
    mempool::{Mempool, OpStore, PoolConfig},
    rpc::{RpcState, router},
    validation::{ValidationConfig, Validator},
    wallets::{WalletConfig, WalletPool},
};
use std::{collections::HashSet, net::SocketAddr, sync::Arc};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()))
        .init();
    let cfg = Config::parse();
    if cfg.private_keys.is_empty() {
        anyhow::bail!("en az bir bundler özel anahtarı gerekli (BUNDLER_PRIVATE_KEYS)");
    }

    let chain: Arc<dyn Chain> = Arc::new(AlloyChain::new(
        &cfg.rpc_url,
        cfg.entry_point,
        &cfg.private_keys,
    )?);
    let chain_id = chain
        .chain_id()
        .await
        .map_err(|e| anyhow::anyhow!("zincir kimliği alınamadı: {e}"))?;
    let wallets_addrs = chain.wallet_addresses();
    let beneficiary = cfg.beneficiary.unwrap_or(wallets_addrs[0]);
    tracing::info!(chain_id, cuzdanlar = wallets_addrs.len(), entry_point = %cfg.entry_point, "paketci başlıyor");

    let pool = Arc::new(Mempool::new(PoolConfig {
        max_size: cfg.pool_max_size,
        max_ops_per_sender: cfg.pool_max_per_sender,
        ttl_secs: cfg.pool_ttl_secs,
        ..PoolConfig::default()
    }));
    let store = Arc::new(OpStore::new(50_000));
    let validator = Arc::new(Validator::new(
        chain.clone(),
        ValidationConfig {
            entry_point: cfg.entry_point,
            chain_id,
            max_verification_gas: cfg.max_verification_gas_u256(),
            max_bundle_gas: U256::from(cfg.max_bundle_gas),
            max_calldata_bytes: 24_576,
            banned_addresses: cfg.banned_addresses.iter().copied().collect::<HashSet<_>>(),
            min_validity_secs: 30,
        },
    ));
    let wallets = Arc::new(WalletPool::new(wallets_addrs, WalletConfig::default()));
    let bundler = Arc::new(Bundler::new(
        chain.clone(),
        pool.clone(),
        store.clone(),
        wallets,
        BundlerConfig {
            entry_point: cfg.entry_point,
            beneficiary,
            max_bundle_size: cfg.max_bundle_size,
            max_bundle_gas: cfg.max_bundle_gas,
            interval_ms: cfg.bundle_interval_ms,
            max_failed_op_rounds: 3,
            receipt_timeout_secs: 120,
            gas_buffer_percent: 10,
        },
    ));

    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let bundler_task = tokio::spawn(bundler.run(stop_rx));

    let app = router(RpcState {
        chain,
        pool,
        store,
        validator,
        entry_point: cfg.entry_point,
        chain_id,
        cors_origin: cfg.cors_origin.clone(),
        rate_limit_per_min: cfg.rate_limit_per_min,
    });
    let listener = tokio::net::TcpListener::bind(&cfg.listen).await?;
    tracing::info!(adres = %cfg.listen, "dinleniyor");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        kapanis_sinyali().await;
        tracing::info!("kapatılıyor");
    })
    .await?;
    let _ = stop_tx.send(true);
    let _ = bundler_task.await;
    Ok(())
}

/// Ctrl+C (SIGINT) ya da Unix'te SIGTERM (`docker stop`, systemd) gelene dek bekler.
async fn kapanis_sinyali() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            },
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
}
