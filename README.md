# place-random

[![Test](https://github.com/lachuoi/place-random/actions/workflows/build.yml/badge.svg)](https://github.com/lachuoi/place-random/actions/workflows/build.yml)
[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-blue.svg)](LICENSE)

A WASI Preview 3 component written in Rust that selects a weighted random city
from the GeoNames `cities15000` dataset.

The same component is both:

* a **command-line app** exported through `wasi:cli/run@0.3.0`, runnable with
  `wasmtime run`; and
* a **reusable component interface** exported as
  `lachuoi:place-random/place@0.1.0`, importable by other WASI p3 components
  and composed with `wac plug`.

It does not run an HTTP server.

## How it works

1. A CLI invocation or a call to `get-random-place` reads configuration from
   WASI environment variables.
2. On a cache miss, the component fetches the weight file over WASI HTTP and
   parses it with `serde-hjson`.
3. It queries the Turso/libSQL database `geoname` through the Turso HTTP
   `/v2/pipeline` API for rows in `cities15000` with
   `population >= base_population` (default `49999`).
4. It builds a list of `(geonameid, weighted_points)` entries and caches it
   in memory for the current component instance.
5. It samples an entry with `rand::distr::weighted::WeightedIndex`, then loads
   the full city row by `geonameid`.
6. It returns a typed `city` record (CLI or component callers).

## CLI

Run the component directly with Wasmtime:

```bash
just run
```

Examples:

```bash
just run                 # Seoul (KR) - population 10349312, 37.566, 126.978
just run --json          # pretty-printed JSON
just run --help
just run --version
```

The CLI options are:

| Option | Description |
| :--- | :--- |
| `--json` | Print the city as pretty-printed JSON. |
| `-h`, `--help` | Show help. |
| `-V`, `--version` | Show the crate version. |

The manual equivalent of `just run` is:

```bash
wasmtime run -S p3 -S http -S inherit-network=y \
  -S allow-ip-name-lookup=y -S inherit-env=y \
  target/wasm32-wasip3/release/place_random.wasm
```

## Reusable component interface

The WIT interface is defined in `wit/place-random.wit`:

```wit
package lachuoi:place-random@0.1.0;

interface place {
    record city {
        geonameid: s64,
        alternatenames: string,
        asciiname: string,
        country: string,
        elevation: option<s64>,
        fclass: string,
        latitude: f64,
        longitude: f64,
        moddate: string,
        name: string,
        population: s64,
        timezone: string,
    }

    variant error {
        failed(string),
    }

    get-random-place: async func() -> result<city, error>;
}
```

Another component can import it by adding the WIT file to its `wit/deps/`
directory and importing:

```wit
package my:app@0.1.0;

world my-app {
    import lachuoi:place-random/place@0.1.0;
    export wasi:cli/run@0.3.0;
}
```

After building both components, compose them with `wac`:

```bash
wac plug target/wasm32-wasip3/release/my_app.wasm \
  --plug target/wasm32-wasip3/release/place_random.wasm \
  -o composed.wasm
```

The composed component still imports `wasi:http/client@0.3.0` from the host,
so run it with the same `-S http -S inherit-network=y
-S allow-ip-name-lookup=y -S inherit-env=y` flags.

## Response fields

The `city` record maps directly to columns from the `cities15000` table:

| Field | Description |
| :--- | :--- |
| `geonameid` | GeoNames numeric ID. |
| `alternatenames` | Comma-separated alternate names. |
| `asciiname` | ASCII name; also used for city weight matching. |
| `country` | ISO 3166-1 alpha-2 country code; also used for country weight matching. |
| `elevation` | Elevation in meters (may be `none`). |
| `fclass` | GeoNames feature class (`P` for populated place). |
| `latitude`, `longitude` | Coordinates. |
| `moddate` | Last modification date from the GeoNames dump. |
| `name` | Display name. |
| `population` | Population. |
| `timezone` | IANA time zone name. |

`--json` outputs an object with the same field names:

```json
{
  "alternatenames": "Seoul,Soul,Sŏul,서울",
  "asciiname": "Seoul",
  "country": "KR",
  "elevation": 38,
  "fclass": "P",
  "geonameid": 1835848,
  "latitude": 37.566,
  "longitude": 126.9784,
  "moddate": "2024-08-16",
  "name": "Seoul",
  "population": 10349312,
  "timezone": "Asia/Seoul"
}
```

## Configuration

The component reads configuration from WASI environment variables. When running
with `wasmtime`, enable `-S inherit-env=y` or pass variables with `--env`.

| Variable | Required | Default | Purpose |
| :--- | :--- | :--- | :--- |
| `TURSO_AUTH_TOKEN` | Yes | — | Bearer token for the Turso database. |
| `TURSO_DATABASE_URL` | No | `https://geoname-seungjin.turso.io` | Turso database URL. `libsql://` is normalized to `https://`, and `/v2/pipeline` is appended if absent. |
| `WEIGHT_URL` | No | `https://raw.githubusercontent.com/seungjin/lachuoi/refs/heads/main/assets/random-place-wegith.hjson` | HJSON weight file URL. |
| `WEIGHT_HJSON` | No | — | Inline HJSON weight content; when set, `WEIGHT_URL` is not fetched. |

The weight HJSON shape:

```hjson
{
  base_population: 50000
  country: {
    "CN": 0
    "KR": 0.9
    "IN": 0.15
  }
  city: {
    "Bangkok": 0.8
    "Jakarta": 0.8
  }
}
```

Selection semantics:

* `base_population` sets the minimum population for candidates. If omitted, it
  defaults to `49999`.
* For each candidate row, the `country` object is checked against the row's
  `country` code. A match appends `population * factor`. If `country` is
  absent or not an object, the row is appended unweighted.
* The `city` object is checked independently against the row's `asciiname`.
  A match appends `population * factor`. If `city` is absent or not an object,
  the row is appended unweighted.
* Because both blocks append independently, a city that matches both a country
  and a city entry is added to the pool twice.
* A factor of `0` gives the entry zero weight, effectively excluding it.

The weighted candidate list is cached in memory per component instance.
Changing the weight file does not change cached weights until the process is
restarted (or a composed host creates a new instance).

## Development

### Prerequisites

* Rust with the `wasm32-wasip3` target.
* [Wasmtime](https://wasmtime.dev/) with WASI Preview 3 support (tested with
  Wasmtime 48).
* [just](https://github.com/casey/just).
* [wac](https://github.com/bytecodealliance/wac) for composing with callers.

### Build

```bash
rustup target add wasm32-wasip3
just build
```

The artifact is written to:

```text
target/wasm32-wasip3/release/place_random.wasm
```

`.cargo/config.toml` selects `wasm32-wasip3` as the default target.

### Run

Copy `env.sample` to `.env` (or create `../../.env`) and set at least:

```bash
cp env.sample .env
```

Then edit `.env` and set `TURSO_AUTH_TOKEN` to your Turso token.

Then run:

```bash
just run
just run --json
```

`just run` loads `.env` / `../../.env`, builds the component, and executes it
with `wasmtime run`.

### Test and lint

```bash
just test        # clippy + rustfmt check + host-side unit tests
just test-unit   # unit tests only, on the host target
just lint        # clippy + rustfmt check
```

### `just` recipes

| Recipe | What it does |
| :--- | :--- |
| `just` | Default: runs `just test`, then `cargo build --release`. |
| `just build` | Builds the release WASIp3 component. |
| `just run [args]` | Loads `.env` / `../../.env`, builds, and runs the CLI with `wasmtime run`. |
| `just test` | Runs `just lint` and `just test-unit`. |
| `just lint` | Runs `cargo clippy --all-features -- -D warnings` and `cargo fmt -- --check`. |
| `just test-unit` | Runs `cargo test` against the host target. |
| `just release` | Reads `version` from `Cargo.toml`, creates tag `v<version>`, and pushes it. |

### CI and release

* `.github/workflows/build.yml` runs on pushes and pull requests to `main`.
* `.github/workflows/release.yml` runs on `v*` tags and publishes
  `target/wasm32-wasip3/release/place_random.wasm` with a SHA-256 checksum.

## Data sources

### GeoNames data

The database table is expected to be imported from the GeoNames dump:

<https://download.geonames.org/export/dump/>

The queries use `cities15000` and the columns `geonameid`, `population`,
`country`, `asciiname`, `alternatenames`, `elevation`, `fclass`, `latitude`,
`longitude`, `moddate`, `name`, and `timezone`. GeoNames data is published
under CC BY 4.0.

### Turso/libSQL database

The component calls the Turso Hrana HTTP endpoint at
`<TURSO_DATABASE_URL>/v2/pipeline` with `Authorization: Bearer
<TURSO_AUTH_TOKEN>`. Outbound requests go to `geoname-seungjin.turso.io` and
the configured weight URL host (`raw.githubusercontent.com` by default).

## Project layout

| Path | Purpose |
| :--- | :--- |
| `src/lib.rs` | Core selection logic, CLI, custom interface export, and tests. |
| `src/wasi_http.rs` | Outgoing HTTP helper built on `wasi:http/client@0.3.0`. |
| `src/turso.rs` | Minimal Turso `/v2/pipeline` client and Hrana value parser. |
| `wit/place-random.wit` | Custom `lachuoi:place-random/place@0.1.0` interface and CLI world. |
| `wit/deps/` | Vendored WASI `0.3.0` WIT definitions. |
| `Cargo.toml`, `Cargo.lock` | Rust package metadata and pinned dependencies. |
| `.cargo/config.toml` | Default target (`wasm32-wasip3`) and git-over-CLI fetching. |
| `justfile` | Build, test, run, and release recipes. |
| `.github/workflows/` | Build/test and tag-release workflows. |
| `LICENSE` | GNU Affero General Public License v3.0. |

## Known issues and operational notes

* The default weight URL points to an asset removed from the `lachuoi` checkout
  (commit `006aa20`). Restore the asset, point `WEIGHT_URL` at a valid file, or
  supply `WEIGHT_HJSON`.
* The in-memory cache has no TTL or invalidation path; restart the process to
  clear it.
* A city matching both country and city weight maps is inserted twice,
  preserving the original weighting behavior.
* There are no end-to-end tests in the repository; the CLI and composition
  paths were smoke-tested locally with a mock Turso endpoint.
* The CI workflows still use older GitHub Actions versions.

## License

This project is licensed under the GNU Affero General Public License,
version 3.0. See [LICENSE](LICENSE).
