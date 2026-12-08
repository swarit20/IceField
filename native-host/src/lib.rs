pub mod host;
mod ids;
pub mod ipc;
pub mod register;
use anyhow::{ensure, Context, Result};
pub use ids::*;
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{Read, Write};

pub const LIMIT: usize = 64 * 1024;
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Offer {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub silent: bool,
    pub url: String,
    pub filename: String,
    pub size: Option<i64>,
    pub mime: String,
    pub referrer: String,
    #[serde(alias = "userAgent")]
    pub agent: String,
    #[serde(default, alias = "cookieHeader", skip_serializing_if = "String::is_empty")]
    pub cookie: String,
}
impl Offer {
    pub fn validate(&self) -> Result<()> {
        fn link(s: &str) -> bool {
            url::Url::parse(s).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.has_host()
                    && u.username().is_empty()
                    && u.password().is_none()
            })
        }
        ensure!(
            self.size.is_none_or(|n| n >= 0)
                && self.mime.len() <= 200
                && !self.mime.chars().any(char::is_control),
            "Invalid download metadata"
        );
        ensure!(
            self.url.len() <= 16384 && link(&self.url),
            "Unsupported download URL"
        );
        ensure!(
            self.filename.len() <= 512
                && !self.filename.contains(['/', '\\'])
                && !self.filename.chars().any(char::is_control),
            "Invalid filename"
        );
        ensure!(
            self.referrer.len() <= 4096
                && (self.referrer.is_empty() || link(&self.referrer))
                && self.agent.len() <= 1024,
            "Invalid browser metadata"
        );
        ensure!(
            !self
                .referrer
                .chars()
                .chain(self.agent.chars())
                .any(char::is_control),
            "Invalid browser metadata"
        );
        ensure!(
            self.cookie.len() <= 16384 && !self.cookie.chars().any(char::is_control),
            "Invalid cookie"
        );
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
pub enum Action {
    Presence {
        #[serde(default)]
        browser: Browser,
    },
    Ping,
    Check,
    Download { offer: Offer },
    Intercept { offer: Offer },
    Capture { offer: Offer, #[serde(default)] passive: bool },
}
#[derive(Serialize, Deserialize)]
pub struct Request {
    pub version: u8,
    #[serde(flatten)]
    pub action: Action,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Browser {
    Chrome,
    Edge,
    Brave,
    Firefox,
    Zen,
    Opera,
    Vivaldi,
    #[default]
    Unknown,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq, Copy, Clone)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Installed,
    Presented,
    Opened,
    Ready,
    Claimed,
    Cancelled,
    Browser,
    Unavailable,
}
impl Status {
    pub fn terminal(self) -> bool {
        !matches!(self, Self::Presented | Self::Ready)
    }
}
#[derive(Serialize, Deserialize)]
pub struct Reply {
    pub version: u8,
    pub status: Status,
    #[serde(default)]
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
impl Reply {
    pub fn new(status: Status) -> Self {
        Self {
            version: 1,
            status,
            ok: status != Status::Unavailable,
            error: None,
        }
    }
    pub fn failure(error: impl Into<String>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::new(Status::Unavailable)
        }
    }
}
pub fn decode_len(prefix: [u8; 4]) -> Result<usize> {
    let n = u32::from_ne_bytes(prefix) as usize;
    ensure!((1..=LIMIT).contains(&n), "Invalid frame size");
    Ok(n)
}
pub fn frame<T: Serialize>(msg: &T) -> Result<Vec<u8>> {
    let body = serde_json::to_vec(msg)?;
    ensure!(body.len() <= LIMIT, "Frame too large");
    let mut bytes = (body.len() as u32).to_ne_bytes().to_vec();
    bytes.extend(body);
    Ok(bytes)
}
pub fn read_frame<R: Read, T: DeserializeOwned>(r: &mut R) -> Result<T> {
    let mut prefix = [0; 4];
    r.read_exact(&mut prefix)?;
    let mut body = vec![0; decode_len(prefix)?];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body).context("Invalid frame")
}
pub fn write_frame<W: Write, T: Serialize>(w: &mut W, msg: &T) -> Result<()> {
    w.write_all(&frame(msg)?)?;
    w.flush()?;
    Ok(())
}
