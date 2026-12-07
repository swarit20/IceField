use super::transport::Transport as Client;
use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use reqwest::{header::*, Method, Response, Url};
use serde::Serialize;
use std::time::Duration;

#[derive(Default, Clone)]
pub struct Session {
    pub cookie: Option<HeaderValue>,
    pub referer: Option<HeaderValue>,
    pub agent: Option<HeaderValue>,
}
#[derive(Clone, Serialize)]
pub struct Probe {
    pub length: Option<i64>,
    pub mime: Option<String>,
    pub name: String,
    #[serde(skip)]
    pub header_filename: bool,
    pub ranges: bool,
    pub etag: Option<String>,
    pub modified: Option<String>,
    pub repr_sha256: Option<String>,
    pub open_ended: bool,
}
impl Probe {
    pub fn validator(&self) -> Option<&str> {
        self.etag
            .as_deref()
            .filter(|s| !s.starts_with("W/"))
            .or(self.modified.as_deref())
    }
}
pub fn client() -> Result<Client> {
    Client::new("", Vec::new())
}
pub fn parse_url(raw: &str) -> Result<Url> {
    let url = Url::parse(raw).context("Invalid download URL")?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none(),
        "Use an HTTP(S) download URL without embedded credentials"
    );
    Ok(url)
}
#[derive(Clone, Copy, PartialEq)]
pub enum ByteRange {
    Span(i64, i64),
    From(i64),
}
pub(crate) fn same_site_redirect(original: &Url, next: &Url) -> bool {
    if original.origin() == next.origin() {
        return true;
    }
    if original.scheme() != "https" || next.scheme() != "https" {
        return false;
    }
    let (Some(a), Some(b)) = (original.host_str(), next.host_str()) else {
        return false;
    };
    let a = a.trim_end_matches('.').to_ascii_lowercase();
    let b = b.trim_end_matches('.').to_ascii_lowercase();
    if a == b || a.ends_with(&format!(".{b}")) || b.ends_with(&format!(".{a}")) {
        return true;
    }
    let pa: Vec<&str> = a.split('.').collect();
    let pb: Vec<&str> = b.split('.').collect();
    if pa.len() >= 2 && pb.len() >= 2 {
        let base_a = format!("{}.{}", pa[pa.len() - 2], pa[pa.len() - 1]);
        let base_b = format!("{}.{}", pb[pb.len() - 2], pb[pb.len() - 1]);
        if base_a == base_b
            && !matches!(
                (pa[pa.len() - 2], pa[pa.len() - 1].len()),
                ("co" | "com" | "org" | "net" | "gov" | "edu", 2)
            )
        {
            return true;
        }
    }
    false
}
pub async fn request(
    client: &Client,
    method: Method,
    original: &Url,
    session: &Session,
    range: Option<ByteRange>,
    validator: Option<&str>,
) -> Result<Response> {
    let mut url = original.clone();
    let mut forward_cookies = true;
    for _ in 0..10 {
        let mut req = client
            .builder(method.clone(), url.clone())
            .header(ACCEPT_ENCODING, "identity");
        if method == Method::GET && range == Some(ByteRange::Span(0, 1)) {
            req = req.header("want-repr-digest", "sha-256=10");
        }
        if let Some(v) = &session.agent {
            req = req.header(USER_AGENT, v);
        }
        if let Some(v) = &session.referer {
            req = req.header(REFERER, v);
        }
        if forward_cookies {
            if let Some(v) = &session.cookie {
                req = req.header(COOKIE, v);
            }
        }
        if let Some(range) = range {
            let value = match range {
                ByteRange::Span(start, end) => format!("bytes={}-{}", start, end - 1),
                ByteRange::From(start) => format!("bytes={start}-"),
            };
            req = req.header(RANGE, value);
            if let Some(v) = validator {
                req = req.header(IF_RANGE, v)
            }
        }
        let resp = client.send(req.build()?).await?;
        if !resp.status().is_redirection() {
            if range == Some(ByteRange::Span(0, 1)) && resp.status().is_success() {
                client.record_probe(original, &url);
            }
            return Ok(resp);
        }
        let next = url.join(text(resp.headers(), LOCATION).context("Redirect has no Location")?)?;
        ensure!(
            matches!(next.scheme(), "http" | "https")
                && next.username().is_empty()
                && next.password().is_none(),
            "Unsupported redirect"
        );
        ensure!(
            !(url.scheme() == "https" && next.scheme() == "http"),
            "Insecure redirect"
        );
        forward_cookies &= same_site_redirect(original, &next);
        url = next;
    }
    bail!("Too many HTTP redirects")
}
fn text(h: &HeaderMap, k: HeaderName) -> Option<&str> {
    h.get(k)?.to_str().ok()
}
pub fn range_bounds(resp: &Response) -> Result<(i64, i64, i64)> {
    let (unit, raw) = text(resp.headers(), CONTENT_RANGE)
        .and_then(|v| v.trim().split_once(' '))
        .context("Missing Content-Range")?;
    ensure!(unit.eq_ignore_ascii_case("bytes"), "Unsupported range unit");
    let raw = raw.trim();
    let (span, total) = raw.split_once('/').context("Invalid Content-Range")?;
    let (a, b) = span.split_once('-').context("Invalid range interval")?;
    let (a, b, total): (i64, i64, i64) = (a.parse()?, b.parse()?, total.parse()?);
    ensure!(a >= 0 && b >= a && b < total, "Invalid range bounds");
    Ok((a, b + 1, total))
}
// Coordinates are half-open. Servers can cap a response or extend it to a
// storage block boundary. A worker must still get exactly its starting byte.
pub fn served_range(resp: &Response) -> Result<(i64, i64, i64)> {
    ensure!(
        resp.status().as_u16() == 206,
        "Server did not return partial content"
    );
    let (start, end, total) = range_bounds(resp)?;
    ensure!(
        resp.content_length()
            .is_none_or(|n| n == (end - start) as u64),
        "Content-Length disagrees with Content-Range"
    );
    ensure!(
        resp.headers()
            .get(CONTENT_ENCODING)
            .is_none_or(|v| v == "identity"),
        "Encoded response cannot be placed at a file offset"
    );
    Ok((start, end, total))
}
pub async fn probe(client: &Client, url: &Url, s: &Session) -> Result<Probe> {
    let head = request(client, Method::HEAD, url, s, None, None).await;
    let head = match head {
        Ok(r) if r.status().is_success() => Some(r),
        _ => None,
    };
    let head_name = head
        .as_ref()
        .and_then(|r| text(r.headers(), CONTENT_DISPOSITION))
        .map(str::to_owned);
    probe_get(client, url, s, head_name.as_deref()).await
}

