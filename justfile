# Set the default recipe
default:
    just test
    cargo build --release

# Run linting and unit tests
test:
    just lint
    just test-unit

# Lint the codebase
lint:
    cargo clippy --all-features -- -D warnings
    cargo fmt -- --check

# Run unit tests with dynamic target
test-unit:
    cargo test --target=`rustc -vV | sed -n 's|host: ||p'`

release:
    #!/usr/bin/env fish
    set this_version (grep '^version =' Cargo.toml | head -n 1 | sed -E 's/version = "(.*)"/\1/')
    git tag v$this_version
    git push origin v$this_version
    set -e this_version

wt := "-S p3 -S http -S inherit-network=y -S allow-ip-name-lookup=y -S inherit-env=y"
wasm := "target/wasm32-wasip3/release/place_random.wasm"

build:
    cargo build --release

run *args: build
    #!/usr/bin/env sh
    set -e
    set -a
    for f in "{{justfile_directory()}}/../../.env" "{{justfile_directory()}}/.env"; do
        if [ -f "$f" ]; then
            . "$f"
        fi
    done
    set +a
    exec wasmtime run {{wt}} {{wasm}} {{args}}
