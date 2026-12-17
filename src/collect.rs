//! データ収集バッチ: 価格・マクロ・ニュースを取得し、加工 (指標計算) して DuckDB に蓄積する。
use crate::config::Config;
use crate::fetch::{self, fred, rss, yahoo};
use crate::indicators;
use anyhow::Result;
use chrono::{NaiveDate, Utc};
use duckdb::{params, Connection, OptionalExt};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Prices,
    Macro,
    News,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct Report {
    pub prices_rows: usize,
    pub macro_rows: usize,
    pub news_rows: usize,
    pub errors: Vec<String>,
}

pub fn run(cfg: &Config, conn: &Connection, parts: &[Part]) -> Result<Report> {
    crate::db::sync_reference(conn, cfg)?;
    let run_id = format!("collect-{}", Utc::now().format("%Y%m%dT%H%M%S"));
    let started = Utc::now().naive_utc();
    let client = fetch::http_client(&cfg.settings.collect.user_agent)?;
    let mut report = Report::default();
    let wait = Duration::from_millis(cfg.settings.collect.request_interval_ms);

    if parts.contains(&Part::Prices) {
        for inst in cfg.fetchable_instruments() {
            match collect_prices(cfg, conn, &client, &inst.symbol) {
                Ok(n) => {
                    eprintln!("[prices] {:<10} {n} rows", inst.symbol);
                    report.prices_rows += n;
                }
                Err(e) => {
                    eprintln!("[prices] {:<10} ERROR {e:#}", inst.symbol);
                    report.errors.push(format!("prices {}: {e:#}", inst.symbol));
                }
            }
            std::thread::sleep(wait);
        }
    }
    if parts.contains(&Part::Macro) {
        let api_key = std::env::var("FRED_API_KEY").ok().filter(|k| !k.trim().is_empty());
        let mut consecutive_failures = 0;
        for s in &cfg.sources.fred {
            // FRED が応答しない時にバッチ全体が長時間止まらないよう、連続失敗したら残りをスキップする
            if consecutive_failures >= 2 {
                eprintln!("[macro]  {:<16} skipped (FRED unavailable)", s.id);
                report.errors.push(format!("fred {}: skipped", s.id));
                continue;
            }
            match collect_fred(conn, &client, &s.id, api_key.as_deref()) {
                Ok(n) => {
                    eprintln!("[macro]  {:<16} {n} rows", s.id);
                    report.macro_rows += n;
                    consecutive_failures = 0;
                }
                Err(e) => {
                    eprintln!("[macro]  {:<16} ERROR {e:#}", s.id);
                    consecutive_failures += 1;
                    report.errors.push(format!("fred {}: {e:#}", s.id));
                }
            }
            std::thread::sleep(wait);
        }
    }
    if parts.contains(&Part::News) {
        for f in &cfg.sources.news {
            match collect_news(conn, &client, f) {
                Ok(n) => {
                    eprintln!("[news]   {:<16} {n} new", f.id);
                    report.news_rows += n;
                }
                Err(e) => {
                    eprintln!("[news]   {:<16} ERROR {e:#}", f.id);
                    report.errors.push(format!("news {}: {e:#}", f.id));
                }
            }
        }
    }
    if parts.contains(&Part::Prices) {
        process(cfg, conn)?;
    }
    let status = if report.errors.is_empty() { "ok" } else { "partial" };
    conn.execute(
        "INSERT INTO batch_runs VALUES (?, ?, ?, ?, ?)",
        params![run_id, started, Utc::now().naive_utc(), status, serde_json::to_string(&report)?],
    )?;
    Ok(report)
}

fn last_date(conn: &Connection, sql: &str, key: &str) -> Result<Option<NaiveDate>> {
    Ok(conn.query_row(sql, params![key], |r| r.get::<_, Option<NaiveDate>>(0)).optional()?.flatten())
}

fn collect_prices(cfg: &Config, conn: &Connection, client: &reqwest::blocking::Client, symbol: &str) -> Result<usize> {
    let last = last_date(conn, "SELECT max(date) FROM prices_daily WHERE symbol = ?", symbol)?;
    let today = Utc::now().date_naive();
    let range = match last {
        Some(d) if (today - d).num_days() < 25 => &cfg.settings.collect.incremental_range,
        Some(d) if (today - d).num_days() < 300 => &"1y".to_string(),
        _ => &cfg.settings.collect.initial_range,
    };
    let body = fetch::get_text(client, &yahoo::url(symbol, range))?;
    let bars = yahoo::parse(&body)?;
    store_bars(conn, symbol, &bars, "yahoo")
}

/// 取得した日足を保存する (同じ期間の既存データは置き換える = upsert)。
pub fn store_bars(conn: &Connection, symbol: &str, bars: &[yahoo::Bar], source: &str) -> Result<usize> {
    let Some(first) = bars.first() else { return Ok(0) };
    let now = Utc::now().naive_utc();
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM prices_daily WHERE symbol = ? AND date >= ?", params![symbol, first.date])?;
    {
        let mut app = tx.appender("prices_daily")?;
        for b in bars {
            app.append_row(params![symbol, b.date, b.open, b.high, b.low, b.close, b.adj_close, b.volume, source, now])?;
        }
        app.flush()?;
    }
    tx.commit()?;
    Ok(bars.len())
}

