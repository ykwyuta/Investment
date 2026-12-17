//! 設定ファイル (config/*.toml) の読み込み。
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
pub struct Settings {
    pub paths: Paths,
    pub collect: CollectSettings,
    pub agents: Agents,
    pub evaluation: Evaluation,
    #[serde(default)]
    pub deploy: DeploySettings,
}

/// プル型デプロイと GitHub 経由のデータ同期の設定
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct DeploySettings {
    /// owner/name
    pub github_repo: String,
    /// デプロイ対象ブランチ
    pub branch: String,
    /// バイナリに影響するパス。これらを最後に変更したコミットの SHA がリリースのタグになる
    pub code_paths: Vec<String>,
    pub release_tag_prefix: String,
    /// サーバーが取得するアセット名
    pub asset: String,
    pub keep_releases: usize,
    /// サーバーがブリーフを公開するブランチ
    pub data_branch: String,
    /// エージェントが提案を push するブランチの接頭辞 (proposals/<agent>)
    pub proposals_branch_prefix: String,
    /// data_branch に残すブリーフの日数 (履歴は git に残る)
    pub keep_brief_days: usize,
}

impl Default for DeploySettings {
    fn default() -> Self {
        DeploySettings {
            github_repo: String::new(),
            branch: "main".into(),
            code_paths: ["src", "templates", "assets", "build.rs", "Cargo.toml", "Cargo.lock"].map(String::from).to_vec(),
            release_tag_prefix: "build-".into(),
            asset: "invest-aarch64-unknown-linux-gnu".into(),
            keep_releases: 5,
            data_branch: "market-data".into(),
            proposals_branch_prefix: "proposals/".into(),
            keep_brief_days: 30,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Paths {
    pub database: String,
    pub proposals: String,
    pub site_out: String,
    pub work: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CollectSettings {
    pub initial_range: String,
    pub incremental_range: String,
    pub request_interval_ms: u64,
    pub user_agent: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Agents {
    pub ids: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Evaluation {
    pub horizons: Vec<i64>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Instrument {
    pub symbol: String,
    pub name: String,
    pub asset_class: String,
    pub region: String,
    pub currency: String,
    pub investable: bool,
    #[serde(default)]
    pub synthetic: bool,
}

/// 構成銘柄の分析に使う個別株 (配分には使えない分析専用データ)
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Stock {
    pub symbol: String,
    pub name: String,
    pub sector: String,
    pub groups: Vec<String>,
}

impl Stock {
    /// ティッカーから地域と通貨を判定する (.T は東証)
    pub fn region(&self) -> &'static str {
        if self.symbol.ends_with(".T") { "JP" } else { "US" }
    }
    pub fn currency(&self) -> &'static str {
        if self.symbol.ends_with(".T") { "JPY" } else { "USD" }
    }
}

/// ETF ごとの代表的な構成銘柄グループ
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ConstituentGroup {
    pub id: String,
    pub name: String,
    pub etf: String,
    #[serde(default)]
    pub related_etfs: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct ConstituentsFile {
    #[serde(default)]
    groups: Vec<ConstituentGroup>,
    #[serde(default)]
    stocks: Vec<Stock>,
}

/// 首都圏不動産の取得・集計設定 (config/realestate.toml)
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RealEstateSettings {
    pub prefectures: Vec<String>,
    pub start_year: i32,
    pub refresh_quarters: u32,
    pub refresh_days: i64,
    pub request_interval_ms: u64,
    #[serde(default)]
    pub exclude_remarks: Vec<String>,
    pub min_transactions: usize,
}

/// 集計エリア: 市区町村コードの列挙または範囲
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RealEstateArea {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub codes: Vec<String>,
    #[serde(default)]
    pub ranges: Vec<[u32; 2]>,
}

impl RealEstateArea {
    pub fn contains(&self, municipality_code: &str) -> bool {
        if self.codes.iter().any(|c| c == municipality_code) {
            return true;
        }
        match municipality_code.parse::<u32>() {
            Ok(n) => self.ranges.iter().any(|[a, b]| (*a..=*b).contains(&n)),
            Err(_) => false,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct RealEstate {
    pub realestate: RealEstateSettings,
    pub areas: Vec<RealEstateArea>,
}

#[derive(Debug, Clone, Deserialize)]
struct UniverseFile {
    instruments: Vec<Instrument>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FredSeries {
    pub id: String,
    pub name: String,
    pub unit: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct NewsFeed {
    pub id: String,
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Sources {
    #[serde(default)]
    pub fred: Vec<FredSeries>,
    #[serde(default)]
    pub news: Vec<NewsFeed>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Persona {
    pub id: String,
    pub name: String,
    pub age: u32,
    pub occupation: String,
    pub base_currency: String,
    pub investable_assets_jpy: i64,
    pub monthly_contribution_jpy: i64,
    pub annual_income_jpy: i64,
    pub risk_tolerance: u8,
    pub horizon_years: u32,
    pub goals: Vec<String>,
    pub constraints: Vec<String>,
    pub liquidity_needs: String,
    pub tax_accounts: Vec<String>,
    #[serde(default)]
    pub notes: String,
    pub benchmark: BTreeMap<String, f64>,
    #[serde(default)]
    pub max_weight_per_asset_class: BTreeMap<String, f64>,
    #[serde(default)]
    pub max_weight_per_symbol: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
struct PersonasFile {
    personas: Vec<Persona>,
}

/// すべての設定をまとめたもの。`root` はリポジトリのルート。
#[derive(Debug, Clone)]
pub struct Config {
    pub root: PathBuf,
    pub settings: Settings,
    pub instruments: Vec<Instrument>,
    /// 構成銘柄の分析用 (config/constituents.toml、無ければ空)
    pub groups: Vec<ConstituentGroup>,
    pub stocks: Vec<Stock>,
    /// 首都圏不動産 (config/realestate.toml、無ければ None)
    pub realestate: Option<RealEstate>,
    pub sources: Sources,
    pub personas: Vec<Persona>,
}

fn read_toml<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("parse {}", path.display()))
}

impl Config {
    pub fn load(root: &Path) -> Result<Self> {
        let cfg = root.join("config");
        let settings: Settings = read_toml(&cfg.join("settings.toml"))?;
        let universe: UniverseFile = read_toml(&cfg.join("universe.toml"))?;
        let sources: Sources = read_toml(&cfg.join("sources.toml"))?;
        let personas: PersonasFile = read_toml(&cfg.join("personas.toml"))?;
        let constituents_path = cfg.join("constituents.toml");
        let constituents: ConstituentsFile =
            if constituents_path.exists() { read_toml(&constituents_path)? } else { ConstituentsFile::default() };
        let c = Config {
            root: root.to_path_buf(),
            settings,
            instruments: universe.instruments,
            groups: constituents.groups,
            stocks: constituents.stocks,
            realestate: {
                let p = cfg.join("realestate.toml");
                if p.exists() { Some(read_toml(&p)?) } else { None }
            },
            sources,
            personas: personas.personas,
        };
        c.check()?;
        Ok(c)
    }

    fn check(&self) -> Result<()> {
        for g in &self.groups {
            anyhow::ensure!(
                self.instrument(&g.etf).map(|i| i.investable && !i.synthetic).unwrap_or(false),
                "constituent group {}: etf {} must be an investable instrument in universe.toml",
                g.id,
                g.etf
            );
            for e in &g.related_etfs {
                anyhow::ensure!(self.instrument(e).is_some(), "constituent group {}: unknown related etf {e}", g.id);
            }
        }
        if let Some(re) = &self.realestate {
            let mut ids = std::collections::HashSet::new();
            for a in &re.areas {
                anyhow::ensure!(ids.insert(a.id.as_str()), "realestate area {} is listed twice", a.id);
                anyhow::ensure!(!a.codes.is_empty() || !a.ranges.is_empty(), "realestate area {} has no codes", a.id);
            }
            for p in &re.realestate.prefectures {
                anyhow::ensure!(p.len() == 2 && p.chars().all(|c| c.is_ascii_digit()), "realestate: bad prefecture code {p}");
            }
        }
        let mut seen = std::collections::HashSet::new();
        for s in &self.stocks {
            anyhow::ensure!(seen.insert(s.symbol.as_str()), "stock {} is listed twice", s.symbol);
            anyhow::ensure!(self.instrument(&s.symbol).is_none(), "stock {} is also in universe.toml", s.symbol);
            anyhow::ensure!(!s.groups.is_empty(), "stock {} has no group", s.symbol);
            for g in &s.groups {
                anyhow::ensure!(self.groups.iter().any(|x| &x.id == g), "stock {}: unknown group {g}", s.symbol);
            }
        }
        for p in &self.personas {
            let sum: f64 = p.benchmark.values().sum();
            anyhow::ensure!((sum - 1.0).abs() < 1e-6, "persona {}: benchmark weights sum to {sum}", p.id);
            for s in p.benchmark.keys() {
                anyhow::ensure!(
                    self.instrument(s).map(|i| i.investable).unwrap_or(false),
                    "persona {}: benchmark symbol {s} is not an investable instrument",
                    p.id
                );
            }
        }
        Ok(())
    }

    pub fn path(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }
    pub fn db_path(&self) -> PathBuf {
        self.path(&self.settings.paths.database)
    }
    pub fn proposals_dir(&self) -> PathBuf {
        self.path(&self.settings.paths.proposals)
    }
    pub fn instrument(&self, symbol: &str) -> Option<&Instrument> {
        self.instruments.iter().find(|i| i.symbol == symbol)
    }
    pub fn persona(&self, id: &str) -> Option<&Persona> {
        self.personas.iter().find(|p| p.id == id)
    }
    pub fn fetchable_instruments(&self) -> impl Iterator<Item = &Instrument> {
        self.instruments.iter().filter(|i| !i.synthetic)
    }
    pub fn stock(&self, symbol: &str) -> Option<&Stock> {
        self.stocks.iter().find(|s| s.symbol == symbol)
    }
    /// 価格を取得・加工する全シンボル (ETF・指標 + 構成銘柄)
    pub fn price_symbols(&self) -> impl Iterator<Item = &str> {
        self.fetchable_instruments().map(|i| i.symbol.as_str()).chain(self.stocks.iter().map(|s| s.symbol.as_str()))
    }
    pub fn group_members<'a>(&'a self, group: &'a str) -> impl Iterator<Item = &'a Stock> + 'a {
        self.stocks.iter().filter(move |s| s.groups.iter().any(|g| g == group))
    }
}

/// 銘柄コードをファイル名に使える形に変換する (例: "^N225" -> "N225", "USDJPY=X" -> "USDJPY_X")
pub fn symbol_slug(symbol: &str) -> String {
    let s: String = symbol
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' })
        .collect();
    s.trim_matches('_').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slug() {
        assert_eq!(symbol_slug("^N225"), "N225");
        assert_eq!(symbol_slug("USDJPY=X"), "USDJPY_X");
        assert_eq!(symbol_slug("1306.T"), "1306_T");
        assert_eq!(symbol_slug("BTC-USD"), "BTC-USD");
    }

    #[test]
    fn repository_config_loads() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let c = Config::load(root).expect("config loads");
        assert!(c.personas.len() >= 3);
        assert!(c.instrument("CASH_JPY").unwrap().synthetic);
        assert!(!c.groups.is_empty());
        let re = c.realestate.as_ref().expect("realestate.toml");
        let central = re.areas.iter().find(|a| a.id == "tokyo-central").unwrap();
        assert!(central.contains("13103") && !central.contains("13112"));
        let yokohama = re.areas.iter().find(|a| a.id == "yokohama").unwrap();
        assert!(yokohama.contains("14104") && !yokohama.contains("14131"));
        for g in &c.groups {
            assert!(c.group_members(&g.id).count() >= 5, "group {} has too few members", g.id);
        }
    }
}