// Browser downloads use GET. A HEAD response can describe a landing page or
// a different representation from the file actually offered by the browser.
pub async fn probe_get(
    client: &Client,
    url: &Url,
    s: &Session,
    head_name: Option<&str>,
) -> Result<Probe> {
    let response = request(
        client,
        Method::GET,
        url,
        s,
        Some(ByteRange::Span(0, 1)),
        None,
    )
    .await?;
    let status = response.status().as_u16();
    ensure!(status != 403 || !crate::resolvers::is_filehost_url(url), crate::resolvers::HOST_BLOCKED);
    let interval = served_range(&response).ok();
    if interval.is_some_and(|(a, b, _)| a == 0 && b == 1) {
        let p = metadata(&response, url, head_name, true)?;
        let mut response = response;
        let _ = tokio::time::timeout(Duration::from_millis(500), response.chunk()).await;
        return Ok(p);
    }
    // A large first block (or even a whole response at offset zero) tells us
    // little about whether independent nonzero starts are supported.
    let first_partial = interval.is_some_and(|(start, _, _)| start == 0);
    let full = is_full_response(&response);
    let first = if first_partial || full {
        metadata(&response, url, head_name, first_partial)?
    } else {
        let empty = status == 416 && text(response.headers(), CONTENT_RANGE) == Some("bytes */0");
        if empty || !matches!(status, 200 | 206 | 400 | 403 | 405 | 416 | 501) {
            return metadata(&response, url, head_name, false);
        }
        drop(response);
        let meta = probe_full(client, url, s, head_name).await?;
        if status == 403 {
            return Ok(meta);
        }
        meta
    };
    if let Some(total) = first.length.filter(|n| *n > 1) {
        let mid = total / 2;
        // The open-ended probe requests the last byte, avoiding a long tail.
        let probes = [
            (
                ByteRange::Span(mid, mid + (total - mid).min(64 * 1024)),
                mid,
            ),
            (ByteRange::From(total - 1), total - 1),
        ];
        for (range, offset) in probes {
            if matches!(range, ByteRange::Span(..)) && !first_partial && !full {
                continue;
            }
            let Ok(check) =
                request(client, Method::GET, url, s, Some(range), first.validator()).await
            else {
                break;
            };
            if matches!(check.status().as_u16(), 401 | 403 | 429 | 500..=599) {
                break;
            }
            if !served_range(&check).is_ok_and(|(start, _, size)| start == offset && size == total)
            {
                continue;
            }
            let later = metadata(&check, url, head_name, true)?;
            let agrees = |a: Option<&str>, b: Option<&str>| a.zip(b).is_none_or(|(x, y)| x == y);
            if !agrees(first.etag.as_deref(), later.etag.as_deref())
                || !agrees(first.modified.as_deref(), later.modified.as_deref())
                || !agrees(first.repr_sha256.as_deref(), later.repr_sha256.as_deref())
            {
                return probe_full(client, url, s, head_name).await;
            }
            return Ok(Probe {
                ranges: true,
                open_ended: matches!(range, ByteRange::From(_)),
                etag: later.etag.or(first.etag),
                modified: later.modified.or(first.modified),
                repr_sha256: first.repr_sha256.or(later.repr_sha256),
                ..first
            });
        }
    }
    if first_partial && !full {
        return probe_full(client, url, s, head_name).await;
    }
    Ok(Probe {
        ranges: false,
        ..first
    })
}

