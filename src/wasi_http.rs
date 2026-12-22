use anyhow::{anyhow, Context, Result};
use url::Url;
use wasip3::http::client;
use wasip3::http::types::{
    ErrorCode, Headers, Method, Request, Response, Scheme, Trailers,
};
use wasip3::{wit_future, wit_stream};

pub async fn http_request(
    method: Method,
    url: &str,
    headers: Vec<(String, Vec<u8>)>,
    body: Option<Vec<u8>>,
) -> Result<(u16, Vec<u8>)> {
    let parsed =
        Url::parse(url).with_context(|| format!("invalid URL: {url}"))?;
    let scheme = match parsed.scheme() {
        "http" => Scheme::Http,
        "https" => Scheme::Https,
        other => Scheme::Other(other.to_string()),
    };
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("missing host in URL: {url}"))?;
    let authority = match parsed.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    let path_with_query = match parsed.query() {
        Some(query) => format!("{}?{}", parsed.path(), query),
        None => parsed.path().to_string(),
    };

    let request_headers = Headers::new();
    let mut has_content_length = false;
    for (name, value) in &headers {
        if name.eq_ignore_ascii_case("content-length") {
            has_content_length = true;
        }
        request_headers
            .set(name, std::slice::from_ref(value))
            .map_err(|err| anyhow!("failed to set header {name}: {err:?}"))?;
    }
    if !has_content_length {
        if let Some(body) = &body {
            request_headers
                .set("content-length", &[body.len().to_string().into_bytes()])
                .map_err(|err| {
                    anyhow!("failed to set content-length header: {err:?}")
                })?;
        }
    }

    let (mut body_tx, body_rx) = wit_stream::new::<u8>();
    let (_trailers_tx, trailers_rx) =
        wit_future::new::<Result<Option<Trailers>, ErrorCode>>(|| Ok(None));
    let (request, _sent) = Request::new(
        request_headers,
        body.as_ref().map(|_| body_rx),
        trailers_rx,
        None,
    );
    request
        .set_method(&method)
        .map_err(|()| anyhow!("failed to set request method"))?;
    request
        .set_scheme(Some(&scheme))
        .map_err(|()| anyhow!("failed to set request scheme"))?;
    request
        .set_authority(Some(&authority))
        .map_err(|()| anyhow!("failed to set request authority"))?;
    request
        .set_path_with_query(Some(&path_with_query))
        .map_err(|()| anyhow!("failed to set request path"))?;

    if let Some(body) = body {
        wasip3::spawn_local(async move {
            let remaining = body_tx.write_all(body).await;
            if !remaining.is_empty() {
                eprintln!(
                    "place-random: request body not fully written ({} bytes left)",
                    remaining.len()
                );
            }
        });
    } else {
        drop(body_tx);
    }

    let response = client::send(request)
        .await
        .map_err(|err| anyhow!("HTTP transport error: {err:?}"))?;
    let status = response.get_status_code();
    let response_body = read_body(response).await?;
    Ok((status, response_body))
}

async fn read_body(response: Response) -> Result<Vec<u8>> {
    let (_result_tx, result_rx) =
        wit_future::new::<Result<(), ErrorCode>>(|| Ok(()));
    let (reader, _trailers) = Response::consume_body(response, result_rx);
    Ok(reader.collect().await)
}
