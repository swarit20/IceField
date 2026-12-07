use crate::engine::{
    http::{Probe, Session},
    Engine,
};
use anyhow::{bail, ensure, Context, Result};
use regex::Regex;
use reqwest::{cookie::{CookieStore, Jar}, header::HeaderValue, RequestBuilder, Url};
use serde_json::Value;
use std::{sync::{Arc, LazyLock}, time::Duration};

pub const LANDING_PAGE: &str = "Host returned a webpage instead of a file (needs direct link or updated resolver)";
pub const HOST_BLOCKED: &str = "Host blocked automated request (HTTP 403) — click download in browser to capture via extension or use direct dl. links";

const AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const FAST_LINK: &str = r#"(?i)(?:href\s*=\s*["'`]?|["'`])((?:(?:https:)?//(?:dl\.fuckingfast\.(?:co|net)/|fuckingfast\.(?:co|net)/dl/)|/dl/)[^\s"'`<>\\)]+)"#;
static FAST: LazyLock<Regex> = LazyLock::new(|| Regex::new(FAST_LINK).unwrap());
static POST_ACTION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\s+hx-post\s*=\s*["']([^"']+)["']"#).unwrap());
static ANCHOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<a\b[^>]*>"#).unwrap());
static MEDIA_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\s+id\s*=\s*(?:"downloadButton"|'downloadButton')"#).unwrap());
static HREF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\s+href\s*=\s*(?:"([^"]+)"|'([^']+)')"#).unwrap());
static GUEST: tokio::sync::OnceCell<String> = tokio::sync::OnceCell::const_new();

pub(crate) fn is_html(mime: Option<&str>) -> bool {
    mime.is_some_and(|mime| {
        let kind = mime.split(';').next().unwrap_or("").trim();
        kind.eq_ignore_ascii_case("text/html") || kind.eq_ignore_ascii_case("application/xhtml+xml")
    })
}

pub(crate) fn html_prefix(bytes: &[u8]) -> bool {
    let bytes = &bytes[..bytes.len().min(512)];
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let bytes = bytes.trim_ascii_start();
    [b"<!doctype html".as_slice(), b"<html"].iter()
        .any(|prefix| bytes.get(..prefix.len()).is_some_and(|start| start.eq_ignore_ascii_case(prefix)))
}

pub(crate) fn binary_filename(path: &std::path::Path) -> bool {
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "rar" | "zip" | "7z" | "gz" | "xz" | "bz2" | "tar" | "iso" | "bin" | "exe" | "msi" | "dmg" | "pkg" | "apk")
        || (ext.len() >= 3 && (ext.bytes().all(|b| b.is_ascii_digit())
            || matches!(ext.as_bytes()[0], b'r' | b'z') && ext.as_bytes()[1..].iter().all(u8::is_ascii_digit)))
}

trait HostResolver: Sync {
    fn match_url<'a>(&self, url: &'a Url) -> Option<Landing<'a>>;
}

#[derive(Clone, Copy)]
enum Landing<'a> { Pixel(&'a str), Fast, Form, MediaFire, GoFile(&'a str), Dropbox }

struct Route(&'static str, for<'a> fn(&'a str) -> Option<Landing<'a>>);
impl HostResolver for Route {
    fn match_url<'a>(&self, url: &'a Url) -> Option<Landing<'a>> {
        if url.host_str()?.trim_start_matches("www.") != self.0 {return None;}
        (self.1)(url.path())
    }
}

fn share_id<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    path.strip_prefix(prefix).filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b,b'-'|b'_')))
}
fn fast_page(path:&str)->Option<Landing<'_>> { (!path.starts_with("/dl/")).then_some(Landing::Fast) }
static RESOLVERS: &[&dyn HostResolver] = &[
    &Route("fuckingfast.co", fast_page), &Route("fuckingfast.net", fast_page),
    &Route("datanodes.to", |_|Some(Landing::Form)), &Route("filekeeper.net", |_|Some(Landing::Form)),
    &Route("pixeldrain.com", |p| share_id(p,"/u/").map(Landing::Pixel)),
    &Route("gofile.io", |p| share_id(p,"/d/").map(Landing::GoFile)),
    &Route("dropbox.com", |p| (p.starts_with("/s/") || p.starts_with("/scl/fi/")).then_some(Landing::Dropbox)),
    &Route("mediafire.com", |p| p.starts_with("/file/").then_some(Landing::MediaFire)),
];