pub(super) async fn probe_full(
    client: &Client,
    url: &Url,
    s: &Session,
    head_name: Option<&str>,
) -> Result<Probe> {
    let full = request(client, Method::GET, url, s, None, None).await?;
    ensure!(full.status().as_u16() != 403 || !crate::resolvers::is_filehost_url(url), crate::resolvers::HOST_BLOCKED);
    ensure!(
        is_full_response(&full),
        "The server did not offer a complete file (HTTP {}).",
        full.status()
    );
    metadata(&full, url, head_name, false)
}

fn metadata(r: &Response, url: &Url, head_name: Option<&str>, exact_range: bool) -> Result<Probe> {
    let empty = r.status().as_u16() == 416 && text(r.headers(), CONTENT_RANGE) == Some("bytes */0");
    ensure!(
        empty || exact_range || is_full_response(r),
        "Probe returned HTTP {}",
        r.status().as_u16()
    );
    let length = if empty {
        Some(0)
    } else if r.headers().contains_key(CONTENT_RANGE) {
        Some(range_bounds(r)?.2)
    } else {
        text(r.headers(), CONTENT_LENGTH)
            .map(str::parse)
            .transpose()?
    };
    ensure!(length.is_none_or(|n| n >= 0), "Invalid file length");
    let h = r.headers();
    let disposition = text(h, CONTENT_DISPOSITION).or(head_name).unwrap_or("");
    let header_name = disposition
        .split(';')
        .find_map(|p| p.trim().strip_prefix("filename*="))
        .and_then(|v| v.split_once("''").map(|(_, s)| s))
        .or_else(|| {
            disposition
                .split(';')
                .find_map(|p| p.trim().strip_prefix("filename="))
                .map(|s| s.trim_matches('"'))
        })
        .filter(|v| !v.trim().is_empty());
    let value = header_name.or_else(|| url.path_segments().and_then(|mut s| s.next_back()))
        .unwrap_or("download");
    let name = percent_encoding::percent_decode_str(value)
        .decode_utf8_lossy()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("download")
        .to_string();
    let etag = text(h, ETAG).map(str::to_owned);
    let modified = text(h, LAST_MODIFIED).map(str::to_owned);
    Ok(Probe {
        repr_sha256: representation_sha256(h),
        open_ended: false,
        mime: text(h, CONTENT_TYPE).map(|s| {
            s.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        }),
        header_filename: header_name.is_some(),
        name: if name.is_empty() {
            "download".into()
        } else {
            name
        },
        length,
        ranges: exact_range,
        etag,
        modified,
    })
}

// Repr-Digest covers the whole representation even on a 206. Content-Digest
// on that response describes only the returned slice.
fn representation_sha256(headers: &HeaderMap) -> Option<String> {
    if !headers
        .get(CONTENT_ENCODING)
        .is_none_or(|v| v == "identity")
    {
        return None;
    }
    let mut digest = None;
    for header in headers.get_all("repr-digest") {
        for entry in header.to_str().ok()?.split(',') {
            let Some((key, value)) = entry.trim().split_once('=') else {
                continue;
            };
            if key.trim() != "sha-256" {
                continue;
            }
            let bytes = STANDARD
                .decode(value.trim().strip_prefix(':')?.strip_suffix(':')?)
                .ok()?;
            if bytes.len() != 32 || digest.is_some() {
                return None;
            }
            digest = Some(bytes.iter().map(|b| format!("{b:02x}")).collect());
        }
    }
    digest
}

// Some servers reply 206 even to an ordinary GET. Only a proven complete
// representation is usable as a sequential stream.
pub fn is_full_response(r: &Response) -> bool {
    if !r.headers().contains_key(CONTENT_RANGE) {
        return r.status().as_u16() == 200;
    }
    matches!(r.status().as_u16(), 200 | 206)
        && range_bounds(r).is_ok_and(|(start, end, total)| {
            start == 0 && end == total && r.content_length().is_none_or(|n| n == total as u64)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_site_redirect_preserves_subdomains_and_blocks_cross_site() {
        let landing = Url::parse("https://fuckingfast.co/abc123").unwrap();
        let cdn = Url::parse("https://dl.fuckingfast.co/dl/token").unwrap();
        let other = Url::parse("https://evil.example/dl/token").unwrap();
        let insecure = Url::parse("http://dl.fuckingfast.co/dl/token").unwrap();
        assert!(same_site_redirect(&landing, &cdn));
        assert!(same_site_redirect(&cdn, &landing));
        assert!(!same_site_redirect(&landing, &other));
        assert!(!same_site_redirect(&landing, &insecure));
    }
}
