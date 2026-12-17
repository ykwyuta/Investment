//! エージェント向け分析ブリーフの生成。
//!
//! 独立性の担保: ブリーフに含めるのは「市場データ」「ペルソナ」「そのエージェント自身の過去提案と事後評価」のみ。
//! 他エージェントの提案は一切読み込まない。
use crate::config::{Config, Persona};
use crate::evaluate::{horizon_end, PriceBook};
use crate::proposal::{self, ProposalFile};
use crate::stats::{self, Snapshot};
use anyhow::Result;
use chrono::{NaiveDate, Utc};
use duckdb::Connection;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

#[derive(Serialize)]
pub struct Brief<'a> {
    pub brief_id: String,
    pub agent: String,
    pub as_of: NaiveDate,
    pub generated_at: String,
    pub personas: &'a [Persona],
    pub investable: Vec<&'a crate::config::Instrument>,
    pub snapshot: Snapshot,
    /// 首都圏の不動産市況 (データが無ければ None)
    pub realestate: Option<crate::realestate::RealEstateSnapshot>,
    pub own_history: Vec<PastProposal>,
}

#[derive(Serialize, Clone)]
pub struct PastProposal {
    pub as_of: NaiveDate,
    pub regime: String,
    pub summary: String,
    pub personas: Vec<PastPersona>,
}

#[derive(Serialize, Clone)]
pub struct PastPersona {
    pub persona_id: String,
    pub stance: String,
    pub allocation: Vec<(String, f64)>,
    /// (営業日, ポートフォリオ円建てリターン, ベンチマーク比超過リターン)
    pub results: Vec<(i64, f64, Option<f64>)>,
}

fn own_history(cfg: &Config, conn: &Connection, agent: &str, as_of: NaiveDate) -> Result<Vec<PastProposal>> {
    let book = PriceBook::load(cfg, conn)?;
    let mut files: Vec<ProposalFile> = vec![];
    // 自分のファイル (proposals/<date>/<agent>.json) だけを開く
    for path in proposal::list_files(cfg)? {
        if path.file_stem().map(|s| s == agent).unwrap_or(false) {
            if let Ok(p) = proposal::load(&path) {
                if p.as_of < as_of && p.agent == agent {
                    files.push(p);
                }
            }
        }
    }
    files.sort_by_key(|p| p.as_of);
    let recent = files.into_iter().rev().take(6).collect::<Vec<_>>();
    let mut out = vec![];
    for p in recent {
        let personas = p
            .personas
            .iter()
            .map(|pp| {
                let mut results = vec![];
                for &h in &cfg.settings.evaluation.horizons {
                    let end = horizon_end(p.as_of, h);
                    if end > as_of {
                        continue;
                    }
                    let Some((r, _)) = book.portfolio_return(pp.allocation.iter().map(|a| (a.symbol.as_str(), a.weight)), p.as_of, end)
                    else {
                        continue;
                    };
                    let bench = cfg.persona(&pp.persona_id).and_then(|per| {
                        book.portfolio_return(per.benchmark.iter().map(|(s, w)| (s.as_str(), *w)), p.as_of, end)
                    });
                    results.push((h, r, bench.map(|b| r - b.0)));
                }
                PastPersona {
                    persona_id: pp.persona_id.clone(),
                    stance: pp.stance.clone(),
                    allocation: pp.allocation.iter().map(|a| (a.symbol.clone(), a.weight)).collect(),
                    results,
                }
            })
            .collect();
        out.push(PastProposal { as_of: p.as_of, regime: p.market_view.regime.clone(), summary: p.market_view.summary.clone(), personas });
    }
    Ok(out)
}

