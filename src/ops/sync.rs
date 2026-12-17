//! GitHub を介したデータ交換 (サーバーへのインバウンド通信は不要)。
//!
//! - サーバー → GitHub: 日次ブリーフを `market-data` ブランチへ push (`publish_briefs`)
//! - エージェント → GitHub: 各エージェントが自分専用の `proposals/<agent>` ブランチへ提案を push
//! - GitHub → サーバー: `proposals/*` を fetch し、検証して取り込む (`sync_proposals`)
use super::{git, state};
use crate::config::Config;
use crate::proposal;
use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const STATE_FILE: &str = "sync.json";

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct SyncState {
    pub checked_at: String,
    pub status: String,
    pub message: String,
    pub agents: Vec<AgentSync>,
    pub briefs: Option<BriefPublish>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct AgentSync {
    pub agent: String,
    pub branch: String,
    pub branch_sha: Option<String>,
    pub files: usize,
    pub accepted: usize,
    pub latest_as_of: Option<NaiveDate>,
    pub rejected: Vec<Rejected>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rejected {
    pub path: String,
    pub errors: Vec<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct BriefPublish {
    pub at: String,
    pub as_of: Option<NaiveDate>,
    pub brief_id: Option<String>,
    pub commit: Option<String>,
    pub pushed: bool,
    pub message: String,
}

/// `proposals/<date>/<agent>.json` 形式のパスを解釈する
fn parse_path(path: &str) -> Option<(NaiveDate, String)> {
    let mut it = path.strip_prefix("proposals/")?.split('/');
    let date = NaiveDate::parse_from_str(it.next()?, "%Y-%m-%d").ok()?;
    let agent = it.next()?.strip_suffix(".json")?.to_string();
    it.next().is_none().then_some((date, agent))
}

/// 単一エージェントのブランチ内容を検証し、取り込むファイル一覧を返す
pub fn check_branch_file(cfg: &Config, agent: &str, path: &str, bytes: &[u8]) -> std::result::Result<proposal::ProposalFile, Vec<String>> {
    let Some((date, file_agent)) = parse_path(path) else {
        return Err(vec!["パスは proposals/<YYYY-MM-DD>/<agent>.json である必要があります".into()]);
    };
    if file_agent != agent {
        return Err(vec![format!("{agent} のブランチに {file_agent} の提案は置けません")]);
    }
    let p: proposal::ProposalFile = serde_json::from_slice(bytes).map_err(|e| vec![format!("JSON: {e}")])?;
    let mut errors = proposal::validate(cfg, &p).errors;
    if p.as_of != date {
        errors.push(format!("as_of {} がディレクトリの日付 {date} と一致しません", p.as_of));
    }
    if p.agent != agent {
        errors.push(format!("agent フィールド {} がブランチ {agent} と一致しません", p.agent));
    }
    if errors.is_empty() { Ok(p) } else { Err(errors) }
}

/// 各エージェントのブランチを取得して proposals/ に反映する。変更があれば true
pub fn sync_proposals(cfg: &Config) -> Result<bool> {
    let root = &cfg.root;
    let d = &cfg.settings.deploy;
    let prefix = &d.proposals_branch_prefix;
    git::run(root, &["fetch", "--quiet", "--prune", "origin", &format!("+refs/heads/{prefix}*:refs/remotes/origin/{prefix}*")])?;
    let mut st: SyncState = state::read(root, STATE_FILE);
    st.checked_at = chrono::Local::now().to_rfc3339();
    st.agents.clear();
    let mut changed = false;
    for agent in &cfg.settings.agents.ids {
        let branch = format!("{prefix}{agent}");
        let rref = format!("refs/remotes/origin/{branch}");
        let mut a = AgentSync { agent: agent.clone(), branch: branch.clone(), ..Default::default() };
        if let Some(sha) = git::rev_parse(root, &rref) {
            a.branch_sha = Some(sha.clone());
            let mut keep = vec![];
            for path in git::ls_tree(root, &sha, "proposals")? {
                if path.ends_with(".gitkeep") || path.ends_with("README.md") {
                    continue;
                }
                a.files += 1;
                let bytes = git::show(root, &sha, &path)?;
                match check_branch_file(cfg, agent, &path, &bytes) {
                    Ok(p) => {
                        let dest = proposal::proposal_path(cfg, p.as_of, agent);
                        if std::fs::read(&dest).ok().as_deref() != Some(&bytes[..]) {
                            std::fs::create_dir_all(dest.parent().unwrap())?;
                            std::fs::write(&dest, &bytes)?;
                            changed = true;
                        }
                        a.accepted += 1;
                        a.latest_as_of = a.latest_as_of.max(Some(p.as_of));
                        keep.push(dest);
                    }
                    Err(errors) => a.rejected.push(Rejected { path, errors }),
                }
            }
            // ブランチを正とし、ブランチから消えた提案はローカルからも消す (ブランチが存在する場合のみ)
            for f in proposal::list_files(cfg)? {
                if f.file_stem().map(|s| s == agent.as_str()).unwrap_or(false) && !keep.contains(&f) {
                    std::fs::remove_file(&f)?;
                    changed = true;
                }
            }
        }
        st.agents.push(a);
    }
    let rejected: usize = st.agents.iter().map(|a| a.rejected.len()).sum();
    st.status = if rejected > 0 { "warning".into() } else { "ok".into() };
    st.message = format!("{} 件の提案を確認, 却下 {rejected} 件", st.agents.iter().map(|a| a.files).sum::<usize>());
    state::write(root, STATE_FILE, &st)?;
    Ok(changed)
}

/// data_branch のワークツリー (state/market-data) を最新にする。ブランチが無ければ孤立ブランチを作る
fn prepare_worktree(root: &Path, branch: &str) -> Result<PathBuf> {
    let dir = state::state_dir(root).join(branch);
    let remote = git::try_run(root, &["fetch", "--quiet", "origin", &format!("+refs/heads/{branch}:refs/remotes/origin/{branch}")])
        .and_then(|_| git::rev_parse(root, &format!("refs/remotes/origin/{branch}")));
    if !dir.join(".git").exists() {
        let _ = git::try_run(root, &["worktree", "prune"]);
        let d = dir.to_string_lossy().to_string();
        match &remote {
            Some(sha) => git::run(root, &["worktree", "add", "--quiet", "-B", branch, &d, sha])?,
            None => {
                git::run(root, &["worktree", "add", "--quiet", "--detach", &d])?;
                git::run(&dir, &["checkout", "--quiet", "--orphan", branch])?;
                git::run(&dir, &["rm", "-rfq", "--ignore-unmatch", "."])?;
                String::new()
            }
        };
    } else if let Some(sha) = &remote {
        // このブランチに書き込むのはサーバーだけなので、リモートに合わせて良い
        git::run(&dir, &["reset", "--quiet", "--hard", sha])?;
    }
    Ok(dir)
}

const DATA_README: &str = "# market-data ブランチ\n\nサーバーが自動生成する分析ブリーフです (手動で編集しないでください)。\n\n- `briefs/latest.txt` 最新の基準日\n- `briefs/<日付>/<agent>/brief.md` エージェントごとのブリーフ\n\n使い方は main ブランチの `skills/market-strategist/SKILL.md` を参照。\n";

/// 全エージェントのブリーフを生成し data_branch に commit & push する
pub fn publish_briefs(cfg: &Config, conn: &duckdb::Connection, as_of: NaiveDate, push: bool) -> Result<BriefPublish> {
    let root = &cfg.root;
    let d = &cfg.settings.deploy;
    let dir = prepare_worktree(root, &d.data_branch)?;
    let briefs = dir.join("briefs");
    let mut brief_id = None;
    for agent in &cfg.settings.agents.ids {
        let b = crate::brief::build(cfg, conn, agent, as_of)?;
        crate::brief::write(cfg, &b, &briefs.join(as_of.to_string()).join(agent))?;
        brief_id = Some(b.brief_id.clone());
    }
    std::fs::write(briefs.join("latest.txt"), format!("{as_of}\n"))?;
    std::fs::write(dir.join("README.md"), DATA_README)?;
    // 古いブリーフはワークツリーから削除 (git 履歴には残る)
    let mut dates: Vec<String> = std::fs::read_dir(&briefs)?
        .flatten()
        .filter(|e| e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    dates.sort();
    for old in dates.iter().rev().skip(d.keep_brief_days) {
        std::fs::remove_dir_all(briefs.join(old))?;
    }
    git::run(&dir, &["add", "-A"])?;
    let mut res = BriefPublish { at: chrono::Local::now().to_rfc3339(), as_of: Some(as_of), brief_id, ..Default::default() };
    if git::run(&dir, &["status", "--porcelain"])?.is_empty() {
        res.message = "変更なし".into();
    } else {
        git::run(&dir, &["-c", "user.name=invest-bot", "-c", "user.email=invest-bot@localhost", "commit", "--quiet", "-m", &format!("briefs {as_of}")])?;
        res.message = "コミットしました".into();
    }
    res.commit = git::rev_parse(&dir, "HEAD");
    if push {
        git::run(&dir, &["push", "--quiet", "origin", &format!("HEAD:refs/heads/{}", d.data_branch)]).context("push briefs")?;
        res.pushed = true;
    }
    let mut st: SyncState = state::read(root, STATE_FILE);
    st.briefs = Some(res.clone());
    state::write(root, STATE_FILE, &st)?;
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(parse_path("proposals/2026-12-15/codex.json"), Some(("2026-12-15".parse().unwrap(), "codex".into())));
        assert_eq!(parse_path("proposals/2026-12-15/x/codex.json"), None);
        assert_eq!(parse_path("other/2026-12-15/codex.json"), None);
    }

    #[test]
    fn branch_file_rules() {
        let cfg = Config::load(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        let p = proposal::tests::sample(&cfg, "codex", "2026-12-15");
        let bytes = serde_json::to_vec(&p).unwrap();
        assert!(check_branch_file(&cfg, "codex", "proposals/2026-12-15/codex.json", &bytes).is_ok());
        // 他エージェント名のファイル・日付不一致は拒否
        assert!(check_branch_file(&cfg, "claude-code", "proposals/2026-12-15/codex.json", &bytes).is_err());
        let e = check_branch_file(&cfg, "codex", "proposals/2026-12-14/codex.json", &bytes).unwrap_err();
        assert!(e.iter().any(|x| x.contains("as_of")));
    }
}
