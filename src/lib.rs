#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

use std::collections::HashMap;
use std::sync::OnceLock;

use anyhow::{bail, Context, Result};
use rand::distr::weighted::WeightedIndex;
use rand::distr::Distribution;
use serde_json::{json, Value};

const CITIES_ZLIB: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/cities1000.tsv.zlib"));

static PLACES: OnceLock<Vec<Place>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    geoname_id: i64,
    name: &'static str,
    ascii_name: &'static str,
    country_code: &'static str,
    admin1_code: Option<&'static str>,
    admin2_code: Option<&'static str>,
    feature_code: &'static str,
    latitude: f64,
    longitude: f64,
    population: i64,
    elevation: Option<i32>,
    time_zone: &'static str,
}

type CountryWeights = HashMap<String, f64>;

fn parse_places(data: &'static [u8]) -> Result<Vec<Place>> {
    let text = std::str::from_utf8(data)
        .context("cities1000.txt is not valid UTF-8")?;
    let mut places = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&'static str> = line.split('\t').collect();
        if fields.len() != 12 {
            bail!(
                "cities1000.txt line {} has {} fields, expected 12",
                index + 1,
                fields.len()
            );
        }
        let geoname_id = fields[0].parse().with_context(|| {
            format!("invalid geonameid on line {}", index + 1)
        })?;
        let latitude = fields[7].parse().with_context(|| {
            format!("invalid latitude on line {}", index + 1)
        })?;
        let longitude = fields[8].parse().with_context(|| {
            format!("invalid longitude on line {}", index + 1)
        })?;
        let population = fields[9].parse().with_context(|| {
            format!("invalid population on line {}", index + 1)
        })?;
        let elevation = if fields[10].is_empty() {
            None
        } else {
            Some(fields[10].parse().with_context(|| {
                format!("invalid elevation on line {}", index + 1)
            })?)
        };
        places.push(Place {
            geoname_id,
            name: fields[1],
            ascii_name: fields[2],
            country_code: fields[4],
            admin1_code: optional(fields[5]),
            admin2_code: optional(fields[6]),
            feature_code: fields[3],
            latitude,
            longitude,
            population,
            elevation,
            time_zone: fields[11],
        });
    }
    Ok(places)
}

fn optional(value: &'static str) -> Option<&'static str> {
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

fn places() -> Result<&'static [Place]> {
    if let Some(places) = PLACES.get() {
        return Ok(places);
    }
    let decompressed = miniz_oxide::inflate::decompress_to_vec_zlib(
        CITIES_ZLIB,
    )
    .map_err(|err| {
        anyhow::anyhow!("failed to decompress embedded cities1000 data: {err}")
    })?;
    // The decompressed table is cached for the component lifetime, so its
    // strings can be borrowed as `'static`.
    let bytes: &'static [u8] = Box::leak(decompressed.into_boxed_slice());
    let parsed = parse_places(bytes)?;
    if parsed.is_empty() {
        bail!("cities1000.txt contains no places");
    }
    let _ = PLACES.set(parsed);
    PLACES
        .get()
        .map(Vec::as_slice)
        .context("place cache is unavailable")
}

fn parse_country_weights(raw: &str) -> Result<CountryWeights> {
    if let Ok(value) = serde_json::from_str::<Value>(raw) {
        return weights_from_json_value(&value);
    }
    parse_relaxed_country_weights(raw)
        .with_context(|| format!("invalid country weights JSON: {raw}"))
}

fn weights_from_json_value(value: &Value) -> Result<CountryWeights> {
    let object = value
        .as_object()
        .context("country weights must be a JSON object")?;
    let mut weights = HashMap::new();
    for (code, weight) in object {
        let code = normalize_country_code(code)?;
        let factor = weight
            .as_f64()
            .with_context(|| format!("weight for {code} must be a number"))?;
        validate_factor(&code, factor)?;
        weights.insert(code, factor);
    }
    Ok(weights)
}

fn parse_relaxed_country_weights(raw: &str) -> Result<CountryWeights> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('{')
        .and_then(|value| value.strip_suffix('}'))
        .context("country weights must be an object")?;
    let mut weights = HashMap::new();
    for entry in inner.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let (code, value) = entry.split_once(':').with_context(|| {
            format!("invalid country weight entry: {entry}")
        })?;
        let code = normalize_country_code(
            code.trim().trim_matches(|c| c == '"' || c == '\''),
        )?;
        let value = value.trim().trim_matches(|c| c == '"' || c == '\'');
        let factor = value
            .parse::<f64>()
            .with_context(|| format!("weight for {code} must be a number"))?;
        validate_factor(&code, factor)?;
        weights.insert(code, factor);
    }
    Ok(weights)
}

