//! 静的サイトの生成。提案の蓄積・振り返り、成績、マーケットダッシュボード、SQLコンソールを出力する。
use crate::config::Config;
use crate::proposal::{self, ProposalFile};
use anyhow::{Context, Result};
use chrono::NaiveDate;
use duckdb::Connection;
use minijinja::{context, Environment};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

pub const ASSET_CLASSES: &[(&str, &str)] = &[
    ("jp_equity", "国内株式"),
    ("dm_equity", "先進国株式"),
    ("em_equity", "新興国株式"),
    ("bond", "債券"),
    ("reit", "REIT"),
    ("gold", "金"),
    ("crypto", "暗号資産"),
    ("cash", "現金"),
];

const TEMPLATES: &[(&str, &str)] = &[
    ("base.html", include_str!("../templates/base.html")),
    ("macros.html", include_str!("../templates/macros.html")),
    ("date.html", include_str!("../templates/date.html")),
    ("proposal.html", include_str!("../templates/proposal.html")),
    ("archive.html", include_str!("../templates/archive.html")),
    ("personas.html", include_str!("../templates/personas.html")),
    ("persona.html", include_str!("../templates/persona.html")),
    ("scoreboard.html", include_str!("../templates/scoreboard.html")),
    ("market.html", include_str!("../templates/market.html")),
    ("sql.html", include_str!("../templates/sql.html")),
    ("empty.html", include_str!("../templates/empty.html")),
    ("status.html", include_str!("../templates/status.html")),
    ("realestate.html", include_str!("../templates/realestate.html")),
];

const ASSETS: &[(&str, &str)] = &[
    ("assets/style.css", include_str!("../assets/style.css")),
    ("assets/charts.js", include_str!("../assets/charts.js")),
    ("assets/market.js", include_str!("../assets/market.js")),
    ("assets/sql.js", include_str!("../assets/sql.js")),
    ("assets/persona.js", include_str!("../assets/persona.js")),
    ("assets/status.js", include_str!("../assets/status.js")),
    ("assets/realestate.js", include_str!("../assets/realestate.js")),
];

pub fn horizon_label(days: i64) -> String {
    match days {
        5 => "1週".into(),
        21 => "1ヶ月".into(),
        63 => "3ヶ月".into(),
        126 => "6ヶ月".into(),
        252 => "1年".into(),
        d => format!("{d}日"),
    }
}

pub fn class_label(c: &str) -> &str {
    ASSET_CLASSES.iter().find(|(k, _)| *k == c).map(|(_, v)| *v).unwrap_or(c)
}

/// Markdown を HTML に変換する。生 HTML はテキストとしてエスケープする。
pub fn markdown(src: &str) -> String {
    use pulldown_cmark::{html, Event, Options, Parser};
    let parser = Parser::new_ext(src, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH).map(|ev| match ev {
        Event::Html(t) | Event::InlineHtml(t) => Event::Text(t),
        e => e,
    });
    let mut out = String::new();
    html::push_html(&mut out, parser);
    out
}

fn env() -> Result<Environment<'static>> {
    let mut env = Environment::new();
    for (name, src) in TEMPLATES {
        env.add_template(name, src)?;
    }
    env.add_filter("pct", |v: Option<f64>| -> String {
        v.map(|x| format!("{:.1}%", x * 100.0)).unwrap_or_else(|| "–".into())
    });
    env.add_filter("spct", |v: Option<f64>| -> String {
        v.map(|x| format!("{:+.1}%", x * 100.0)).unwrap_or_else(|| "–".into())
    });
    env.add_filter("num", |v: Option<f64>, d: Option<usize>| -> String {
        v.map(|x| format!("{x:.*}", d.unwrap_or(2))).unwrap_or_else(|| "–".into())
    });
    env.add_filter("man", |v: i64| -> String { format!("{}万円", v / 10_000) });
    env.add_filter("class_label", |c: String| -> String { class_label(&c).to_string() });
    env.add_filter("horizon_label", |d: i64| -> String { horizon_label(d) });
    Ok(env)
}

#[derive(Clone)]
struct Eval {
    horizon: i64,
    ret: f64,
    bench: Option<f64>,
    excess: Option<f64>,
}

fn load_evals(conn: &Connection) -> Result<HashMap<String, Vec<Eval>>> {
    let mut st = conn.prepare(
        "SELECT proposal_id, horizon_days, portfolio_return, benchmark_return, excess_return FROM proposal_evaluations ORDER BY horizon_days",
    )?;
    let mut map: HashMap<String, Vec<Eval>> = HashMap::new();
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        map.entry(r.get(0)?).or_default().push(Eval {
            horizon: r.get(1)?,
            ret: r.get(2)?,
            bench: r.get(3)?,
            excess: r.get(4)?,
        });
    }
    Ok(map)
}

