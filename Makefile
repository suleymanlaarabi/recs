.DEFAULT_GOAL := help

HOST_OS := $(shell uname -s)
HOST_ARCH := $(shell uname -m)
WASI_SDK_VERSION := 34
WASI_SDK_RELEASE := https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-$(WASI_SDK_VERSION)

ifeq ($(HOST_OS),Darwin)
	ZED_DATA_DIR ?= $(HOME)/Library/Application Support/Zed
	WASI_SDK_OS := macos
else ifeq ($(HOST_OS),Linux)
	ZED_DATA_DIR ?= $(or $(XDG_DATA_HOME),$(HOME)/.local/share)/zed
	WASI_SDK_OS := linux
endif

WASI_SDK_ARCH := $(if $(filter arm64 aarch64,$(HOST_ARCH)),arm64,$(filter x86_64,$(HOST_ARCH)))
WASI_SDK_NAME := wasi-sdk-$(WASI_SDK_VERSION).0-$(WASI_SDK_ARCH)-$(WASI_SDK_OS)
WASI_SDK_CACHE := $(CURDIR)/target/zed-tools/$(WASI_SDK_NAME)
ZED_SOURCE := editors/zed
ZED_WASM_BUILD := $(CURDIR)/target/zed-extension-rust
RECS_GRAMMAR := editors/tree-sitter-recs/src

.PHONY: help check test scene bench-ecs bench-pyramid bench-persist install-zed lsp

help:
	@printf '%s\n' \
		'make check          Check formatting and workspace compilation' \
		'make test           Full test suite' \
		'make scene          Run the Port Soleil demo scene' \
		'make bench-persist  Measure persistent data and inventory snapshots' \
		'make bench-ecs      Measure the cost of frequent ECS operations' \
		'make bench-pyramid  Profile the scripted Pyramid collapse (MODE=window for frame intervals)' \
		'make lsp            Build the language server (target/release/recs-lsp)' \
		'make install-zed    Build and install the RECS extension and language server for Zed'

check:
	cargo fmt --all --check
	cargo check --workspace --all-targets

test:
	tools/capped cargo test --workspace

scene:
	cargo run --release -- run scenes/port-soleil/main.ecs -O3

bench-persist:
	cargo build --release --bin recs
	python3 tools/recs-perf.py persist $(BENCH_ARGS)

bench-ecs:
	cargo build --release --bin recs
	python3 tools/recs-perf.py ecs $(BENCH_ARGS)

MODE ?= headless
bench-pyramid:
	cargo build --release --bin recs
	python3 tools/recs-perf.py pyramid --mode "$(MODE)" $(BENCH_ARGS)

lsp:
	cargo build --locked --release -p recs-lsp

install-zed:
	@set -eu; \
	test -n "$(WASI_SDK_OS)" && test -n "$(WASI_SDK_ARCH)" || { \
		printf '%s\n' 'The Zed installer supports Linux and macOS on x86_64 and ARM64.' >&2; exit 1; \
	}; \
	mkdir -p "$(ZED_DATA_DIR)"; \
	data_dir=$$(cd "$(ZED_DATA_DIR)" && pwd -P); \
	registry="$$data_dir/extensions"; \
	destination="$$registry/installed/recs"; \
	if test -e "$$destination" && ! test -f "$$destination/.recs-local-install"; then \
		printf 'Another RECS extension is installed at %s\n' "$$destination" >&2; exit 1; \
	fi; \
	sdk="$(WASI_SDK_PATH)"; \
	if test -n "$$sdk"; then \
		test -x "$$sdk/bin/clang" || { printf 'WASI SDK clang is missing at %s/bin/clang\n' "$$sdk" >&2; exit 1; }; \
	else \
		sdk="$$registry/build/wasi-sdk"; \
		if ! test -x "$$sdk/bin/clang"; then sdk="$(WASI_SDK_CACHE)"; fi; \
	fi; \
	if ! test -x "$$sdk/bin/clang"; then \
		mkdir -p "$(CURDIR)/target/zed-tools"; \
		download=$$(mktemp -d "$(CURDIR)/target/zed-tools/wasi.XXXXXX"); \
		trap 'rm -rf "$$download"' EXIT; \
		curl -fLSs "$(WASI_SDK_RELEASE)/$(WASI_SDK_NAME).tar.gz" -o "$$download/sdk.tar.gz"; \
		tar -xzf "$$download/sdk.tar.gz" -C "$$download"; \
		mv "$$download/$(WASI_SDK_NAME)" "$$sdk"; \
		rm -rf "$$download"; \
		trap - EXIT; \
	fi; \
	rustup target add wasm32-wasip2 >/dev/null 2>&1 || rustup target add wasm32-wasip2; \
	cargo build --locked --release -p recs-lsp --target-dir "$(CURDIR)/target"; \
	mkdir -p "$$registry/installed"; \
	stage=$$(mktemp -d "$$registry/recs-install.XXXXXX"); \
	trap 'if test -e "$$stage/previous"; then mv "$$stage/previous" "$$destination"; fi; rm -rf "$$stage"' EXIT; \
	mkdir -p "$$stage/recs/grammars" "$$stage/recs/bin"; \
	cp -R "$(ZED_SOURCE)/languages" "$$stage/recs/"; \
	cp "$(ZED_SOURCE)/extension.toml" "$$stage/recs/"; \
	install -m 644 "$(CURDIR)/src/syntax/engine.ecs" "$$stage/recs/bin/engine.ecs"; \
	install -m 755 "$(CURDIR)/target/release/recs-lsp" "$$stage/recs/bin/recs-lsp"; \
	RECS_ZED_SERVER="$$destination/bin/recs-lsp" cargo build --release \
		--manifest-path "$(ZED_SOURCE)/Cargo.toml" --target wasm32-wasip2 --target-dir "$(ZED_WASM_BUILD)"; \
	cp "$(ZED_WASM_BUILD)/wasm32-wasip2/release/recs_zed.wasm" "$$stage/recs/extension.wasm"; \
	"$$sdk/bin/clang" -fPIC -shared -Os -Wl,--export=tree_sitter_recs -Wl,--max-memory=4294967296 \
		-I "$(RECS_GRAMMAR)" "$(RECS_GRAMMAR)/parser.c" -o "$$stage/recs/grammars/recs.wasm"; \
	touch "$$stage/recs/.recs-local-install"; \
	if test -e "$$destination"; then mv "$$destination" "$$stage/previous"; fi; \
	mv "$$stage/recs" "$$destination"; \
	trap - EXIT; \
	rm -rf "$$stage"; \
	printf 'RECS installed in %s\n' "$$destination"; \
	printf '%s\n' 'Restart Zed (or run "zed: reload extensions"). For semantic highlighting, add to settings.json:' \
		'  "languages": { "RECS": { "semantic_tokens": "combined" } }'
