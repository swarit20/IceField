use anyhow::{bail, ensure, Context, Result};
use regex::Regex;
use reqwest::{Client, Url};
use std::sync::LazyLock;

static FORM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is)(<form\b[^>]*>)(.*?)</form>").unwrap());
static INPUT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<input\b[^>]*>").unwrap());
static ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)\s+([\w-]+)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))"#).unwrap()
});
static DELAY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:data-(?:countdown|wait)|(?:var|let|const)\s+(?:countdown|seconds))\s*=\s*["']?(\d+)"#).unwrap()
});
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<a\b[^>]*>").unwrap());

fn attr(tag: &str, name: &str) -> Option<String> {
    ATTR.captures_iter(tag)
        .find(|c| c[1].eq_ignore_ascii_case(name))
        .and_then(|c| (2..=4).find_map(|i| c.get(i)))
        .map(|m| m.as_str().replace("&amp;", "&"))
}
fn approved(page: &Url, value: &str) -> Result<Url> {
    let u = page.join(value)?;
    let base = page.host_str().unwrap_or("").trim_start_matches("www.");
    ensure!(
        u.scheme() == "https"
            && u.username().is_empty()
            && u.password().is_none()
            && u.port().is_none()
            && u.host_str().is_some_and(
                |h| h == base || h.strip_suffix(base).is_some_and(|p| p.ends_with('.'))
            ),
        "Unexpected filehost destination"
    );
    Ok(u)
}
enum Step {
    Link(Url),
    Form(Url, Vec<(String, String)>, u64),
}
fn step(page: &Url, html: &str) -> Result<Step> {
    if let Ok(data) = serde_json::from_str::<serde_json::Value>(html) {
        if let Some(link) = ["direct_link", "download_url", "url"]
            .iter()
            .find_map(|k| data[*k].as_str())
        {
            return Ok(Step::Link(approved(page, link)?));
        }
    }
    for a in LINK.find_iter(html) {
        let tag = a.as_str();
        if attr(tag, "id")
            .is_some_and(|s| matches!(s.as_str(), "downloadbtn" | "downloadButton" | "direct_link"))
        {
            if let Some(link) = attr(tag, "href") {
                return Ok(Step::Link(approved(page, &link)?));
            }
        }
    }
    for caps in FORM.captures_iter(html) {
        if !attr(&caps[1], "method").is_some_and(|m| m.eq_ignore_ascii_case("post")) {
            continue;
        }
        let fields: Vec<_> = INPUT
            .find_iter(&caps[2])
            .filter_map(|i| {
                let t = i.as_str();
                if !attr(t, "type").is_some_and(|s| s.eq_ignore_ascii_case("hidden")) {
                    return None;
                }
                Some((attr(t, "name")?, attr(t, "value").unwrap_or_default()))
            })
            .collect();
        if !fields
            .iter()
            .any(|(k, v)| k == "op" && matches!(v.as_str(), "download1" | "download2"))
        {
            continue;
        }
        let delay = DELAY
            .captures(html)
            .map(|c| c[1].parse::<u64>())
            .transpose()?
            .unwrap_or(0);
        ensure!(
            delay <= 120,
            "Filehost requires a longer wait. Open it in your browser."
        );
        let action = approved(page, &attr(&caps[1], "action").unwrap_or_default())?;
        ensure!(action.origin() == page.origin(), "Unexpected form origin");
        return Ok(Step::Form(action, fields, delay));
    }
    bail!(super::resolvers::LANDING_PAGE)
}
pub async fn resolve(original: &Url, client: &Client, mut reply: reqwest::Response) -> Result<Url> {
    for _ in 0..4 {
        let page = approved(original, reply.url().as_str())?;
        let mime = reply
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if reply.headers().contains_key("content-disposition")
            && !crate::resolvers::is_html(Some(&mime))
            || mime.starts_with("application/octet-stream")
        {
            return Ok(page);
        }
        let html = String::from_utf8(super::resolvers::text_body(reply).await?)
            .context("Expected a download form")?;
        match step(&page, &html) {
            Ok(Step::Link(url)) => return Ok(url),
            Ok(Step::Form(url, fields, delay)) => {
                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
                reply = super::resolvers::send_retry(
                    super::resolvers::with_browser_headers(
                        client.post(url),
                        Some(page.as_str()),
                        true,
                    )
                    .form(&fields),
                )
                .await?;
            }
            Err(err) => {
                if super::resolvers::is_active_challenge(html.as_bytes()) {
                    return Err(super::resolvers::ResolverError::BrowserChallengeRequired { url: page }.into());
                }
                return Err(err);
            }
        }
    }
    bail!("Filehost needs another browser step")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn forms_and_links_are_scoped() {
        for h in ["datanodes.to", "filekeeper.net"] {
            let page = Url::parse(&format!("https://{h}/id")).unwrap();
            assert!(matches!(
                step(
                    &page,
                    "<form method=POST><input type=hidden name=op value=download2></form>"
                ),
                Ok(Step::Form(_, _, 0))
            ));
            assert!(matches!(
                step(&page, r#"{"download_url":"/files/archive.rar"}"#),
                Ok(Step::Link(_))
            ));
            assert!(step(&page, "<form").is_err());
            assert!(step(&page, r#"{"url":"https://elsewhere.example/file"}"#).is_err());
        }
    }
}
