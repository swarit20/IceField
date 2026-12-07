use anyhow::{Context, Result};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::{
        legacy::{
            connect::{
                dns::{GaiResolver, Name},
                HttpConnector,
            },
            Client,
        },
        proxy::matcher::Matcher,
    },
    rt::{TokioExecutor, TokioTimer},
};
use reqwest::{Body, Client as Reqwest, Request, Response, Url};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    hash::{DefaultHasher, Hash, Hasher},
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::{Arc, Mutex, OnceLock},
    task::{Context as Cx, Poll},
    time::Duration,
};
use tower_service::Service;

#[derive(Clone, Default)]
struct Resolver {
    host: String,
    addresses: Vec<SocketAddr>,
}
impl Service<Name> for Resolver {
    type Response = std::vec::IntoIter<SocketAddr>;
    type Error = std::io::Error;
    type Future = Pin<Box<dyn Future<Output = std::io::Result<Self::Response>> + Send>>;
    fn poll_ready(&mut self, _: &mut Cx<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn call(&mut self, name: Name) -> Self::Future {
        if name.as_str() == self.host && !self.addresses.is_empty() {
            let v = self
                .addresses
                .iter()
                .map(|addr| SocketAddr::new(addr.ip(), 0))
                .collect::<Vec<_>>();
            return Box::pin(async move { Ok(v.into_iter()) });
        }
        let f = GaiResolver::new().call(name);
        Box::pin(async move { Ok(f.await?.collect::<Vec<_>>().into_iter()) })
    }
}
type Primary = Client<HttpsConnector<HttpConnector<Resolver>>, Body>;
#[derive(Clone)]
pub struct Transport {
    primary: Primary,
    proxy: Reqwest,
    matcher: Arc<Matcher>,
    fallback: Arc<[OnceLock<Reqwest>; 8]>,
    h2_origins: Arc<Mutex<HashSet<String>>>,
    resolver: Resolver,
    probe_targets: Arc<Mutex<HashMap<u64, Url>>>,
    slot: usize,
}
fn req_builder() -> reqwest::ClientBuilder {
    Reqwest::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tcp_nodelay(true)
        .tcp_keepalive(Duration::from_secs(20))
        .http2_adaptive_window(true)
        .pool_idle_timeout(Duration::from_secs(60))
        .pool_max_idle_per_host(128)
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(20))
}
fn build_primary(resolver: Resolver) -> Primary {
    let mut tcp = HttpConnector::new_with_resolver(resolver);
    tcp.enforce_http(false);
    tcp.set_nodelay(true);
    tcp.set_keepalive(Some(Duration::from_secs(20)));
    tcp.set_connect_timeout(Some(Duration::from_secs(10)));
    let tls = HttpsConnectorBuilder::new()
        .with_webpki_roots()
        .https_or_http()
        .enable_http1()
        .wrap_connector(tcp);
    Client::builder(TokioExecutor::new())
        .pool_timer(TokioTimer::new())
        .pool_idle_timeout(Duration::from_secs(30))
        .pool_max_idle_per_host(128)
        .http1_max_buf_size(4 * 1024 * 1024)
        .build(tls)
}
impl Transport {
    pub fn new(host: &str, addresses: Vec<SocketAddr>) -> Result<Self> {
        let resolver = Resolver {
            host: host.into(),
            addresses,
        };
        Ok(Self {
            primary: build_primary(resolver.clone()),
            proxy: req_builder().http1_only().build()?,
            matcher: Arc::new(Matcher::from_system()),
            fallback: Arc::new(std::array::from_fn(|_| OnceLock::new())),
            h2_origins: Default::default(),
            resolver,
            probe_targets: Default::default(),
            slot: 0,
        })
    }
    pub fn with_slot(&self, slot: usize) -> Self {
        let mut next = self.clone();
        next.slot = slot % self.fallback.len();
        next
    }
    pub fn with_edges(&self, host: &str, addresses: Vec<SocketAddr>, slot: usize) -> Self {
        let resolver = Resolver {
            host: host.into(),
            addresses,
        };
        Self {
            primary: build_primary(resolver.clone()),
            proxy: self.proxy.clone(),
            matcher: self.matcher.clone(),
            fallback: Arc::new(std::array::from_fn(|_| OnceLock::new())),
            h2_origins: self.h2_origins.clone(),
            resolver,
            probe_targets: self.probe_targets.clone(),
            slot: slot % self.fallback.len(),
        }
    }
    fn url_key(url: &Url) -> u64 {
        let mut hash = DefaultHasher::new();
        url.hash(&mut hash);
        hash.finish()
    }
    pub fn record_probe(&self, source: &Url, effective: &Url) {
        // Retain only the final origin. Signed URLs and request headers stay out of the route cache.
        let Ok(origin) = Url::parse(&effective.origin().ascii_serialization()) else {
            return;
        };
        let mut routes = self.probe_targets.lock().unwrap();
        if routes.len() >= 256 {
            routes.clear();
        }
        routes.insert(Self::url_key(source), origin);
    }
    pub fn target(&self, source: &Url) -> Url {
        self.probe_targets
            .lock()
            .unwrap()
            .get(&Self::url_key(source))
            .cloned()
            .unwrap_or_else(|| source.clone())
    }
    pub fn builder(&self, method: reqwest::Method, url: Url) -> reqwest::RequestBuilder {
        self.proxy.request(method, url)
    }
    fn proxied(&self, url: &Url) -> bool {
        url.as_str()
            .parse()
            .is_ok_and(|uri| self.matcher.intercept(&uri).is_some())
    }
    pub async fn edges(&self, url: &Url) -> Vec<SocketAddr> {
        self.edges_filtered(url, false).await
    }
    pub async fn edges_v4(&self, url: &Url) -> Vec<SocketAddr> {
        self.edges_filtered(url, true).await
    }
    async fn edges_filtered(&self, url: &Url, ipv4_only: bool) -> Vec<SocketAddr> {
        let Some(host) = url.host_str() else {
            return vec![];
        };
        if host.parse::<IpAddr>().is_ok() || self.proxied(url) {
            return vec![];
        }
        let Ok(Ok(addrs)) = tokio::time::timeout(
            Duration::from_secs(2),
            tokio::net::lookup_host((host, url.port_or_known_default().unwrap_or(443))),
        )
        .await
        else {
            return vec![];
        };
        let mut addresses = addrs
            .filter(|addr| !ipv4_only || addr.is_ipv4())
            .collect::<Vec<_>>();
        addresses.sort_unstable();
        addresses.dedup();
        if addresses.len() <= 1 {
            return addresses;
        }
        use futures_util::{stream, StreamExt};
        let mut reachable = stream::iter(addresses)
            .map(|addr| async move {
                let start = std::time::Instant::now();
                tokio::time::timeout(
                    Duration::from_millis(400),
                    tokio::net::TcpStream::connect(addr),
                )
                .await
                .ok()?
                .ok()?;
                Some((start.elapsed(), addr))
            })
            .buffer_unordered(8)
            .filter_map(|v| async move { v })
            .collect::<Vec<_>>()
            .await;
        reachable.sort_unstable();
        reachable.into_iter().map(|(_, addr)| addr).collect()
    }
    pub async fn send(&self, request: Request) -> Result<Response> {
        let url = request.url().clone();
        let origin = url.origin().ascii_serialization();
        let use_h2 = self.h2_origins.lock().unwrap().contains(&origin);
        if !use_h2 {
            let req = request
                .try_clone()
                .context("Cannot clone transfer request")?;
            let response = if self.proxied(&url) {
                self.proxy.execute(req).await.map_err(|e| e.without_url())?
            } else {
                let raw: http::Request<Body> = req.try_into()?;
                let result =
                    tokio::time::timeout(Duration::from_secs(20), self.primary.request(raw)).await;
                let res = result
                    .map_err(|_| {
                        std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "Timed out waiting for response",
                        )
                    })?
                    .map_err(std::io::Error::other)?;
                res.map(Body::wrap).into()
            };
            if url.scheme() != "https" || !matches!(response.status().as_u16(), 403 | 426) {
                return Ok(response);
            }
            let fallback = self.fallback_client()?.execute(request).await;
            if let Ok(r) = fallback {
                if r.version() == reqwest::Version::HTTP_2 && r.status().is_success() {
                    self.h2_origins.lock().unwrap().insert(origin);
                    return Ok(r);
                }
            }
            return Ok(response);
        }
        Ok(self
            .fallback_client()?
            .execute(request)
            .await
            .map_err(|e| e.without_url())?)
    }
    fn fallback_client(&self) -> Result<&Reqwest> {
        let cell = &self.fallback[self.slot];
        if cell.get().is_none() {
            let mut b = req_builder()
                .http2_prior_knowledge()
                .http2_initial_stream_window_size(8 * 1024 * 1024)
                .http2_initial_connection_window_size(32 * 1024 * 1024)
                .http2_adaptive_window(true);
            if !self.resolver.addresses.is_empty() {
                b = b.resolve_to_addrs(&self.resolver.host, &self.resolver.addresses);
            }
            let _ = cell.set(b.build()?);
        }
        Ok(cell.get().unwrap())
    }
}