pub fn build<'a>(cfg: &'a Config, conn: &Connection, agent: &str, as_of: NaiveDate) -> Result<Brief<'a>> {
    anyhow::ensure!(cfg.settings.agents.ids.iter().any(|a| a == agent), "unknown agent {agent}");
    let snapshot = stats::snapshot(cfg, conn, as_of, 4)?;
    anyhow::ensure!(!snapshot.instruments.is_empty(), "no market data on or before {as_of}. Run `invest collect` first.");
    let own_history = own_history(cfg, conn, agent, as_of)?;
    let investable: Vec<_> = cfg.instruments.iter().filter(|i| i.investable).collect();
    let realestate = crate::realestate::snapshot(cfg, conn, as_of)?;
    // brief_id はエージェントに依存しない市場データ部分のハッシュ (全エージェントが同じ入力を受け取ったことを後で確認できる)
    let digest_src = serde_json::to_string(&(&snapshot, &cfg.personas, &investable, &realestate))?;
    let brief_id = crate::collect::hex(&Sha256::digest(digest_src.as_bytes()))[..16].to_string();
    Ok(Brief {
        brief_id,
        agent: agent.into(),
        as_of,
        generated_at: Utc::now().to_rfc3339(),
        personas: &cfg.personas,
        investable,
        snapshot,
        realestate,
        own_history,
    })
}

fn pct(v: Option<f64>) -> String {
    v.map(|x| format!("{:+.1}%", x * 100.0)).unwrap_or_else(|| "-".into())
}
fn upct(v: Option<f64>) -> String {
    v.map(|x| format!("{:.1}%", x * 100.0)).unwrap_or_else(|| "-".into())
}
fn num(v: Option<f64>, d: usize) -> String {
    v.map(|x| format!("{x:.d$}")).unwrap_or_else(|| "-".into())
}
fn yn(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "上",
        Some(false) => "下",
        None => "-",
    }
}

