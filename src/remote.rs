//! HTTP range and S3 sources.
//!
//! Rules: the size comes from the Content-Range of the first range response (no HEAD, so presigned GET URLs work);
//! every answer must be 206 with the exact range asked for, so a server that ignores Range is refused rather than
//! downloaded whole; a strong ETag is sent back as If-Match so a file that changes during a read fails instead of
//! mixing two versions. URLs are shown without their query string, and keys or signatures never appear in messages.

use crate::source::{Counter, Source, Traffic};
use std::io;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Bytes asked for by the first request. They also serve the start of the file.
const FIRST: u64 = 64 << 10;

fn net(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

/// A URL safe to show: scheme, host and path, without query string, fragment or user info.
pub fn display_url(url: &str) -> String {
    let (scheme, rest) = match url.split_once("://") {
        Some((scheme, rest)) => (Some(scheme), rest),
        None => (None, url),
    };
    // Drop user info first: a password may itself contain '?' or '#'.
    let path_at = rest.find('/').unwrap_or(rest.len());
    let rest = match rest[..path_at].rfind('@') {
        Some(at) => &rest[at + 1..],
        None => rest,
    };
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    match scheme {
        Some(scheme) => format!("{scheme}://{rest}"),
        None => rest.to_owned(),
    }
}

/// Remove anything that could carry a credential from an error message.
fn scrub(msg: &str, url: &str) -> String {
    let mut s = msg.replace(url, &display_url(url));
    while let Some(q) = s.find("X-Amz-") {
        let end = s[q..].find(char::is_whitespace).map_or(s.len(), |e| q + e);
        s.replace_range(q..end, "[redacted]");
    }
    s
}

/// A file served over HTTP(S) with byte ranges.
pub struct Http {
    agent: ureq::Agent,
    url: String,
    shown: String,
    size: u64,
    etag: Option<String>,
    first: Vec<u8>,
    traffic: Counter,
}

fn agent() -> ureq::Agent {
    // ring keeps the build free of CMake and NASM, which matters for the prebuilt Python packages.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .root_certs(ureq::tls::RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(provider)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(120)))
        .user_agent(concat!("pltx/", env!("CARGO_PKG_VERSION")))
        .build()
        .new_agent()
}

impl Http {
    /// Open a URL. One range request is made at once; it gives the size and the start of the file.
    pub fn open(url: &str) -> io::Result<Self> {
        Self::open_as(url, display_url(url))
    }

    /// Like [`Http::open`], naming the file `shown` in messages.
    fn open_as(url: &str, shown: String) -> io::Result<Self> {
        let mut h = Http {
            agent: agent(),
            url: url.to_owned(),
            shown,
            size: 0,
            etag: None,
            first: vec![],
            traffic: Counter::default(),
        };
        let (status, range, etag, body) = h.get(0, FIRST, None)?;
        if status == 416 {
            return Err(net(format!("{}: the file is empty", h.shown)));
        }
        let (a, b, size) = h.check(status, range.as_deref())?;
        if a != 0 || b + 1 != body.len() as u64 || b >= FIRST {
            return Err(net(format!("{}: server sent an unexpected range", h.shown)));
        }
        h.size = size;
        h.etag = etag;
        h.first = body;
        Ok(h)
    }

    fn check(&self, status: u16, range: Option<&str>) -> io::Result<(u64, u64, u64)> {
        match status {
            206 => {}
            200 => {
                return Err(net(format!(
                    "{}: server ignored the byte range and would send the whole file; pltx reads only ranges",
                    self.shown
                )))
            }
            412 => return Err(net(format!("{}: the file changed while it was being read", self.shown))),
            403 | 401 => return Err(net(format!("{}: access denied (HTTP {status}); check the URL or credentials", self.shown))),
            404 => return Err(net(format!("{}: not found (HTTP 404)", self.shown))),
            s => return Err(net(format!("{}: HTTP {s}", self.shown))),
        }
        let r = range
            .and_then(|r| r.strip_prefix("bytes "))
            .ok_or_else(|| net(format!("{}: answer has no Content-Range", self.shown)))?;
        let parse = || -> Option<(u64, u64, u64)> {
            let (span, total) = r.split_once('/')?;
            let (a, b) = span.split_once('-')?;
            Some((a.parse().ok()?, b.parse().ok()?, total.parse().ok()?))
        };
        parse().filter(|(a, b, n)| a <= b && b < n).ok_or_else(|| {
            net(format!(
                "{}: answer has an invalid Content-Range",
                self.shown
            ))
        })
    }

    /// One range request: status, Content-Range, ETag, body (at most `len` bytes).
    fn get(
        &self,
        at: u64,
        len: u64,
        if_match: Option<&str>,
    ) -> io::Result<(u16, Option<String>, Option<String>, Vec<u8>)> {
        let mut req = self
            .agent
            .get(&self.url)
            .header("Range", format!("bytes={}-{}", at, at + len - 1));
        if let Some(e) = if_match {
            req = req.header("If-Match", e);
        }
        let mut res = req
            .call()
            .map_err(|e| net(scrub(&format!("{}: {e}", self.shown), &self.url)))?;
        let status = res.status().as_u16();
        let header = |k: &str| {
            res.headers()
                .get(k)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        let (range, etag) = (header("content-range"), header("etag"));
        if status != 206 {
            // Do not read a body that may be the whole file.
            return Ok((status, range, etag, vec![]));
        }
        let body = res
            .body_mut()
            .with_config()
            .limit(len)
            .read_to_vec()
            .map_err(|e| net(scrub(&format!("{}: {e}", self.shown), &self.url)))?;
        self.traffic.add(body.len() as u64);
        Ok((status, range, etag, body))
    }
}

impl Source for Http {
    fn len(&self) -> u64 {
        self.size
    }
    fn read_at(&self, at: u64, len: usize) -> io::Result<Vec<u8>> {
        let end = at
            .checked_add(len as u64)
            .filter(|&e| e <= self.size)
            .ok_or_else(|| net("read past the end of the file"))?;
        if end <= self.first.len() as u64 {
            return Ok(self.first[at as usize..end as usize].to_vec());
        }
        if len == 0 {
            return Ok(vec![]);
        }
        // Every ETag is compared below; only a strong one can be sent as If-Match.
        let strong = self.etag.as_deref().filter(|e| !e.starts_with("W/"));
        let (status, range, etag, body) = self.get(at, len as u64, strong)?;
        let (a, b, size) = self.check(status, range.as_deref())?;
        if size != self.size || (self.etag.is_some() && etag != self.etag) {
            return Err(net(format!(
                "{}: the file changed while it was being read",
                self.shown
            )));
        }
        if a != at || b + 1 != end || body.len() != len {
            return Err(net(format!(
                "{}: server sent a different range than asked",
                self.shown
            )));
        }
        Ok(body)
    }
    fn is_remote(&self) -> bool {
        true
    }
    fn traffic(&self) -> Option<Traffic> {
        Some(self.traffic.get())
    }
}

/// S3 settings, read from the standard AWS environment variables. `Debug` hides the secret key and session token.
#[derive(Clone, Default)]
pub struct S3Config {
    pub access_key: String,
    pub secret_key: String,
    pub session_token: Option<String>,
    pub region: String,
    /// For R2, MinIO and other S3-compatible services. Path-style addressing is used when set.
    pub endpoint: Option<String>,
}

impl std::fmt::Debug for S3Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Config")
            .field("access_key", &self.access_key)
            .field("secret_key", &"[redacted]")
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| "[redacted]"),
            )
            .field("region", &self.region)
            .field("endpoint", &self.endpoint)
            .finish()
    }
}

