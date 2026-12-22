#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

mod turso;
mod wasi_http;

use std::env;
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{bail, Context, Result};
use rand::distr::weighted::WeightedIndex;
use rand::prelude::*;
use serde_json::{json, Map, Value};

use crate::turso::DbValue;
use crate::wasi_http::http_request;

const DEFAULT_DATABASE_URL: &str = "https://geoname-seungjin.turso.io";
const DEFAULT_WEIGHT_URL: &str = "https://raw.githubusercontent.com/seungjin/lachuoi/refs/heads/main/assets/random-place-wegith.hjson";
const DEFAULT_BASE_POPULATION: i64 = 49999;

const CITY_SELECT: &str = "SELECT geonameid, alternatenames, asciiname, country, elevation, fclass, latitude, longitude, moddate, name, population, timezone FROM cities15000 WHERE geonameid = ?";
const CANDIDATE_SELECT: &str =
    "SELECT geonameid, population, country, asciiname FROM cities15000 WHERE population >= ?";

type CityPoints = Vec<(i64, f64)>;
type SharedCityPoints = Arc<CityPoints>;

static CITY_POINTS_CACHE: OnceLock<Mutex<Option<SharedCityPoints>>> =
    OnceLock::new();

#[derive(Debug, Clone, PartialEq)]
struct City {
    geonameid: i64,
    alternatenames: String,
    asciiname: String,
    country: String,
    elevation: Option<i64>,
    fclass: String,
    latitude: f64,
    longitude: f64,
    moddate: String,
    name: String,
    population: i64,
    timezone: String,
}

fn city_json(city: &City) -> Value {
    json!({
        "geonameid": city.geonameid,
        "alternatenames": &city.alternatenames,
        "asciiname": &city.asciiname,
        "country": &city.country,
        "elevation": city.elevation,
        "fclass": &city.fclass,
        "latitude": city.latitude,
        "longitude": city.longitude,
        "moddate": &city.moddate,
        "name": &city.name,
        "population": city.population,
        "timezone": &city.timezone,
    })
}

async fn random_place() -> Result<City> {
    let database_url = database_url();
    let auth_token = auth_token()?;

    let points = match cached_city_points() {
        Some(points) => points,
        None => {
            let factors = load_weighted_factors().await?;
            let points =
                fetch_city_points(&database_url, &auth_token, &factors).await?;
            store_city_points(points)
        }
    };

    if points.is_empty() {
        bail!("no weighted cities available");
    }

    let distribution =
        WeightedIndex::new(points.iter().map(|(_, weight)| *weight))
            .context("city weights are invalid")?;
    let index = distribution.sample(&mut rand::rng());
    let geonameid = points[index].0;

    let result =
        turso::execute(&database_url, &auth_token, CITY_SELECT, &[geonameid])
            .await?;
    let row = result
        .rows
        .first()
        .with_context(|| format!("city {geonameid} was not found"))?;
    city_from_row(&result.columns, row)
}

fn database_url() -> String {
    env::var("TURSO_DATABASE_URL")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_DATABASE_URL.to_string())
}

fn auth_token() -> Result<String> {
    let token =
        env::var("TURSO_AUTH_TOKEN").context("TURSO_AUTH_TOKEN must be set")?;
    let token = token.trim().to_string();
    if token.is_empty() {
        bail!("TURSO_AUTH_TOKEN must not be empty");
    }
    Ok(token)
}

async fn load_weighted_factors() -> Result<Value> {
    if let Ok(hjson) = env::var("WEIGHT_HJSON") {
        return serde_hjson::from_str(&hjson)
            .context("failed to parse WEIGHT_HJSON");
    }

    let url = env::var("WEIGHT_URL")
        .unwrap_or_else(|_| DEFAULT_WEIGHT_URL.to_string());
    let (status, body) =
        http_request(wasip3::http::types::Method::Get, &url, vec![], None)
            .await?;
    if !(200..300).contains(&status) {
        bail!(
            "weight URL {url} returned HTTP {status}: {}",
            String::from_utf8_lossy(&body)
        );
    }
    let text =
        String::from_utf8(body).context("weight HJSON is not valid UTF-8")?;
    serde_hjson::from_str(&text).context("failed to parse weight HJSON")
}

struct CandidateCity {
    geonameid: i64,
    population: f64,
    country: String,
    asciiname: String,
}

