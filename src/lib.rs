#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

use std::collections::HashMap;
use std::sync::OnceLock;

use anyhow::{bail, Context, Result};
use rand::distr::weighted::WeightedIndex;
use rand::distr::Distribution;
use rand::Rng;
use serde_json::{json, Value};

const CITIES_ZLIB: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/cities1000.tsv.zlib"));

static PLACES: OnceLock<PlaceStore> = OnceLock::new();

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

struct CountryPlaces {
    code: &'static str,
    place_indices: Vec<usize>,
}

struct PlaceStore {
    places: Vec<Place>,
    countries: Vec<CountryPlaces>,
}

impl PlaceStore {
    fn new(places: Vec<Place>) -> Self {
        let countries = group_countries(&places);
        Self { places, countries }
    }
}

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

fn group_countries(places: &[Place]) -> Vec<CountryPlaces> {
    let mut grouped: HashMap<&'static str, Vec<usize>> = HashMap::new();
    for (index, place) in places.iter().enumerate() {
        grouped.entry(place.country_code).or_default().push(index);
    }
    let mut countries: Vec<CountryPlaces> = grouped
        .into_iter()
        .map(|(code, place_indices)| CountryPlaces {
            code,
            place_indices,
        })
        .collect();
    countries.sort_by_key(|country| country.code);
    countries
}

fn place_store() -> Result<&'static PlaceStore> {
    if let Some(store) = PLACES.get() {
        return Ok(store);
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
    let _ = PLACES.set(PlaceStore::new(parsed));
    PLACES.get().context("place cache is unavailable")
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

fn country_weight(code: &str, country_weights: &CountryWeights) -> f64 {
    country_weights.get(code).copied().unwrap_or(1.0)
}

fn place_weight(place: &Place, uniform: bool) -> f64 {
    if uniform {
        1.0
    } else {
        place.population.max(1) as f64
    }
}

fn sample_country<'a, R: Rng + ?Sized>(
    countries: &'a [CountryPlaces],
    country_weights: &CountryWeights,
    rng: &mut R,
) -> Result<&'a CountryPlaces> {
    let weights: Vec<f64> = countries
        .iter()
        .map(|country| country_weight(country.code, country_weights))
        .collect();
    let distribution = WeightedIndex::new(weights).context(
        "failed to build weighted country distribution (are all country weights zero?)",
    )?;
    let index = distribution.sample(rng);
    countries
        .get(index)
        .context("weighted country distribution returned an invalid index")
}

fn sample_place_in_country<'a, R: Rng + ?Sized>(
    places: &'a [Place],
    country: &CountryPlaces,
    uniform: bool,
    rng: &mut R,
) -> Result<&'a Place> {
    let weights: Vec<f64> = country
        .place_indices
        .iter()
        .map(|&index| {
            places
                .get(index)
                .map(|place| place_weight(place, uniform))
                .with_context(|| {
                    format!("place index {index} is out of bounds")
                })
        })
        .collect::<Result<_>>()?;
    let distribution = WeightedIndex::new(weights)
        .context("failed to build weighted place distribution")?;
    let index = distribution.sample(rng);
    let place_index = *country
        .place_indices
        .get(index)
        .context("weighted place distribution returned an invalid index")?;
    places
        .get(place_index)
        .context("place index is out of bounds")
}

fn sample_place_with_rng<'a, R: Rng + ?Sized>(
    places: &'a [Place],
    countries: &[CountryPlaces],
    country_weights: &CountryWeights,
    uniform: bool,
    rng: &mut R,
) -> Result<&'a Place> {
    let country = sample_country(countries, country_weights, rng)?;
    sample_place_in_country(places, country, uniform, rng)
}