fn collect_fred(conn: &Connection, client: &reqwest::blocking::Client, id: &str, api_key: Option<&str>) -> Result<usize> {
    let last = last_date(conn, "SELECT max(date) FROM macro_observations WHERE series_id = ?", id)?;
    // 改定値を反映するため直近120日は取り直す。初回は2000年以降。
    let start = last
        .map(|d| d - chrono::Days::new(120))
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(2000, 1, 1).unwrap());
    let rows = match api_key {
        Some(key) => fred::parse_api(&fetch::get_text_retry(client, &fred::api_url(id, Some(start), key), 2)?)?,
        None => fred::parse(&fetch::get_text_retry(client, &fred::url(id, Some(start)), 2)?)?,
    };
    store_macro(conn, id, &rows)
}

pub fn store_macro(conn: &Connection, id: &str, rows: &[(NaiveDate, f64)]) -> Result<usize> {
    let Some(first) = rows.first() else { return Ok(0) };
    let now = Utc::now().naive_utc();
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM macro_observations WHERE series_id = ? AND date >= ?", params![id, first.0])?;
    {
        let mut app = tx.appender("macro_observations")?;
        for (d, v) in rows {
            app.append_row(params![id, d, v, now])?;
        }
        app.flush()?;
    }
    tx.commit()?;
    Ok(rows.len())
}

fn collect_news(conn: &Connection, client: &reqwest::blocking::Client, feed: &crate::config::NewsFeed) -> Result<usize> {
    let body = fetch::get_text(client, &feed.url)?;
    let items = rss::parse(&body)?;
    let now = Utc::now().naive_utc();
    let mut n = 0;
    for it in items.iter().take(100) {
        let key = if it.link.is_empty() { &it.title } else { &it.link };
        let id = hex(&Sha256::digest(key.as_bytes()))[..20].to_string();
        let published = it.published.map(|d| d.naive_utc()).unwrap_or(now);
        n += conn.execute(
            "INSERT OR IGNORE INTO news VALUES (?, ?, ?, ?, ?, ?, ?)",
            params![id, feed.id, feed.name, published, it.title, it.link, now],
        )?;
    }
    Ok(n)
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 加工処理: 全銘柄の指標と市場全体の騰落 (ブレッドス) を再計算する。
pub fn process(cfg: &Config, conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("SELECT date, adj_close FROM prices_daily WHERE symbol = ? AND adj_close > 0 ORDER BY date")?;
    let mut all: BTreeMap<String, Vec<indicators::IndicatorRow>> = BTreeMap::new();
    let mut anomalies = vec![];
    for inst in cfg.fetchable_instruments() {
        let raw: Vec<(NaiveDate, f64)> = stmt
            .query_map(params![inst.symbol], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        // 異常値除去・分割調整を行った系列から指標を計算する
        let (series, found) = indicators::clean(&raw);
        anomalies.extend(found.into_iter().map(|a| (inst.symbol.clone(), a)));
        all.insert(inst.symbol.clone(), indicators::compute(&series));
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM data_quality_events", [])?;
    for (sym, a) in &anomalies {
        let (date, kind, detail) = match a {
            indicators::Anomaly::Spike { date, price } => (date, "spike_removed", price),
            indicators::Anomaly::Split { date, factor } => (date, "split_adjusted", factor),
        };
        tx.execute("INSERT OR REPLACE INTO data_quality_events VALUES (?, ?, ?, ?)", params![sym, date, kind, detail])?;
    }
    tx.execute("DELETE FROM indicators_daily", [])?;
    {
        let mut app = tx.appender("indicators_daily")?;
        for (sym, rows) in &all {
            for r in rows {
                app.append_row(params![
                    sym, r.date, r.close, r.ret_1d, r.ret_5d, r.ret_21d, r.ret_63d, r.ret_252d, r.sma_20,
                    r.sma_50, r.sma_200, r.vol_21d, r.vol_63d, r.rsi_14, r.drawdown_252d
                ])?;
            }
        }
        app.flush()?;
    }
    // ブレッドス: 投資対象銘柄のうち移動平均を上回る割合など
    #[derive(Default)]
    struct Acc {
        n: i32,
        n200: i32,
        a200: i32,
        n50: i32,
        a50: i32,
        r21: Vec<f64>,
        v21: Vec<f64>,
    }
    let mut by_date: BTreeMap<NaiveDate, Acc> = BTreeMap::new();
    for inst in cfg.fetchable_instruments().filter(|i| i.investable) {
        for r in all.get(&inst.symbol).into_iter().flatten() {
            let a = by_date.entry(r.date).or_default();
            a.n += 1;
            if let Some(s) = r.sma_200 {
                a.n200 += 1;
                a.a200 += (r.close > s) as i32;
            }
            if let Some(s) = r.sma_50 {
                a.n50 += 1;
                a.a50 += (r.close > s) as i32;
            }
            a.r21.extend(r.ret_21d);
            a.v21.extend(r.vol_21d);
        }
    }
    tx.execute("DELETE FROM market_breadth", [])?;
    {
        let mut app = tx.appender("market_breadth")?;
        let avg = |v: &[f64]| (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64);
        let pct = |a: i32, n: i32| (n > 0).then(|| a as f64 / n as f64);
        for (d, a) in by_date.iter().filter(|(_, a)| a.n >= 3) {
            app.append_row(params![d, a.n, pct(a.a200, a.n200), pct(a.a50, a.n50), avg(&a.r21), avg(&a.v21)])?;
        }
        app.flush()?;
    }
    tx.commit()?;
    eprintln!(
        "[process] indicators for {} instruments, breadth for {} dates, {} data-quality corrections",
        all.len(),
        by_date.len(),
        anomalies.len()
    );
    Ok(())
}
