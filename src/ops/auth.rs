//! Cloudflare Access の JWT 検証。
//!
//! 認証そのものは Cloudflare Access (Google IdP) が行う。サーバーは多層防御として、
//! Cloudflare が付与する `Cf-Access-Jwt-Assertion` ヘッダ (または `CF_Authorization` Cookie) の
//! 署名・発行者・audience・有効期限を検証し、トンネルを経由しないアクセスや設定ミスを拒否する。
use anyhow::{Context, Result};
use jsonwebtoken::{decode, decode_header, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct AccessConfig {
    /// 例: myteam.cloudflareaccess.com
    pub team_domain: String,
    /// Access アプリケーションの Application Audience (AUD) タグ
    pub audience: String,
    /// 追加の許可リスト (空なら Access のポリシーのみ)
    pub allowed_emails: Vec<String>,
}

impl AccessConfig {
    /// 環境変数 CF_ACCESS_TEAM_DOMAIN / CF_ACCESS_AUD / INVEST_ALLOWED_EMAILS から読み込む
    pub fn from_env() -> Option<Self> {
        let team = std::env::var("CF_ACCESS_TEAM_DOMAIN").ok().filter(|s| !s.trim().is_empty())?;
        let aud = std::env::var("CF_ACCESS_AUD").ok().filter(|s| !s.trim().is_empty())?;
        let allowed = std::env::var("INVEST_ALLOWED_EMAILS")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        let team = team.trim().trim_start_matches("https://").trim_end_matches('/').to_string();
        Some(AccessConfig { team_domain: team, audience: aud.trim().into(), allowed_emails: allowed })
    }
    pub fn issuer(&self) -> String {
        format!("https://{}", self.team_domain)
    }
}

#[derive(Debug, Deserialize)]
struct Jwks {
    keys: Vec<Jwk>,
}
#[derive(Debug, Deserialize)]
struct Jwk {
    kid: String,
    n: String,
    e: String,
}

#[derive(Debug, Deserialize, Clone)]
pub struct Claims {
    #[serde(default)]
    pub email: String,
}

pub struct Verifier {
    cfg: AccessConfig,
    keys: Mutex<(HashMap<String, DecodingKey>, Option<Instant>)>,
    http: reqwest::blocking::Client,
}

impl Verifier {
    pub fn new(cfg: AccessConfig) -> Result<Self> {
        let http = reqwest::blocking::Client::builder().timeout(Duration::from_secs(10)).build()?;
        Ok(Verifier { cfg, keys: Mutex::new((HashMap::new(), None)), http })
    }

    #[cfg(test)]
    fn with_keys(cfg: AccessConfig, keys: HashMap<String, DecodingKey>) -> Self {
        Verifier { cfg, keys: Mutex::new((keys, Some(Instant::now()))), http: reqwest::blocking::Client::new() }
    }

    /// 公開鍵 (JWKS) を取得。1時間ごと、または未知の kid が来た時に更新 (最短1分間隔)
    fn key(&self, kid: &str) -> Result<DecodingKey> {
        let mut guard = self.keys.lock().unwrap();
        let stale = guard.1.map(|t| t.elapsed() > Duration::from_secs(3600)).unwrap_or(true);
        let can_refresh = guard.1.map(|t| t.elapsed() > Duration::from_secs(60)).unwrap_or(true);
        if (stale || !guard.0.contains_key(kid)) && can_refresh {
            let url = format!("https://{}/cdn-cgi/access/certs", self.cfg.team_domain);
            let jwks: Jwks = self.http.get(&url).send()?.error_for_status()?.json().context("parse JWKS")?;
            guard.0 = jwks
                .keys
                .into_iter()
                .filter_map(|k| Some((k.kid, DecodingKey::from_rsa_components(&k.n, &k.e).ok()?)))
                .collect();
            guard.1 = Some(Instant::now());
        }
        guard.0.get(kid).cloned().context("unknown signing key")
    }

    pub fn verify(&self, token: &str) -> Result<Claims> {
        let header = decode_header(token)?;
        anyhow::ensure!(header.alg == Algorithm::RS256, "unexpected alg");
        let kid = header.kid.context("missing kid")?;
        let key = self.key(&kid)?;
        let mut v = Validation::new(Algorithm::RS256);
        v.set_audience(&[&self.cfg.audience]);
        v.set_issuer(&[self.cfg.issuer()]);
        v.leeway = 30;
        let data = decode::<Claims>(token, &key, &v)?;
        let c = data.claims;
        if !self.cfg.allowed_emails.is_empty() {
            anyhow::ensure!(self.cfg.allowed_emails.contains(&c.email.to_lowercase()), "email not allowed");
        }
        Ok(c)
    }
}

/// リクエストヘッダから Access の JWT を取り出す
pub fn token_from_headers<'a>(headers: impl Iterator<Item = (&'a str, &'a str)>) -> Option<String> {
    let mut cookie_token = None;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("cf-access-jwt-assertion") {
            return Some(v.trim().to_string());
        }
        if k.eq_ignore_ascii_case("cookie") {
            for part in v.split(';') {
                if let Some(t) = part.trim().strip_prefix("CF_Authorization=") {
                    cookie_token = Some(t.to_string());
                }
            }
        }
    }
    cookie_token
}

