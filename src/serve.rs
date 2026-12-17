//! 生成済みサイトをローカルで確認するための簡易 HTTP サーバー (読み取り専用)。
use anyhow::Result;
use std::path::{Component, Path, PathBuf};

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

pub fn serve(dir: &Path, addr: &str) -> Result<()> {
    let server = tiny_http::Server::http(addr).map_err(|e| anyhow::anyhow!("{e}"))?;
    eprintln!("serving {} at http://{addr}/", dir.display());
    for req in server.incoming_requests() {
        let resp = match resolve(dir, req.url()) {
            Some(p) => {
                let file = std::fs::File::open(&p)?;
                let ct = tiny_http::Header::from_bytes("Content-Type", content_type(&p)).unwrap();
                req.respond(tiny_http::Response::from_file(file).with_header(ct))
            }
            None => req.respond(tiny_http::Response::from_string("not found").with_status_code(404)),
        };
        if let Err(e) = resp {
            eprintln!("respond error: {e}");
        }
    }
    Ok(())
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