pub fn to_markdown(b: &Brief) -> String {
    let s = &b.snapshot;
    let mut m = String::new();
    let _ = writeln!(m, "# 市場分析ブリーフ ({})\n", b.as_of);
    let _ = writeln!(m, "- agent: `{}`\n- brief_id: `{}`\n- データ最終日: {}\n- 生成: {}\n", b.agent, b.brief_id,
        s.data_through.map(|d| d.to_string()).unwrap_or_default(), b.generated_at);
    let _ = writeln!(m, "> このブリーフと、あなた自身の判断のみで提案を作成してください。他エージェントの提案 (`proposals/` 以下の他ファイル) は参照禁止です。\n");

    let _ = writeln!(m, "## 1. 価格・テクニカル指標\n");
    let _ = writeln!(m, "| 銘柄 | 名称 | 区分 | 日付 | 終値 | 1日 | 1週 | 1ヶ月 | 3ヶ月 | 1年 | ボラ21d | RSI14 | DD(1y) | SMA50 | SMA200 |");
    let _ = writeln!(m, "|---|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|:-:|:-:|");
    for i in &s.instruments {
        let _ = writeln!(m, "| {}{} | {} | {} | {} | {:.2} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |",
            i.symbol, if i.investable { "" } else { " (参考)" }, i.name, i.asset_class, i.date, i.close,
            pct(i.ret_1d), pct(i.ret_5d), pct(i.ret_21d), pct(i.ret_63d), pct(i.ret_252d),
            upct(i.vol_21d), num(i.rsi_14, 0), pct(i.drawdown_252d), yn(i.above_sma50), yn(i.above_sma200));
    }
    if let Some(br) = &s.breadth {
        let _ = writeln!(m, "\n**市場の広がり ({})**: 投資対象のうち200日線より上 {} (1ヶ月前 {}), 50日線より上 {}, 平均1ヶ月リターン {}, 平均ボラ {}\n",
            br.date, upct(br.pct_above_sma200), upct(br.pct_above_sma200_1m_ago), upct(br.pct_above_sma50), pct(br.avg_ret_21d), upct(br.avg_vol_21d));
    }

    write_constituents(&mut m, &s.constituents);

    let _ = writeln!(m, "\n## 3. マクロ指標\n");
    let _ = writeln!(m, "| ID | 名称 | 日付 | 値 | 1ヶ月変化 | 1年変化 |\n|---|---|---|---:|---:|---:|");
    for x in &s.macro_series {
        let _ = writeln!(m, "| {} | {} | {} | {:.2} {} | {} | {} |", x.series_id, x.name, x.date, x.value, x.unit,
            num(x.change_1m, 2), num(x.change_1y, 2));
    }

    write_realestate(&mut m, b.realestate.as_ref());

    let c = &s.correlation;
    let _ = writeln!(m, "\n## 5. 相関行列 (投資対象, 直近{}営業日の日次リターン)\n", c.window_days);
    let _ = writeln!(m, "| | {} |", c.symbols.join(" | "));
    let _ = writeln!(m, "|---|{}", "---:|".repeat(c.symbols.len()));
    for (i, sym) in c.symbols.iter().enumerate() {
        let row: Vec<String> = c.matrix[i].iter().map(|v| num(*v, 2)).collect();
        let _ = writeln!(m, "| {} | {} |", sym, row.join(" | "));
    }

    let _ = writeln!(m, "\n## 6. 直近のニュース見出し\n");
    if s.headlines.is_empty() {
        let _ = writeln!(m, "(該当なし)");
    }
    for h in &s.headlines {
        let _ = writeln!(m, "- {} [{}] {}", h.published_at, h.source, h.title);
    }

    let _ = writeln!(m, "\n## 7. ペルソナ\n");
    for p in b.personas {
        let _ = writeln!(m, "### `{}` {}\n", p.id, p.name);
        let _ = writeln!(m, "- {}歳 / {} / リスク許容度 {}/5 / 投資期間 {}年", p.age, p.occupation, p.risk_tolerance, p.horizon_years);
        let _ = writeln!(m, "- 運用資産 {}万円 / 毎月の積立(マイナスは取り崩し) {}万円 / 年収 {}万円",
            p.investable_assets_jpy / 10_000, p.monthly_contribution_jpy / 10_000, p.annual_income_jpy / 10_000);
        let _ = writeln!(m, "- 目標: {}", p.goals.join(" / "));
        let _ = writeln!(m, "- 制約: {}", p.constraints.join(" / "));
        let _ = writeln!(m, "- 流動性: {} / 口座: {}", p.liquidity_needs, p.tax_accounts.join(", "));
        if !p.notes.is_empty() {
            let _ = writeln!(m, "- メモ: {}", p.notes);
        }
        let bench: Vec<String> = p.benchmark.iter().map(|(s, w)| format!("{s} {:.0}%", w * 100.0)).collect();
        let _ = writeln!(m, "- ベンチマーク: {}", bench.join(", "));
        if !p.max_weight_per_asset_class.is_empty() || p.max_weight_per_symbol.is_some() {
            let lim: Vec<String> = p.max_weight_per_asset_class.iter().map(|(c, w)| format!("{c}≤{:.0}%", w * 100.0)).collect();
            let _ = writeln!(m, "- 上限 (検証で強制): {}{}", lim.join(", "),
                p.max_weight_per_symbol.map(|w| format!(" / 1銘柄≤{:.0}%", w * 100.0)).unwrap_or_default());
        }
        let _ = writeln!(m);
    }

    let _ = writeln!(m, "## 8. 使用可能な銘柄 (allocation の symbol)\n");
    for i in &b.investable {
        let _ = writeln!(m, "- `{}` {} ({}, {})", i.symbol, i.name, i.asset_class, i.currency);
    }

    let _ = writeln!(m, "\n## 9. あなた自身の過去の提案と事後評価 (円建て)\n");
    if b.own_history.is_empty() {
        let _ = writeln!(m, "(過去の提案はありません)");
    }
    for h in &b.own_history {
        let _ = writeln!(m, "### {} (regime: {})\n\n{}\n", h.as_of, h.regime, h.summary);
        for pp in &h.personas {
            let alloc: Vec<String> = pp.allocation.iter().map(|(s, w)| format!("{s} {:.0}%", w * 100.0)).collect();
            let res: Vec<String> = pp.results.iter()
                .map(|(d, r, ex)| format!("{d}日後 {} (超過 {})", pct(Some(*r)), pct(*ex))).collect();
            let _ = writeln!(m, "- `{}` {}: {} → {}", pp.persona_id, pp.stance, alloc.join(", "),
                if res.is_empty() { "評価期間未到来".to_string() } else { res.join(", ") });
        }
        let _ = writeln!(m);
    }
    let _ = writeln!(m, "## 10. 出力\n\n`proposal.template.json` を埋めて `proposal.json` として保存し、`invest submit` で提出してください。スキーマは `docs/proposal-schema.md` を参照。");
    m
}