#[cfg(test)]
mod tests {
    use super::*;
    use jsonwebtoken::{encode, EncodingKey, Header};

    // テスト専用の鍵 (本番では使用しない)
    const TEST_KEY: &str = include_str!("../../tests/fixtures/test-rsa.pem");
    const TEST_PUB: &str = include_str!("../../tests/fixtures/test-rsa.pub.pem");

    fn verifier(allowed: Vec<String>) -> Verifier {
        let cfg = AccessConfig { team_domain: "team.cloudflareaccess.com".into(), audience: "aud123".into(), allowed_emails: allowed };
        let mut keys = HashMap::new();
        keys.insert("k1".to_string(), DecodingKey::from_rsa_pem(TEST_PUB.as_bytes()).unwrap());
        Verifier::with_keys(cfg, keys)
    }

    fn token(aud: &str, iss: &str, exp_offset: i64, email: &str) -> String {
        let mut h = Header::new(Algorithm::RS256);
        h.kid = Some("k1".into());
        let now = chrono::Utc::now().timestamp();
        let claims = serde_json::json!({"aud": [aud], "iss": iss, "exp": now + exp_offset, "iat": now, "email": email, "sub": "u1"});
        encode(&h, &claims, &EncodingKey::from_rsa_pem(TEST_KEY.as_bytes()).unwrap()).unwrap()
    }

    #[test]
    fn verifies_access_jwt() {
        let v = verifier(vec![]);
        let iss = "https://team.cloudflareaccess.com";
        assert_eq!(v.verify(&token("aud123", iss, 300, "a@example.com")).unwrap().email, "a@example.com");
        assert!(v.verify(&token("other", iss, 300, "a@example.com")).is_err(), "wrong audience");
        assert!(v.verify(&token("aud123", "https://evil.example", 300, "a@example.com")).is_err(), "wrong issuer");
        assert!(v.verify(&token("aud123", iss, -600, "a@example.com")).is_err(), "expired");
        let mut t = token("aud123", iss, 300, "a@example.com");
        t.push('x');
        assert!(v.verify(&t).is_err(), "bad signature");
        let v = verifier(vec!["b@example.com".into()]);
        assert!(v.verify(&token("aud123", iss, 300, "a@example.com")).is_err(), "not in allowlist");
    }

    #[test]
    fn extracts_token() {
        let h = [("Cookie", "x=1; CF_Authorization=abc.def.ghi")];
        assert_eq!(token_from_headers(h.iter().map(|(a, b)| (*a, *b))).as_deref(), Some("abc.def.ghi"));
        let h = [("cf-access-jwt-assertion", "t1"), ("Cookie", "CF_Authorization=t2")];
        assert_eq!(token_from_headers(h.iter().map(|(a, b)| (*a, *b))).as_deref(), Some("t1"));
    }
}