fn landing(url:&Url)->Option<Landing<'_>> {RESOLVERS.iter().find_map(|resolver|resolver.match_url(url))}

pub(crate) fn is_landing_link(raw: &str) -> bool {
    Url::parse(raw).ok().is_some_and(|url| landing(&url).is_some())
}

pub(crate) fn host_family(url:&Url)->Option<&'static str> {
    let host=url.host_str()?;
    [
        "fuckingfast.co", "fuckingfast.net", "datanodes.to","filekeeper.net","mediafire.com", "pixeldrain.com", "dropbox.com", "dropboxusercontent.com", "gofile.io"
    ].into_iter().find(|domain| host == *domain || host.strip_suffix(*domain).is_some_and(|prefix| prefix.ends_with('.')))
}

pub(crate) fn is_filehost_url(url:&Url)->bool {host_family(url).is_some()}

fn expect_allowed(url: &Url, status: u16) -> Result<()> {
    ensure!(status != 403 || !is_filehost_url(url), HOST_BLOCKED);
    Ok(())
}

fn retry_jitter() -> Duration {
    let n=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_nanos();
    Duration::from_millis((n%251) as u64)
}
fn transient_status(code: u16) -> bool { code == 429 || (500..=599).contains(&code) }

#[derive(Debug)]
pub enum ResolverError { BrowserChallengeRequired { url: Url } }
impl std::fmt::Display for ResolverError {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        match self {Self::BrowserChallengeRequired{url}=>write!(f,"Browser verification required for {}",url.host_str().unwrap_or("this host"))}
    }
}
impl std::error::Error for ResolverError {}
pub(crate) fn is_active_challenge(html: &[u8]) -> bool {
    let text = String::from_utf8_lossy(html).to_ascii_lowercase();
    [
        "cf-turnstile",
        "_cf_chl_opt",
        "cf-chl-",
        "<title>just a moment",
        "id=\"challenge-error-title\"",
        "id='challenge-error-title'",
        "id=\"challenge-running\"",
        "id='challenge-running'",
        "g-recaptcha",
        "h-captcha",
        "/cdn-cgi/challenge-platform/",
    ]
    .iter()
    .any(|marker| text.contains(marker))
}
#[cfg(test)]
fn challenged(html: &[u8]) -> bool {
    is_active_challenge(html)
}
async fn guard_challenge(reply: &mut reqwest::Response) -> Result<()> {
    let code = reply.status().as_u16();
    if matches!(code, 403 | 503 | 429) {
        let url = reply.url().clone();
        if reply.headers().get("cf-mitigated").is_some_and(|v| v == "challenge") {
            return Err(ResolverError::BrowserChallengeRequired { url }.into());
        }
        let mut prefix = Vec::new();
        while prefix.len() < 65536 {
            let Some(b) = reply.chunk().await? else { break };
            prefix.extend_from_slice(&b[..b.len().min(65536 - prefix.len())]);
        }
        if is_active_challenge(&prefix) {
            return Err(ResolverError::BrowserChallengeRequired { url }.into());
        }
    }
    Ok(())
}
fn retry_delay(value:&str)->Option<Duration>{
    if let Ok(seconds)=value.trim().parse::<u64>() { return Some(Duration::from_secs(seconds)); }
    let date=time::OffsetDateTime::parse(value.trim(),&time::format_description::well_known::Rfc2822).ok()?;
    Some(Duration::from_secs((date.unix_timestamp()-time::OffsetDateTime::now_utc().unix_timestamp()).max(0) as u64))
}
pub(super) async fn send_retry(mut request: RequestBuilder) -> Result<reqwest::Response> {
    for attempt in 0..3 {
        let next = request.try_clone().context("Cannot retry filehost request")?;
        let mut reply = match request.send().await {
            Ok(reply) => reply,
            Err(error) if attempt < 2 && next.try_clone().and_then(|r| r.build().ok()).is_some_and(|r| r.method() == reqwest::Method::GET)
                && (error.is_timeout() || error.is_connect() || error.is_request()) => {
                tokio::time::sleep(Duration::from_secs(1 << attempt) + retry_jitter()).await;
                request = next;
                continue;
            }
            Err(error) => return Err(error.without_url().into()),
        };
        let code = reply.status().as_u16();
        guard_challenge(&mut reply).await?;
        expect_allowed(reply.url(), code)?;
        if transient_status(code) && attempt < 2 {
            let delay = reply.headers().get("retry-after").and_then(|s| s.to_str().ok())
                .and_then(retry_delay).unwrap_or(Duration::from_secs(1 << attempt));
            ensure!(delay <= Duration::from_secs(60), "Filehost requested a longer wait. Retry this part later.");
            drop(reply);
            tokio::time::sleep(delay + retry_jitter()).await;
            request = next;
            continue;
        }
        ensure!(reply.status().is_success(), "Filehost returned HTTP {code}");
        return Ok(reply);
    }
    bail!("Filehost is temporarily unavailable")
}
pub(super) fn with_browser_headers(
    req: RequestBuilder,
    referer: Option<&str>,
    document: bool,
) -> RequestBuilder {
    let mut req = req
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Accept-Language", "en-US,en;q=0.9")
        .header("Sec-Fetch-Dest", if document { "document" } else { "empty" })
        .header("Sec-Fetch-Mode", if document { "navigate" } else { "cors" })
        .header("Sec-Fetch-Site", if referer.is_some() { "same-origin" } else { "none" });
    if document {
        req = req.header("Upgrade-Insecure-Requests", "1");
    }
    if let Some(referer) = referer {
        req = req.header("Referer", referer);
    }
    req
}
pub(super) async fn text_body(mut reply:reqwest::Response)->Result<Vec<u8>>{
        let mut data = Vec::new();
        while let Some(chunk) = reply.chunk().await.map_err(reqwest::Error::without_url)? {
            ensure!(data.len() + chunk.len() <= 2 * 1024 * 1024, "Filehost response is too large");
            data.extend_from_slice(&chunk);
        }
        Ok(data)
}
pub(super) async fn fetch(request:RequestBuilder)->Result<Vec<u8>>{
    text_body(send_retry(request).await?).await
}

