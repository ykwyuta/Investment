//! state/ 以下の運用状態ファイル (JSON) と、バッチ・デプロイの排他ロック。
use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Serialize};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub fn state_dir(root: &Path) -> PathBuf {
    root.join("state")
}

pub fn read<T: DeserializeOwned + Default>(root: &Path, name: &str) -> T {
    std::fs::read_to_string(state_dir(root).join(name))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// 一時ファイルに書いてから rename する (読み手が壊れた JSON を見ないように)
pub fn write<T: Serialize>(root: &Path, name: &str, value: &T) -> Result<()> {
    let dir = state_dir(root);
    std::fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".{name}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&tmp, dir.join(name))?;
    Ok(())
}

/// 運用ログ (JSON Lines) に1行追記し、最新 500 行に切り詰める
pub fn log_event(root: &Path, kind: &str, status: &str, message: &str) -> Result<()> {
    let dir = state_dir(root);
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("ops-log.jsonl");
    let line = serde_json::json!({
        "at": chrono::Local::now().to_rfc3339(), "kind": kind, "status": status, "message": message,
        "version": super::CODE_SHA,
    });
    let mut lines: Vec<String> = std::fs::read_to_string(&path).unwrap_or_default().lines().map(String::from).collect();
    lines.push(line.to_string());
    let start = lines.len().saturating_sub(500);
    let tmp = dir.join(".ops-log.tmp");
    std::fs::write(&tmp, lines[start..].join("\n") + "\n")?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

pub fn tail_log(root: &Path, n: usize) -> Vec<serde_json::Value> {
    let text = std::fs::read_to_string(state_dir(root).join("ops-log.jsonl")).unwrap_or_default();
    let mut v: Vec<serde_json::Value> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let start = v.len().saturating_sub(n);
    v.drain(..start);
    v.reverse();
    v
}

/// DuckDB は単一プロセスのみ書き込み可能なため、収集・サイト生成・デプロイを排他する。
pub struct Lock {
    _file: File,
}

pub const LOCK_HELD_ENV: &str = "INVEST_LOCK_HELD";

impl Lock {
    pub fn acquire(root: &Path, wait: Duration) -> Result<Option<Lock>> {
        // 親プロセス (ops tick) がロックを保持して子プロセスを起動した場合
        if std::env::var(LOCK_HELD_ENV).is_ok() {
            return Ok(None);
        }
        let dir = state_dir(root);
        std::fs::create_dir_all(&dir)?;
        let file = File::options().create(true).truncate(false).write(true).open(dir.join("invest.lock"))?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => {
                    let _ = file.set_len(0);
                    let _ = std::fs::write(dir.join("invest.lock.info"), format!("{} {}", std::process::id(), chrono::Local::now().to_rfc3339()));
                    return Ok(Some(Lock { _file: file }));
                }
                Err(std::fs::TryLockError::WouldBlock) if start.elapsed() < wait => std::thread::sleep(Duration::from_secs(2)),
                Err(std::fs::TryLockError::WouldBlock) => anyhow::bail!("another invest process holds {}", dir.join("invest.lock").display()),
                Err(std::fs::TryLockError::Error(e)) => return Err(e).context("lock"),
            }
        }
    }
}
