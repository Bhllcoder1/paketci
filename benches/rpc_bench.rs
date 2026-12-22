mod ortak;
use axum::body::Body;
use axum::http::Request;
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use ortak::*;
use paketci::rpc::{handle_rpc, router};
use serde_json::{Value, json};
use std::time::Duration;
use tower::ServiceExt;

fn govdeler(n: usize, ofset: u32) -> Vec<Value> {
    (0..n)
        .map(|i| {
            let op = op_gercekci(gonderen(ofset + i as u32), 0);
            json!({"jsonrpc":"2.0","id":i,"method":"eth_sendUserOperation","params":[op, ENTRY_POINT]})
        })
        .collect()
}

fn rpc_bench(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let mut g = c.benchmark_group("rpc");
    g.warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(5))
        .sample_size(10);

    // (c) handle_rpc eth_sendUserOperation: 1000 benzersiz op, ardışık; süre 1000 işlem içindir.
    g.bench_function("handle_rpc_send_x1000_ardisik", |b| {
        b.to_async(&rt).iter_batched(
            || (yeni_state(100_000), govdeler(1000, 0)),
            |(st, bodies)| async move {
                for body in bodies {
                    let r = handle_rpc(&st, body, NOW).await;
                    assert!(r.get("result").is_some(), "{r}");
                }
                st
            },
            BatchSize::LargeInput,
        )
    });

    // (d) router üzerinden HTTP (tower oneshot), 1000 istek, ardışık.
    g.bench_function("router_oneshot_send_x1000_ardisik", |b| {
        b.to_async(&rt).iter_batched(
            || {
                let app = router(yeni_state(100_000));
                let reqs: Vec<Request<Body>> = govdeler(1000, 0)
                    .into_iter()
                    .map(|v| {
                        Request::post("/")
                            .header("content-type", "application/json")
                            .body(Body::from(serde_json::to_vec(&v).unwrap()))
                            .unwrap()
                    })
                    .collect();
                (app, reqs)
            },
            |(app, reqs)| async move {
                for r in reqs {
                    let resp = app.clone().oneshot(r).await.unwrap();
                    assert!(resp.status().is_success());
                    let b = axum::body::to_bytes(resp.into_body(), 1 << 20)
                        .await
                        .unwrap();
                    assert!(std::str::from_utf8(&b).unwrap().contains("result"));
                }
                app
            },
            BatchSize::LargeInput,
        )
    });

    // (d2) aynı, 1000 isteği eşzamanlı tokio görevleri olarak (4 işçi iş parçacığı).
    g.bench_function("router_oneshot_send_x1000_eszamanli", |b| {
        b.to_async(&rt).iter_batched(
            || {
                let app = router(yeni_state(100_000));
                let reqs: Vec<Request<Body>> = govdeler(1000, 0)
                    .into_iter()
                    .map(|v| {
                        Request::post("/")
                            .header("content-type", "application/json")
                            .body(Body::from(serde_json::to_vec(&v).unwrap()))
                            .unwrap()
                    })
                    .collect();
                (app, reqs)
            },
            |(app, reqs)| async move {
                let mut js = tokio::task::JoinSet::new();
                for r in reqs {
                    let a = app.clone();
                    js.spawn(async move {
                        let resp = a.oneshot(r).await.unwrap();
                        assert!(resp.status().is_success());
                        axum::body::to_bytes(resp.into_body(), 1 << 20)
                            .await
                            .unwrap()
                            .len()
                    });
                }
                while let Some(x) = js.join_next().await {
                    x.unwrap();
                }
                app
            },
            BatchSize::LargeInput,
        )
    });

    // Karşılaştırma: salt eth_chainId (iş yükü olmadan HTTP/axum/JSON ek yükü).
    g.bench_function("router_oneshot_chainId_x1000_ardisik", |b| {
        b.to_async(&rt).iter_batched(
            || {
                let app = router(yeni_state(100_000));
                let reqs: Vec<Request<Body>> = (0..1000)
                    .map(|i| Request::post("/").header("content-type", "application/json")
                        .body(Body::from(serde_json::to_vec(&json!({"jsonrpc":"2.0","id":i,"method":"eth_chainId","params":[]})).unwrap())).unwrap())
                    .collect();
                (app, reqs)
            },
            |(app, reqs)| async move {
                for r in reqs {
                    let resp = app.clone().oneshot(r).await.unwrap();
                    assert!(resp.status().is_success());
                    let _ = axum::body::to_bytes(resp.into_body(), 1 << 20).await.unwrap();
                }
                app
            },
            BatchSize::LargeInput,
        )
    });
    g.finish();
}
criterion_group!(benches, rpc_bench);
criterion_main!(benches);