async fn probe(engine: &Engine, url: &Url, session: &Session) -> Result<Probe> {
    for attempt in 0..3 {
        match engine.probe(url.as_str(), session).await {
            Ok(probe) => return Ok(probe),
            Err(error) => {
                let message = error.to_string();
                let http_code = message.split_once("HTTP ").and_then(|(_, tail)| tail.get(..3))
                    .and_then(|code| code.parse::<u16>().ok());
                expect_allowed(url, http_code.unwrap_or(0))?;
                if attempt == 2 || !http_code.is_some_and(transient_status) { return Err(error); }
                tokio::time::sleep(Duration::from_secs(1 << attempt) + retry_jitter()).await;
            }
        }
    }
    unreachable!()
}

async fn gofile(client: &reqwest::Client, id: &str, name: Option<&str>) -> Result<(Url, HeaderValue)> {
    let token = GUEST.get_or_try_init(|| async {
        let response: Value = serde_json::from_slice(&fetch(client.post("https://api.gofile.io/accounts")
            .header("Content-Type", "application/json").body("{}")).await?)?;
        response["data"]["token"].as_str().map(str::to_owned).context("GoFile did not provide a guest token")
    }).await?;
    let data = fetch(client.get(format!("https://api.gofile.io/contents/{id}")).bearer_auth(token)).await
        .context("GoFile guest access failed. The share may require Premium, a password, or a direct link")?;
    let response: Value = serde_json::from_slice(&data)?;
    let status = response["status"].as_str().unwrap_or("unknown");
    ensure!(status == "ok", "GoFile could not open this share ({status}). It may require a password or Premium access.");
    let data = &response["data"];
    let mut files = Vec::new();
    if data["link"].is_string() { files.push(data); }
    if let Some(children) = data["children"].as_object() {
        files.extend(children.values().filter(|file| file["link"].is_string()));
    }
    let matched = name.and_then(|name| files.iter().find(|file| file["name"].as_str() == Some(name)).copied());
    let file = matched.or_else(|| (files.len() == 1).then(|| files[0]))
        .context("GoFile share has no unambiguous file. Paste a direct link or add the exact filename after #")?;
    let url = Url::parse(file["link"].as_str().context("GoFile returned no file link")?)?;
    ensure!(url.scheme() == "https" && url.host_str().is_some_and(|s| s.ends_with(".gofile.io"))
        && url.username().is_empty() && url.password().is_none(), "GoFile returned an unexpected file URL");
    let cookie = HeaderValue::from_str(&format!("accountToken={token}"))?;
    Ok((url, cookie))
}

