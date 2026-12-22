# place-random

[![Test](https://github.com/lachuoi/place-random/actions/workflows/build.yml/badge.svg)](https://github.com/lachuoi/place-random/actions/workflows/build.yml)
[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-blue.svg)](LICENSE)

A [Spin](https://www.fermyon.com/spin) HTTP component written in Rust that
returns a randomly selected city from the GeoNames `cities15000` dataset.
Cities are weighted by population and optional per-country and per-city
multipliers loaded from an HJSON file.

The intended public endpoint (from `Cargo.toml`) is
`https://sky.seungjin.net/random-place`.

## How it works

1. A request to `/`, `/weighted`, or `/weighted/population` is routed to
   `weighted_random_location`.
2. The component downloads the weight file from GitHub and parses it with
   `serde-hjson`.
3. It looks up the `city-pop-pair` key in the Spin key-value store `mem`.
   On a cache miss it:
   1. Queries `cities15000` in the `geoname` libSQL/Turso database for rows
      with `population >= base_population` (default `49999`).
   2. Builds a list of `(geonameid, weighted_points)` entries from
      population and the country/city multipliers.
   3. Serializes that list as JSON and writes it to the KV store.
4. It builds a `rand::distr::weighted::WeightedIndex` from the cached
   weights, samples one entry, and loads the full city row by `geonameid`.
5. It returns `200 OK` with `content-type: application/json` and a
   pretty-printed JSON array containing that one city object.

## API

### Routes

| Method | Route | Handler | Notes |
| :--- | :--- | :--- | :--- |
| `GET` | `/` | `weighted_random_location` | Default weighted random city. |
| `GET` | `/weighted` | `weighted_random_location` | Alias of `/`. |
| `GET` | `/weighted/population` | `weighted_random_location` | Alias of `/`. |

`raw_random_location` exists in `src/lib.rs` but is marked
`#[allow(dead_code)]` and is not registered on the router. It selects a city
with `WHERE population >= 50000 ORDER BY RANDOM() LIMIT 1`.

### Example response

The response body is a JSON array with one object (values below are
illustrative):

```json
[
  {
    "geonameid": 1835848,
    "alternatenames": "Seoul,Soul,Sŏul,서울",
    "asciiname": "Seoul",
    "country": "KR",
    "elevation": 38,
    "fclass": "P",
    "latitude": 37.566,
    "longitude": 126.9784,
    "moddate": "2024-08-16",
    "name": "Seoul",
    "population": 10349312,
    "timezone": "Asia/Seoul"
  }
]
```

### Response fields

The columns come directly from the `cities15000` table:

| Field | Description |
| :--- | :--- |
| `geonameid` | GeoNames numeric ID. |
| `alternatenames` | Comma-separated alternate names. |
| `asciiname` | ASCII name; also used for city weight matching. |
| `country` | ISO 3166-1 alpha-2 country code; also used for country weight matching. |
| `elevation` | Elevation in meters (may be `null`). |
| `fclass` | GeoNames feature class (`P` for populated place). |
| `latitude`, `longitude` | Coordinates. |
| `moddate` | Last modification date from the GeoNames dump. |
| `name` | Display name. |
| `population` | Population. |
| `timezone` | IANA time zone name. |

Blob values are converted to `null`; other SQLite types map to the
corresponding JSON number, string, or `null` values.

## Weighting

Weights are read from:

<https://raw.githubusercontent.com/seungjin/lachuoi/refs/heads/main/assets/random-place-wegith.hjson>

(The `wegith` spelling is the upstream filename.) HJSON supports comments
and unquoted keys. The shape expected by the code is:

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

Selection semantics in `weighted_random_location`:

* `base_population` sets the minimum population for candidates. If omitted,
  it defaults to `49999`.
* For each candidate row, the `country` object is checked against the row's
  `country` code. A match appends `population * factor`. If `country` is
  absent or not an object, the row is appended unweighted.
* The `city` object is checked independently against the row's `asciiname`.
  A match appends `population * factor`. If `city` is absent or not an
  object, the row is appended unweighted.
* Because both blocks append independently, a city that matches both a
  country and a city entry is added to the pool twice.
* A factor of `0` gives the entry zero weight, effectively excluding it.
* The resulting list is cached under `city-pop-pair`. Changing the HJSON does
  not change the cached weights until that KV key is removed, even though the
  HJSON itself is downloaded on every request.

## Data sources and runtime dependencies

### GeoNames data

The database table is expected to be imported from the GeoNames dump:

<https://download.geonames.org/export/dump/>

In particular, the queries use the `cities15000` table and the columns
`geonameid`, `population`, `country`, `asciiname`, `alternatenames`,
`elevation`, `fclass`, `latitude`, `longitude`, `moddate`, `name`, and
`timezone`. GeoNames data is published under CC BY 4.0.

### libSQL/Turso database (`geoname`)

`Connection::open("geoname")` resolves to a Spin SQLite/libSQL configuration
named `geoname`. `spin.toml` allows outbound access to
`https://geoname-seungjin.turso.io`. The runtime config must provide the URL
and auth token, for example:

```toml
[sqlite_database.geoname]
type = "libsql"
url = "https://geoname-seungjin.turso.io"
token = "<TURSO_AUTH_TOKEN>"
```

### Key-value cache (`mem`)

The component uses `Store::open("mem")` with the single key
`city-pop-pair`. Its value is a JSON array of `[geonameid, weight]` pairs.
There is no TTL or invalidation logic in the component.

```toml
[key_value_store.mem]
type = "spin"
path = ".spin/mem.db"
```

### Outbound hosts and manifest permissions

The component makes outbound requests to two hosts:

* `https://geoname-seungjin.turso.io` — libSQL database.
* `https://raw.githubusercontent.com` — weight HJSON.

In Spin 3.x, a component must also explicitly declare the KV store and
database labels it uses. The checked-in `spin.toml` currently declares only
`allowed_outbound_hosts = ["https://geoname-seungjin.turso.io"]` and does not
declare `key_value_stores` or `sqlite_databases`. A working manifest needs
the equivalent of:

```toml
[component.place-random]
source = "place_random.wasm"
allowed_outbound_hosts = [
  "https://geoname-seungjin.turso.io",
  "https://raw.githubusercontent.com",
]
key_value_stores = ["mem"]
sqlite_databases = ["geoname"]
```

## Development

### Prerequisites

* Rust with the `wasm32-wasip1` target. The build command in `spin.toml`
  uses `-Z unstable-options`, so `spin build` / `spin up --build` requires
  a nightly toolchain.
* [Spin](https://www.fermyon.com/spin) 3.x.
* [just](https://github.com/casey/just).
* A runtime config file defining the `mem` KV store and `geoname` libSQL
  database.

`.cargo/config.toml` sets `wasm32-wasip1` as the default build target;
`just test-unit` overrides it with the host target for unit tests.

### `just` recipes

| Recipe | What it does |
| :--- | :--- |
| `just` | Default: runs `just test`, then `cargo build --release`. |
| `just test` | Runs `just lint` and `just test-unit`. |
| `just lint` | Runs `cargo clippy --all-features -- -D warnings` and `cargo fmt -- --check`. |
| `just test-unit` | Runs `cargo test` against the host target (the crate currently has no `#[test]` cases). |
| `just release` | Reads `version` from `spin.toml`, creates tag `v<version>`, and pushes it. |
| `just up` | Loads `../../.env` and runs `spin up --build --runtime-config-file ../../runtime-config.dev.toml`. |

`just up` assumes files two directories above this repository (for example,
`runtime-config.dev.toml` and `.env` in the parent workspace); neither file
is committed here.

### CI and release

* `.github/workflows/build.yml` runs on pushes and pull requests to `main`.
  It installs Rust, the `wasm32-wasip1` target, Spin, `spin-trigger-cron`,
  `cargo-component`, and `just`, then runs `just` with
  `RUST_LOG=spin=trace`. Only the `just` binary is actually used by that
  command.
* `.github/workflows/release.yml` runs on `v*` tags. It runs `just`, writes
  `checksums-<tag>.txt` for `target/wasm32-wasip1/release/place_random.wasm`,
  and publishes the WASM file plus checksum to a GitHub release.

The manifest's build command writes the artifact to the repository root
(`--artifact-dir .`), producing `place_random.wasm` for `spin.toml`'s
`source` field. `just` builds to
`target/wasm32-wasip1/release/place_random.wasm`, which is the path used by
the release workflow.

## Project layout

| Path | Purpose |
| :--- | :--- |
| `src/lib.rs` | Entire component: router, weighting, SQL queries, JSON conversion. |
| `Cargo.toml`, `Cargo.lock` | Rust package metadata and pinned dependencies (`spin-sdk` 3.1.1 in the lockfile). |
| `spin.toml` | Spin manifest: HTTP trigger, component source, outbound host, build command. |
| `justfile` | Local and CI task runner recipes. |
| `.cargo/config.toml` | Default WASM target and git-over-CLI fetching. |
| `.rustfmt.toml` | Formatting (`max_width = 80`). |
| `.github/workflows/` | Build/test and tag-release workflows. |
| `test.hurl` | Empty placeholder for Hurl API tests. |
| `LICENSE` | GNU Affero General Public License v3.0. |

## Known issues and operational notes

* The weight HJSON is fetched before the cache lookup on every request, even
  on cache hits, and HTTP status is not checked. Network or parse failures
  hit `unwrap()` and fail the request.
* `https://raw.githubusercontent.com` is not listed in
  `allowed_outbound_hosts`, and the referenced `assets/` file is absent from
  the current `lachuoi` checkout (removed in lachuoi commit `006aa20`); the
  weight URL must be restored or repointed for requests to succeed.
* `spin.toml` is missing `key_value_stores = ["mem"]` and
  `sqlite_databases = ["geoname"]` declarations required by Spin 3.x.
* Cache entries never expire and have no invalidation path; delete the
  `city-pop-pair` key after changing the weight file.
* A city matching both country and city weight maps is inserted twice.
* Most error paths use `unwrap()`, producing panics rather than structured
  error responses.
* There are no automated tests, and `test.hurl` is empty.
* Version `0.0.1` is duplicated in `Cargo.toml` and `spin.toml` and must be
  kept in sync manually; `just release` reads only `spin.toml`.
* The workflows use older actions (`actions/checkout@v2`,
  `actions-rs/toolchain@v1`) and install Spin tooling that the current
  `just` recipes do not invoke.

## License

This project is licensed under the GNU Affero General Public License,
version 3.0. See [LICENSE](LICENSE).