async fn fetch_city_points(
    database_url: &str,
    auth_token: &str,
    factors: &Value,
) -> Result<Vec<(i64, f64)>> {
    let base_population = factors
        .get("base_population")
        .and_then(Value::as_i64)
        .unwrap_or(DEFAULT_BASE_POPULATION);
    let result = turso::execute(
        database_url,
        auth_token,
        CANDIDATE_SELECT,
        &[base_population],
    )
    .await?;

    let rows = result
        .rows
        .into_iter()
        .map(|row| {
            let geonameid = row
                .first()
                .and_then(DbValue::as_i64)
                .context("candidate row is missing geonameid")?;
            let population = row
                .get(1)
                .and_then(DbValue::as_i64)
                .context("candidate row is missing population")?;
            let country = row
                .get(2)
                .and_then(DbValue::as_str)
                .context("candidate row is missing country")?
                .to_string();
            let asciiname = row
                .get(3)
                .and_then(DbValue::as_str)
                .context("candidate row is missing asciiname")?
                .to_string();
            Ok(CandidateCity {
                geonameid,
                population: population as f64,
                country,
                asciiname,
            })
        })
        .collect::<Result<Vec<_>>>()?;

    build_weighted_candidates(
        &rows,
        factors.get("country").and_then(Value::as_object),
        factors.get("city").and_then(Value::as_object),
    )
}

fn build_weighted_candidates(
    rows: &[CandidateCity],
    weighted_countries: Option<&Map<String, Value>>,
    weighted_cities: Option<&Map<String, Value>>,
) -> Result<Vec<(i64, f64)>> {
    let mut points = Vec::new();
    for row in rows {
        if let Some(countries) = weighted_countries {
            if let Some(factor) = countries.get(&row.country) {
                let factor = factor.as_f64().with_context(|| {
                    format!(
                        "country weight for {} is not a number",
                        row.country
                    )
                })?;
                points.push((row.geonameid, row.population * factor));
            }
        } else {
            points.push((row.geonameid, row.population));
        }

        if let Some(cities) = weighted_cities {
            if let Some(factor) = cities.get(&row.asciiname) {
                let factor = factor.as_f64().with_context(|| {
                    format!("city weight for {} is not a number", row.asciiname)
                })?;
                points.push((row.geonameid, row.population * factor));
            }
        } else {
            points.push((row.geonameid, row.population));
        }
    }
    Ok(points)
}

fn city_from_row(columns: &[String], row: &[DbValue]) -> Result<City> {
    Ok(City {
        geonameid: db_i64(columns, row, "geonameid")?,
        alternatenames: db_text(columns, row, "alternatenames")?,
        asciiname: db_text(columns, row, "asciiname")?,
        country: db_text(columns, row, "country")?,
        elevation: db_optional_i64(columns, row, "elevation")?,
        fclass: db_text(columns, row, "fclass")?,
        latitude: db_f64(columns, row, "latitude")?,
        longitude: db_f64(columns, row, "longitude")?,
        moddate: db_text(columns, row, "moddate")?,
        name: db_text(columns, row, "name")?,
        population: db_i64(columns, row, "population")?,
        timezone: db_text(columns, row, "timezone")?,
    })
}

fn column<'a>(
    columns: &[String],
    row: &'a [DbValue],
    name: &str,
) -> Result<&'a DbValue> {
    let index = columns
        .iter()
        .position(|column| column == name)
        .with_context(|| format!("query result is missing column {name}"))?;
    row.get(index)
        .with_context(|| format!("query row is missing column {name}"))
}

fn db_i64(columns: &[String], row: &[DbValue], name: &str) -> Result<i64> {
    column(columns, row, name)?
        .as_i64()
        .with_context(|| format!("column {name} is not an integer"))
}

fn db_optional_i64(
    columns: &[String],
    row: &[DbValue],
    name: &str,
) -> Result<Option<i64>> {
    match column(columns, row, name)? {
        DbValue::Null => Ok(None),
        value => value
            .as_i64()
            .map(Some)
            .with_context(|| format!("column {name} is not an integer")),
    }
}

fn db_f64(columns: &[String], row: &[DbValue], name: &str) -> Result<f64> {
    column(columns, row, name)?
        .as_f64()
        .with_context(|| format!("column {name} is not a number"))
}

fn db_text(columns: &[String], row: &[DbValue], name: &str) -> Result<String> {
    match column(columns, row, name)? {
        DbValue::Text(value) => Ok(value.clone()),
        DbValue::Null => Ok(String::new()),
        _ => bail!("column {name} is not text"),
    }
}

fn cache() -> &'static Mutex<Option<SharedCityPoints>> {
    CITY_POINTS_CACHE.get_or_init(|| Mutex::new(None))
}

fn cached_city_points() -> Option<SharedCityPoints> {
    cache()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone()
}

fn store_city_points(points: CityPoints) -> SharedCityPoints {
    let points = Arc::new(points);
    *cache().lock().unwrap_or_else(|err| err.into_inner()) =
        Some(Arc::clone(&points));
    points
}

#[cfg(target_arch = "wasm32")]
mod wasm_guest {
    use wasip3::cli;

    use crate::random_place;

    wit_bindgen::generate!({ world: "place-random", path: "wit", generate_all });

    struct Component;