fn normalize_country_code(code: &str) -> Result<String> {
    let code = code.trim().to_ascii_uppercase();
    if code.is_empty() {
        bail!("country code must not be empty");
    }
    Ok(code)
}

fn validate_factor(code: &str, factor: f64) -> Result<()> {
    if !factor.is_finite() || factor < 0.0 {
        bail!("weight for {code} must be a finite non-negative number");
    }
    Ok(())
}

fn place_weight(
    place: &Place,
    country_weights: &CountryWeights,
    uniform: bool,
) -> f64 {
    let factor = country_weights
        .get(place.country_code)
        .copied()
        .unwrap_or(1.0);
    if factor == 0.0 {
        return 0.0;
    }
    let base = if uniform {
        1.0
    } else {
        place.population.max(1) as f64
    };
    base * factor
}

fn sample_place<'a>(
    places: &'a [Place],
    country_weights: &CountryWeights,
    uniform: bool,
) -> Result<&'a Place> {
    let weights: Vec<f64> = places
        .iter()
        .map(|place| place_weight(place, country_weights, uniform))
        .collect();
    let distribution = WeightedIndex::new(weights).context(
        "failed to build weighted distribution (are all weights zero?)",
    )?;
    let mut rng = rand::rng();
    let index = distribution.sample(&mut rng);
    places
        .get(index)
        .context("weighted distribution returned an invalid index")
}

fn random_place(
    country_weights: &CountryWeights,
    uniform: bool,
) -> Result<Place> {
    sample_place(places()?, country_weights, uniform).copied()
}

fn summary(place: &Place) -> String {
    format!(
        "{}, {} (population {}, {}, {}, {})",
        place.name,
        place.country_code,
        place.population,
        place.latitude,
        place.longitude,
        place.time_zone
    )
}

fn place_json(place: &Place) -> Value {
    json!({
        "geoname_id": place.geoname_id,
        "name": place.name,
        "ascii_name": place.ascii_name,
        "country_code": place.country_code,
        "admin1_code": place.admin1_code,
        "admin2_code": place.admin2_code,
        "feature_code": place.feature_code,
        "latitude": place.latitude,
        "longitude": place.longitude,
        "population": place.population,
        "elevation": place.elevation,
        "time_zone": place.time_zone,
    })
}

#[cfg(target_arch = "wasm32")]
mod wasm_guest {
    use wasip3::cli;

    use crate::{parse_country_weights, place_json, random_place, summary};

    wit_bindgen::generate!({
        world: "place-random",
        path: "wit",
        generate_all,
    });

    struct Component;

    fn wit_error(
        err: anyhow::Error,
    ) -> exports::lachuoi::place_random::place::Error {
        exports::lachuoi::place_random::place::Error::Failed(format!("{err:#}"))
    }

    fn to_wit_place(
        place: crate::Place,
    ) -> exports::lachuoi::place_random::place::Place {
        exports::lachuoi::place_random::place::Place {
            geoname_id: place.geoname_id,
            name: place.name.to_string(),
            ascii_name: place.ascii_name.to_string(),
            country_code: place.country_code.to_string(),
            admin1_code: place.admin1_code.map(str::to_string),
            admin2_code: place.admin2_code.map(str::to_string),
            feature_code: place.feature_code.to_string(),
            latitude: place.latitude,
            longitude: place.longitude,
            population: place.population,
            elevation: place.elevation,
            time_zone: place.time_zone.to_string(),
        }
    }

    impl exports::lachuoi::place_random::place::Guest for Component {
        async fn get_random_place() -> Result<
            exports::lachuoi::place_random::place::Place,
            exports::lachuoi::place_random::place::Error,
        > {
            let weights = crate::CountryWeights::new();
            let place = random_place(&weights, false).map_err(wit_error)?;
            Ok(to_wit_place(place))
        }

        async fn get_random_place_with_weights(
            country_weights_json: String,
        ) -> Result<
            exports::lachuoi::place_random::place::Place,
            exports::lachuoi::place_random::place::Error,
        > {
            let weights = parse_country_weights(&country_weights_json)
                .map_err(wit_error)?;
            let place = random_place(&weights, false).map_err(wit_error)?;
            Ok(to_wit_place(place))
        }
    }

    impl exports::wasi::cli::run::Guest for Component {
        async fn run() -> Result<(), ()> {
            match run_cli().await {
                Ok(()) => Ok(()),
                Err(err) => {
                    let _ = stderr(&format!("place-random: {err}\n")).await;
                    Err(())
                }
            }
        }
    }

    export!(Component);

    fn set_country_weights(
        target: &mut crate::CountryWeights,
        seen: &mut bool,
        raw: &str,
    ) -> Result<(), String> {
        if *seen {
            return Err(
                "country weights may only be specified once".to_string()
            );
        }
        *target =
            parse_country_weights(raw).map_err(|err| format!("{err:#}"))?;
        *seen = true;
        Ok(())
    }

