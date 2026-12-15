.PHONY: help check test lint fmt build dev-web dev-desktop dev-host bump-version

CARGO_MANIFEST := desktop/src-tauri/Cargo.toml
CARGO_FLAGS ?=

help: ## Show available targets
	@awk 'BEGIN {FS = ":.*## "} /^[a-zA-Z0-9_-]+:.*## / {printf "  \033[36m%-15s\033[0m %s\n", $$1, $$2}' $(MAKEFILE_LIST)

check: ## Run typechecks, linters, tests, and version check across web, desktop, and host
	npm --prefix web run typecheck
	npm --prefix desktop run typecheck
	$(MAKE) lint
	$(MAKE) test
	./scripts/bump-version.sh --check

test: ## Run unit tests across web, desktop, host (Go), and desktop (Rust)
	npm --prefix web test
	npm --prefix desktop test
	cd host && go test -race ./...
	cargo test --manifest-path $(CARGO_MANIFEST) $(CARGO_FLAGS)

lint: ## Run linters and format checks (Rust, Go, ShellCheck, Biome if installed)
	cargo fmt --manifest-path $(CARGO_MANIFEST) --check
	cargo clippy --manifest-path $(CARGO_MANIFEST) $(CARGO_FLAGS) --all-targets -- -D warnings
	@unformatted="$$(cd host && gofmt -l .)"; \
	if [ -n "$$unformatted" ]; then \
		echo "Unformatted Go files:"; \
		echo "$$unformatted"; \
		exit 1; \
	fi
	cd host && go vet ./...
	@if command -v shellcheck >/dev/null 2>&1; then \
		shellcheck host/entrypoint.sh scripts/bump-version.sh; \
	fi
	@if command -v biome >/dev/null 2>&1; then \
		biome check packages web/src desktop/src; \
	else \
		echo "biome not installed in PATH; skipping Biome check"; \
	fi

fmt: ## Format Go, Rust, and TS/TSX/JSON sources
	cd host && gofmt -w .
	cargo fmt --manifest-path $(CARGO_MANIFEST)
	@if command -v biome >/dev/null 2>&1; then \
		biome format --write packages web/src desktop/src; \
	else \
		echo "biome not installed in PATH; skipping Biome format"; \
	fi

build: ## Build web, desktop frontend, desktop Rust binary, and host Go binary
	npm --prefix web run build
	npm --prefix desktop run build
	cargo build --manifest-path $(CARGO_MANIFEST) $(CARGO_FLAGS)
	cd host && go build ./...

dev-web: ## Start web viewer Vite dev server
	npm --prefix web run dev

dev-desktop: ## Start desktop Vite dev server (run cargo run separately for Tauri shell)
	npm --prefix desktop run dev

dev-host: ## Run Go broadcaster locally
	cd host && go run ./cmd/streampeer-host

bump-version: ## Bump version across all packages (usage: make bump-version VERSION=0.2.0)
	@if [ -z "$(VERSION)" ]; then \
		echo "Usage: make bump-version VERSION=<semver>" >&2; \
		exit 2; \
	fi
	./scripts/bump-version.sh "$(VERSION)"
