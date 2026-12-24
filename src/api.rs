//! Client for the public Vagrant box registry API (`vagrantcloud.com/api/v2`).

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const API_BASE: &str = "https://vagrantcloud.com/api/v2";
pub const PORTAL_BASE: &str = "https://portal.cloud.hashicorp.com/vagrant/discover";

/// The API returns `downloads` as a string in some endpoints and a number in others.
fn de_u64_lenient<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum N {
        S(String),
        U(u64),
        Null(()),
    }
    Ok(match N::deserialize(d)? {
        N::S(s) => s.parse().unwrap_or(0),
        N::U(u) => u,
        N::Null(_) => 0,
    })
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Provider {
    pub name: String,
    #[serde(default)]
    pub architecture: Option<String>,
    #[serde(default)]
    pub default_architecture: bool,
    #[serde(default)]
    pub hosted: bool,
    #[serde(default)]
    pub download_url: Option<String>,
    #[serde(default)]
    pub original_url: Option<String>,
    #[serde(default)]
    pub checksum: Option<String>,
    #[serde(default)]
    pub checksum_type: Option<String>,
}

impl Provider {
    pub fn arch(&self) -> &str {
        self.architecture.as_deref().unwrap_or("unknown")
    }

    pub fn url(&self) -> Option<&str> {
        self.download_url
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(self.original_url.as_deref().filter(|s| !s.is_empty()))
    }

    pub fn checksum(&self) -> Option<(&str, &str)> {
        let sum = self.checksum.as_deref().filter(|s| !s.is_empty())?;
        let kind = self
            .checksum_type
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "none")?;
        Some((kind, sum))
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Version {
    pub version: String,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub description_markdown: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub providers: Vec<Provider>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct BoxSummary {
    pub tag: String,
    pub username: String,
    pub name: String,
    #[serde(default, deserialize_with = "de_u64_lenient")]
    pub downloads: u64,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
    #[serde(default)]
    pub short_description: Option<String>,
    #[serde(default)]
    pub description_markdown: Option<String>,
    #[serde(default)]
    pub current_version: Option<Version>,
    /// Only present on the box detail endpoint.
    #[serde(default)]
    pub versions: Vec<Version>,
}

impl BoxSummary {
    pub fn version_str(&self) -> &str {
        self.current_version
            .as_ref()
            .map(|v| v.version.as_str())
            .unwrap_or("-")
    }

    /// Distinct provider names of the current version, in order of appearance.
    pub fn provider_names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if let Some(v) = &self.current_version {
            for p in &v.providers {
                if !out.contains(&p.name) {
                    out.push(p.name.clone());
                }
            }
        }
        out
    }

    /// Distinct, known architectures of the current version.
    pub fn arch_names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        if let Some(v) = &self.current_version {
            for p in &v.providers {
                let a = p.arch().to_string();
                if a != "unknown" && !out.contains(&a) {
                    out.push(a);
                }
            }
        }
        out
    }

    pub fn short_desc(&self) -> &str {
        self.short_description.as_deref().unwrap_or("")
    }

    pub fn portal_url(&self) -> String {
        format!("{PORTAL_BASE}/{}/{}", self.username, self.name)
    }
}

#[derive(Debug, Deserialize)]
struct SearchResponse {
    #[serde(default)]
    boxes: Vec<BoxSummary>,
}

#[derive(Debug, Deserialize)]
struct UserResponse {
    #[serde(default)]
    boxes: Vec<BoxSummary>,
}

#[derive(Debug, Deserialize)]
struct ErrorBody {
    message: String,
}

/// An HTTP error answer, with the API's own message when it sent one.
#[derive(Debug)]
pub struct ApiError {
    url: String,
    status: reqwest::StatusCode,
    message: Option<String>,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "GET {}: HTTP {}", self.url, self.status)?;
        match &self.message {
            Some(m) => write!(f, ": {m}"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for ApiError {}

/// True when the registry could not build the answer because it is too big. The
/// API reports this as HTTP 429, like rate limiting, so only the message tells.
pub fn is_too_large(e: &anyhow::Error) -> bool {
    e.downcast_ref::<ApiError>()
        .and_then(|e| e.message.as_deref())
        .is_some_and(|m| m.contains("message larger than max"))
}

/// The registry is limiting requests, so none was sent.
#[derive(Debug)]
pub struct RateLimited {
    pub wait: Duration,
}

impl std::fmt::Display for RateLimited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the registry is limiting requests; try again in {} s",
            whole_secs(self.wait)
        )
    }
}

impl std::error::Error for RateLimited {}