impl S3Config {
    /// AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY, AWS_SESSION_TOKEN, AWS_REGION (or AWS_DEFAULT_REGION) and
    /// AWS_ENDPOINT_URL_S3 (or AWS_ENDPOINT_URL).
    pub fn from_env() -> io::Result<Self> {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let endpoint = var("AWS_ENDPOINT_URL_S3").or_else(|| var("AWS_ENDPOINT_URL"));
        Ok(Self {
            access_key: var("AWS_ACCESS_KEY_ID")
                .ok_or_else(|| net("s3:// needs AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY"))?,
            secret_key: var("AWS_SECRET_ACCESS_KEY")
                .ok_or_else(|| net("s3:// needs AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY"))?,
            session_token: var("AWS_SESSION_TOKEN"),
            region: var("AWS_REGION")
                .or_else(|| var("AWS_DEFAULT_REGION"))
                .unwrap_or_else(|| {
                    if endpoint.is_some() {
                        "auto".into()
                    } else {
                        "us-east-1".into()
                    }
                }),
            endpoint,
        })
    }
}

/// Open s3://bucket/key with the given settings, through a presigned URL valid for one hour.
pub fn s3(url: &str, cfg: &S3Config) -> io::Result<Http> {
    let rest = url
        .strip_prefix("s3://")
        .ok_or_else(|| net("not an s3:// URL"))?;
    let (bucket, key) = rest
        .split_once('/')
        .filter(|(b, k)| !b.is_empty() && !k.is_empty())
        .ok_or_else(|| net("use s3://bucket/key"))?;
    let signed = presign(cfg, bucket, key, SystemTime::now(), 3600)?;
    Http::open_as(&signed, format!("s3://{bucket}/{key}"))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn sha256(b: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha256::digest(b).to_vec()
}

fn hmac(key: &[u8], msg: &str) -> Vec<u8> {
    use hmac::Mac;
    let mut m = hmac::Hmac::<sha2::Sha256>::new_from_slice(key).expect("any key length");
    m.update(msg.as_bytes());
    m.finalize().into_bytes().to_vec()
}

fn encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || (keep_slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// UTC date and time as (YYYYMMDD, YYYYMMDDTHHMMSSZ).
fn amz_date(t: SystemTime) -> (String, String) {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = (secs / 86400) as i64;
    let s = secs % 86400;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    let date = format!("{y:04}{m:02}{d:02}");
    let full = format!("{date}T{:02}{:02}{:02}Z", s / 3600, s / 60 % 60, s % 60);
    (date, full)
}

/// A SigV4 presigned GET URL for one object.
pub fn presign(
    cfg: &S3Config,
    bucket: &str,
    key: &str,
    now: SystemTime,
    expires: u32,
) -> io::Result<String> {
    let (scheme, host, path) = match &cfg.endpoint {
        Some(e) => {
            let (scheme, rest) = e
                .split_once("://")
                .ok_or_else(|| net("the S3 endpoint must start with http:// or https://"))?;
            let host = rest.trim_end_matches('/');
            ensure_host(host)?;
            (
                scheme.to_owned(),
                host.to_owned(),
                format!("/{}/{}", encode(bucket, false), encode(key, true)),
            )
        }
        None => {
            let r = cfg.region.as_str();
            let region = match r {
                "us-east-1" => "s3.amazonaws.com".to_owned(),
                r => format!("s3.{r}.amazonaws.com"),
            };
            if bucket.contains('.') {
                // A dotted bucket breaks the TLS certificate of the virtual host: use path style.
                ensure_host(&region)?;
                (
                    "https".into(),
                    region,
                    format!("/{}/{}", encode(bucket, false), encode(key, true)),
                )
            } else {
                let host = format!("{bucket}.{region}");
                ensure_host(&host)?;
                ("https".into(), host, format!("/{}", encode(key, true)))
            }
        }
    };
    if !bucket_ok(bucket) {
        return Err(net(
            "S3 bucket names are 3 to 63 characters of a-z, 0-9, '.' and '-', starting and ending with a letter or digit",
        ));
    }
    if region_bad(&cfg.region) {
        return Err(net("the S3 region may only hold a-z, 0-9 and '-'"));
    }
    let (date, stamp) = amz_date(now);
    let scope = format!("{date}/{}/s3/aws4_request", cfg.region);
    let mut q = vec![
        ("X-Amz-Algorithm".to_owned(), "AWS4-HMAC-SHA256".to_owned()),
        (
            "X-Amz-Credential".into(),
            format!("{}/{scope}", cfg.access_key),
        ),
        ("X-Amz-Date".into(), stamp.clone()),
        ("X-Amz-Expires".into(), expires.to_string()),
        ("X-Amz-SignedHeaders".into(), "host".into()),
    ];
    if let Some(t) = &cfg.session_token {
        q.push(("X-Amz-Security-Token".into(), t.clone()));
    }
    q.sort();
    let query = q
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k, false), encode(v, false)))
        .collect::<Vec<_>>()
        .join("&");
    let canonical = format!("GET\n{path}\n{query}\nhost:{host}\n\nhost\nUNSIGNED-PAYLOAD");
    let to_sign = format!(
        "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
        hex(&sha256(canonical.as_bytes()))
    );
    let mut k = hmac(format!("AWS4{}", cfg.secret_key).as_bytes(), &date);
    for part in [cfg.region.as_str(), "s3", "aws4_request"] {
        k = hmac(&k, part);
    }
    let sig = hex(&hmac(&k, &to_sign));
    Ok(format!(
        "{scheme}://{host}{path}?{query}&X-Amz-Signature={sig}"
    ))
}

