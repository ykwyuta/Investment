//! プル型デプロイ: サーバーが GitHub を定期的に確認し、CI がビルドしたバイナリを取得して切り替える。
//!
//! レイアウト (install_dir):
//!   releases/<code_sha>/invest   取得済みバイナリ (コード関連パスの最終コミット SHA ごと)
//!   bin/invest -> ../releases/<code_sha>/invest   (symlink を rename で原子的に切り替える)
//! リポジトリのチェックアウト (root) は fast-forward のみで更新する。
use super::{git, state};
use crate::config::DeploySettings;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const STATE_FILE: &str = "deploy.json";

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct DeployState {
    pub status: String,
    pub message: String,
    pub checked_at: String,
    pub branch: String,
    pub checkout_sha: Option<String>,
    pub target_sha: Option<String>,
    pub target_code_sha: Option<String>,
    pub installed_code_sha: Option<String>,
    pub pinned_code_sha: Option<String>,
    #[serde(default)]
    pub history: Vec<HistoryEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub at: String,
    pub action: String,
    pub code_sha: Option<String>,
    pub checkout_sha: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Outcome {
    pub binary_changed: bool,
    pub checkout_changed: bool,
}

pub enum Fetched {
    Ready,
    /// CI のビルドがまだ終わっていない
    NotYet,
}

/// バイナリの取得元
pub trait BinarySource {
    fn fetch(&self, code_sha: &str, dest: &Path) -> Result<Fetched>;
    fn describe(&self) -> String;
}

/// GitHub Releases (タグ `<prefix><code_sha>`) から取得
pub struct ReleaseSource<'a> {
    pub client: super::github::Client,
    pub settings: &'a DeploySettings,
}

impl BinarySource for ReleaseSource<'_> {
    fn fetch(&self, code_sha: &str, dest: &Path) -> Result<Fetched> {
        let tag = format!("{}{code_sha}", self.settings.release_tag_prefix);
        match self.client.release_by_tag(&tag)? {
            None => Ok(Fetched::NotYet),
            Some(rel) if !rel.assets.iter().any(|a| a.name == self.settings.asset) => Ok(Fetched::NotYet),
            Some(rel) => {
                super::github::fetch_asset(&self.client, &rel, &self.settings.asset, dest)?;
                Ok(Fetched::Ready)
            }
        }
    }
    fn describe(&self) -> String {
        format!("GitHub release {}<sha> / {}", self.settings.release_tag_prefix, self.settings.asset)
    }
}

/// サーバー上でビルドする (CI を使わない構成、または緊急時)
pub struct LocalBuildSource {
    pub root: PathBuf,
}

impl BinarySource for LocalBuildSource {
    fn fetch(&self, code_sha: &str, dest: &Path) -> Result<Fetched> {
        let st = Command::new("cargo")
            .args(["build", "--release", "--locked"])
            .current_dir(&self.root)
            .env("INVEST_CODE_SHA", code_sha)
            .env("INVEST_BUILD_TIME", chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string())
            .status()
            .context("spawn cargo")?;
        anyhow::ensure!(st.success(), "cargo build failed");
        std::fs::copy(self.root.join("target/release/invest"), dest)?;
        Ok(Fetched::Ready)
    }
    fn describe(&self) -> String {
        "local cargo build".into()
    }
}

pub fn bin_link(install_dir: &Path) -> PathBuf {
    install_dir.join("bin/invest")
}

/// 現在 bin/invest が指しているリリースのコード SHA
pub fn installed_code_sha(install_dir: &Path) -> Option<String> {
    let target = std::fs::read_link(bin_link(install_dir)).ok()?;
    target.parent()?.file_name().map(|s| s.to_string_lossy().to_string())
}

#[cfg(unix)]
fn switch_link(install_dir: &Path, code_sha: &str) -> Result<()> {
    let link = bin_link(install_dir);
    std::fs::create_dir_all(link.parent().unwrap())?;
    let tmp = install_dir.join("bin/.invest.tmp");
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(format!("../releases/{code_sha}/invest"), &tmp)?;
    std::fs::rename(&tmp, &link)?;
    Ok(())
}

#[cfg(not(unix))]
fn switch_link(_: &Path, _: &str) -> Result<()> {
    anyhow::bail!("deploy is supported on Linux only")
}

fn now() -> String {
    chrono::Local::now().to_rfc3339()
}

/// 新しいバイナリが起動でき、期待したバージョンであることを確認する
fn smoke_test(bin: &Path, code_sha: &str, expect_sha: bool) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o755))?;
    }
    let out = Command::new(bin).arg("--version").output().with_context(|| format!("run {}", bin.display()))?;
    anyhow::ensure!(out.status.success(), "new binary failed to start");
    let v = String::from_utf8_lossy(&out.stdout);
    anyhow::ensure!(!expect_sha || v.contains(code_sha), "unexpected version output: {v}");
    Ok(())
}

