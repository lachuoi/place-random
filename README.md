# place-random

[![Test](https://github.com/lachuoi/place-random/actions/workflows/build.yml/badge.svg)](https://github.com/lachuoi/place-random/actions/workflows/build.yml)
[![License: AGPL-3.0](https://img.shields.io/badge/License-AGPL%20v3-blue.svg)](LICENSE)

A WASI Preview 3 component written in Rust that picks a weighted random place
from GeoNames' `cities1000.txt` (`ref/cities1000.txt`), prepared and compressed
at build time.

The same component is both:

* a **command-line app** exported through `wasi:cli/run@0.3.0`, runnable with
  `wasmtime run`; and
* a **reusable component interface** exported as
  `lachuoi:place-random/place@0.1.0`, importable by other WASI p3 components
  and composed with `wac plug`.

It does not run an HTTP server and makes no network requests.

## How it works

1. At build time, `build.rs` strips unused columns from `ref/cities1000.txt`
   (including the large `alternatenames` column) and deflates the remaining
   12-column table to about 4.3 MB.
2. `include_bytes!` embeds only that compressed table into the component.
3. On the first call, the component decompresses the table with
   `miniz_oxide`, leaks the buffer for the component lifetime, and parses the
   rows. String fields borrow directly from that buffer.
4. Places are grouped by country when the table is parsed.
5. Selection is two-stage: first pick a country using its country weight
   factor (unlisted countries use `1`; `0` excludes the country), then pick a
   place within that country weighted by population (minimum `1`), or equally
   with `--uniform`.
6. `rand::distr::weighted::WeightedIndex` drives both stages. If all country
   weights are zero, the call returns an error.
7. The parsed places and country groups are cached in a `OnceLock` for the
   lifetime of the component instance.
8. The CLI and the component export share the same selection logic.

## CLI

Run the component with Wasmtime:

```bash
just run
```

Examples:

```bash
just run
just run --json
just run --uniform
just run --weights '{"DE": 3, "CN": 0}'
just run --country-weights '{"DE": 3, "CN": 0}' --json
just run --weights='{"DE":3,"CN":0}'
just run '{"DE": 3, "CN": 0}'
```

The default human-readable output is:

```text
name, country_code (population N, latitude, longitude, time_zone)
```

Example:

```text
Ivanovo, RU (population 406113, 56.99988, 40.97257, Europe/Moscow)
```

The CLI options are:

| Option | Description |
| :--- | :--- |
| `--country-weights <JSON>` | Country weight factors as a JSON object, e.g. `'{"DE": 3, "CN": 0}'`. |
| `--weights <JSON>` | Alias for `--country-weights`. |
| `--uniform` | Weight places within the selected country equally instead of by population. |
| `--json` | Print the place as pretty-printed JSON. |
| `-h`, `--help` | Show help. |
| `-V`, `--version` | Show the crate version. |

The weights argument accepts valid JSON with double-quoted keys. A relaxed
object such as `{ DE: 3, CN: 0 }` is also accepted as a fallback. The weights
object may also be given as a bare positional argument.

The manual equivalent of `just run` is:

```bash
wasmtime run -S p3 target/wasm32-wasip3/release/place_random.wasm
```

No `-S http`, network, or environment flags are needed.

## Country weights

Country weights are a JSON object mapping ISO 3166-1 alpha-2 country codes to
factors:

```json
{"DE": 3, "CN": 0}
```

Selection semantics:

* Keys are normalized to uppercase (`de` becomes `DE`).
* Unlisted countries default to a factor of `1`.
* A factor of `0` excludes the country completely.
* Factors must be finite, non-negative numbers.
* A country is selected first with probability proportional to its factor
  (unlisted countries use `1`).
* Within the selected country, places are weighted by `population.max(1)`, or
  equally with `--uniform`.
* Without a weights argument, every country has weight `1`, so countries are
  equally likely before the within-country place selection.
* If every country has zero weight, selection fails with an error.

For example, `--weights '{"DE": 3, "CN": 0}'` picks Germany three times as
often as an unlisted country and never picks China, then selects a German
place by population weight. With `--uniform --weights '{"DE": 3, "CN": 0}'`,
Germany is still three times as likely as an unlisted country, but German
places are selected uniformly once Germany is chosen.

## Reusable component interface

The WIT interface is defined in `wit/place-random.wit`:

```wit
package lachuoi:place-random@0.1.0;

interface place {
    record place {
        geoname-id: s64,
        name: string,
        ascii-name: string,
        country-code: string,
        admin1-code: option<string>,
        admin2-code: option<string>,
        feature-code: string,
        latitude: f64,
        longitude: f64,
        population: s64,
        elevation: option<s32>,
        time-zone: string,
    }

    variant error {
        failed(string),
    }

    get-random-place: async func() -> result<place, error>;

    get-random-place-with-weights: async func(country-weights-json: string)
        -> result<place, error>;
}

world place-random {
    include wasi:cli/command@0.3.0;
    export place;
}
```

`get-random-place` selects a country uniformly, then a place within it
weighted by population. `get-random-place-with-weights` accepts the same
country weights JSON string as the CLI and uses those factors for the country
stage.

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

The composed component does not need `wasi:http/client@0.3.0`; run it with:

```bash
wasmtime run -S p3 composed.wasm
```

## Response fields

The `place` record maps to columns from `cities1000.txt`:

| WIT field | GeoNames column | Notes |
| :--- | :--- | :--- |
| `geoname-id` | `geonameid` | Numeric GeoNames ID. |
| `name` | `name` | Display name. |
| `ascii-name` | `asciiname` | ASCII name. |
| `country-code` | country code | ISO 3166-1 alpha-2 country code. |
| `admin1-code` | admin1 code | Optional first-level administrative code. |
| `admin2-code` | admin2 code | Optional second-level administrative code. |
| `feature-code` | feature code | e.g. `PPL`, `PPLA`, `PPLC`. |
| `latitude` | `latitude` | Latitude in decimal degrees. |
| `longitude` | `longitude` | Longitude in decimal degrees. |
| `population` | `population` | Population estimate (`0` when unknown). |
| `elevation` | `elevation` | Optional elevation in meters. |
| `time-zone` | `timezone` | IANA time zone name. |

Not exposed: `alternatenames`, feature class, `cc2`, admin3/admin4 codes,
`dem`, and modification date.

`--json` outputs an object with snake_case field names:

```json
{
  "admin1_code": "11",
  "admin2_code": null,
  "ascii_name": "Seoul",
  "country_code": "KR",
  "elevation": null,
  "feature_code": "PPLC",
  "geoname_id": 1835848,
  "latitude": 37.566,
  "longitude": 126.9784,
  "name": "Seoul",
  "population": 10349312,
  "time_zone": "Asia/Seoul"
}
```

## Configuration

No environment variables are required. The data is embedded at build time and
the component performs no network access. `.env` is ignored by git, and
`env.sample` is kept as a placeholder documenting that no variables are needed.

## Development

### Prerequisites

* Rust with the `wasm32-wasip3` target.
* [Wasmtime](https://wasmtime.dev/) with WASI Preview 3 support (tested with
  Wasmtime 48).
* [just](https://github.com/casey/just).
* [wac](https://github.com/bytecodealliance/wac) for composing with callers.

### Build

The build requires `ref/cities1000.txt`.

```bash
rustup target add wasm32-wasip3
just build
```

The artifact is written to:

```text
target/wasm32-wasip3/release/place_random.wasm
```

`.cargo/config.toml` selects `wasm32-wasip3` as the default target. The release
artifact is about 4.7 MB: the 31 MB `cities1000.txt` is stripped to the needed
columns and compressed before it is embedded.

### Run

```bash
just run
just run --json
just run --weights '{"DE": 3, "CN": 0}'
```

`just run` builds the component and executes it with
`wasmtime run -S p3`.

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
| `just run [args]` | Builds and runs the CLI with `wasmtime run -S p3`. Arguments are passed through unchanged. |
| `just test` | Runs `just lint` and `just test-unit`. |
| `just lint` | Runs `cargo clippy --all-features -- -D warnings` and `cargo fmt -- --check`. |
| `just test-unit` | Runs `cargo test` against the host target. |
| `just release [version]` | Optionally updates the crate version, runs tests and builds the WASM, commits the version bump, then creates and pushes tag `v<version>` to trigger the GitHub release workflow. |

### CI and release

* `.github/workflows/build.yml` runs on pushes and pull requests to `main`.
* `.github/workflows/release.yml` runs on `v*` tags and publishes
  `target/wasm32-wasip3/release/place_random.wasm` with a SHA-256 checksum.

To cut a release:

```bash
just release 0.0.2
```

This updates `Cargo.toml` and `Cargo.lock`, verifies the build, commits the
version bump, creates tag `v0.0.2`, and pushes the branch and tag. The tag push
triggers GitHub Actions to build and upload the WASM and checksum to the GitHub
release. Running `just release` without a version tags the version already in
`Cargo.toml`.

## Data source and licensing

`ref/cities1000.txt` is GeoNames' cities dump: populated places with population
over 1,000 or capitals, from:

<https://download.geonames.org/export/dump/>

GeoNames data is licensed under CC BY 4.0; attribution is required.

The build uses only `ref/cities1000.txt`. GeoLite2 files are ignored.

### Updating the city data

The source archive URL is:

```text
https://download.geonames.org/export/dump/cities1000.zip
```

To update `ref/cities1000.txt`:

```bash
curl -fL --retry 3 -o ref/cities1000.zip \
  https://download.geonames.org/export/dump/cities1000.zip
unzip -o ref/cities1000.zip -d ref
just build
```

`unzip` replaces `ref/cities1000.txt` with the latest dump. `build.rs` declares
`cargo:rerun-if-changed=ref/cities1000.txt`, so Cargo reruns the build script
and re-generates/recompresses the embedded table automatically.

To verify the update:

```bash
wc -l ref/cities1000.txt
just test
just run
```

The extracted file must remain in GeoNames' 19-column, tab-separated
`cities1000.txt` format. To use a different dump instead, download it from
<https://download.geonames.org/export/dump/>, place the extracted file at
`ref/cities1000.txt`, or change `CITIES_TSV` in `build.rs` to point at the new
file.

## Project layout

| Path | Purpose |
| :--- | :--- |
| `build.rs` | Strips unused columns from `cities1000.txt` and writes the compressed table embedded by the crate. |
| `src/lib.rs` | Decompression, TSV parsing, weighting, selection logic, CLI, custom interface export, and tests. |
| `ref/cities1000.txt` | GeoNames city data source (not embedded raw). |
| `ref/cities1000.zip` | Downloaded GeoNames archive (not embedded). |
| `wit/place-random.wit` | Custom `lachuoi:place-random/place@0.1.0` interface and CLI world. |
| `wit/deps/` | Vendored WASI `0.3.0` WIT definitions. |
| `Cargo.toml`, `Cargo.lock` | Rust package metadata and pinned dependencies. |
| `.cargo/config.toml` | Default target (`wasm32-wasip3`) and git-over-CLI fetching. |
| `justfile` | Build, test, run, and release recipes. |
| `.github/workflows/` | Build/test and tag-release workflows. |
| `env.sample` | Placeholder documenting that no environment variables are needed. |
| `LICENSE` | GNU Affero General Public License v3.0. |

## Known issues and operational notes

* Stripping unused columns and compressing keeps the release WASM at about
  4.7 MB instead of 32 MB. The decompressed table is still about 15 MB in
  memory.
* Population is a GeoNames estimate; 11,804 rows have `population = 0`, which
  is preserved but given the minimum base weight of `1`.
* Selection is country-first: country factors choose the country, then
  population weights (or `--uniform`) choose a place within it.
* `cities1000.txt` has country and administrative codes but no country or
  subdivision names.
* There is no minimum-population option; all 172,462 rows are candidates.
* The TSV is parsed on the first call for each component instance and cached;
  restart the process to reparse it.
* There are no end-to-end tests in the repository; the CLI and composition
  paths should be smoke-tested with Wasmtime after dependency updates.
## License

This project is licensed under the GNU Affero General Public License,
version 3.0. See [LICENSE](LICENSE). Bundled GeoNames data is subject to
CC BY 4.0.