/// Seconds, rounded up, so a wait never shows as 0 before it ends.
pub fn whole_secs(d: Duration) -> u64 {
    d.as_millis().div_ceil(1000) as u64
}

/// Pause after a rate-limit answer that does not say how long to wait.
const DEFAULT_PAUSE: Duration = Duration::from_secs(60);
/// Longest pause to accept from the registry.
const MAX_PAUSE: Duration = Duration::from_secs(3600);

/// Reads a `Retry-After` header given in seconds.
fn pause_from(retry_after: Option<&str>) -> Duration {
    retry_after
        .and_then(|v| v.trim().parse().ok())
        .map(|s: u64| Duration::from_secs(s.max(1)).min(MAX_PAUSE))
        .unwrap_or(DEFAULT_PAUSE)
}

/// How long an answer is reused. Answers are kept in memory only.
const CACHE_TTL: Duration = Duration::from_secs(600);
/// Most answer text to keep; all boxes of `bento` take almost 4 MB.
const CACHE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone)]
enum Answer {
    Body(Arc<str>),
    /// The list is too large to get, which is not worth asking again either.
    TooLarge {
        status: reqwest::StatusCode,
        message: String,
    },
}

impl Answer {
    fn size(&self) -> usize {
        match self {
            Answer::Body(b) => b.len(),
            Answer::TooLarge { message, .. } => message.len(),
        }
    }
}

#[derive(Default)]
struct Cache {
    entries: HashMap<String, (Instant, Answer)>,
}

impl Cache {
    fn get(&self, key: &str, now: Instant) -> Option<Answer> {
        let (at, answer) = self.entries.get(key)?;
        (now.duration_since(*at) < CACHE_TTL).then(|| answer.clone())
    }

    /// Adds an answer, dropping expired ones and then the oldest to stay within
    /// `max_bytes`.
    fn put(&mut self, key: String, answer: Answer, now: Instant, max_bytes: usize) {
        self.entries.remove(&key);
        self.entries
            .retain(|_, (at, _)| now.duration_since(*at) < CACHE_TTL);
        if answer.size() > max_bytes {
            return;
        }
        let mut total: usize = self.entries.values().map(|(_, a)| a.size()).sum();
        while total + answer.size() > max_bytes {
            let oldest = self.entries.iter().min_by_key(|(_, (at, _))| *at);
            let Some(k) = oldest.map(|(k, _)| k.clone()) else {
                break;
            };
            if let Some((_, a)) = self.entries.remove(&k) {
                total -= a.size();
            }
        }
        self.entries.insert(key, (now, answer));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerSort {
    Downloads,
    Created,
    Updated,
}

impl ServerSort {
    pub fn as_param(self) -> &'static str {
        match self {
            ServerSort::Downloads => "downloads",
            ServerSort::Created => "created",
            ServerSort::Updated => "updated",
        }
    }
}

#[derive(Debug, Clone)]
pub struct SearchParams {
    pub query: String,
    pub provider: Option<String>,
    pub sort: ServerSort,
    pub descending: bool,
    pub limit: u32,
}

/// Largest search `limit` to ask for. The API has no working paging parameter, and
/// its answer time grows with `limit`: about 26 s for 200 boxes and 38 s for 300,
/// with a gateway timeout at 50 s.
pub const MAX_SEARCH_LIMIT: u32 = 200;

#[derive(Clone)]
pub struct Client {
    http: reqwest::blocking::Client,
    base: String,
    cache: Arc<Mutex<Cache>>,
    /// No request is sent before this time, after a rate-limit answer.
    paused_until: Arc<Mutex<Option<Instant>>>,
    /// Ask the registry even when the answer is in the cache.
    fresh: bool,
}

impl Client {
    pub fn new() -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .user_agent(concat!("vrb/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            http,
            base: API_BASE.to_string(),
            cache: Arc::default(),
            paused_until: Arc::default(),
            fresh: false,
        })
    }

    /// The same client, but it does not read from the cache. New answers still
    /// replace the cached ones.
    pub fn fresh(&self) -> Self {
        Self {
            fresh: true,
            ..self.clone()
        }
    }

    /// Time left before requests are allowed again, after a rate-limit answer.
    pub fn pause_left(&self) -> Option<Duration> {
        let until = (*self.paused_until.lock().unwrap())?;
        until
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
    }

    fn cached(&self, key: &str) -> Option<Answer> {
        if self.fresh {
            return None;
        }
        self.cache.lock().unwrap().get(key, Instant::now())
    }

    fn remember(&self, key: String, answer: Answer) {
        self.cache
            .lock()
            .unwrap()
            .put(key, answer, Instant::now(), CACHE_BYTES);
    }

