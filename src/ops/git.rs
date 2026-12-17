//! git コマンドの薄いラッパー。GitHub のトークンはコマンドライン引数ではなく環境変数経由で渡す。
use anyhow::{Context, Result};
use std::path::Path;
use std::process::Command;

/// `INVEST_GITHUB_TOKEN` が設定されていれば、github.com への HTTPS アクセスに Basic 認証ヘッダを付与する。
/// (GIT_CONFIG_* 環境変数を使うため、ps やログにトークンが出ない)
fn command(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.current_dir(dir).env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C");
    if let Ok(token) = std::env::var("INVEST_GITHUB_TOKEN") {
        if !token.trim().is_empty() {
            use base64::Engine;
            let basic = base64::engine::general_purpose::STANDARD.encode(format!("x-access-token:{}", token.trim()));
            c.env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", "http.https://github.com/.extraheader")
                .env("GIT_CONFIG_VALUE_0", format!("AUTHORIZATION: basic {basic}"));
        }
    }
    c
}

pub fn run(dir: &Path, args: &[&str]) -> Result<String> {
    let out = command(dir).args(args).output().with_context(|| format!("spawn git {}", args.join(" ")))?;
    if !out.status.success() {
        anyhow::bail!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// 失敗しても良い問い合わせ (ブランチの存在確認など)
pub fn try_run(dir: &Path, args: &[&str]) -> Option<String> {
    run(dir, args).ok()
}

pub fn rev_parse(dir: &Path, rev: &str) -> Option<String> {
    try_run(dir, &["rev-parse", "--verify", "--quiet", &format!("{rev}^{{commit}}")])
}

/// rev 時点で paths のいずれかを最後に変更したコミット
pub fn last_commit_touching(dir: &Path, rev: &str, paths: &[String]) -> Result<String> {
    let mut args = vec!["log", "-1", "--format=%H", rev, "--"];
    args.extend(paths.iter().map(String::as_str));
    let sha = run(dir, &args)?;
    anyhow::ensure!(!sha.is_empty(), "no commit touches {paths:?} at {rev}");
    Ok(sha)
}

pub fn show(dir: &Path, rev: &str, path: &str) -> Result<Vec<u8>> {
    let out = command(dir).args(["show", &format!("{rev}:{path}")]).output()?;
    anyhow::ensure!(out.status.success(), "git show {rev}:{path}: {}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(out.stdout)
}

pub fn ls_tree(dir: &Path, rev: &str, prefix: &str) -> Result<Vec<String>> {
    Ok(run(dir, &["ls-tree", "-r", "--name-only", rev, "--", prefix])?.lines().map(String::from).collect())
}
