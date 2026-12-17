//! 提案ファイル (JSON) のスキーマ・検証・提出・DuckDBへの取り込み。
use crate::config::Config;
use anyhow::{Context, Result};
use chrono::{NaiveDate, Utc};
use duckdb::{params, Connection};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const SCHEMA_VERSION: u32 = 1;
pub const REGIMES: &[&str] = &["risk_on", "neutral", "risk_off"];
pub const STANCES: &[&str] = &["aggressive", "growth", "balanced", "conservative", "defensive"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProposalFile {
    pub schema_version: u32,
    pub agent: String,
    #[serde(default)]
    pub model: String,
    pub as_of: NaiveDate,
    pub brief_id: String,
    #[serde(default)]
    pub generated_at: String,
    pub market_view: MarketView,
    #[serde(default)]
    pub self_review: String,
    pub personas: Vec<PersonaProposal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MarketView {
    pub regime: String,
    pub summary: String,
    #[serde(default)]
    pub key_drivers: Vec<String>,
    #[serde(default)]
    pub risks: Vec<String>,
    #[serde(default)]
    pub evidence: Vec<Evidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evidence {
    pub metric: String,
    pub value: String,
    #[serde(default)]
    pub interpretation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersonaProposal {
    pub persona_id: String,
    pub stance: String,
    pub confidence: f64,
    pub horizon: String,
    pub summary: String,
    pub allocation: Vec<Allocation>,
    #[serde(default)]
    pub actions: Vec<String>,
    #[serde(default)]
    pub rationale: String,
    #[serde(default)]
    pub risks: Vec<String>,
    #[serde(default)]
    pub review_triggers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Allocation {
    pub symbol: String,
    pub weight: f64,
    #[serde(default)]
    pub rationale: String,
}

#[derive(Debug, Default)]
pub struct Validation {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

impl Validation {
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

pub fn load(path: &Path) -> Result<ProposalFile> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("parse proposal {}", path.display()))
}

pub fn validate(cfg: &Config, p: &ProposalFile) -> Validation {
    let mut v = Validation::default();
    let mut err = |s: String| v.errors.push(s);
    if p.schema_version != SCHEMA_VERSION {
        err(format!("schema_version must be {SCHEMA_VERSION}"));
    }
    if !cfg.settings.agents.ids.contains(&p.agent) {
        err(format!("unknown agent '{}' (allowed: {:?})", p.agent, cfg.settings.agents.ids));
    }
    if p.brief_id.trim().is_empty() {
        err("brief_id is empty".into());
    }
    if !REGIMES.contains(&p.market_view.regime.as_str()) {
        err(format!("market_view.regime must be one of {REGIMES:?}"));
    }
    if p.market_view.summary.trim().len() < 20 {
        err("market_view.summary is too short".into());
    }
    let mut seen = BTreeMap::new();
    for pp in &p.personas {
        let ctx = format!("persona {}", pp.persona_id);
        let Some(persona) = cfg.persona(&pp.persona_id) else {
            err(format!("{ctx}: unknown persona_id"));
            continue;
        };
        if seen.insert(pp.persona_id.clone(), ()).is_some() {
            err(format!("{ctx}: duplicated"));
        }
        if !STANCES.contains(&pp.stance.as_str()) {
            err(format!("{ctx}: stance must be one of {STANCES:?}"));
        }
        if !(0.0..=1.0).contains(&pp.confidence) {
            err(format!("{ctx}: confidence must be within 0..1"));
        }
        if pp.allocation.is_empty() {
            err(format!("{ctx}: allocation is empty"));
        }
        let mut sum = 0.0;
        let mut by_class: BTreeMap<String, f64> = BTreeMap::new();
        let mut symbols = BTreeMap::new();
        for a in &pp.allocation {
            if symbols.insert(a.symbol.clone(), ()).is_some() {
                err(format!("{ctx}: symbol {} listed twice", a.symbol));
            }
            if !(a.weight.is_finite() && a.weight >= 0.0) {
                err(format!("{ctx}: weight of {} must be >= 0", a.symbol));
            }
            sum += a.weight;
            match cfg.instrument(&a.symbol) {
                Some(i) if i.investable => *by_class.entry(i.asset_class.clone()).or_default() += a.weight,
                _ if cfg.stock(&a.symbol).is_some() => err(format!(
                    "{ctx}: {} は構成銘柄の分析専用の個別株で、配分には使えません (ETF 等の investable な銘柄を使ってください)",
                    a.symbol
                )),
                _ => err(format!("{ctx}: {} is not an investable symbol in config/universe.toml", a.symbol)),
            }
            if let Some(max) = persona.max_weight_per_symbol {
                if a.weight > max + 1e-9 {
                    err(format!("{ctx}: {} weight {:.3} exceeds max_weight_per_symbol {max}", a.symbol, a.weight));
                }
            }
        }
        if (sum - 1.0).abs() > 0.005 {
            err(format!("{ctx}: allocation weights sum to {sum:.4}, must be 1.0"));
        }
        for (class, max) in &persona.max_weight_per_asset_class {
            let w = by_class.get(class).copied().unwrap_or(0.0);
            if w > max + 1e-9 {
                err(format!("{ctx}: asset class {class} weight {w:.3} exceeds limit {max}"));
            }
        }
        if pp.rationale.trim().is_empty() {
            v.warnings.push(format!("{ctx}: rationale is empty"));
        }
    }
    for persona in &cfg.personas {
        if !seen.contains_key(&persona.id) {
            v.errors.push(format!("persona {} is missing", persona.id));
        }
    }
    v
}

pub fn proposal_path(cfg: &Config, as_of: NaiveDate, agent: &str) -> PathBuf {
    cfg.proposals_dir().join(as_of.to_string()).join(format!("{agent}.json"))
}

/// 検証して proposals/<as_of>/<agent>.json に保存する。他エージェントのファイルは読まない。
pub fn submit(cfg: &Config, agent: &str, file: &Path, force: bool) -> Result<PathBuf> {
    let mut p = load(file)?;
    anyhow::ensure!(p.agent == agent, "agent in file ('{}') does not match --agent ({agent})", p.agent);
    let v = validate(cfg, &p);
    for w in &v.warnings {
        eprintln!("warning: {w}");
    }
    if !v.ok() {
        for e in &v.errors {
            eprintln!("error: {e}");
        }
        anyhow::bail!("proposal is invalid ({} errors)", v.errors.len());
    }
    if p.generated_at.is_empty() {
        p.generated_at = Utc::now().to_rfc3339();
    }
    let dest = proposal_path(cfg, p.as_of, agent);
    anyhow::ensure!(
        force || !dest.exists(),
        "{} already exists (use --force to overwrite)",
        dest.display()
    );
    std::fs::create_dir_all(dest.parent().unwrap())?;
    std::fs::write(&dest, serde_json::to_string_pretty(&p)? + "\n")?;
    Ok(dest)
}

/// proposals/ 以下の全提案を列挙する (日付昇順)。
pub fn list_files(cfg: &Config) -> Result<Vec<PathBuf>> {
    let mut out = vec![];
    let dir = cfg.proposals_dir();
    if !dir.exists() {
        return Ok(out);
    }
    for d in std::fs::read_dir(&dir)? {
        let d = d?.path();
        if !d.is_dir() || NaiveDate::parse_from_str(&d.file_name().unwrap().to_string_lossy(), "%Y-%m-%d").is_err() {
            continue;
        }
        for f in std::fs::read_dir(&d)? {
            let f = f?.path();
            if f.extension().map(|e| e == "json").unwrap_or(false) {
                out.push(f);
            }
        }
    }
    out.sort();
    Ok(out)
}

pub fn proposal_id(as_of: NaiveDate, agent: &str, persona: &str) -> String {
    format!("{as_of}_{agent}_{persona}")
}

/// 全提案ファイルを DuckDB に取り込む (毎回作り直す)。不正なファイルは警告してスキップ。
pub fn ingest(cfg: &Config, conn: &Connection) -> Result<Vec<ProposalFile>> {
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch("DELETE FROM proposals; DELETE FROM proposal_allocations;")?;
    let mut loaded = vec![];
    for path in list_files(cfg)? {
        let bytes = std::fs::read(&path)?;
        let p: ProposalFile = match serde_json::from_slice(&bytes) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("skip {}: {e}", path.display());
                continue;
            }
        };
        let sha = crate::collect::hex(&Sha256::digest(&bytes));
        for pp in &p.personas {
            let id = proposal_id(p.as_of, &p.agent, &pp.persona_id);
            tx.execute(
                "INSERT OR REPLACE INTO proposals VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, TRY_CAST(? AS TIMESTAMP))",
                params![
                    id,
                    p.as_of,
                    p.agent,
                    p.model,
                    pp.persona_id,
                    p.market_view.regime,
                    pp.stance,
                    pp.confidence,
                    pp.horizon,
                    pp.summary,
                    p.brief_id,
                    sha,
                    p.generated_at.get(..19).unwrap_or("")
                ],
            )?;
            for a in &pp.allocation {
                let class = cfg.instrument(&a.symbol).map(|i| i.asset_class.clone());
                tx.execute(
                    "INSERT OR REPLACE INTO proposal_allocations VALUES (?, ?, ?, ?, ?)",
                    params![id, a.symbol, class, a.weight, a.rationale],
                )?;
            }
        }
        loaded.push(p);
    }
    tx.commit()?;
    Ok(loaded)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn sample(cfg: &Config, agent: &str, as_of: &str) -> ProposalFile {
        ProposalFile {
            schema_version: 1,
            agent: agent.into(),
            model: "test".into(),
            as_of: as_of.parse().unwrap(),
            brief_id: "abc".into(),
            generated_at: String::new(),
            market_view: MarketView {
                regime: "neutral".into(),
                summary: "テスト用の市場見通しです。十分な長さを持たせています。".into(),
                key_drivers: vec![],
                risks: vec![],
                evidence: vec![],
            },
            self_review: String::new(),
            personas: cfg
                .personas
                .iter()
                .map(|p| PersonaProposal {
                    persona_id: p.id.clone(),
                    stance: "balanced".into(),
                    confidence: 0.5,
                    horizon: "3m".into(),
                    summary: "s".into(),
                    allocation: p
                        .benchmark
                        .iter()
                        .map(|(s, w)| Allocation { symbol: s.clone(), weight: *w, rationale: String::new() })
                        .collect(),
                    actions: vec![],
                    rationale: "r".into(),
                    risks: vec![],
                    review_triggers: vec![],
                })
                .collect(),
        }
    }

    fn cfg() -> Config {
        Config::load(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    #[test]
    fn valid_sample() {
        let c = cfg();
        let v = validate(&c, &sample(&c, "codex", "2026-01-05"));
        assert!(v.ok(), "{:?}", v.errors);
    }

    #[test]
    fn detects_errors() {
        let c = cfg();
        let mut p = sample(&c, "codex", "2026-01-05");
        p.personas[0].allocation[0].weight += 0.2;
        p.personas[1].allocation.push(Allocation { symbol: "^N225".into(), weight: 0.0, rationale: String::new() });
        p.personas[2].allocation =
            vec![Allocation { symbol: "BTC-USD".into(), weight: 1.0, rationale: String::new() }];
        p.personas.pop();
        let v = validate(&c, &p);
        let all = v.errors.join("\n");
        assert!(all.contains("sum to"), "{all}");
        assert!(all.contains("not an investable"), "{all}");
        assert!(all.contains("crypto"), "{all}");
        assert!(all.contains("is missing"), "{all}");
    }
}
