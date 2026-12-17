//! 外部データソースからの取得処理。
pub mod fred;
pub mod reinfolib;
pub mod rss;
pub mod yahoo;

use anyhow::Result;
use std::time::Duration;

pub fn http_client(user_agent: &str) -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent(user_agent)
        .timeout(Duration::from_secs(45))
        .connect_timeout(Duration::from_secs(15))
        // 一部のサイト (FRED) は HTTP/2 でストリームをリセットすることがあるため HTTP/1.1 を使う
        .http1_only()
        .http1_title_case_headers()
        .gzip(true)
        .build()?)
}

/// URL からクエリ文字列 (API キーを含みうる) を除いた表示用文字列
pub fn redact(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

/// 取得元にレート制限 (HTTP 429) された。呼び出し側で待機・打ち切りを判断する。
#[derive(Debug)]
pub struct RateLimited {
    pub retry_after: Option<Duration>,
}

impl std::fmt::Display for RateLimited {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "rate limited (HTTP 429)")
    }
}
impl std::error::Error for RateLimited {}

pub fn rate_limited(e: &anyhow::Error) -> Option<&RateLimited> {
    e.downcast_ref::<RateLimited>()
}

/// 一時的なエラー (ネットワーク・5xx) はリトライし、429 はリトライせず [`RateLimited`] を返す。
pub fn get_text_rate_limited(client: &reqwest::blocking::Client, url: &str) -> Result<String> {
    let mut last_err = None;
    for attempt in 0..3u32 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(1000 * (1 << attempt)));
        }
        match client.get(url).send() {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    return Ok(resp.text()?);
                }
                if status.as_u16() == 429 {
                    let retry_after = resp
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.trim().parse::<u64>().ok())
                        .map(Duration::from_secs);
                    return Err(anyhow::Error::new(RateLimited { retry_after }));
                }
                last_err = Some(anyhow::anyhow!("HTTP {status} for {}", redact(url)));
                if status.is_client_error() {
                    break;
                }
            }
            Err(e) => last_err = Some(anyhow::anyhow!("request to {} failed: {}", redact(url), e.without_url())),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("request failed: {}", redact(url))))
}

/// 一時的なエラーに備えてリトライしながら本文を取得する。エラーメッセージに API キーを含めない。
pub fn get_text(client: &reqwest::blocking::Client, url: &str) -> Result<String> {
    get_text_retry(client, url, 3)
}

pub fn get_text_retry(client: &reqwest::blocking::Client, url: &str, attempts: u32) -> Result<String> {
    let mut last_err = None;
    for attempt in 0..attempts {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(1000 * (1 << attempt)));
        }
        match client.get(url).send() {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    return Ok(resp.text()?);
                }
                last_err = Some(anyhow::anyhow!("HTTP {status} for {}", redact(url)));
                if status.is_client_error() && status.as_u16() != 429 {
                    break;
                }
            }
            Err(e) => last_err = Some(anyhow::anyhow!("request to {} failed: {}", redact(url), e.without_url())),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("request failed: {}", redact(url))))
}