    /// True when this search can be answered without a request.
    pub fn has_search(&self, p: &SearchParams) -> bool {
        self.request(&self.search_url(), &search_query(p))
            .is_ok_and(|r| self.cached(r.url().as_str()).is_some())
    }

    fn search_url(&self) -> String {
        format!("{}/search", self.base)
    }

    fn request(&self, url: &str, query: &[(&str, String)]) -> Result<reqwest::blocking::Request> {
        self.http
            .get(url)
            .query(query)
            .timeout(Duration::from_secs(60))
            .build()
            .with_context(|| format!("GET {url}"))
    }

    #[cfg(test)]
    pub fn with_base(base: String) -> Self {
        Self {
            base,
            ..Self::new().unwrap()
        }
    }

    /// Raw HTTP client, without a total timeout, for large downloads.
    pub fn http(&self) -> &reqwest::blocking::Client {
        &self.http
    }

    fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        url: &str,
        query: &[(&str, String)],
    ) -> Result<T> {
        let request = self.request(url, query)?;
        let key = request.url().to_string();
        let error = |status, message| {
            anyhow::Error::from(ApiError {
                url: url.to_string(),
                status,
                message,
            })
        };
        let decode =
            |body: &str| serde_json::from_str::<T>(body).with_context(|| format!("decoding {url}"));
        match self.cached(&key) {
            Some(Answer::Body(body)) => return decode(&body),
            Some(Answer::TooLarge { status, message }) => {
                return Err(error(status, Some(message)));
            }
            None => {}
        }
        if let Some(wait) = self.pause_left() {
            return Err(RateLimited { wait }.into());
        }
        let resp = self
            .http
            .execute(request)
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        if status.is_success() {
            let body = resp.text().with_context(|| format!("GET {url}"))?;
            let value = decode(&body)?;
            self.remember(key, Answer::Body(body.into()));
            return Ok(value);
        }
        let pause = pause_from(
            resp.headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
        );
        let message = resp.json::<ErrorBody>().ok().map(|b| b.message);
        let e = error(status, message.clone());
        if is_too_large(&e) {
            let message = message.unwrap_or_default();
            self.remember(key, Answer::TooLarge { status, message });
        } else if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            *self.paused_until.lock().unwrap() = Some(Instant::now() + pause);
            return Err(RateLimited { wait: pause }.into());
        }
        Err(e)
    }

    pub fn search(&self, p: &SearchParams) -> Result<Vec<BoxSummary>> {
        let r: SearchResponse = self.get_json(&self.search_url(), &search_query(p))?;
        Ok(r.boxes)
    }

    /// All boxes published by one user / organization.
    pub fn user_boxes(&self, user: &str) -> Result<Vec<BoxSummary>> {
        let r: UserResponse = self.get_json(&format!("{}/user/{user}", self.base), &[])?;
        Ok(r.boxes)
    }

    /// Boxes of one user found by searching, for users whose full list is too large.
    /// Boxes beyond the search limit are missing.
    pub fn search_owner(&self, user: &str) -> Result<Vec<BoxSummary>> {
        let mut boxes = self.search(&SearchParams {
            query: format!("{user}/"),
            provider: None,
            sort: ServerSort::Downloads,
            descending: true,
            limit: MAX_SEARCH_LIMIT,
        })?;
        boxes.retain(|b| b.username.eq_ignore_ascii_case(user));
        if boxes.is_empty() {
            bail!(
                "the box list of {user} is too large for the registry API, and a search found none"
            );
        }
        Ok(boxes)
    }

    pub fn box_detail(&self, user: &str, name: &str) -> Result<BoxSummary> {
        self.get_json(&format!("{}/box/{user}/{name}", self.base), &[])
    }
}

fn search_query(p: &SearchParams) -> Vec<(&'static str, String)> {
    let mut q: Vec<(&'static str, String)> = vec![
        ("q", p.query.clone()),
        ("sort", p.sort.as_param().to_string()),
        (
            "order",
            if p.descending { "desc" } else { "asc" }.to_string(),
        ),
        ("limit", p.limit.to_string()),
    ];
    if let Some(prov) = &p.provider {
        q.push(("provider", prov.clone()));
    }
    q
}

/// Splits `user/name` into its parts.
pub fn split_tag(tag: &str) -> Option<(&str, &str)> {
    let (u, n) = tag.split_once('/')?;
    if u.is_empty() || n.is_empty() || n.contains('/') {
        return None;
    }
    Some((u, n))
}

