set positional-arguments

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

# Tag and push a release (optionally updating Cargo.toml), triggering the GitHub release workflow
release version="":
    #!/usr/bin/env bash
    set -euo pipefail

    requested="${1:-}"
    requested="${requested#v}"
    if [[ -n "$requested" && ! "$requested" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$ ]]; then
      echo "error: invalid version '$requested' (expected X.Y.Z)" >&2
      exit 1
    fi

    if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
      echo "error: commit or stash tracked changes before releasing" >&2
      exit 1
    fi

    branch="$(git branch --show-current)"
    if [[ -z "$branch" ]]; then
      echo "error: cannot release from detached HEAD" >&2
      exit 1
    fi

    current_version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
    version="${requested:-$current_version}"
    if [[ -z "$version" ]]; then
      echo "error: could not read version from Cargo.toml" >&2
      exit 1
    fi

    tag="v${version}"
    if git rev-parse -q --verify "refs/tags/${tag}" >/dev/null; then
      echo "error: tag ${tag} already exists" >&2
      exit 1
    fi
    if git ls-remote --exit-code --tags origin "refs/tags/${tag}" >/dev/null 2>&1; then
      echo "error: remote tag ${tag} already exists" >&2
      exit 1
    fi

    if [[ "$version" != "$current_version" ]]; then
      python3 - "$version" <<'PY'
    from pathlib import Path
    import re
    import sys

    version = sys.argv[1]
    path = Path("Cargo.toml")
    text = path.read_text()
    updated, count = re.subn(
        r'(?m)^version = "[^"]*"',
        f'version = "{version}"',
        text,
        count=1,
    )
    if count != 1:
        raise SystemExit("error: could not update Cargo.toml version")
    path.write_text(updated)
    PY
    fi

    just test
    just build

    if [[ "$version" != "$current_version" ]]; then
      git add Cargo.toml Cargo.lock
      git commit -m "chore(release): ${tag}"
    fi

    git tag -a "${tag}" -m "Release ${tag}"
    git push origin "${branch}"
    git push origin "refs/tags/${tag}"

    echo "Pushed ${tag}; GitHub Actions will build and upload place_random.wasm."

wasm := "target/wasm32-wasip3/release/place_random.wasm"

build:
    cargo build --release

run *args: build
    @wasmtime run -S p3 -S http {{wasm}} "$@"

serve addr="127.0.0.1:8080": build
    @wasmtime serve --addr {{addr}} {{wasm}}