async fn fast_download_action(page: &Url, html: &str, client: &reqwest::Client) -> Result<Url> {
    let expected = format!("/f{}/go", page.path().trim_end_matches('/'));
    let action = ANCHOR.find_iter(html).filter_map(|tag| POST_ACTION.captures(tag.as_str()))
        .filter_map(|m| page.join(m.get(1)?.as_str()).ok())
        .find(|url| url.scheme() == "https" && url.origin() == page.origin() && url.path() == expected
            && url.username().is_empty() && url.password().is_none() && url.query().is_none());
    let action = action.context("Open the host page to complete this download in your browser.")?;
    let reply = send_retry(
        with_browser_headers(
            client.post(action).header("HX-Request", "true"),
            Some(page.as_str()),
            false,
        )
        .form(&[] as &[(&str, &str)]),
    )
    .await?;
    expect_allowed(page, reply.status().as_u16())?;
    ensure!(reply.status().is_success(), "Host download button returned HTTP {}", reply.status().as_u16());
    let dest = reply.headers().get("hx-redirect").and_then(|value| value.to_str().ok())
        .context("The host requires a browser step. Open the host page and click Download.")?;
    let direct = page.join(dest)?;
    ensure!(direct.path().starts_with("/dl/"), "The host requires a browser step before downloading.");
    Ok(direct)
}

fn extract_fast_link(page: &Url, html: &str) -> Result<Option<Url>> {
    if let Some(link) = FAST.captures(html).and_then(|c| c.get(1)).map(|m| m.as_str()) {
        return Ok(Some(page.join(&link.replace("&amp;", "&"))?));
    }
    Ok(None)
}

fn extract_mediafire_link(page: &Url, html: &str) -> Result<Option<Url>> {
    let Some(link) = ANCHOR.find_iter(html).find_map(|tag| {
        let tag = tag.as_str();
        if !MEDIA_ID.is_match(tag) { return None; }
        HREF.captures(tag).and_then(|m| m.get(1).or_else(|| m.get(2))).map(|m| m.as_str())
    }) else {
        return Ok(None);
    };
    Ok(Some(page.join(&link.replace("&amp;", "&"))?))
}

async fn resolve_fast_page(page: &Url, data: &[u8], client: &reqwest::Client) -> Result<Url> {
    let html = String::from_utf8_lossy(data).replace(r"\/", "/");
    if let Some(direct) = extract_fast_link(page, &html)? {
        return Ok(direct);
    }
    match fast_download_action(page, &html, client).await {
        Ok(direct) => Ok(direct),
        Err(err) => {
            if err.chain().any(|cause| cause.is::<ResolverError>()) {
                return Err(err);
            }
            if is_active_challenge(data) {
                return Err(ResolverError::BrowserChallengeRequired { url: page.clone() }.into());
            }
            Err(err)
        }
    }
}

