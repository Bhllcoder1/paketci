# syntax=docker/dockerfile:1
# paketci: ERC-4337 (EntryPoint v0.6) bundler. Çok aşamalı derleme.
# Gizli anahtar İMAJA GİRMEZ: BUNDLER_PRIVATE_KEYS yalnızca çalışma zamanında ortam değişkeniyle verilir.

# ---- Derleme aşaması ----
FROM rust:slim AS build
WORKDIR /src
# Cargo.toml içinde bench hedefleri tanımlı olduğundan benches/ de gerekir (derlemeye girmezler).
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY benches ./benches
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked --bin paketci \
    && cp target/release/paketci /paketci

# ---- Çalışma aşaması ----
# rust:slim ile aynı Debian sürümünü kullanır (glibc uyumu için); gerekirse iki etiketi birlikte sabitleyin.
FROM debian:stable-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin paketci
COPY --from=build /paketci /usr/local/bin/paketci
USER paketci
# Kapsayıcıda dışarıdan erişim için 0.0.0.0 gerekir (varsayılan 127.0.0.1 yalnızca kapsayıcı içidir).
ENV LISTEN=0.0.0.0:3000 \
    RUST_LOG=info
EXPOSE 3000
# Zorunlu ortam değişkenleri çalıştırırken verilir: RPC_URL, BUNDLER_PRIVATE_KEYS (bkz. .env.example).
ENTRYPOINT ["paketci"]
