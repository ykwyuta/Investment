//! 外部データソースからの取得処理。
pub mod fred;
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