    async fn run_cli() -> Result<(), String> {
        let mut args = cli::environment::get_arguments().into_iter().skip(1);
        let mut json_output = false;
        let mut uniform = false;
        let mut country_weights = crate::CountryWeights::new();
        let mut weights_seen = false;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "-h" | "--help" => {
                    stdout(HELP).await?;
                    return Ok(());
                }
                "-V" | "--version" => {
                    stdout(&format!(
                        "place-random {}\n",
                        env!("CARGO_PKG_VERSION")
                    ))
                    .await?;
                    return Ok(());
                }
                "--json" => json_output = true,
                "--uniform" => uniform = true,
                "--weights" | "--country-weights" => {
                    let raw = args.next().ok_or_else(|| {
                        format!("{arg} requires a JSON argument\n\n{HELP}")
                    })?;
                    set_country_weights(
                        &mut country_weights,
                        &mut weights_seen,
                        &raw,
                    )?;
                }
                other => {
                    if let Some((flag, raw)) = other.split_once('=') {
                        if matches!(flag, "--weights" | "--country-weights") {
                            set_country_weights(
                                &mut country_weights,
                                &mut weights_seen,
                                raw,
                            )?;
                            continue;
                        }
                    }
                    if other.trim_start().starts_with('{') {
                        set_country_weights(
                            &mut country_weights,
                            &mut weights_seen,
                            other,
                        )?;
                        continue;
                    }
                    return Err(format!("unknown argument: {other}\n\n{HELP}"));
                }
            }
        }

        let place = random_place(&country_weights, uniform)
            .map_err(|err| format!("{err:#}"))?;
        if json_output {
            let value = place_json(&place);
            let text = serde_json::to_string_pretty(&value)
                .map_err(|err| format!("failed to encode JSON: {err}"))?;
            stdout(&format!("{text}\n")).await?;
        } else {
            stdout(&format!("{}\n", summary(&place))).await?;
        }
        Ok(())
    }

    async fn stdout(text: &str) -> Result<(), String> {
        let (mut writer, reader) = wasip3::wit_stream::new::<u8>();
        let completion = cli::stdout::write_via_stream(reader);
        let remaining = writer.write_all(text.as_bytes().to_vec()).await;
        if !remaining.is_empty() {
            return Err("failed to write stdout".to_string());
        }
        drop(writer);
        completion
            .await
            .map_err(|err| format!("stdout error: {err:?}"))
    }

    async fn stderr(text: &str) -> Result<(), String> {
        let (mut writer, reader) = wasip3::wit_stream::new::<u8>();
        let completion = cli::stderr::write_via_stream(reader);
        let remaining = writer.write_all(text.as_bytes().to_vec()).await;
        if !remaining.is_empty() {
            return Err("failed to write stderr".to_string());
        }
        drop(writer);
        completion
            .await
            .map_err(|err| format!("stderr error: {err:?}"))
    }

    const HELP: &str = r#"place-random — pick a weighted random place from GeoNames cities1000

USAGE:
    place-random [OPTIONS]

OPTIONS:
    --country-weights <JSON>   Country weight factors as JSON,
                               e.g. '{"DE": 3, "CN": 0}'. Unlisted
                               countries use 1; 0 excludes the country.
    --weights <JSON>           Alias for --country-weights.
    --uniform                  Weight all places equally instead of by
                               population.
    --json                     Print the place as pretty-printed JSON.
    -h, --help                 Show this help.
    -V, --version              Show the version.

By default each place is weighted by its population (minimum 1) multiplied
by its country factor.

A country weights object may also be passed as a positional argument:
    place-random '{"DE": 3, "CN": 0}'
