//! 状況確認画面用のスナップショット (public/data/status.json)。
//! DuckDB は単一プロセスでしか開けないため、配信プロセスは DB を開かず、
//! バッチ (build-site) がこのファイルを書き出す。デプロイ・同期の状態は配信プロセスが state/ から直接返す。
use crate::config::Config;
use anyhow::Result;
use chrono::{Local, NaiveDate};
use duckdb::{params, Connection};
use serde_json::{json, Value};

fn rows(conn: &Connection, sql: &str, f: impl Fn(&duckdb::Row) -> duckdb::Result<Value>) -> Result<Vec<Value>> {
    let mut st = conn.prepare(sql)?;
    let v = st.query_map([], |r| f(r))?.collect::<Result<Vec<_>, _>>()?;
    Ok(v)
}

pub fn build(cfg: &Config, conn: &Connection) -> Result<Value> {
    let today = Local::now().date_naive();
    let age = |d: Option<NaiveDate>| d.map(|d| (today - d).num_days());

    let runs = rows(
        conn,
        "SELECT run_id, strftime(started_at, '%Y-%m-%d %H:%M:%S'), date_diff('second', started_at, finished_at), status, details
         FROM batch_runs ORDER BY started_at DESC LIMIT 30",
        |r| {
            let details: Option<String> = r.get(4)?;
            let d: Value = details.and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(Value::Null);
            Ok(json!({"run_id": r.get::<_, String>(0)?, "started_at": r.get::<_, Option<String>>(1)?,
                      "seconds": r.get::<_, Option<i64>>(2)?, "status": r.get::<_, Option<String>>(3)?, "details": d}))
        },
    )?;

    let mut instruments = vec![];
    let mut st = conn.prepare("SELECT max(date), count(*) FROM prices_daily WHERE symbol = ?")?;
    for i in cfg.fetchable_instruments() {
        let (last, n): (Option<NaiveDate>, i64) = st.query_row(params![i.symbol], |r| Ok((r.get(0)?, r.get(1)?)))?;
        // 週末・祝日を考慮し、暗号資産は 3 日、それ以外は 5 日を超えたら古いとみなす
        let limit = if i.asset_class == "crypto" { 3 } else { 5 };
        let a = age(last);
        instruments.push(json!({"symbol": i.symbol, "name": i.name, "last_date": last, "rows": n, "age_days": a,
                                "stale": a.map(|a| a > limit).unwrap_or(true)}));
    }

    // 構成銘柄は件数が多いので要約のみ (古い銘柄だけ列挙)
    let mut stale_stocks = vec![];
    let mut fresh_stocks = 0;
    for x in &cfg.stocks {
        let (last, _n): (Option<NaiveDate>, i64) = st.query_row(params![x.symbol], |r| Ok((r.get(0)?, r.get(1)?)))?;
        match age(last) {
            Some(a) if a <= 5 => fresh_stocks += 1,
            a => stale_stocks.push(json!({"symbol": x.symbol, "name": x.name, "last_date": last, "age_days": a})),
        }
    }
    let stocks = json!({"total": cfg.stocks.len(), "fresh": fresh_stocks, "stale": stale_stocks});

    // 首都圏不動産: 設定・API キーの有無・最新四半期・取得エラー
    let realestate = if cfg.realestate.is_some() {
        let (latest, rows, last_fetch, errors): (Option<NaiveDate>, i64, Option<String>, i64) = conn.query_row(
            "SELECT max(make_date(year, (quarter - 1) * 3 + 1, 1)) FILTER (WHERE rows > 0), coalesce(sum(rows), 0)::BIGINT,
                    strftime(max(fetched_at), '%Y-%m-%d %H:%M'), count(*) FILTER (WHERE status = 'error')
             FROM re_fetch_log",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        json!({"enabled": true, "api_key": std::env::var(crate::realestate::API_KEY_ENV).map(|k| !k.trim().is_empty()).unwrap_or(false),
               "latest_period": latest, "rows": rows, "last_fetch": last_fetch, "errors": errors})
    } else {
        json!({"enabled": false})
    };

    let mut macros = vec![];
    let mut st = conn.prepare("SELECT max(date), count(*) FROM macro_observations WHERE series_id = ?")?;
    for s in &cfg.sources.fred {
        let (last, n): (Option<NaiveDate>, i64) = st.query_row(params![s.id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        // 月次系列は公表まで 1〜2 ヶ月かかる
        let limit = if s.name.contains("月次") { 75 } else { 10 };
        let a = age(last);
        macros.push(json!({"series_id": s.id, "name": s.name, "last_date": last, "rows": n, "age_days": a,
                           "stale": a.map(|a| a > limit).unwrap_or(true)}));
    }

    let mut feeds = vec![];
    let mut st = conn.prepare(
        "SELECT strftime(max(published_at), '%Y-%m-%d %H:%M'), count(*) FILTER (WHERE fetched_at >= ?), count(*)
         FROM news WHERE feed_id = ?",
    )?;
    // fetched_at は UTC の TIMESTAMP で保存している (ICU 拡張なしで比較できるよう境界は Rust 側で計算)
    let since = chrono::Utc::now().naive_utc() - chrono::Duration::days(1);
    for f in &cfg.sources.news {
        let (last, new24, n): (Option<String>, i64, i64) = st.query_row(params![since, f.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        feeds.push(json!({"feed_id": f.id, "name": f.name, "last_published": last, "new_24h": new24, "rows": n}));
    }

    let latest_market: Option<NaiveDate> = conn.query_row("SELECT max(date) FROM indicators_daily", [], |r| r.get(0))?;
    let dates = rows(conn, "SELECT DISTINCT strftime(as_of, '%Y-%m-%d') d FROM proposals ORDER BY d DESC LIMIT 14", |r| Ok(json!(r.get::<_, String>(0)?)))?;
    let mut agents = vec![];
    let mut st = conn.prepare("SELECT DISTINCT strftime(as_of, '%Y-%m-%d') FROM proposals WHERE agent = ? ORDER BY 1 DESC")?;
    for a in &cfg.settings.agents.ids {
        let own: Vec<String> = st.query_map(params![a], |r| r.get(0))?.collect::<Result<_, _>>()?;
        let last: Option<NaiveDate> = own.first().and_then(|d| d.parse().ok());
        let submitted: Vec<&Value> = dates.iter().filter(|d| own.iter().any(|o| Some(o.as_str()) == d.as_str())).collect();
        agents.push(json!({"agent": a, "last_as_of": last, "dates": own.len(), "submitted": submitted,
                           "behind_days": match (latest_market, last) { (Some(m), Some(l)) => Some((m - l).num_days()), _ => None }}));
    }

    let quality = rows(
        conn,
        "SELECT symbol, strftime(date, '%Y-%m-%d'), kind, detail FROM data_quality_events ORDER BY date DESC LIMIT 50",
        |r| Ok(json!({"symbol": r.get::<_, String>(0)?, "date": r.get::<_, String>(1)?, "kind": r.get::<_, String>(2)?, "detail": r.get::<_, Option<f64>>(3)?})),
    )?;

    let mut tables = vec![];
    for (t, _) in crate::export::TABLES {
        let n: i64 = conn.query_row(&format!("SELECT count(*) FROM {t}"), [], |r| r.get(0))?;
        tables.push(json!({"table": t, "rows": n}));
    }
    let db_bytes = std::fs::metadata(cfg.db_path()).map(|m| m.len()).ok();

    Ok(json!({
        "generated_at": Local::now().to_rfc3339(),
        "version": crate::ops::LONG_VERSION,
        "latest_market_date": latest_market,
        "batch_runs": runs,
        "freshness": {"instruments": instruments, "stocks": stocks, "macro": macros, "news": feeds, "realestate": realestate},
        "agents": {"ids": cfg.settings.agents.ids, "dates": dates, "items": agents},
        "data_quality": quality,
        "tables": tables,
        "db_bytes": db_bytes,
    }))
}

pub fn write(cfg: &Config, conn: &Connection, out: &std::path::Path) -> Result<()> {
    let dir = out.join("data");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("status.json"), serde_json::to_string(&build(cfg, conn)?)?)?;
    Ok(())
}
