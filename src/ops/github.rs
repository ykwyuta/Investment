//! GitHub Releases から CI ビルド済みバイナリを取得する (サーバーからの外向き通信のみ)。
use anyhow::{Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    pub assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
}

pub struct Client {
    http: reqwest::blocking::Client,
    repo: String,
    token: Option<String>,
}

impl Client {
    pub fn new(repo: &str, token: Option<String>) -> Result<Self> {
        let http = reqwest::blocking::Client::builder()
            .user_agent("invest-deploy")
            .timeout(Duration::from_secs(300))
            .connect_timeout(Duration::from_secs(15))
            .build()?;
        Ok(Client { http, repo: repo.into(), token: token.filter(|t| !t.trim().is_empty()) })
    }

    fn get(&self, url: &str, accept: &str) -> reqwest::blocking::RequestBuilder {
        let mut r = self.http.get(url).header("Accept", accept).header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(t) = &self.token {
            // reqwest は別ホストへのリダイレクト時に Authorization ヘッダを外す
            r = r.bearer_auth(t.trim());
        }
        r
    }

    /// タグのリリースを取得。存在しなければ None (CI 実行中など)
    pub fn release_by_tag(&self, tag: &str) -> Result<Option<Release>> {
        let url = format!("https://api.github.com/repos/{}/releases/tags/{tag}", self.repo);
        let resp = self.get(&url, "application/vnd.github+json").send().map_err(|e| anyhow::anyhow!("{}", e.without_url()))?;
        match resp.status().as_u16() {
            200 => Ok(Some(resp.json()?)),
            404 => Ok(None),
            s => anyhow::bail!("GitHub API {s} for release {tag} (トークンの権限を確認してください)"),
        }
    }

    pub fn download(&self, asset: &Asset) -> Result<Vec<u8>> {
        let resp = self.get(&asset.url, "application/octet-stream").send().map_err(|e| anyhow::anyhow!("{}", e.without_url()))?;
        anyhow::ensure!(resp.status().is_success(), "download {}: HTTP {}", asset.name, resp.status());
        let bytes = resp.bytes()?.to_vec();
        anyhow::ensure!(bytes.len() as u64 == asset.size, "download {}: size mismatch", asset.name);
        Ok(bytes)
    }
}

/// `<hex>  <file>` 形式のチェックサムを検証する
pub fn verify_sha256(bytes: &[u8], checksum_file: &str) -> Result<()> {
    let expected = checksum_file.split_whitespace().next().context("empty checksum file")?.to_lowercase();
    let actual = crate::collect::hex(&Sha256::digest(bytes));
    anyhow::ensure!(actual == expected, "sha256 mismatch: expected {expected}, got {actual}");
    Ok(())
}

/// リリースから指定アセットとそのチェックサムを取得・検証して dest に書き込む
pub fn fetch_asset(client: &Client, release: &Release, asset_name: &str, dest: &Path) -> Result<()> {
    let find = |n: &str| release.assets.iter().find(|a| a.name == n);
    let bin = find(asset_name).with_context(|| format!("release {} has no asset {asset_name}", release.tag_name))?;
    let sum = find(&format!("{asset_name}.sha256")).with_context(|| format!("release {} has no checksum", release.tag_name))?;
    let checksum = String::from_utf8(client.download(sum)?)?;
    let bytes = client.download(bin)?;
    verify_sha256(&bytes, &checksum)?;
    std::fs::write(dest, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn checksum() {
        let sum = "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824  invest";
        assert!(super::verify_sha256(b"hello", sum).is_ok());
        assert!(super::verify_sha256(b"hellO", sum).is_err());
    }

    #[test]
    fn parses_release() {
        let r: super::Release = serde_json::from_str(
            r#"{"tag_name":"build-abc","target_commitish":"abc","assets":[{"name":"invest-aarch64-unknown-linux-gnu","url":"https://api.github.com/x","size":3}]}"#,
        )
        .unwrap();
        assert_eq!(r.assets[0].size, 3);
    }
}