fn random_place(
    country_weights: &CountryWeights,
    uniform: bool,
) -> Result<Place> {
    let store = place_store()?;
    let mut rng = rand::rng();
    sample_place_with_rng(
        &store.places,
        &store.countries,
        country_weights,
        uniform,
        &mut rng,
    )
    .copied()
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ResponseFormat {
    Json,
    Text,
}

#[derive(Debug, PartialEq)]
struct QueryParams {
    uniform: bool,
    format: ResponseFormat,
    country_weights: Option<CountryWeights>,
}

fn parse_query(query: &str) -> Result<QueryParams, String> {
    let mut uniform = false;
    let mut format = ResponseFormat::Json;
    let mut country_weights: Option<CountryWeights> = None;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (raw_name, raw_value) = match pair.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (pair, None),
        };
        let name = percent_decode(raw_name)?;
        let value = match raw_value {
            Some(value) => Some(percent_decode(value)?),
            None => None,
        };
        match name.as_str() {
            "uniform" => {
                uniform = match value.as_deref() {
                    None => true,
                    Some(value) => match value.to_ascii_lowercase().as_str() {
                        "1" | "true" | "yes" | "on" => true,
                        "0" | "false" | "no" | "off" => false,
                        _ => {
                            return Err(format!(
                                "invalid value for uniform: {value}"
                            ));
                        }
                    },
                };
            }
            "format" => {
                let value = value
                    .ok_or_else(|| "format requires a value".to_string())?;
                format = match value.to_ascii_lowercase().as_str() {
                    "json" => ResponseFormat::Json,
                    "text" | "txt" => ResponseFormat::Text,
                    _ => {
                        return Err(format!(
                            "invalid format: {value} (expected json or text)"
                        ));
                    }
                };
            }
            "weights" | "country-weights" => {
                if country_weights.is_some() {
                    return Err("country weights may only be specified once"
                        .to_string());
                }
                let raw = value
                    .ok_or_else(|| format!("{name} requires a JSON value"))?;
                let parsed = parse_country_weights(&raw)
                    .map_err(|err| format!("{err:#}"))?;
                country_weights = Some(parsed);
            }
            other => {
                return Err(format!("unknown query parameter: {other}"));
            }
        }
    }
    Ok(QueryParams {
        uniform,
        format,
        country_weights,
    })
}