fn man(v: Option<f64>) -> String {
    v.map(|x| format!("{:.1}", x / 10_000.0)).unwrap_or_else(|| "-".into())
}

fn write_realestate(m: &mut String, re: Option<&crate::realestate::RealEstateSnapshot>) {
    let _ = writeln!(m, "\n## 4. 首都圏の不動産市況 (参考・配分対象外)\n");
    let Some(re) = re else {
        let _ = writeln!(m, "(データなし: サーバーで REINFOLIB_API_KEY を設定すると取得されます)");
        return;
    };
    let _ = writeln!(m, "国土交通省の不動産取引価格情報 (四半期)。不動産は直接配分できないため、J-REIT ETF (1343.T) の判断と、");
    let _ = writeln!(m, "住宅購入・住み替え・住宅ローンに関わるペルソナへの助言 (actions) に使ってください。");
    let _ = writeln!(m, "「品質調整指数」は築年数・面積・市区町村を揃えた価格水準 (ヘドニック法)。中央値は取引物件の構成で動くため、両方を見比べてください。\n");
    let table = |m: &mut String, kind: &str, cat: &str, title: &str| {
        let rows: Vec<_> = re.rows.iter().filter(|r| r.kind == kind && r.category == cat).collect();
        if rows.is_empty() {
            return;
        }
        let _ = writeln!(m, "**{title}**\n");
        let _ = writeln!(m, "| エリア | 四半期 | 件数 | ㎡単価 中央値 (万円) | 前年比 | 品質調整指数 前年比 | 総額 中央値 (万円) | 築年数 中央値 | 指数の推移 (直近8四半期) |");
        let _ = writeln!(m, "|---|---|---:|---:|---:|---:|---:|---:|---|");
        for r in rows {
            let trend: Vec<String> = r.index_trend.iter().map(|(_, v)| v.map(|x| format!("{x:.0}")).unwrap_or_else(|| "-".into())).collect();
            let _ = writeln!(m, "| {} | {} | {} | {} | {} | {} | {} | {} | {} |", r.area_name,
                crate::realestate::period_label(r.period), r.n, man(r.median_unit_m2), pct(r.yoy_median_unit), pct(r.yoy_index),
                man(r.median_price), num(r.median_age, 0), trend.join(" → "));
        }
        let _ = writeln!(m);
    };
    table(m, "condo", "transaction", "中古マンション (取引価格)");
    table(m, "land", "transaction", "宅地・土地 (取引価格)");
    table(m, "condo", "contract", "中古マンション (成約価格, 2021年〜)");
    let _ = writeln!(m, "{}。{}\n", re.source_note, re.api_credit);
}

