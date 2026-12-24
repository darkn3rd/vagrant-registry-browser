//! Client for the public Vagrant box registry API (`vagrantcloud.com/api/v2`).

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer};
use std::time::Duration;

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
        })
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
        let resp = self
            .http
            .get(url)
            .query(query)
            .timeout(Duration::from_secs(60))
            .send()
            .with_context(|| format!("GET {url}"))?;
        let status = resp.status();
        if !status.is_success() {
            let message = resp.json::<ErrorBody>().ok().map(|b| b.message);
            return Err(ApiError {
                url: url.to_string(),
                status,
                message,
            }
            .into());
        }
        resp.json::<T>().with_context(|| format!("decoding {url}"))
    }

    pub fn search(&self, p: &SearchParams) -> Result<Vec<BoxSummary>> {
        let mut q: Vec<(&str, String)> = vec![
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
        let r: SearchResponse = self.get_json(&format!("{}/search", self.base), &q)?;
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
                write!(
                    stream,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        (base, rx)
    }

    pub const TOO_LARGE: &str = r#"{"code":8,"message":"grpc: received message larger than max (12601671 vs. 4194304)","errors":[]}"#;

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
            (429, r#"{"message":"rate limit exceeded"}"#.into()),
            (504, "<html>Gateway Time-out</html>".into()),
        ]);
        let c = Client::with_base(base);
        let e = c.user_boxes("generic").unwrap_err();
        assert!(is_too_large(&e), "{e:#}");
        let e = c.user_boxes("generic").unwrap_err();
        assert!(!is_too_large(&e));
        assert!(format!("{e:#}").contains("rate limit exceeded"));
        let e = c.user_boxes("generic").unwrap_err();
        assert!(!is_too_large(&e));
        assert!(format!("{e:#}").contains("504"));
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
        assert!(c.search_owner("generic").is_err());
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
