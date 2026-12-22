# paketci geliştirme kısayolları. Derleme çıktısı repo dışında tutulur.
export CARGO_TARGET_DIR ?= /mnt/m2data/paketci-target
NICE ?= nice -n 10
IMAGE ?= paketci

.PHONY: help build test run e2e fmt lint docker example clean

help:
	@echo "Hedefler: build test run e2e fmt lint docker example clean"
	@echo "  CARGO_TARGET_DIR=$(CARGO_TARGET_DIR)"

build:
	$(NICE) cargo build --release

test:
	$(NICE) cargo test

# RPC_URL ve BUNDLER_PRIVATE_KEYS ortamda tanımlı olmalı (bkz. .env.example).
run:
	$(NICE) cargo run --release

# Yerel anvil + gerçek EntryPoint v0.6 ile uçtan uca test. Gerekli: node, ~/.foundry/bin/anvil, e2e/ içinde npm install.
e2e:
	cd e2e && $(NICE) node run.mjs

fmt:
	cargo fmt

lint:
	cargo fmt --check
	$(NICE) cargo clippy --all-targets -- -D warnings

docker:
	docker build -t $(IMAGE) .

example:
	$(NICE) cargo run --example api_ornekleri

clean:
	cargo clean