/// Answers HTTP requests from canned replies, to test without the real registry.
#[cfg(test)]
pub mod fake {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};

    /// Serves one `(status, body)` per request, in order. Returns the base URL and
    /// the request paths as they arrive.
    pub fn serve(replies: Vec<(u16, String)>) -> (String, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for (status, body) in replies {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let first = lines.next().unwrap().unwrap();
                while !lines.next().unwrap().unwrap().is_empty() {}
                let _ = tx.send(first.split(' ').nth(1).unwrap().to_string());
                let more = if body == RATE_LIMITED {
                    "Retry-After: 7\r\n"
                } else {
                    ""
                };
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\n{more}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (base, rx)
    }

    pub const TOO_LARGE: &str = r#"{"code":8,"message":"grpc: received message larger than max (12601671 vs. 4194304)","errors":[]}"#;

    /// Sent with `Retry-After: 7`.
    pub const RATE_LIMITED: &str = r#"{"message":"rate limit exceeded"}"#;

    /// A search or user answer holding these boxes.
    pub fn boxes(tags: &[&str]) -> String {
        let list: Vec<String> = tags
            .iter()
            .map(|t| {
                let (u, n) = t.split_once('/').unwrap();
                format!(r#"{{"tag":"{t}","username":"{u}","name":"{n}","downloads":"1"}}"#)
            })
            .collect();
        format!(r#"{{"boxes":[{}]}}"#, list.join(","))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn too_large_is_not_rate_limiting() {
        let (base, _rx) = fake::serve(vec![
            (429, fake::TOO_LARGE.into()),
            (504, "<html>Gateway Time-out</html>".into()),
            (429, fake::RATE_LIMITED.into()),
        ]);
        let c = Client::with_base(base);
        let e = c.user_boxes("generic").unwrap_err();
        assert!(is_too_large(&e), "{e:#}");
        assert_eq!(c.pause_left(), None);
        let e = c.user_boxes("other").unwrap_err();
        assert!(!is_too_large(&e));
        assert!(format!("{e:#}").contains("504"));
        assert_eq!(c.pause_left(), None);
        let e = c.user_boxes("other").unwrap_err();
        assert!(!is_too_large(&e));
        assert!(e.is::<RateLimited>(), "{e:#}");
        assert!(format!("{e:#}").contains("7 s"), "{e:#}");
    }

    #[test]
    fn pause_blocks_requests_but_not_cached_answers() {
        let (base, rx) = fake::serve(vec![
            (200, fake::boxes(&["bento/a"])),
            (429, fake::RATE_LIMITED.into()),
            (200, fake::boxes(&["other/a"])),
        ]);
        let c = Client::with_base(base);
        c.user_boxes("bento").unwrap();
        assert!(c.user_boxes("other").unwrap_err().is::<RateLimited>());
        let left = c.pause_left().unwrap();
        assert!(left > Duration::from_secs(5) && left <= Duration::from_secs(7));
        assert!(c.user_boxes("other").unwrap_err().is::<RateLimited>());
        assert_eq!(c.user_boxes("bento").unwrap().len(), 1);
        assert_eq!(rx.try_iter().count(), 2);
        // Requests go out again once the pause is over.
        *c.paused_until.lock().unwrap() = Some(Instant::now());
        assert_eq!(c.user_boxes("other").unwrap().len(), 1);
    }

    #[test]
    fn retry_after_seconds() {
        assert_eq!(pause_from(Some("12")), Duration::from_secs(12));
        assert_eq!(pause_from(Some("0")), Duration::from_secs(1));
        assert_eq!(pause_from(Some("999999")), MAX_PAUSE);
        assert_eq!(pause_from(None), DEFAULT_PAUSE);
        assert_eq!(
            pause_from(Some("Wed, 21 Oct 2026 07:28:00 GMT")),
            DEFAULT_PAUSE
        );
        assert_eq!(whole_secs(Duration::from_millis(1200)), 2);
    }

    #[test]
    fn repeated_requests_use_the_cache_until_fresh() {
        let (base, rx) = fake::serve(vec![
            (200, fake::boxes(&["bento/a"])),
            (200, fake::boxes(&["bento/a", "bento/b"])),
            (429, fake::TOO_LARGE.into()),
        ]);
        let c = Client::with_base(base);
        assert_eq!(c.user_boxes("bento").unwrap().len(), 1);
        assert_eq!(c.user_boxes("bento").unwrap().len(), 1);
        assert_eq!(c.fresh().user_boxes("bento").unwrap().len(), 2);
        assert_eq!(c.user_boxes("bento").unwrap().len(), 2);
        for _ in 0..2 {
            assert!(is_too_large(&c.user_boxes("generic").unwrap_err()));
        }
        assert_eq!(rx.try_iter().count(), 3);
    }

    #[test]
    fn cache_expires_and_drops_the_oldest() {
        let body = |n: usize| Answer::Body("x".repeat(n).into());
        let mut c = Cache::default();
        let t = Instant::now();
        let secs = Duration::from_secs;
        c.put("a".into(), body(40), t, 100);
        c.put("b".into(), body(40), t + secs(1), 100);
        c.put("c".into(), body(40), t + secs(2), 100);
        assert!(c.get("a", t + secs(2)).is_none());
        assert!(c.get("b", t + secs(2)).is_some());
        c.put("huge".into(), body(101), t + secs(3), 100);
        assert!(c.get("huge", t + secs(3)).is_none());
        assert!(c.get("c", t + secs(3)).is_some());
        assert!(c.get("c", t + secs(2) + CACHE_TTL).is_none());
    }

    #[test]
    fn owner_search_keeps_only_that_owner() {
        let (base, rx) = fake::serve(vec![
            (
                200,
                fake::boxes(&["generic/a", "generic-x32/b", "Generic/c"]),
            ),
            (200, fake::boxes(&["other/a"])),
        ]);
        let c = Client::with_base(base);
        let got = c.search_owner("generic").unwrap();
        let tags: Vec<&str> = got.iter().map(|b| b.tag.as_str()).collect();
        assert_eq!(tags, vec!["generic/a", "Generic/c"]);
        let req = rx.recv().unwrap();
        assert!(req.contains("q=generic%2F&"), "{req}");
        assert!(req.contains("limit=200"), "{req}");
        assert!(c.fresh().search_owner("generic").is_err());
    }

    const DETAIL: &str = r#"{"tag":"bento/ubuntu-26.04","username":"bento","name":"ubuntu-26.04","private":false,
      "downloads":"1234","created_at":"2026-06-01T00:00:00Z","updated_at":"2026-06-09T00:00:00Z",
      "short_description":"Vanilla Ubuntu","description_markdown":"Vanilla **Ubuntu**",
      "current_version":{"version":"202606.01.0","status":"active","providers":[
        {"name":"virtualbox","architecture":"amd64","default_architecture":true,"hosted":true,
         "download_url":"https://example/vb-amd64.box","checksum":"","checksum_type":"none"},
        {"name":"virtualbox","architecture":"arm64","default_architecture":false,"hosted":true,
         "download_url":"https://example/vb-arm64.box","checksum":"abc","checksum_type":"sha256"},
        {"name":"libvirt","architecture":"amd64"}]},
      "versions":[{"version":"202606.01.0","providers":[]}]}"#;

    #[test]
    fn parses_detail() {
        let b: BoxSummary = serde_json::from_str(DETAIL).unwrap();
        assert_eq!(b.downloads, 1234);
        assert_eq!(b.version_str(), "202606.01.0");
        assert_eq!(b.provider_names(), vec!["virtualbox", "libvirt"]);
        assert_eq!(b.arch_names(), vec!["amd64", "arm64"]);
        let ps = &b.current_version.as_ref().unwrap().providers;
        assert_eq!(ps[0].checksum(), None);
        assert_eq!(ps[1].checksum(), Some(("sha256", "abc")));
        assert_eq!(ps[2].url(), None);
        assert_eq!(b.versions.len(), 1);
        assert_eq!(
            b.portal_url(),
            "https://portal.cloud.hashicorp.com/vagrant/discover/bento/ubuntu-26.04"
        );
    }

    #[test]
    fn numeric_downloads() {
        let b: BoxSummary =
            serde_json::from_str(r#"{"tag":"a/b","username":"a","name":"b","downloads":42}"#)
                .unwrap();
        assert_eq!(b.downloads, 42);
    }

    #[test]
    fn tag_split() {
        assert_eq!(split_tag("bento/ubuntu"), Some(("bento", "ubuntu")));
        assert_eq!(split_tag("bento"), None);
        assert_eq!(split_tag("a/b/c"), None);
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;

    /// Hits the real registry: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn live_search_and_detail() {
        let c = Client::new().unwrap();
        let boxes = c
            .search(&SearchParams {
                query: "ubuntu".into(),
                provider: None,
                sort: ServerSort::Downloads,
                descending: true,
                limit: 5,
            })
            .unwrap();
        assert!(!boxes.is_empty());
        let d = c.box_detail("bento", "ubuntu-26.04").unwrap();
        assert!(!d.versions.is_empty());
        assert!(!c.user_boxes("bento").unwrap().is_empty());
    }
}