fn write_constituents(m: &mut String, groups: &[stats::GroupSnapshot]) {
    let _ = writeln!(m, "\n## 2. ETF の構成銘柄 (分析専用・配分には使えません)\n");
    let _ = writeln!(m, "代表的な大型構成銘柄を等ウェイトで集計し、ETF の値動きの中身 (上昇の裾野の広さ・牽引役・業種) を示します。");
    let _ = writeln!(m, "個別株は allocation に入れられません。判断は ETF の配分に反映してください。\n");
    if groups.is_empty() {
        let _ = writeln!(m, "(データなし)");
        return;
    }
    let _ = writeln!(m, "| グループ | ETF | 日付 | 銘柄数 | SMA50より上 | SMA200より上 (1ヶ月前) | 1ヶ月中央値 | 3ヶ月中央値 | 3ヶ月 等ウェイト平均 | 3ヶ月 ETF | ETFに勝つ銘柄 | ばらつき(3ヶ月) |");
    let _ = writeln!(m, "|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|");
    for g in groups {
        let _ = writeln!(m, "| {} | {} | {} | {}/{} | {} | {} ({}) | {} | {} | {} | {} | {} | {} |",
            g.name, g.etf, g.date, g.n_members, g.total_members, upct(g.pct_above_sma50), upct(g.pct_above_sma200),
            upct(g.pct_above_sma200_1m_ago), pct(g.median_ret_21d), pct(g.median_ret_63d), pct(g.ew_ret_63d),
            pct(g.etf_ret_63d), upct(g.pct_beating_etf_63d), upct(g.dispersion_63d));
    }
    let _ = writeln!(m, "\n読み方: ETF は時価総額加重、構成銘柄の集計は等ウェイト。ETF が等ウェイト平均を大きく上回り「ETFに勝つ銘柄」の割合が低いときは、少数の大型株が指数を牽引している (上昇の裾野が狭く、牽引役の失速に弱い)。逆に ETF が等ウェイト平均を下回り「ETFに勝つ銘柄」が多いときは、大型株 (下位に並ぶ銘柄) が指数の足を引っ張っている。");
    for g in groups {
        let _ = writeln!(m, "\n### {} (ETF: {}{})\n", g.name, g.etf,
            if g.related_etfs.is_empty() { String::new() } else { format!(", 関連: {}", g.related_etfs.join(", ")) });
        let _ = writeln!(m, "| 業種 | 銘柄数 | 1ヶ月中央値 | 3ヶ月中央値 | SMA50より上 |\n|---|---:|---:|---:|---:|");
        for sct in &g.sectors {
            let _ = writeln!(m, "| {} | {} | {} | {} | {} |", sct.sector, sct.n, pct(sct.median_ret_21d), pct(sct.median_ret_63d), upct(sct.pct_above_sma50));
        }
        let fmt = |v: &[stats::StockMove]| -> String {
            v.iter().map(|x| format!("{} {} ({} / 3ヶ月 {})", x.symbol, x.name, pct(x.ret_21d), pct(x.ret_63d))).collect::<Vec<_>>().join(", ")
        };
        let _ = writeln!(m, "\n- 1ヶ月の上位: {}", fmt(&g.leaders));
        let _ = writeln!(m, "- 1ヶ月の下位: {}", fmt(&g.laggards));
    }
}

pub fn template(cfg: &Config, b: &Brief) -> serde_json::Value {
    serde_json::json!({
        "schema_version": proposal::SCHEMA_VERSION,
        "agent": b.agent,
        "model": "",
        "as_of": b.as_of,
        "brief_id": b.brief_id,
        "market_view": {
            "regime": "risk_on | neutral | risk_off",
            "summary": "",
            "key_drivers": [],
            "risks": [],
            "evidence": [{"metric": "", "value": "", "interpretation": ""}]
        },
        "self_review": "",
        "personas": cfg.personas.iter().map(|p| serde_json::json!({
            "persona_id": p.id,
            "stance": "aggressive | growth | balanced | conservative | defensive",
            "confidence": 0.5,
            "horizon": "3m",
            "summary": "",
            "allocation": [{"symbol": "", "weight": 0.0, "rationale": ""}],
            "actions": [],
            "rationale": "",
            "risks": [],
            "review_triggers": []
        })).collect::<Vec<_>>()
    })
}

pub fn write(cfg: &Config, b: &Brief, out: &Path) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(out)?;
    let files = vec![out.join("brief.md"), out.join("brief.json"), out.join("proposal.template.json")];
    std::fs::write(&files[0], to_markdown(b))?;
    std::fs::write(&files[1], serde_json::to_string_pretty(b)?)?;
    std::fs::write(&files[2], serde_json::to_string_pretty(&template(cfg, b))?)?;
    Ok(files)
}