fn bucket_ok(b: &str) -> bool {
    let bytes = b.as_bytes();
    (3..=63).contains(&bytes.len())
        && bytes
            .iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b".-".contains(c))
        && bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
}

fn region_bad(region: &str) -> bool {
    region.is_empty()
        || !region
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

fn ensure_host(h: &str) -> io::Result<()> {
    if h.is_empty() || h.contains(['/', '?', '#', '@']) {
        return Err(net("the S3 endpoint must be scheme://host[:port]"));
    }
    Ok(())
}

/// Open a path, an http(s):// URL or an s3:// URL.
pub fn open_any(location: &str) -> io::Result<Box<dyn Source>> {
    if location.starts_with("http://") || location.starts_with("https://") {
        return Ok(Box::new(Http::open(location)?));
    }
    if location.starts_with("s3://") {
        return Ok(Box::new(s3(location, &S3Config::from_env()?)?));
    }
    let f = crate::LocalFile::open(location)
        .map_err(|e| io::Error::new(e.kind(), format!("{location}: {e}")))?;
    Ok(Box::new(f))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aws_documented_presign_example() {
        // From the AWS S3 documentation, "Authenticating Requests: Using Query Parameters".
        let cfg = S3Config {
            access_key: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            region: "us-east-1".into(),
            ..Default::default()
        };
        let t = UNIX_EPOCH + Duration::from_secs(1369353600); // 2013-05-24T00:00:00Z
        let url = presign(&cfg, "examplebucket", "test.txt", t, 86400).unwrap();
        assert!(
            url.ends_with(
                "X-Amz-Signature=aeeed9bbccd4d02ee5c0109b86d86835f995330da4c265957d157751f604d404"
            ),
            "{url}"
        );
    }

    #[test]
    fn urls_are_shown_without_secrets() {
        assert_eq!(
            display_url("https://u:p@h.example/a/b.pltx?X-Amz-Signature=abc#x"),
            "https://h.example/a/b.pltx"
        );
        assert_eq!(
            scrub("failed X-Amz-Signature=abc now", "zzz"),
            "failed [redacted] now"
        );
    }

    #[test]
    fn user_info_with_query_characters_is_hidden() {
        assert_eq!(
            display_url("https://u:p?a#b@h.example/f.pltx?q"),
            "https://h.example/f.pltx"
        );
        assert_eq!(
            display_url("https://h.example/a@b/f.pltx"),
            "https://h.example/a@b/f.pltx"
        );
    }

    #[test]
    fn bad_buckets_and_regions_are_refused() {
        let cfg = S3Config {
            access_key: "k".into(),
            secret_key: "s".into(),
            region: "eu-west-1".into(),
            ..Default::default()
        };
        for b in ["ab", "Bucket", "evil.com/x", "a@b.example", "-abc", "abc-"] {
            assert!(presign(&cfg, b, "f", UNIX_EPOCH, 60).is_err(), "{b}");
        }
        assert!(bucket_ok("my.bucket-1"));
        let t = UNIX_EPOCH;
        let url = presign(&cfg, "my.bucket", "f.pltx", t, 60).unwrap();
        assert!(
            url.starts_with("https://s3.eu-west-1.amazonaws.com/my.bucket/f.pltx?"),
            "{url}"
        );
        let url = presign(&cfg, "mybucket", "f.pltx", t, 60).unwrap();
        assert!(
            url.starts_with("https://mybucket.s3.eu-west-1.amazonaws.com/f.pltx?"),
            "{url}"
        );
        let bad = S3Config {
            region: "eu.evil.com/".into(),
            ..cfg
        };
        assert!(presign(&bad, "mybucket", "f.pltx", t, 60).is_err());
    }
}