"#;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(
        geoname_id: &str,
        name: &str,
        ascii_name: &str,
        country_code: &str,
        admin1: &str,
        admin2: &str,
        feature_code: &str,
        latitude: &str,
        longitude: &str,
        population: &str,
        elevation: &str,
        time_zone: &str,
    ) -> String {
        [
            geoname_id,
            name,
            ascii_name,
            feature_code,
            country_code,
            admin1,
            admin2,
            latitude,
            longitude,
            population,
            elevation,
            time_zone,
        ]
        .join("\t")
    }

    fn parse_rows(rows: &[String]) -> Vec<Place> {
        let data: &'static [u8] =
            Box::leak(rows.join("\n").into_bytes().into_boxed_slice());
        parse_places(data).unwrap()
    }

    fn test_place(
        geoname_id: i64,
        name: &'static str,
        country_code: &'static str,
        population: i64,
    ) -> Place {
        Place {
            geoname_id,
            name,
            ascii_name: name,
            country_code,
            admin1_code: None,
            admin2_code: None,
            feature_code: "PPL",
            latitude: 0.0,
            longitude: 0.0,
            population,
            elevation: None,
            time_zone: "UTC",
        }
    }

    #[test]
    fn parses_cities1000_rows() {
        let row = sample_row(
            "1835848",
            "Seoul",
            "Seoul",
            "KR",
            "11",
            "",
            "PPLC",
            "37.566",
            "126.9784",
            "10349312",
            "38",
            "Asia/Seoul",
        );
        assert_eq!(
            parse_rows(&[row]),
            vec![Place {
                geoname_id: 1_835_848,
                name: "Seoul",
                ascii_name: "Seoul",
                country_code: "KR",
                admin1_code: Some("11"),
                admin2_code: None,
                feature_code: "PPLC",
                latitude: 37.566,
                longitude: 126.9784,
                population: 10_349_312,
                elevation: Some(38),
                time_zone: "Asia/Seoul",
            }]
        );
    }

    #[test]
    fn rejects_malformed_rows() {
        let data: &'static [u8] =
            Box::leak(b"1\ttoo\tshort".to_vec().into_boxed_slice());
        assert!(parse_places(data).is_err());
    }

    #[test]
    fn embeds_cities1000() {
        let places = places().unwrap();
        assert_eq!(places.len(), 172_462);
        let seoul = places
            .iter()
            .find(|place| place.geoname_id == 1_835_848)
            .unwrap();
        assert_eq!(seoul.name, "Seoul");
        assert_eq!(seoul.country_code, "KR");
        assert_eq!(seoul.population, 10_349_312);
        assert_eq!(seoul.latitude, 37.566);
        assert_eq!(seoul.longitude, 126.9784);
        assert_eq!(seoul.time_zone, "Asia/Seoul");
    }

    #[test]
    fn parses_country_weights() {
        let weights = parse_country_weights(r#"{"de": 3, "CN": 0}"#).unwrap();
        assert_eq!(weights.get("DE"), Some(&3.0));
        assert_eq!(weights.get("CN"), Some(&0.0));

        let relaxed = parse_country_weights("{ DE: 3, CN: 0 }").unwrap();
        assert_eq!(relaxed, weights);
    }

    #[test]
    fn rejects_invalid_country_weights() {
        assert!(parse_country_weights("[]").is_err());
        assert!(parse_country_weights(r#"{"DE": -1}"#).is_err());
        assert!(parse_country_weights(r#"{"DE": "3"}"#).is_err());
        assert!(parse_country_weights("{ DE: nope }").is_err());
    }

    #[test]
    fn applies_country_weight_factors() {
        let weights = parse_country_weights(r#"{"DE": 3, "CN": 0}"#).unwrap();
        let germany = test_place(1, "Berlin", "DE", 1000);
        let china = test_place(2, "Beijing", "CN", 1000);
        let france = test_place(3, "Paris", "FR", 1000);

        assert_eq!(place_weight(&germany, &weights, false), 3000.0);
        assert_eq!(place_weight(&china, &weights, false), 0.0);
        assert_eq!(place_weight(&france, &weights, false), 1000.0);
        assert_eq!(place_weight(&germany, &weights, true), 3.0);
    }

    #[test]
    fn excluded_country_is_never_picked() {
        let places = vec![
            test_place(1, "Berlin", "DE", 100),
            test_place(2, "Beijing", "CN", 100),
            test_place(3, "Paris", "FR", 100),
        ];
        let weights = parse_country_weights(r#"{"DE": 3, "CN": 0}"#).unwrap();
        for _ in 0..100 {
            let picked = sample_place(&places, &weights, false).unwrap();
            assert_ne!(picked.country_code, "CN");
        }

        let all_zero =
            parse_country_weights(r#"{"DE": 0, "CN": 0, "FR": 0}"#).unwrap();
        assert!(sample_place(&places, &all_zero, false).is_err());
    }

    #[test]
    fn random_place_uses_embedded_data() {
        let weights = CountryWeights::new();
        let place = random_place(&weights, false).unwrap();
        assert!(!place.name.is_empty());
        assert!(!place.country_code.is_empty());
    }

    #[test]
    fn formats_summary() {
        let mut place = test_place(1_835_848, "Seoul", "KR", 10_349_312);
        place.latitude = 37.566;
        place.longitude = 126.9784;
        place.time_zone = "Asia/Seoul";
        assert_eq!(
            summary(&place),
            "Seoul, KR (population 10349312, 37.566, 126.9784, Asia/Seoul)"
        );
    }

    #[test]
    fn serializes_place_json() {
        let place = test_place(1, "Berlin", "DE", 1000);
        let value = place_json(&place);
        assert_eq!(value["geoname_id"], json!(1));
        assert_eq!(value["name"], json!("Berlin"));
        assert_eq!(value["admin1_code"], Value::Null);
        assert_eq!(value["elevation"], Value::Null);
    }
}
