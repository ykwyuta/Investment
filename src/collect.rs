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
    RealEstate,
}

#[derive(Debug, Default, serde::Serialize)]
pub struct Report {
    pub prices_rows: usize,
    pub macro_rows: usize,
    pub news_rows: usize,
    pub realestate_rows: usize,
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
        // ETF・指標を先に、構成銘柄は取得が古い順に (レート制限で打ち切られても次回は続きから埋まる)
        let mut symbols: Vec<&str> = cfg.fetchable_instruments().map(|i| i.symbol.as_str()).collect();
        let mut stocks: Vec<(Option<NaiveDate>, &str)> = cfg
            .stocks
            .iter()
            .map(|s| Ok((last_date(conn, "SELECT max(date) FROM prices_daily WHERE symbol = ?", &s.symbol)?, s.symbol.as_str())))
            .collect::<Result<_>>()?;
        stocks.sort();
        symbols.extend(stocks.into_iter().map(|(_, s)| s));

        let mut cooldown = Duration::from_secs(30);
        let mut limited_streak = 0;
        let mut i = 0;
        while i < symbols.len() {
            let symbol = symbols[i];
            match collect_prices(cfg, conn, &client, symbol) {
                Ok(n) => {
                    eprintln!("[prices] {:<10} {n} rows", symbol);
                    report.prices_rows += n;
                    limited_streak = 0;
                    cooldown = Duration::from_secs(30);
                }
                Err(e) if fetch::rate_limited(&e).is_some() => {
                    limited_streak += 1;
                    if limited_streak > 3 {
                        let rest = symbols.len() - i;
                        eprintln!("[prices] rate limited repeatedly; skipping {rest} symbols until the next run");
                        report.errors.push(format!("prices: Yahoo Finance のレート制限により {rest} 銘柄を次回に持ち越し"));
                        break;
                    }
                    let pause = fetch::rate_limited(&e).and_then(|r| r.retry_after).unwrap_or(cooldown).min(Duration::from_secs(180));
                    eprintln!("[prices] {:<10} rate limited; waiting {}s", symbol, pause.as_secs());
                    std::thread::sleep(pause);
                    cooldown *= 2;
                    continue; // 同じ銘柄を再試行
                }
                Err(e) => {
                    eprintln!("[prices] {:<10} ERROR {e:#}", symbol);
                    report.errors.push(format!("prices {}: {e:#}", symbol));
                    limited_streak = 0;
                }
            }
            i += 1;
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
    if parts.contains(&Part::RealEstate) {
        match crate::realestate::collect(cfg, conn, &client) {
            Ok(r) => {
                report.realestate_rows += r.rows;
                report.errors.extend(r.errors);
                if r.rows > 0 {
                    crate::realestate::process(cfg, conn)?;
                }
            }
            Err(e) => report.errors.push(format!("realestate: {e:#}")),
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
    let body = fetch::get_text_rate_limited(client, &yahoo::url(symbol, range))?;
    let bars = yahoo::parse(&body)?;
    store_bars(conn, symbol, &bars, "yahoo")
}

/// 取得した日足を保存する (取得できた日付だけを置き換える = upsert)。
/// 取得元が直近の日を一時的に欠損 (終値 null) で返しても、保存済みの値は消さない。
pub fn store_bars(conn: &Connection, symbol: &str, bars: &[yahoo::Bar], source: &str) -> Result<usize> {
    if bars.is_empty() {
        return Ok(0);
    }
    let now = Utc::now().naive_utc();
    let dates = format!("[{}]", bars.iter().map(|b| b.date.to_string()).collect::<Vec<_>>().join(", "));
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "DELETE FROM prices_daily WHERE symbol = ? AND date IN (SELECT unnest(CAST(? AS DATE[])))",
        params![symbol, dates],
    )?;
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
    for symbol in cfg.price_symbols() {
        let raw: Vec<(NaiveDate, f64)> = stmt
            .query_map(params![symbol], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        // 異常値除去・分割調整を行った系列から指標を計算する
        let (series, found) = indicators::clean(&raw);
        anomalies.extend(found.into_iter().map(|a| (symbol.to_string(), a)));
        all.insert(symbol.to_string(), indicators::compute(&series));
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
    let groups = constituent_breadth(cfg, &all);
    tx.execute("DELETE FROM constituent_breadth", [])?;
    {
        let mut app = tx.appender("constituent_breadth")?;
        for r in &groups {
            app.append_row(params![
                r.group_id, r.date, r.n, r.pct_above_sma50, r.pct_above_sma200, r.median_ret_21d, r.median_ret_63d,
                r.ew_ret_63d, r.etf_ret_63d, r.pct_beating_etf_63d, r.dispersion_63d
            ])?;
        }
        app.flush()?;
    }
    tx.commit()?;
    eprintln!(
        "[process] indicators for {} symbols, breadth for {} dates, constituent breadth {} rows, {} data-quality corrections",
        all.len(),
        by_date.len(),
        groups.len(),
        anomalies.len()
    );
    Ok(())
}

/// 構成銘柄グループの日次集計 1 行
#[derive(Debug, Clone, PartialEq)]
pub struct GroupBreadthRow {
    pub group_id: String,
    pub date: NaiveDate,
    pub n: i32,
    pub pct_above_sma50: Option<f64>,
    pub pct_above_sma200: Option<f64>,
    pub median_ret_21d: Option<f64>,
    pub median_ret_63d: Option<f64>,
    /// 構成銘柄の等ウェイト平均 3ヶ月リターン
    pub ew_ret_63d: Option<f64>,
    /// グループの ETF の 3ヶ月リターン
    pub etf_ret_63d: Option<f64>,
    /// 3ヶ月リターンで ETF を上回った銘柄の割合 (低いほど一部銘柄に牽引された相場)
    pub pct_beating_etf_63d: Option<f64>,
    /// 3ヶ月リターンの標準偏差 (銘柄間のばらつき)
    pub dispersion_63d: Option<f64>,
}

pub fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    let n = v.len();
    Some(if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 })
}

/// 構成銘柄の騰落・ETF との比較を日付ごとに集計する。
/// 日付は ETF の取引日を基準にし、構成銘柄の半数以上にデータがある日だけ出力する (取引所の休日差を吸収)。
pub fn constituent_breadth(cfg: &Config, all: &BTreeMap<String, Vec<indicators::IndicatorRow>>) -> Vec<GroupBreadthRow> {
    let mut out = vec![];
    for g in &cfg.groups {
        let Some(etf_rows) = all.get(&g.etf) else { continue };
        let members: Vec<BTreeMap<NaiveDate, &indicators::IndicatorRow>> = cfg
            .group_members(&g.id)
            .filter_map(|s| all.get(&s.symbol))
            .map(|rows| rows.iter().map(|r| (r.date, r)).collect())
            .collect();
        let total = cfg.group_members(&g.id).count();
        for e in etf_rows {
            let rows: Vec<&indicators::IndicatorRow> = members.iter().filter_map(|m| m.get(&e.date).copied()).collect();
            if rows.len() * 2 < total.max(1) {
                continue;
            }
            let pct = |f: &dyn Fn(&indicators::IndicatorRow) -> Option<bool>| {
                let v: Vec<bool> = rows.iter().filter_map(|r| f(r)).collect();
                (!v.is_empty()).then(|| v.iter().filter(|x| **x).count() as f64 / v.len() as f64)
            };
            let mut r21: Vec<f64> = rows.iter().filter_map(|r| r.ret_21d).collect();
            let r63: Vec<f64> = rows.iter().filter_map(|r| r.ret_63d).collect();
            let ew = (!r63.is_empty()).then(|| r63.iter().sum::<f64>() / r63.len() as f64);
            let dispersion = ew.filter(|_| r63.len() >= 2).map(|m| {
                (r63.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (r63.len() - 1) as f64).sqrt()
            });
            let beating = e.ret_63d.filter(|_| !r63.is_empty()).map(|etf| r63.iter().filter(|x| **x > etf).count() as f64 / r63.len() as f64);
            out.push(GroupBreadthRow {
                group_id: g.id.clone(),
                date: e.date,
                n: rows.len() as i32,
                pct_above_sma50: pct(&|r| r.sma_50.map(|s| r.close > s)),
                pct_above_sma200: pct(&|r| r.sma_200.map(|s| r.close > s)),
                median_ret_21d: median(&mut r21),
                median_ret_63d: median(&mut r63.clone()),
                ew_ret_63d: ew,
                etf_ret_63d: e.ret_63d,
                pct_beating_etf_63d: beating,
                dispersion_63d: dispersion,
            });
        }
    }
    out
}

#[cfg(test)]
mod store_tests {
    use super::*;

    fn bar(d: &str, c: f64) -> yahoo::Bar {
        yahoo::Bar { date: d.parse().unwrap(), open: None, high: None, low: None, close: c, adj_close: c, volume: None }
    }

    #[test]
    fn upsert_keeps_dates_missing_from_new_response() {
        let conn = crate::db::open_in_memory().unwrap();
        store_bars(&conn, "X", &[bar("2026-12-14", 1.0), bar("2026-12-15", 2.0), bar("2026-12-16", 3.0)], "t").unwrap();
        // 再取得で 12-16 が欠損 (null) として落ち、12-15 は値が修正された
        store_bars(&conn, "X", &[bar("2026-12-14", 1.0), bar("2026-12-15", 2.5)], "t").unwrap();
        let rows: Vec<(String, f64)> = conn
            .prepare("SELECT strftime(date, '%Y-%m-%d'), close FROM prices_daily WHERE symbol = 'X' ORDER BY date").unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().collect::<Result<_, _>>().unwrap();
        assert_eq!(rows, vec![("2026-12-14".into(), 1.0), ("2026-12-15".into(), 2.5), ("2026-12-16".into(), 3.0)]);
    }
}