fn percent_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                output.push(b' ');
                index += 1;
            }
            b'%' => {
                let high = bytes
                    .get(index + 1)
                    .copied()
                    .and_then(hex_value)
                    .ok_or_else(|| {
                        "invalid percent-encoding in query".to_string()
                    })?;
                let low = bytes
                    .get(index + 2)
                    .copied()
                    .and_then(hex_value)
                    .ok_or_else(|| {
                        "invalid percent-encoding in query".to_string()
                    })?;
                output.push(high * 16 + low);
                index += 3;
            }
            byte => {
                output.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(output)
        .map_err(|_| "query contains invalid UTF-8".to_string())
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn error_json(message: &str) -> String {
    let value = json!({ "error": message });
    let text = serde_json::to_string(&value)
        .unwrap_or_else(|_| r#"{"error":"internal error"}"#.to_string());
    format!("{text}\n")
}

#[cfg(target_arch = "wasm32")]
mod wasm_guest {
    use wasip3::cli;

    use crate::{
        error_json, parse_country_weights, parse_query, place_json,
        random_place, summary, CountryWeights, ResponseFormat,
    };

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

    impl exports::wasi::http::handler::Guest for Component {
        async fn handle(
            request: wasi::http::types::Request,
        ) -> Result<wasi::http::types::Response, wasi::http::types::ErrorCode>
        {
            use wasi::http::types::Method;

            let is_head = matches!(request.get_method(), Method::Head);
            if !is_head && !matches!(request.get_method(), Method::Get) {
                return http_response(
                    405,
                    "application/json; charset=utf-8",
                    error_json("method not allowed"),
                    false,
                    &[("allow", "GET, HEAD")],
                );
            }

            let path_with_query =
                request.get_path_with_query().unwrap_or_default();
            let (path, query) = match path_with_query.split_once('?') {
                Some((path, query)) => (path, query),
                None => (path_with_query.as_str(), ""),
            };
            if path != "/" && path != "/random" {
                return http_response(
                    404,
                    "application/json; charset=utf-8",
                    error_json(&format!("unknown path: {path}")),
                    is_head,
                    &[],
                );
            }

            let params = match parse_query(query) {
                Ok(params) => params,
                Err(err) => {
                    return http_response(
                        400,
                        "application/json; charset=utf-8",
                        error_json(&err),
                        is_head,
                        &[],
                    );
                }
            };
            let weights =
                params.country_weights.unwrap_or_else(CountryWeights::new);
            let place = match random_place(&weights, params.uniform) {
                Ok(place) => place,
                Err(err) => {
                    return http_response(
                        500,
                        "application/json; charset=utf-8",
                        error_json(&format!("{err:#}")),
                        is_head,
                        &[],
                    );
                }
            };
            let (content_type, body) = match params.format {
                ResponseFormat::Json => {
                    let value = place_json(&place);
                    match serde_json::to_string_pretty(&value) {
                        Ok(text) => (
                            "application/json; charset=utf-8",
                            format!("{text}\n"),
                        ),
                        Err(err) => {
                            return http_response(
                                500,
                                "application/json; charset=utf-8",
                                error_json(&format!(
                                    "failed to encode JSON: {err}"
                                )),
                                is_head,
                                &[],
                            );
                        }
                    }
                }
                ResponseFormat::Text => (
                    "text/plain; charset=utf-8",
                    format!("{}\n", summary(&place)),
                ),
            };
            http_response(200, content_type, body, is_head, &[])
        }
    }

    fn http_response(
        status: u16,
        content_type: &str,
        body: String,
        head_only: bool,
        extra_headers: &[(&str, &str)],
    ) -> Result<wasi::http::types::Response, wasi::http::types::ErrorCode> {
        let internal_error = || {
            wasi::http::types::ErrorCode::InternalError(Some(
                "failed to build response".to_string(),
            ))
        };
        let headers = wasi::http::types::Fields::new();
        headers
            .append("content-type", content_type.as_bytes())
            .map_err(|_| internal_error())?;
        headers
            .append("cache-control", b"no-store")
            .map_err(|_| internal_error())?;
        let content_length = body.len().to_string();
        headers
            .append("content-length", content_length.as_bytes())
            .map_err(|_| internal_error())?;
        for (name, value) in extra_headers {
            headers
                .append(name, value.as_bytes())
                .map_err(|_| internal_error())?;
        }
        let (mut body_writer, body_reader) = wasip3::wit_stream::new::<u8>();
        let (trailers_writer, trailers_reader) = wit_future::new(|| Ok(None));
        let (response, _transmission) = wasi::http::types::Response::new(
            headers,
            Some(body_reader),
            trailers_reader,
        );
        drop(trailers_writer);
        response
            .set_status_code(status)
            .map_err(|()| internal_error())?;
        if head_only || body.is_empty() {
            drop(body_writer);
        } else {
            wit_bindgen::spawn_local(async move {
                let _ = body_writer.write_all(body.into_bytes()).await;
            });
        }
        Ok(response)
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
                               e.g. '{"DE": 3, "CN": 0}'. A country is
                               picked first by this factor; unlisted
                               countries use 1, and 0 excludes it.
    --weights <JSON>           Alias for --country-weights.
    --uniform                  Weight places within the selected country
                               equally instead of by population.
    --json                     Print the place as pretty-printed JSON.
    -h, --help                 Show this help.
    -V, --version              Show the version.

A country is selected first using its country weight factor, then a place
within that country is selected weighted by population (minimum 1), or
equally with --uniform.

A country weights object may also be passed as a positional argument:
    place-random '{"DE": 3, "CN": 0}'
"#;
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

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
        let store = place_store().unwrap();
        let places = &store.places;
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
    fn country_weights_apply_to_country_selection_only() {
        let weights = parse_country_weights(r#"{"DE": 3, "CN": 0}"#).unwrap();
        let germany = test_place(1, "Berlin", "DE", 1000);

        assert_eq!(country_weight("DE", &weights), 3.0);
        assert_eq!(country_weight("CN", &weights), 0.0);
        assert_eq!(country_weight("FR", &weights), 1.0);
        assert_eq!(place_weight(&germany, false), 1000.0);
        assert_eq!(place_weight(&germany, true), 1.0);
    }

    #[test]
    fn selects_country_before_city() {
        let places = vec![
            test_place(1, "Megacity", "AA", 1_000_000),
            test_place(2, "Tinyville", "BB", 1),
        ];
        let countries = group_countries(&places);
        let weights = CountryWeights::new();
        let mut rng = StdRng::seed_from_u64(7);
        let mut country_a = 0;
        for _ in 0..10_000 {
            let picked = sample_place_with_rng(
                &places, &countries, &weights, false, &mut rng,
            )
            .unwrap();
            if picked.country_code == "AA" {
                country_a += 1;
            }
        }
        assert!(
            (4_500..=5_500).contains(&country_a),
            "countries were not selected with equal weight: AA={country_a}"
        );
    }

    #[test]
    fn country_weight_factors_control_country_probability() {
        let places =
            vec![test_place(1, "A", "AA", 100), test_place(2, "B", "BB", 100)];
        let countries = group_countries(&places);
        let weights = parse_country_weights(r#"{"AA": 3}"#).unwrap();
        let mut rng = StdRng::seed_from_u64(17);
        let mut country_a = 0;
        for _ in 0..10_000 {
            let picked = sample_place_with_rng(
                &places, &countries, &weights, false, &mut rng,
            )
            .unwrap();
            if picked.country_code == "AA" {
                country_a += 1;
            }
        }
        assert!(
            (7_200..=7_800).contains(&country_a),
            "AA should be picked about 75% of the time: {country_a}"
        );
    }

    #[test]
    fn cities_are_weighted_within_selected_country() {
        let places = vec![
            test_place(1, "Big", "AA", 900),
            test_place(2, "Small", "AA", 100),
            test_place(3, "Other", "BB", 100_000),
        ];
        let countries = group_countries(&places);
        let weights = parse_country_weights(r#"{"BB": 0}"#).unwrap();
        let mut rng = StdRng::seed_from_u64(11);
        let mut big = 0;
        for _ in 0..10_000 {
            let picked = sample_place_with_rng(
                &places, &countries, &weights, false, &mut rng,
            )
            .unwrap();
            assert_eq!(picked.country_code, "AA");
            if picked.geoname_id == 1 {
                big += 1;
            }
        }
        assert!(
            (8_700..=9_300).contains(&big),
            "big city should dominate within AA: {big}"
        );
    }

    #[test]
    fn uniform_weights_places_equally_within_country() {
        let places = vec![
            test_place(1, "Big", "AA", 900),
            test_place(2, "Small", "AA", 100),
        ];
        let countries = group_countries(&places);
        let weights = CountryWeights::new();
        let mut rng = StdRng::seed_from_u64(13);
        let mut big = 0;
        for _ in 0..10_000 {
            let picked = sample_place_with_rng(
                &places, &countries, &weights, true, &mut rng,
            )
            .unwrap();
            if picked.geoname_id == 1 {
                big += 1;
            }
        }
        assert!(
            (4_500..=5_500).contains(&big),
            "places should be uniform within the country: {big}"
        );
    }

    #[test]
    fn excluded_country_is_never_picked() {
        let places = vec![
            test_place(1, "Berlin", "DE", 100),
            test_place(2, "Beijing", "CN", 100),
            test_place(3, "Paris", "FR", 100),
        ];
        let countries = group_countries(&places);
        let weights = parse_country_weights(r#"{"DE": 3, "CN": 0}"#).unwrap();
        let mut rng = StdRng::seed_from_u64(19);
        for _ in 0..100 {
            let picked = sample_place_with_rng(
                &places, &countries, &weights, false, &mut rng,
            )
            .unwrap();
            assert_ne!(picked.country_code, "CN");
        }

        let all_zero =
            parse_country_weights(r#"{"DE": 0, "CN": 0, "FR": 0}"#).unwrap();
        assert!(sample_place_with_rng(
            &places, &countries, &all_zero, false, &mut rng,
        )
        .is_err());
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

    #[test]
    fn parses_query_parameters() {
        let params = parse_query("").unwrap();
        assert!(!params.uniform);
        assert_eq!(params.format, ResponseFormat::Json);
        assert!(params.country_weights.is_none());

        let params = parse_query(
            "uniform=true&format=text&weights=%7B%22DE%22%3A3%2C%22CN%22%3A0%7D",
        )
        .unwrap();
        assert!(params.uniform);
        assert_eq!(params.format, ResponseFormat::Text);
        let weights = params.country_weights.unwrap();
        assert_eq!(weights.get("DE"), Some(&3.0));
        assert_eq!(weights.get("CN"), Some(&0.0));

        let params = parse_query("uniform&country-weights={DE:2}").unwrap();
        assert!(params.uniform);
        assert_eq!(params.country_weights.unwrap().get("DE"), Some(&2.0));
    }

    #[test]
    fn rejects_invalid_query_parameters() {
        assert!(parse_query("nope=1").is_err());
        assert!(parse_query("uniform=maybe").is_err());
        assert!(parse_query("format=xml").is_err());
        assert!(parse_query(
            "weights=%7B%22DE%22%3A3%7D&weights=%7B%22FR%22%3A1%7D"
        )
        .is_err());
        assert!(parse_query("weights=%ZZ").is_err());
    }

    #[test]
    fn decodes_percent_encoding() {
        assert_eq!(percent_decode("hello+world").unwrap(), "hello world");
        assert_eq!(
            percent_decode("%7B%22DE%22%3A3%7D").unwrap(),
            r#"{"DE":3}"#
        );
        assert!(percent_decode("%").is_err());
        assert!(percent_decode("%2").is_err());
    }

    #[test]
    fn formats_error_json() {
        assert_eq!(error_json("bad request"), "{\"error\":\"bad request\"}\n");
    }
}
