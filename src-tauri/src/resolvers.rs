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
const FAST_LINK: &str = r#"(?i)["']((?:(?:https:)?//(?:dl\.)?fuckingfast\.(?:co|net))?/dl/[^\s"'<>\\)]+)["']"#;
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

fn host_family(url:&Url)->Option<&'static str> {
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
fn challenged(html:&[u8])->bool {
    let text=String::from_utf8_lossy(html).to_ascii_lowercase();
    ["cf-chl-", "/cdn-cgi/challenge-platform/", "cf-turnstile"].iter().any(|s|text.contains(s))
}
async fn guard_challenge(reply:&mut reqwest::Response)->Result<()> {
        let code=reply.status().as_u16();
        if matches!(code,403|503) {
            let url=reply.url().clone();
            if reply.headers().get("cf-mitigated").is_some_and(|v|v=="challenge"){
                return Err(ResolverError::BrowserChallengeRequired{url}.into());
            }
            let mut prefix=Vec::new();
            while prefix.len()<65536 {
                let Some(b)=reply.chunk().await? else {break};
                prefix.extend_from_slice(&b[..b.len().min(65536-prefix.len())]);
            }
            if challenged(&prefix){return Err(ResolverError::BrowserChallengeRequired{url}.into());}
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
pub(super) async fn text_body(mut reply:reqwest::Response)->Result<Vec<u8>>{
        let mut data = Vec::new();
        while let Some(chunk) = reply.chunk().await.map_err(reqwest::Error::without_url)? {
            ensure!(data.len() + chunk.len() <= 2 * 1024 * 1024, "Filehost response is too large");
            data.extend_from_slice(&chunk);
        }
        if challenged(&data) {return Err(ResolverError::BrowserChallengeRequired{url:reply.url().clone()}.into());}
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
    let reply = send_retry(client.post(action).header("HX-Request", "true").header("Referer", page.as_str())
        .form(&[] as &[(&str, &str)])).await?;
    expect_allowed(page, reply.status().as_u16())?;
    ensure!(reply.status().is_success(), "Host download button returned HTTP {}", reply.status().as_u16());
    let dest = reply.headers().get("hx-redirect").and_then(|value| value.to_str().ok())
        .context("The host requires a browser step. Open the host page and click Download.")?;
    let direct = page.join(dest)?;
    ensure!(direct.path().starts_with("/dl/"), "The host requires a browser step before downloading.");
    Ok(direct)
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
            let reply=send_retry(client.get(url.clone())).await?;
            let direct=crate::resolver_forms::resolve(&url,&client,reply).await?;
            session.cookie=jar.cookies(&direct);
            session.agent=Some(HeaderValue::from_static(AGENT));
            session.referer=Some(HeaderValue::from_str(url.as_str())?);
            direct
        }
        Some(Landing::Fast | Landing::MediaFire) => {
            let jar = Arc::new(Jar::default());
            let landing_client = client(jar.clone())?;
            let data = fetch(landing_client.get(url.clone())
                .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
                .header("Accept-Language", "en-US,en;q=0.9")
                .header("Sec-Fetch-Dest", "document")
                .header("Sec-Fetch-Mode", "navigate")
                .header("Sec-Fetch-Site", "none")
                .header("Upgrade-Insecure-Requests", "1")).await?;
            let html = String::from_utf8_lossy(&data);
            let html = html.replace(r"\/", "/");
            let fast = matches!(landing(&url), Some(Landing::Fast));
            let link = match landing(&url) {
                Some(Landing::Fast) => FAST.captures(&html).and_then(|c| c.get(1)).map(|m| m.as_str()),
                _ => ANCHOR.find_iter(&html).find_map(|tag| {
                    let tag = tag.as_str();
                    if !MEDIA_ID.is_match(tag) { return None; }
                    HREF.captures(tag).and_then(|m| m.get(1).or_else(|| m.get(2))).map(|m| m.as_str())
                }),
            };
            let direct = match link {
                Some(link) => url.join(&link.replace("&amp;", "&"))?,
                None if fast => fast_download_action(&url, &html, &landing_client).await?,
                None => bail!(LANDING_PAGE),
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
            session.cookie = jar.cookies(&direct);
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
}