fn fragment_filename(url: &Url) -> Option<String> {
    let name=percent_encoding::percent_decode_str(url.fragment()?).decode_utf8().ok()?.into_owned();
    (crate::engine::valid_name(&name) && name.rsplit_once('.').is_some_and(|(_,ext)| !ext.is_empty())).then_some(name)
}
pub(crate) async fn resolve(engine: &Engine, url: &str) -> Result<(Url, Probe, Session)> {
    let mut url = crate::engine::http::parse_url(url)?;
    let name = fragment_filename(&url);
    url.set_fragment(None);
    let mut session = Session::default();
    let client = |jar: Arc<Jar>| reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .cookie_store(true)
        .cookie_provider(jar)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() >= 10 || url.scheme() != "https"
                || !url.username().is_empty() || url.password().is_some() || !is_filehost_url(url)
                || attempt.previous().first().and_then(host_family)!=host_family(url) {
                attempt.error("Unsupported filehost redirect")
            } else {
                attempt.follow()
            }
        }))
        .user_agent(AGENT)
        .build();
    let direct = match landing(&url) {
        Some(Landing::Pixel(id)) => Url::parse(&format!("https://pixeldrain.com/api/file/{id}?download"))?,
        Some(Landing::GoFile(id)) => {
            let (direct, cookie) = gofile(&client(Arc::new(Jar::default()))?, id, name.as_deref()).await?;
            session.cookie = Some(cookie);
            direct
        }
        Some(Landing::Form) => {
            let jar=Arc::new(Jar::default());
            let client=client(jar.clone())?;
            let referer = format!("{}/", url.origin().ascii_serialization());
            let reply=send_retry(with_browser_headers(client.get(url.clone()), Some(&referer), true)).await?;
            let direct=crate::resolver_forms::resolve(&url,&client,reply).await?;
            session.cookie=jar.cookies(&direct).or_else(|| jar.cookies(&url));
            session.agent=Some(HeaderValue::from_static(AGENT));
            session.referer=Some(HeaderValue::from_str(url.as_str())?);
            direct
        }
        Some(Landing::Fast | Landing::MediaFire) => {
            let jar = Arc::new(Jar::default());
            let landing_client = client(jar.clone())?;
            let referer = format!("{}/", url.origin().ascii_serialization());
            let data = fetch(with_browser_headers(
                landing_client.get(url.clone()),
                Some(&referer),
                true,
            ))
            .await?;
            let fast = matches!(landing(&url), Some(Landing::Fast));
            let direct = if fast {
                resolve_fast_page(&url, &data, &landing_client).await?
            } else {
                let html = String::from_utf8_lossy(&data).replace(r"\/", "/");
                match extract_mediafire_link(&url, &html)? {
                    Some(direct) => direct,
                    None if is_active_challenge(&data) => {
                        return Err(ResolverError::BrowserChallengeRequired { url: url.clone() }.into());
                    }
                    None => bail!(LANDING_PAGE),
                }
            };
            let host = direct.host_str().unwrap_or("");
            ensure!(direct.scheme() == "https" && direct.username().is_empty() && direct.password().is_none()
                && (if fast { matches!(host, "dl.fuckingfast.co" | "fuckingfast.co" | "dl.fuckingfast.net" | "fuckingfast.net") } else { host.ends_with(".mediafire.com") }), LANDING_PAGE);
            session.agent = Some(HeaderValue::from_static(AGENT));
            session.referer = Some(if fast {
                HeaderValue::from_str(&format!("{}/",url.origin().ascii_serialization()))?
            } else {
                HeaderValue::from_str(url.as_str())?
            });
            session.cookie = jar.cookies(&direct).or_else(|| jar.cookies(&url));
            direct
        }
        Some(Landing::Dropbox) => {
            let mut direct=url.clone();
            direct.query_pairs_mut().clear().extend_pairs(url.query_pairs().filter(|(k,_)| k!="dl" && k!="raw")).append_pair("dl","1");
            direct
        }
        None => {
            if let Some(host @ ("dl.fuckingfast.co" | "dl.fuckingfast.net")) = url.host_str() {
                session.agent = Some(HeaderValue::from_static(AGENT));
                session.referer = Some(HeaderValue::from_str(&format!("https://{}/",&host[3..]))?);
            }
            url
        }
    };
    let mut resolved = probe(engine, &direct, &session).await?;
    ensure!(!is_html(resolved.mime.as_deref()), LANDING_PAGE);
    let generic = matches!(resolved.name.to_ascii_lowercase().as_str(), "download" | "file" | "download.bin" | "file.bin");
    if let Some(name) = name.filter(|_| !resolved.header_filename || generic) {
        resolved.name = name;
    }
    Ok((direct, resolved, session))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_fixtures_recognize_files_and_challenges() {
        for domain in ["fuckingfast.co","fuckingfast.net","datanodes.to","filekeeper.net"] {
            let page=Url::parse(&format!("https://{domain}/abc#Demo%20App.part01.rar")).unwrap();
            assert!(landing(&page).is_some());
            assert_eq!(fragment_filename(&page).as_deref(),Some("Demo App.part01.rar"));
            assert!(!is_landing_link(&format!("https://{domain}.example/abc")));
            assert!(challenged(b"<script src='/cdn-cgi/challenge-platform/load'></script>"));
            assert!(!challenged(b"<form broken"));
        }
        assert_eq!(&FAST.captures(r#"<a href="https://dl.fuckingfast.net/dl/asset">"#).unwrap()[1],"https://dl.fuckingfast.net/dl/asset");
        assert!(FAST.captures("<a href=").is_none());
        assert!(fragment_filename(&Url::parse("https://fuckingfast.co/id#..%2Ffile.exe").unwrap()).is_none());
        assert_eq!(retry_delay("7"),Some(Duration::from_secs(7)));
    }

    #[test]
    fn fast_link_extracts_all_fuckingfast_variants() {
        for (html, expected) in [
            (r#"<button onclick='window.open("https://fuckingfast.co/dl/abc123")'>Download</button>"#, "https://fuckingfast.co/dl/abc123"),
            (r#"<script>location.href = 'https://dl.fuckingfast.co/token123';</script>"#, "https://dl.fuckingfast.co/token123"),
            (r#"<a href="https://dl.fuckingfast.co/dl/token456">DL</a>"#, "https://dl.fuckingfast.co/dl/token456"),
            (r#"<a href="//dl.fuckingfast.net/asset789">DL</a>"#, "//dl.fuckingfast.net/asset789"),
            (r#"<a href="//fuckingfast.co/dl/proto1">DL</a>"#, "//fuckingfast.co/dl/proto1"),
            (r#"<script>window.open("/dl/relative99");</script>"#, "/dl/relative99"),
        ] {
            assert_eq!(&FAST.captures(html).unwrap()[1], expected, "{html}");
        }
        assert!(FAST.captures(r#"<meta property="og:url" content="https://fuckingfast.co/page123">"#).is_none());
    }

    #[test]
    fn http_200_passive_jsd_extracts_direct_link_while_challenge_without_link_requires_browser() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        fn serve_once(status: &str, extra_headers: &str, body: &str) -> String {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n{body}",
                body.len()
            );
            std::thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                }
            });
            format!("http://{addr}/page123")
        }

        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .user_agent(AGENT)
                .build()
                .unwrap();
            let page = Url::parse("https://fuckingfast.co/page123").unwrap();

            let html_with_jsd_and_link = r#"<!doctype html><html><head><title>File</title></head><body>
                <script>function download() { window.open("https://fuckingfast.co/dl/abc123"); }</script>
                <script src="/cdn-cgi/challenge-platform/scripts/jsd/main.js"></script>
            </body></html>"#;
            let url_ok = serve_once("200 OK", "", html_with_jsd_and_link);
            let data = fetch(with_browser_headers(client.get(&url_ok), Some("https://fuckingfast.co/"), true))
                .await
                .unwrap();
            let extracted = resolve_fast_page(&page, &data, &client).await.unwrap();
            assert_eq!(extracted.as_str(), "https://fuckingfast.co/dl/abc123");

            let html_challenge_only = r#"<!doctype html><html><head><title>Just a moment...</title></head><body>
                <div class="cf-turnstile"></div>
                <script src="/cdn-cgi/challenge-platform/scripts/jsd/main.js"></script>
            </body></html>"#;
            let url_challenge = serve_once("200 OK", "", html_challenge_only);
            let challenge_data = fetch(with_browser_headers(client.get(&url_challenge), Some("https://fuckingfast.co/"), true))
                .await
                .unwrap();
            let err = resolve_fast_page(&page, &challenge_data, &client).await.unwrap_err();
            assert!(
                matches!(err.downcast_ref::<ResolverError>(), Some(ResolverError::BrowserChallengeRequired { .. })),
                "expected BrowserChallengeRequired, got: {err:#}"
            );

            let url_403 = serve_once("403 Forbidden", "cf-mitigated: challenge\r\n", "Blocked");
            let err_403 = fetch(with_browser_headers(client.get(&url_403), Some("https://fuckingfast.co/"), true))
                .await
                .unwrap_err();
            assert!(
                matches!(err_403.downcast_ref::<ResolverError>(), Some(ResolverError::BrowserChallengeRequired { .. })),
                "expected BrowserChallengeRequired on 403, got: {err_403:#}"
            );
        });
    }
}