struct Ctx<'a> {
    cfg: &'a Config,
    env: Environment<'static>,
    out: &'a Path,
    evals: HashMap<String, Vec<Eval>>,
    by_date: BTreeMap<NaiveDate, BTreeMap<String, &'a ProposalFile>>,
    built_at: String,
}

impl<'a> Ctx<'a> {
    fn render(&self, rel: &str, template: &str, ctx: Value) -> Result<()> {
        let depth = rel.matches('/').count();
        let root = "../".repeat(depth);
        let mut ctx = ctx;
        let obj = ctx.as_object_mut().unwrap();
        obj.insert("root".into(), json!(root));
        obj.insert("built_at".into(), json!(self.built_at));
        obj.insert("latest_date".into(), json!(self.by_date.keys().next_back()));
        let html = self
            .env
            .get_template(template)?
            .render(context! { ..minijinja::Value::from_serialize(&ctx) })
            .with_context(|| format!("render {template}"))?;
        let path = self.out.join(rel);
        std::fs::create_dir_all(path.parent().unwrap())?;
        std::fs::write(path, html)?;
        Ok(())
    }

    fn segments(&self, alloc: &[proposal::Allocation]) -> Vec<Value> {
        let order = |c: &str| ASSET_CLASSES.iter().position(|(k, _)| *k == c).unwrap_or(99);
        let mut segs: Vec<Value> = alloc
            .iter()
            .filter(|a| a.weight > 0.0)
            .map(|a| {
                let inst = self.cfg.instrument(&a.symbol);
                let class = inst.map(|i| i.asset_class.as_str()).unwrap_or("cash");
                json!({"symbol": a.symbol, "name": inst.map(|i| i.name.as_str()).unwrap_or(""), "class": class,
                       "class_label": class_label(class), "weight": a.weight, "rationale": a.rationale, "order": order(class)})
            })
            .collect();
        segs.sort_by(|a, b| {
            a["order"].as_u64().cmp(&b["order"].as_u64()).then(
                b["weight"].as_f64().unwrap_or(0.0).partial_cmp(&a["weight"].as_f64().unwrap_or(0.0)).unwrap(),
            )
        });
        segs
    }

