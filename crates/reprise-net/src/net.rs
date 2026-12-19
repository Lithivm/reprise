//! Transport clock synchronization and retrying request wrapper.
//!
//! Port of the pure portions of hiro/net.py (AGPL-3.0, reimplemented).

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::http::{HttpGet, HttpError, HttpPost, HttpResponse};

pub const DEFAULT_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36";
pub const DEFAULT_RETRIES: usize = 8;
pub const DEFAULT_BACKOFF_BASE: f64 = 0.5;
pub const DEFAULT_STREAM_IDLE_TIMEOUT: f64 = 60.0;
pub const DEFAULT_STREAM_CHUNK_SIZE: usize = 65536;

/// Thread-safe wall clock synchronized against HTTP `Date` response headers.
#[derive(Debug, Default)]
pub struct Clock {
    offset: Mutex<f64>,
}

impl Clock {
    pub fn new(offset: f64) -> Self {
        Self {
            offset: Mutex::new(offset),
        }
    }

    pub fn offset(&self) -> f64 {
        *self.offset.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Force the clock offset (hiro's `clock.offset = ...`). Used by the run
    /// context's traced HTTP layer to restore the last authoritative offset
    /// after a failed or non-authoritative response.
    pub fn set_offset(&self, offset: f64) {
        let mut guard = self.offset.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = offset;
    }

    /// Current estimated server Unix timestamp in seconds.
    pub fn now(&self) -> f64 {
        unix_now() + self.offset()
    }

    /// Update and return the clock offset from an HTTP `Date` header if valid.
    pub fn update_from_headers(&self, headers: &[(String, String)]) -> f64 {
        let Some(raw) = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("date"))
            .map(|(_, value)| value.as_str())
        else {
            return self.offset();
        };
        let Some(server) = parse_http_date(raw) else {
            return self.offset();
        };
        let offset = server - unix_now();
        let mut guard = self.offset.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = offset;
        offset
    }
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

/// Parse an HTTP-date (IMF-fixdate, RFC 850, or asctime) into Unix seconds.
pub fn parse_http_date(raw: &str) -> Option<f64> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.len() >= 5
        && tokens[0].ends_with(',')
        && tokens[2].chars().all(|c| c.is_ascii_alphabetic())
    {
        let day: u32 = tokens[1].parse().ok()?;
        let month = month_number(tokens[2])?;
        let year: i32 = tokens[3].parse().ok()?;
        let time_parts: Vec<u32> = tokens[4].split(':').map(|p| p.parse().ok()).collect::<Option<Vec<_>>>()?;
        if time_parts.len() != 3 {
            return None;
        }
        return timestamp(year, month, day, time_parts[0], time_parts[1], time_parts[2]);
    }
    if tokens.len() >= 4 && tokens[0].ends_with(',') && tokens[1].contains('-') {
        let date_parts: Vec<&str> = tokens[1].split('-').collect();
        if date_parts.len() != 3 {
            return None;
        }
        let day: u32 = date_parts[0].parse().ok()?;
        let month = month_number(date_parts[1])?;
        let short_year: i32 = date_parts[2].parse().ok()?;
        let year = if short_year >= 70 { 1900 + short_year } else { 2000 + short_year };
        let time_parts: Vec<u32> = tokens[2].split(':').map(|p| p.parse().ok()).collect::<Option<Vec<_>>>()?;
        if time_parts.len() != 3 {
            return None;
        }
        return timestamp(year, month, day, time_parts[0], time_parts[1], time_parts[2]);
    }
    if tokens.len() >= 5 && tokens[0].chars().all(|c| c.is_ascii_alphabetic()) {
        let month = month_number(tokens[1])?;
        let day: u32 = tokens[2].parse().ok()?;
        let time_parts: Vec<u32> = tokens[3].split(':').map(|p| p.parse().ok()).collect::<Option<Vec<_>>>()?;
        if time_parts.len() != 3 {
            return None;
        }
        let year: i32 = tokens[4].parse().ok()?;
        return timestamp(year, month, day, time_parts[0], time_parts[1], time_parts[2]);
    }
    None
}

fn month_number(name: &str) -> Option<u32> {
    match name.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn timestamp(year: i32, month: u32, day: u32, hour: u32, minute: u32, second: u32) -> Option<f64> {
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => return None,
    };
    if day > days_in_month {
        return None;
    }
    let y = if month <= 2 { year - 1 } else { year } as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = ((month as i64) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + (day as i64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let seconds = days * 86400 + (hour as i64) * 3600 + (minute as i64) * 60 + second as i64;
    Some(seconds as f64)
}

/// Merge default request headers without overriding caller-provided names.
pub fn merge_headers(user_agent: &str, headers: Option<&BTreeMap<String, String>>) -> BTreeMap<String, String> {
    let provided_lower: Vec<String> = headers
        .map(|map| map.keys().map(|key| key.to_lowercase()).collect())
        .unwrap_or_default();
    let mut merged = BTreeMap::new();
    for (key, value) in [
        ("User-Agent", user_agent),
        ("Accept", "*/*"),
        ("Accept-Encoding", "gzip, deflate"),
    ] {
        if !provided_lower.iter().any(|name| name == &key.to_lowercase()) {
            merged.insert(key.to_owned(), value.to_owned());
        }
    }
    if let Some(headers) = headers {
        for (key, value) in headers {
            merged.insert(key.clone(), value.clone());
        }
    }
    merged
}

pub fn is_retryable_error(error: &HttpError) -> bool {
    let text = error.to_string().to_lowercase();
    if text.contains("certificate")
        || text.contains("ssl")
        || text.contains("tls")
        || text.contains("hostname")
    {
        return false;
    }
    ["timeout", "timed out", "connect", "connection", "reset", "refused", "temporarily", "dns"]
        .iter()
        .any(|needle| text.contains(needle))
}

/// Wrapper applying hiro's default headers, GET retries/backoff, and clock updates.
pub struct HttpClient<H> {
    inner: H,
    pub user_agent: String,
    pub clock: Clock,
    pub retries: usize,
    pub backoff_base: f64,
}

impl<H> HttpClient<H> {
    pub fn new(inner: H) -> Self {
        Self {
            inner,
            user_agent: DEFAULT_UA.to_owned(),
            clock: Clock::default(),
            retries: DEFAULT_RETRIES,
            backoff_base: DEFAULT_BACKOFF_BASE,
        }
    }

    pub fn with_options(
        inner: H,
        user_agent: impl Into<String>,
        clock: Clock,
        retries: usize,
        backoff_base: f64,
    ) -> Self {
        Self {
            inner,
            user_agent: user_agent.into(),
            clock,
            retries,
            backoff_base,
        }
    }

    pub fn inner(&self) -> &H {
        &self.inner
    }
}

impl<H: HttpGet> HttpGet for HttpClient<H> {
    fn get(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        range: Option<(u64, u64)>,
    ) -> Result<HttpResponse, HttpError> {
        let merged = merge_headers(&self.user_agent, Some(headers));
        let mut attempt = 0usize;
        loop {
            match self.inner.get(url, &merged, range) {
                Ok(response) => {
                    self.clock.update_from_headers(&response.headers);
                    return Ok(response);
                }
                Err(error) => {
                    if attempt < self.retries && is_retryable_error(&error) {
                        let delay = self.backoff_base * 2f64.powi(attempt as i32);
                        attempt += 1;
                        if delay > 0.0 {
                            std::thread::sleep(Duration::from_secs_f64(delay));
                        }
                        continue;
                    }
                    return Err(HttpError::new(format!(
                        "transport failure: {} (url={url})",
                        error.message
                    )));
                }
            }
        }
    }
}

impl<H: HttpPost> HttpPost for HttpClient<H> {
    fn post(
        &self,
        url: &str,
        headers: &BTreeMap<String, String>,
        body: &[u8],
    ) -> Result<HttpResponse, HttpError> {
        let merged = merge_headers(&self.user_agent, Some(headers));
        match self.inner.post(url, &merged, body) {
            Ok(response) => {
                self.clock.update_from_headers(&response.headers);
                Ok(response)
            }
            Err(error) => Err(HttpError::new(format!(
                "transport failure: {} (url={url})",
                error.message
            ))),
        }
    }
}