    impl exports::lachuoi::place_random::place::Guest for Component {
        async fn get_random_place() -> Result<
            exports::lachuoi::place_random::place::City,
            exports::lachuoi::place_random::place::Error,
        > {
            let city = random_place().await.map_err(|err| {
                exports::lachuoi::place_random::place::Error::Failed(format!(
                    "{err:#}"
                ))
            })?;
            Ok(exports::lachuoi::place_random::place::City {
                geonameid: city.geonameid,
                alternatenames: city.alternatenames,
                asciiname: city.asciiname,
                country: city.country,
                elevation: city.elevation,
                fclass: city.fclass,
                latitude: city.latitude,
                longitude: city.longitude,
                moddate: city.moddate,
                name: city.name,
                population: city.population,
                timezone: city.timezone,
            })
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

    async fn run_cli() -> Result<(), String> {
        let args: Vec<String> = cli::environment::get_arguments()
            .into_iter()
            .skip(1)
            .collect();
        let mut json_output = false;
        for arg in args {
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
                other => {
                    return Err(format!("unknown argument: {other}\n\n{HELP}"));
                }
            }
        }

        let city = random_place().await.map_err(|err| format!("{err:#}"))?;
        if json_output {
            let value = crate::city_json(&city);
            let text = serde_json::to_string_pretty(&value)
                .map_err(|err| format!("failed to encode JSON: {err}"))?;
            stdout(&format!("{text}\n")).await?;
        } else {
            stdout(&format!(
                "{} ({}) - population {}, {:.3}, {:.3}\n",
                city.name,
                city.country,
                city.population,
                city.latitude,
                city.longitude
            ))
            .await?;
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

    const HELP: &str =
        "place-random — pick a weighted random city from GeoNames

USAGE:
    place-random [--json]

OPTIONS:
    --json       Print the city as pretty-printed JSON
    -h, --help   Show this help
    -V, --version
";
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(
        geonameid: i64,
        population: f64,
        country: &str,
        asciiname: &str,
    ) -> CandidateCity {
        CandidateCity {
            geonameid,
            population,
            country: country.to_string(),
            asciiname: asciiname.to_string(),
        }
    }

    #[test]
    fn weights_country_and_city_independently() {
        let rows = vec![
            candidate(1, 100.0, "KR", "Seoul"),
            candidate(2, 200.0, "TH", "Bangkok"),
            candidate(3, 300.0, "US", "New York"),
        ];
        let country = json!({"KR": 0.5, "TH": 0.25});
        let city = json!({"Bangkok": 0.75});

        let points = build_weighted_candidates(
            &rows,
            country.as_object(),
            city.as_object(),
        )
        .unwrap();

        assert_eq!(points, vec![(1, 50.0), (2, 50.0), (2, 150.0)]);
    }

    #[test]
    fn missing_weight_maps_append_unweighted() {
        let rows = vec![candidate(1, 100.0, "KR", "Seoul")];

        let points = build_weighted_candidates(&rows, None, None).unwrap();

        assert_eq!(points, vec![(1, 100.0), (1, 100.0)]);
    }

    #[test]
    fn zero_country_weight_excludes_city() {
        let rows = vec![
            candidate(1, 100.0, "CN", "Beijing"),
            candidate(2, 100.0, "KR", "Seoul"),
        ];
        let country = json!({"CN": 0, "KR": 1});
        let city = json!({});

        let points = build_weighted_candidates(
            &rows,
            country.as_object(),
            city.as_object(),
        )
        .unwrap();

        assert_eq!(points, vec![(1, 0.0), (2, 100.0)]);
    }

    #[test]
    fn builds_city_from_named_columns() {
        let columns: Vec<String> = [
            "geonameid",
            "alternatenames",
            "asciiname",
            "country",
            "elevation",
            "fclass",
            "latitude",
            "longitude",
            "moddate",
            "name",
            "population",
            "timezone",
        ]
        .into_iter()
        .map(str::to_string)
        .collect();
        let row = vec![
            DbValue::Integer(1835848),
            DbValue::Text("Seoul,Soul".to_string()),
            DbValue::Text("Seoul".to_string()),
            DbValue::Text("KR".to_string()),
            DbValue::Null,
            DbValue::Text("P".to_string()),
            DbValue::Real(37.566),
            DbValue::Real(126.9784),
            DbValue::Text("2024-08-16".to_string()),
            DbValue::Text("Seoul".to_string()),
            DbValue::Integer(10_349_312),
            DbValue::Text("Asia/Seoul".to_string()),
        ];

        let city = city_from_row(&columns, &row).unwrap();
        assert_eq!(city.geonameid, 1835848);
        assert_eq!(city.name, "Seoul");
        assert_eq!(city.elevation, None);
        assert_eq!(city.latitude, 37.566);
        assert_eq!(
            city_json(&city)["timezone"],
            Value::String("Asia/Seoul".to_string())
        );
    }
}