    fn evals_json(&self, id: &str) -> Vec<Value> {
        self.evals
            .get(id)
            .map(|v| {
                v.iter()
                    .map(|e| json!({"horizon": e.horizon, "label": horizon_label(e.horizon), "ret": e.ret, "bench": e.bench, "excess": e.excess}))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn class_weights(&self, alloc: &[proposal::Allocation]) -> BTreeMap<String, f64> {
        let mut m = BTreeMap::new();
        for a in alloc {
            let c = self.cfg.instrument(&a.symbol).map(|i| i.asset_class.clone()).unwrap_or_else(|| "cash".into());
            *m.entry(c).or_insert(0.0) += a.weight;
        }
        m
    }
}

pub fn build(cfg: &Config, conn: &Connection, proposals: &[ProposalFile], out: &Path) -> Result<()> {
    std::fs::create_dir_all(out)?;
    for (rel, src) in ASSETS {
        let p = out.join(rel);
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(p, src)?;
    }
    let mut by_date: BTreeMap<NaiveDate, BTreeMap<String, &ProposalFile>> = BTreeMap::new();
    for p in proposals {
        by_date.entry(p.as_of).or_default().insert(p.agent.clone(), p);
    }
    let ctx = Ctx {
        cfg,
        env: env()?,
        out,
        evals: load_evals(conn)?,
        by_date,
        built_at: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
    };
    let agents = &cfg.settings.agents.ids;
    let dates: Vec<NaiveDate> = ctx.by_date.keys().copied().collect();

    // 日付ごとのページと各提案の詳細ページ
    for (i, date) in dates.iter().enumerate() {
        let page = date_page(&ctx, *date, dates.get(i.wrapping_sub(1)).copied(), dates.get(i + 1).copied())?;
        ctx.render(&format!("dates/{date}.html"), "date.html", page.clone())?;
        if i + 1 == dates.len() {
            let mut idx = page;
            idx["is_index"] = json!(true);
            ctx.render("index.html", "date.html", idx)?;
        }
        for p in ctx.by_date[date].values() {
            ctx.render(&format!("dates/{date}/{}.html", p.agent), "proposal.html", proposal_page(&ctx, p))?;
        }
    }
    if dates.is_empty() {
        ctx.render("index.html", "empty.html", json!({"agents": agents}))?;
    }

    // アーカイブ
    let rows: Vec<Value> = dates
        .iter()
        .rev()
        .map(|d| {
            let cells: Vec<Value> = agents
                .iter()
                .map(|a| match ctx.by_date[d].get(a) {
                    Some(p) => json!({"agent": a, "present": true, "regime": p.market_view.regime}),
                    None => json!({"agent": a, "present": false}),
                })
                .collect();
            json!({"date": d, "cells": cells})
        })
        .collect();
    ctx.render("archive.html", "archive.html", json!({"agents": agents, "rows": rows}))?;

    // ペルソナ
    ctx.render("personas/index.html", "personas.html", json!({"personas": cfg.personas}))?;
    for persona in &cfg.personas {
        ctx.render(&format!("personas/{}.html", persona.id), "persona.html", persona_page(&ctx, persona)?)?;
    }

    // 成績
    ctx.render("scoreboard.html", "scoreboard.html", scoreboard(cfg, conn)?)?;

    // マーケット・SQL
    ctx.render("market.html", "market.html", json!({}))?;
    ctx.render("realestate.html", "realestate.html", json!({}))?;
    ctx.render("status.html", "status.html", json!({}))?;
    let manifest: Value = std::fs::read_to_string(out.join("data/parquet/manifest.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(json!([]));
    ctx.render("sql.html", "sql.html", json!({"tables": manifest}))?;
    Ok(())
}

fn date_page(ctx: &Ctx, date: NaiveDate, prev: Option<NaiveDate>, next: Option<NaiveDate>) -> Result<Value> {
    let agents = &ctx.cfg.settings.agents.ids;
    let day = &ctx.by_date[&date];
    let views: Vec<Value> = agents
        .iter()
        .map(|a| match day.get(a) {
            Some(p) => json!({"agent": a, "present": true, "model": p.model, "regime": p.market_view.regime,
                "summary": p.market_view.summary, "key_drivers": p.market_view.key_drivers, "risks": p.market_view.risks}),
            None => json!({"agent": a, "present": false}),
        })
        .collect();
    let mut personas = vec![];
    for persona in &ctx.cfg.personas {
        let mut cells = vec![];
        let mut class_ws: Vec<BTreeMap<String, f64>> = vec![];
        for a in agents {
            let pp = day.get(a).and_then(|p| p.personas.iter().find(|x| x.persona_id == persona.id));
            match pp {
                Some(pp) => {
                    class_ws.push(ctx.class_weights(&pp.allocation));
                    cells.push(json!({"agent": a, "present": true, "stance": pp.stance, "confidence": pp.confidence,
                        "horizon": pp.horizon, "summary": pp.summary, "segments": ctx.segments(&pp.allocation),
                        "actions": pp.actions,
                        "evals": ctx.evals_json(&proposal::proposal_id(date, a, &persona.id))}));
                }
                None => cells.push(json!({"agent": a, "present": false})),
            }
        }
        // 合意度: 資産クラス別の平均・最小・最大ウェイト
        let consensus: Vec<Value> = if class_ws.len() >= 2 {
            ASSET_CLASSES
                .iter()
                .filter_map(|(c, label)| {
                    let ws: Vec<f64> = class_ws.iter().map(|m| m.get(*c).copied().unwrap_or(0.0)).collect();
                    let max = ws.iter().cloned().fold(0.0, f64::max);
                    (max > 0.0).then(|| {
                        let min = ws.iter().cloned().fold(1.0, f64::min);
                        json!({"class": c, "label": label, "avg": ws.iter().sum::<f64>() / ws.len() as f64,
                               "min": min, "max": max, "spread": max - min})
                    })
                })
                .collect()
        } else {
            vec![]
        };
        personas.push(json!({"persona": persona, "cells": cells, "consensus": consensus}));
    }
    Ok(json!({"date": date, "prev": prev, "next": next, "agents": agents, "views": views, "personas": personas,
              "asset_classes": ASSET_CLASSES.iter().map(|(k, v)| json!({"key": k, "label": v})).collect::<Vec<_>>()}))
}

fn proposal_page(ctx: &Ctx, p: &ProposalFile) -> Value {
    let personas: Vec<Value> = p
        .personas
        .iter()
        .map(|pp| {
            let name = ctx.cfg.persona(&pp.persona_id).map(|x| x.name.clone()).unwrap_or_default();
            json!({"id": pp.persona_id, "name": name, "stance": pp.stance, "confidence": pp.confidence, "horizon": pp.horizon,
                "summary": pp.summary, "segments": ctx.segments(&pp.allocation), "actions": pp.actions,
                "rationale_html": markdown(&pp.rationale), "risks": pp.risks, "review_triggers": pp.review_triggers,
                "evals": ctx.evals_json(&proposal::proposal_id(p.as_of, &p.agent, &pp.persona_id))})
        })
        .collect();
    json!({"p": p, "personas": personas, "self_review_html": markdown(&p.self_review),
           "asset_classes": ASSET_CLASSES.iter().map(|(k, v)| json!({"key": k, "label": v})).collect::<Vec<_>>()})
}

fn persona_page(ctx: &Ctx, persona: &crate::config::Persona) -> Result<Value> {
    let agents = &ctx.cfg.settings.agents.ids;
    let mut rows = vec![];
    // 株式比率 (国内・先進国・新興国株式 + REIT + 暗号資産 = リスク資産) の推移
    let mut risk_series: BTreeMap<String, Vec<(String, Option<f64>)>> = BTreeMap::new();
    for (date, day) in ctx.by_date.iter() {
        let mut cells = vec![];
        for a in agents {
            let pp = day.get(a).and_then(|p| p.personas.iter().find(|x| x.persona_id == persona.id));
            let risk = pp.map(|pp| {
                let w = ctx.class_weights(&pp.allocation);
                ["jp_equity", "dm_equity", "em_equity", "reit", "crypto"].iter().map(|c| w.get(*c).copied().unwrap_or(0.0)).sum::<f64>()
            });
            risk_series.entry(a.clone()).or_default().push((date.to_string(), risk));
            cells.push(match pp {
                Some(pp) => json!({"agent": a, "present": true, "stance": pp.stance, "confidence": pp.confidence,
                    "summary": pp.summary, "segments": ctx.segments(&pp.allocation), "risk_weight": risk,
                    "evals": ctx.evals_json(&proposal::proposal_id(*date, a, &persona.id))}),
                None => json!({"agent": a, "present": false}),
            });
        }
        rows.push(json!({"date": date, "cells": cells}));
    }
    rows.reverse();
    let dates: Vec<String> = ctx.by_date.keys().map(|d| d.to_string()).collect();
    let chart = json!({
        "dates": dates,
        "series": agents.iter().map(|a| json!({"name": a,
            "values": risk_series.get(a).map(|v| v.iter().map(|x| x.1).collect::<Vec<_>>()).unwrap_or_default()})).collect::<Vec<_>>()
    });
    let bench: Vec<Value> = persona.benchmark.iter().map(|(s, w)| {
        json!({"symbol": s, "weight": w, "name": ctx.cfg.instrument(s).map(|i| i.name.clone()).unwrap_or_default()})
    }).collect();
    Ok(json!({"persona": persona, "agents": agents, "rows": rows, "chart": chart, "benchmark": bench,
              "asset_classes": ASSET_CLASSES.iter().map(|(k, v)| json!({"key": k, "label": v})).collect::<Vec<_>>()}))
}

fn scoreboard(cfg: &Config, conn: &Connection) -> Result<Value> {
    let q = |sql: &str| -> Result<Vec<Value>> {
        let mut st = conn.prepare(sql)?;
        let rows = st.query_map([], |r| {
            Ok(json!({"key": r.get::<_, String>(0)?, "horizon": r.get::<_, i64>(1)?, "n": r.get::<_, i64>(2)?,
                "avg_ret": r.get::<_, Option<f64>>(3)?, "avg_excess": r.get::<_, Option<f64>>(4)?,
                "hit_rate": r.get::<_, Option<f64>>(5)?, "worst": r.get::<_, Option<f64>>(6)?}))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    };
    let base = "FROM proposal_evaluations e JOIN proposals p USING (proposal_id)";
    let agg = "count(*), avg(e.portfolio_return), avg(e.excess_return), avg(CASE WHEN e.excess_return > 0 THEN 1.0 ELSE 0.0 END), min(e.portfolio_return)";
    let by_agent = q(&format!("SELECT p.agent, e.horizon_days, {agg} {base} GROUP BY ALL ORDER BY 2, 1"))?;
    let by_persona = q(&format!("SELECT p.persona_id || ' / ' || p.agent, e.horizon_days, {agg} {base} GROUP BY ALL ORDER BY 1, 2"))?;
    let horizons: BTreeSet<i64> = by_agent.iter().filter_map(|v| v["horizon"].as_i64()).collect();
    Ok(json!({"by_agent": by_agent, "by_persona": by_persona, "horizons": horizons, "agents": cfg.settings.agents.ids}))
}

#[cfg(test)]
mod tests {
    #[test]
    fn markdown_escapes_html() {
        let html = super::markdown("**太字** <script>alert(1)</script>");
        assert!(html.contains("<strong>太字</strong>"));
        assert!(!html.contains("<script>"));
    }
}
