use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use wasip3::http::types::Method;

use crate::wasi_http::http_request;

#[derive(Debug, Clone, PartialEq)]
pub enum DbValue {
    Null,
    Integer(i64),
    Real(f64),
    Text(String),
    Blob,
}

impl DbValue {
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Integer(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Integer(value) => Some(*value as f64),
            Self::Real(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Text(value) => Some(value),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<DbValue>>,
}

pub async fn execute(
    database_url: &str,
    auth_token: &str,
    sql: &str,
    args: &[i64],
) -> Result<QueryResult> {
    let url = pipeline_url(database_url);
    let args: Vec<Value> = args
        .iter()
        .map(|value| json!({"type": "integer", "value": value.to_string()}))
        .collect();
    let payload = json!({
        "requests": [
            {
                "type": "execute",
                "stmt": {
                    "sql": sql,
                    "args": args,
                    "want_rows": true,
                },
            },
            {"type": "close"},
        ],
    });
    let body = serde_json::to_vec(&payload)?;
    let headers = vec![
        (
            "Authorization".to_string(),
            format!("Bearer {auth_token}").into_bytes(),
        ),
        ("Content-Type".to_string(), b"application/json".to_vec()),
    ];

    let (status, response_body) =
        http_request(Method::Post, &url, headers, Some(body)).await?;
    if !(200..300).contains(&status) {
        bail!(
            "Turso HTTP request failed with status {status}: {}",
            String::from_utf8_lossy(&response_body)
        );
    }
    parse_response(&response_body)
}

fn pipeline_url(database_url: &str) -> String {
    let base = database_url.trim().trim_end_matches('/');
    let base = match base.strip_prefix("libsql://") {
        Some(rest) => format!("https://{rest}"),
        None => base.to_string(),
    };
    if base.ends_with("/v2/pipeline") {
        base
    } else {
        format!("{base}/v2/pipeline")
    }
}

fn parse_response(body: &[u8]) -> Result<QueryResult> {
    let root: Value = serde_json::from_slice(body)
        .context("Turso response is not valid JSON")?;
    let results = root
        .get("results")
        .and_then(Value::as_array)
        .context("Turso response is missing 'results'")?;
    let first = results
        .first()
        .context("Turso response contains no results")?;
    match first.get("type").and_then(Value::as_str) {
        Some("ok") => {}
        Some("error") => {
            let message = first
                .pointer("/error/message")
                .and_then(Value::as_str)
                .unwrap_or("unknown Turso error");
            bail!("Turso query failed: {message}");
        }
        other => bail!("unexpected Turso result type: {other:?}"),
    }

    let result = first
        .pointer("/response/result")
        .context("Turso execute response is missing its result")?;
    let columns = result
        .get("cols")
        .and_then(Value::as_array)
        .map(|cols| {
            cols.iter()
                .map(|column| {
                    column
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string()
                })
                .collect()
        })
        .unwrap_or_default();
    let rows = result
        .get("rows")
        .and_then(Value::as_array)
        .context("Turso execute response is missing 'rows'")?
        .iter()
        .map(parse_row)
        .collect::<Result<Vec<_>>>()?;

    Ok(QueryResult { columns, rows })
}

fn parse_row(row: &Value) -> Result<Vec<DbValue>> {
    row.as_array()
        .context("Turso row is not an array")?
        .iter()
        .map(parse_cell)
        .collect()
}

fn parse_cell(cell: &Value) -> Result<DbValue> {
    let kind = cell
        .get("type")
        .and_then(Value::as_str)
        .context("Hrana value is missing 'type'")?;
    match kind {
        "null" => Ok(DbValue::Null),
        "integer" => {
            let raw = cell
                .get("value")
                .context("Hrana integer is missing 'value'")?;
            let value = match raw {
                Value::String(raw) => {
                    raw.parse::<i64>().with_context(|| {
                        format!("invalid Hrana integer: {raw:?}")
                    })?
                }
                Value::Number(number) => {
                    number.as_i64().context("Hrana integer is not an i64")?
                }
                other => bail!("invalid Hrana integer value: {other}"),
            };
            Ok(DbValue::Integer(value))
        }
        "float" => {
            let value = cell
                .get("value")
                .and_then(Value::as_f64)
                .context("invalid Hrana float")?;
            Ok(DbValue::Real(value))
        }
        "text" => {
            let value = cell
                .get("value")
                .and_then(Value::as_str)
                .context("invalid Hrana text")?;
            Ok(DbValue::Text(value.to_string()))
        }
        "blob" => Ok(DbValue::Blob),
        other => Err(anyhow!("unsupported Hrana value type: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_pipeline_url() {
        assert_eq!(
            pipeline_url("https://geoname-seungjin.turso.io"),
            "https://geoname-seungjin.turso.io/v2/pipeline"
        );
        assert_eq!(
            pipeline_url("libsql://geoname-seungjin.turso.io/"),
            "https://geoname-seungjin.turso.io/v2/pipeline"
        );
        assert_eq!(
            pipeline_url("https://example.com/v2/pipeline"),
            "https://example.com/v2/pipeline"
        );
    }

    #[test]
    fn parses_hrana_execute_response() {
        let body = br#"{
            "results": [
                {
                    "type": "ok",
                    "response": {
                        "type": "execute",
                        "result": {
                            "cols": [
                                {"name": "id"},
                                {"name": "score"},
                                {"name": "name"},
                                {"name": "payload"}
                            ],
                            "rows": [[
                                {"type": "integer", "value": "42"},
                                {"type": "float", "value": 1.5},
                                {"type": "text", "value": "Seoul"},
                                {"type": "null"}
                            ]]
                        }
                    }
                },
                {"type": "ok", "response": {"type": "close"}}
            ]
        }"#;

        let result = parse_response(body).unwrap();
        assert_eq!(result.columns, ["id", "score", "name", "payload"]);
        assert_eq!(
            result.rows,
            vec![vec![
                DbValue::Integer(42),
                DbValue::Real(1.5),
                DbValue::Text("Seoul".to_string()),
                DbValue::Null,
            ]]
        );
    }

    #[test]
    fn reports_hrana_query_errors() {
        let body = br#"{
            "results": [{"type": "error", "error": {"message": "no such table"}}]
        }"#;
        let err = parse_response(body).unwrap_err();
        assert!(err.to_string().contains("no such table"));
    }
}