fn prune(install_dir: &Path, keep: usize, protect: &[Option<String>]) -> Result<()> {
    let dir = install_dir.join("releases");
    let Ok(rd) = std::fs::read_dir(&dir) else { return Ok(()) };
    let mut entries: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    entries.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, p) in entries.into_iter().skip(keep) {
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        if !protect.iter().flatten().any(|s| *s == name) {
            std::fs::remove_dir_all(&p)?;
        }
    }
    Ok(())
}

pub struct Deployer<'a> {
    pub root: &'a Path,
    pub install_dir: &'a Path,
    pub settings: &'a DeploySettings,
    pub source: &'a dyn BinarySource,
    /// バイナリの --version に code_sha が含まれることを確認する (CI ビルドでは true)
    pub verify_version: bool,
}

impl Deployer<'_> {
    pub fn tick(&self) -> Result<Outcome> {
        let mut st: DeployState = state::read(self.root, STATE_FILE);
        st.checked_at = now();
        st.branch = self.settings.branch.clone();
        let result = self.tick_inner(&mut st);
        if let Err(e) = &result {
            st.status = "error".into();
            st.message = format!("{e:#}");
        }
        state::write(self.root, STATE_FILE, &st)?;
        result
    }

    fn tick_inner(&self, st: &mut DeployState) -> Result<Outcome> {
        let branch = &self.settings.branch;
        let remote_ref = format!("refs/remotes/origin/{branch}");
        git::run(self.root, &["fetch", "--quiet", "origin", &format!("+refs/heads/{branch}:{remote_ref}")])?;
        let target = git::rev_parse(self.root, &remote_ref).context("remote branch not found")?;
        let head = git::rev_parse(self.root, "HEAD");
        let code_sha = git::last_commit_touching(self.root, &target, &self.settings.code_paths)?;
        st.target_sha = Some(target.clone());
        st.target_code_sha = Some(code_sha.clone());
        st.installed_code_sha = installed_code_sha(self.install_dir);
        st.checkout_sha = head.clone();
        let mut out = Outcome::default();

        if let Some(pin) = &st.pinned_code_sha {
            st.status = "pinned".into();
            st.message = format!("ロールバックによりコード {pin} に固定中 (`invest deploy unpin` で解除)");
            return Ok(out);
        }

        if st.installed_code_sha.as_deref() != Some(code_sha.as_str()) {
            let rel_dir = self.install_dir.join("releases").join(&code_sha);
            let bin = rel_dir.join("invest");
            if !bin.exists() {
                std::fs::create_dir_all(&rel_dir)?;
                let partial = rel_dir.join("invest.partial");
                match self.source.fetch(&code_sha, &partial)? {
                    Fetched::NotYet => {
                        let _ = std::fs::remove_dir_all(&rel_dir);
                        st.status = "waiting_ci".into();
                        st.message = format!("コード {} のビルド成果物を待機中 ({})", &code_sha[..12.min(code_sha.len())], self.source.describe());
                        // バイナリと設定・テンプレートの整合を保つため、チェックアウトも進めない
                        return Ok(out);
                    }
                    Fetched::Ready => {
                        smoke_test(&partial, &code_sha, self.verify_version)?;
                        std::fs::rename(&partial, &bin)?;
                    }
                }
            }
            switch_link(self.install_dir, &code_sha)?;
            out.binary_changed = true;
            st.history.insert(0, HistoryEntry { at: now(), action: "install".into(), code_sha: Some(code_sha.clone()), checkout_sha: Some(target.clone()) });
            let prev = st.installed_code_sha.clone();
            st.installed_code_sha = Some(code_sha.clone());
            prune(self.install_dir, self.settings.keep_releases, &[Some(code_sha.clone()), prev])?;
        }

        if head.as_deref() != Some(target.as_str()) {
            let dirty = git::run(self.root, &["status", "--porcelain", "--untracked-files=no"])?;
            anyhow::ensure!(dirty.is_empty(), "チェックアウトに未コミットの変更があるため更新できません:\n{dirty}");
            git::run(self.root, &["merge", "--ff-only", "--quiet", &target]).context("fast-forward できません (サーバー上でコミットしないでください)")?;
            out.checkout_changed = true;
            st.checkout_sha = Some(target.clone());
            if !out.binary_changed {
                st.history.insert(0, HistoryEntry { at: now(), action: "checkout".into(), code_sha: Some(code_sha.clone()), checkout_sha: Some(target.clone()) });
            }
        }
        st.history.truncate(50);
        st.status = "ok".into();
        st.message = if out.binary_changed || out.checkout_changed { "更新しました".into() } else { "最新です".into() };
        Ok(out)
    }

    /// 直前にインストールしていたリリースへ戻し、自動更新を止める
    pub fn rollback(&self, to: Option<String>) -> Result<String> {
        let mut st: DeployState = state::read(self.root, STATE_FILE);
        let current = installed_code_sha(self.install_dir);
        let target = match to {
            Some(t) => t,
            None => st
                .history
                .iter()
                .filter(|h| h.action == "install")
                .filter_map(|h| h.code_sha.clone())
                .find(|s| Some(s) != current.as_ref() && self.install_dir.join("releases").join(s).join("invest").exists())
                .context("戻せる過去のリリースがありません")?,
        };
        anyhow::ensure!(self.install_dir.join("releases").join(&target).join("invest").exists(), "release {target} is not installed");
        switch_link(self.install_dir, &target)?;
        st.pinned_code_sha = Some(target.clone());
        st.installed_code_sha = Some(target.clone());
        st.status = "pinned".into();
        st.message = format!("{} からロールバック", current.unwrap_or_default());
        st.history.insert(0, HistoryEntry { at: now(), action: "rollback".into(), code_sha: Some(target.clone()), checkout_sha: st.checkout_sha.clone() });
        state::write(self.root, STATE_FILE, &st)?;
        Ok(target)
    }

    pub fn unpin(&self) -> Result<()> {
        let mut st: DeployState = state::read(self.root, STATE_FILE);
        st.pinned_code_sha = None;
        st.history.insert(0, HistoryEntry { at: now(), action: "unpin".into(), code_sha: None, checkout_sha: None });
        state::write(self.root, STATE_FILE, &st)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct Fake {
        ready: RefCell<bool>,
    }
    impl BinarySource for Fake {
        fn fetch(&self, code_sha: &str, dest: &Path) -> Result<Fetched> {
            if !*self.ready.borrow() {
                return Ok(Fetched::NotYet);
            }
            std::fs::write(dest, format!("#!/bin/sh\necho invest 0.1.0 code {code_sha}\n"))?;
            Ok(Fetched::Ready)
        }
        fn describe(&self) -> String {
            "fake".into()
        }
    }

    fn sh(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git").args(args).current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t").env("GIT_AUTHOR_EMAIL", "t@t").env("GIT_COMMITTER_NAME", "t").env("GIT_COMMITTER_EMAIL", "t@t")
            .output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(dir: &Path, file: &str, body: &str) -> String {
        std::fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
        std::fs::write(dir.join(file), body).unwrap();
        sh(dir, &["add", "-A"]);
        sh(dir, &["commit", "-qm", file]);
        sh(dir, &["rev-parse", "HEAD"])
    }

    #[test]
    fn pull_deploy_state_machine() {
        let t = tempfile::tempdir().unwrap();
        let (remote, dev, install) = (t.path().join("remote.git"), t.path().join("dev"), t.path().join("install"));
        sh(t.path(), &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
        sh(t.path(), &["clone", "-q", remote.to_str().unwrap(), dev.to_str().unwrap()]);
        let c1 = commit(&dev, "src/main.rs", "v1");
        sh(&dev, &["push", "-q", "origin", "HEAD:main"]);
        let root = install.join("repo");
        sh(t.path(), &["clone", "-q", remote.to_str().unwrap(), root.to_str().unwrap()]);
        let settings = DeploySettings::default();
        let fake = Fake { ready: RefCell::new(true) };
        let d = Deployer { root: &root, install_dir: &install, settings: &settings, source: &fake, verify_version: true };

        // 初回: バイナリをインストール
        let o = d.tick().unwrap();
        assert!(o.binary_changed && !o.checkout_changed);
        assert_eq!(installed_code_sha(&install).as_deref(), Some(c1.as_str()));

        // データのみのコミット: バイナリはそのまま、チェックアウトだけ進む
        let c2 = commit(&dev, "config/personas.toml", "x");
        sh(&dev, &["push", "-q", "origin", "HEAD:main"]);
        let o = d.tick().unwrap();
        assert!(!o.binary_changed && o.checkout_changed);
        assert_eq!(git::rev_parse(&root, "HEAD").unwrap(), c2);

        // コード変更 + CI 未完了: 待機し、チェックアウトも進めない
        *fake.ready.borrow_mut() = false;
        let c3 = commit(&dev, "src/main.rs", "v2");
        sh(&dev, &["push", "-q", "origin", "HEAD:main"]);
        let o = d.tick().unwrap();
        assert!(!o.binary_changed && !o.checkout_changed);
        let st: DeployState = state::read(&root, STATE_FILE);
        assert_eq!(st.status, "waiting_ci");
        assert_eq!(git::rev_parse(&root, "HEAD").unwrap(), c2);

        // CI 完了: バイナリとチェックアウトの両方を更新
        *fake.ready.borrow_mut() = true;
        let o = d.tick().unwrap();
        assert!(o.binary_changed && o.checkout_changed);
        assert_eq!(installed_code_sha(&install).as_deref(), Some(c3.as_str()));

        // ロールバック → 固定 → 解除で再び最新へ
        assert_eq!(d.rollback(None).unwrap(), c1);
        assert_eq!(installed_code_sha(&install).as_deref(), Some(c1.as_str()));
        assert!(!d.tick().unwrap().binary_changed);
        d.unpin().unwrap();
        assert!(d.tick().unwrap().binary_changed);
        assert_eq!(installed_code_sha(&install).as_deref(), Some(c3.as_str()));
    }
}
