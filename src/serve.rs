//! 生成済みサイトの配信 (読み取り専用) と運用 API。
//!
//! - Cloudflare Access の設定 (CF_ACCESS_TEAM_DOMAIN / CF_ACCESS_AUD) があれば、全リクエストで JWT を検証する
//! - /api/health  : 稼働確認 (認証不要・バージョンのみ)
//! - /api/me      : ログイン中のユーザー
//! - /api/runtime : 稼働中バージョン・デプロイ/同期状態・運用ログ (state/ から読む。DuckDB は開かない)
//! - デプロイで bin/invest の symlink が切り替わると自動終了し、systemd (Restart=always) が新バイナリで再起動する
use crate::ops::{self, auth, state};
use anyhow::Result;
use serde_json::json;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

fn content_type(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "json" => "application/json",
        "parquet" => "application/octet-stream",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        _ => "application/octet-stream",
    }
}

/// URL パスを安全にファイルパスへ変換する (ディレクトリトラバーサルを拒否)
pub fn resolve(root: &Path, url: &str) -> Option<PathBuf> {
    let path = url.split(['?', '#']).next().unwrap_or("/");
    let rel = Path::new(path.trim_start_matches('/'));
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    let mut p = root.join(rel);
    if p.is_dir() {
        p = p.join("index.html");
    }
    p.is_file().then_some(p)
}

pub struct ServeOptions {
    pub root: PathBuf,
    pub site_dir: PathBuf,
    pub addr: String,
    pub threads: usize,
    pub insecure_no_auth: bool,
}

fn header(name: &str, value: &str) -> tiny_http::Header {
    tiny_http::Header::from_bytes(name.as_bytes(), value.as_bytes()).unwrap()
}

fn with_common<R: std::io::Read>(resp: tiny_http::Response<R>, ct: &str) -> tiny_http::Response<R> {
    resp.with_header(header("Content-Type", ct))
        .with_header(header("X-Content-Type-Options", "nosniff"))
        .with_header(header("Referrer-Policy", "same-origin"))
        .with_header(header("X-Frame-Options", "DENY"))
        .with_header(header("Cache-Control", "no-cache"))
}

fn json_resp(v: serde_json::Value, code: u16) -> tiny_http::Response<std::io::Cursor<Vec<u8>>> {
    with_common(tiny_http::Response::from_data(v.to_string().into_bytes()).with_status_code(code), "application/json")
}

fn runtime(root: &Path, started: &str, auth_enabled: bool) -> serde_json::Value {
    let deploy: serde_json::Value = state::read(root, ops::deploy::STATE_FILE);
    let sync: serde_json::Value = state::read(root, ops::sync::STATE_FILE);
    let lock = std::fs::read_to_string(state::state_dir(root).join("invest.lock.info")).unwrap_or_default();
    json!({
        "version": ops::VERSION, "code_sha": ops::CODE_SHA, "build_time": ops::BUILD_TIME,
        "started_at": started, "pid": std::process::id(), "auth_enabled": auth_enabled,
        "now": chrono::Local::now().to_rfc3339(),
        "deploy": deploy, "sync": sync, "ops_log": state::tail_log(root, 60), "last_lock": lock.trim(),
    })
}

/// systemd から symlink 経由で起動されている場合、デプロイで symlink の先が変わったら終了する
fn watch_for_upgrade() {
    let Some(launch) = std::env::args().next().map(PathBuf::from) else { return };
    if !launch.is_absolute() || std::fs::symlink_metadata(&launch).map(|m| !m.file_type().is_symlink()).unwrap_or(true) {
        return;
    }
    let Ok(initial) = std::fs::canonicalize(&launch) else { return };
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_secs(15));
        if let Ok(now) = std::fs::canonicalize(&launch) {
            if now != initial {
                eprintln!("binary switched to {} — exiting for restart", now.display());
                std::process::exit(0);
            }
        }
    });
}

fn is_loopback(addr: &str) -> bool {
    addr.starts_with("127.") || addr.starts_with("localhost") || addr.starts_with("[::1]")
}

pub fn serve(opts: ServeOptions) -> Result<()> {
    let verifier = match auth::AccessConfig::from_env() {
        Some(c) => {
            eprintln!("Cloudflare Access JWT verification enabled (team {}, aud {}…)", c.team_domain, &c.audience[..6.min(c.audience.len())]);
            Some(Arc::new(auth::Verifier::new(c)?))
        }
        None => {
            anyhow::ensure!(
                is_loopback(&opts.addr) || opts.insecure_no_auth,
                "CF_ACCESS_TEAM_DOMAIN / CF_ACCESS_AUD が未設定です。ループバック以外で待ち受ける場合は認証設定が必須です (--insecure-no-auth で無効化)"
            );
            eprintln!("warning: Cloudflare Access JWT verification is disabled");
            None
        }
    };
    let server = Arc::new(tiny_http::Server::http(&opts.addr).map_err(|e| anyhow::anyhow!("{e}"))?);
    eprintln!("serving {} at http://{}/ ({})", opts.site_dir.display(), opts.addr, ops::LONG_VERSION);
    watch_for_upgrade();
    let started = chrono::Local::now().to_rfc3339();
    let opts = Arc::new(opts);
    let mut handles = vec![];
    for _ in 0..opts.threads.max(1) {
        let (server, verifier, opts, started) = (server.clone(), verifier.clone(), opts.clone(), started.clone());
        handles.push(std::thread::spawn(move || {
            for req in server.incoming_requests() {
                if let Err(e) = handle(req, &opts, verifier.as_deref(), &started) {
                    eprintln!("respond error: {e}");
                }
            }
        }));
    }
    for h in handles {
        let _ = h.join();
    }
    Ok(())
}

fn handle(req: tiny_http::Request, opts: &ServeOptions, verifier: Option<&auth::Verifier>, started: &str) -> std::io::Result<()> {
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("/").to_string();
    if path == "/api/health" {
        return req.respond(json_resp(json!({"ok": true, "version": ops::LONG_VERSION}), 200));
    }
    let mut email = None;
    if let Some(v) = verifier {
        let token = auth::token_from_headers(req.headers().iter().map(|h| (h.field.as_str().as_str(), h.value.as_str())));
        match token.map(|t| v.verify(&t)) {
            Some(Ok(c)) => email = Some(c.email),
            Some(Err(e)) => {
                eprintln!("access denied: {e}");
                return req.respond(json_resp(json!({"error": "invalid Cloudflare Access token"}), 403));
            }
            None => return req.respond(json_resp(json!({"error": "Cloudflare Access token required"}), 403)),
        }
    }
    match path.as_str() {
        "/api/me" => req.respond(json_resp(json!({"email": email, "auth_enabled": verifier.is_some()}), 200)),
        "/api/runtime" => req.respond(json_resp(runtime(&opts.root, started, verifier.is_some()), 200)),
        _ => match resolve(&opts.site_dir, &url) {
            Some(p) => {
                let file = std::fs::File::open(&p)?;
                req.respond(with_common(tiny_http::Response::from_file(file), content_type(&p)))
            }
            None => req.respond(with_common(tiny_http::Response::from_string("not found").with_status_code(404), "text/plain; charset=utf-8")),
        },
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_traversal() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(super::resolve(root, "/../etc/passwd").is_none());
        assert!(super::resolve(root, "/Cargo.toml?x=1").is_some());
    }
}
