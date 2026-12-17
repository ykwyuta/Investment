//! DuckDB に蓄積したデータから、ある基準日時点の市場スナップショットを組み立てる。
//! エージェント向けブリーフとサイトのダッシュボードの両方で使う。
use crate::config::Config;
use crate::indicators;
use anyhow::Result;
use chrono::NaiveDate;
use duckdb::{params, Connection};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize)]
pub struct InstrumentSnapshot {
    pub symbol: String,
    pub name: String,
    pub asset_class: String,
    pub currency: String,
    pub investable: bool,
    pub date: NaiveDate,
    pub close: f64,
    pub ret_1d: Option<f64>,
    pub ret_5d: Option<f64>,
    pub ret_21d: Option<f64>,
    pub ret_63d: Option<f64>,
    pub ret_252d: Option<f64>,
    pub vol_21d: Option<f64>,
    pub vol_63d: Option<f64>,
    pub rsi_14: Option<f64>,
    pub drawdown_252d: Option<f64>,
    pub above_sma50: Option<bool>,
    pub above_sma200: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MacroSnapshot {
    pub series_id: String,
    pub name: String,
    pub unit: String,
    pub date: NaiveDate,
    pub value: f64,
    pub change_1m: Option<f64>,
    pub change_1y: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BreadthSnapshot {
    pub date: NaiveDate,
    pub pct_above_sma200: Option<f64>,
    pub pct_above_sma50: Option<f64>,
    pub avg_ret_21d: Option<f64>,
    pub avg_vol_21d: Option<f64>,
    pub pct_above_sma200_1m_ago: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Headline {
    pub published_at: String,
    pub source: String,
    pub title: String,
    pub link: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Correlation {
    pub window_days: usize,
    pub symbols: Vec<String>,
    pub matrix: Vec<Vec<Option<f64>>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub as_of: NaiveDate,
    pub data_through: Option<NaiveDate>,
    pub instruments: Vec<InstrumentSnapshot>,
    pub macro_series: Vec<MacroSnapshot>,
    pub breadth: Option<BreadthSnapshot>,
    pub correlation: Correlation,
    pub headlines: Vec<Headline>,
}

pub fn snapshot(cfg: &Config, conn: &Connection, as_of: NaiveDate, news_days: i64) -> Result<Snapshot> {
    let mut instruments = vec![];
    let mut stmt = conn.prepare(
        "SELECT date, close, ret_1d, ret_5d, ret_21d, ret_63d, ret_252d, vol_21d, vol_63d, rsi_14, drawdown_252d, sma_50, sma_200
         FROM indicators_daily WHERE symbol = ? AND date <= ? ORDER BY date DESC LIMIT 1",
    )?;
    for inst in cfg.fetchable_instruments() {
        let mut rows = stmt.query(params![inst.symbol, as_of])?;
        if let Some(r) = rows.next()? {
            let close: f64 = r.get(1)?;
            let sma50: Option<f64> = r.get(11)?;
            let sma200: Option<f64> = r.get(12)?;
            instruments.push(InstrumentSnapshot {
                symbol: inst.symbol.clone(),
                name: inst.name.clone(),
                asset_class: inst.asset_class.clone(),
                currency: inst.currency.clone(),
                investable: inst.investable,
                date: r.get(0)?,
                close,
                ret_1d: r.get(2)?,
                ret_5d: r.get(3)?,
                ret_21d: r.get(4)?,
                ret_63d: r.get(5)?,
                ret_252d: r.get(6)?,
                vol_21d: r.get(7)?,
                vol_63d: r.get(8)?,
                rsi_14: r.get(9)?,
                drawdown_252d: r.get(10)?,
                above_sma50: sma50.map(|s| close > s),
                above_sma200: sma200.map(|s| close > s),
            });
        }
    }
    let data_through = instruments.iter().map(|i| i.date).max();

    let mut macro_series = vec![];
    let mut latest = conn.prepare(
        "SELECT date, value FROM macro_observations WHERE series_id = ? AND date <= ? ORDER BY date DESC LIMIT 1",
    )?;
    let mut at = conn.prepare(
        "SELECT value FROM macro_observations WHERE series_id = ? AND date <= ? ORDER BY date DESC LIMIT 1",
    )?;
    for s in &cfg.sources.fred {
        let mut rows = latest.query(params![s.id, as_of])?;
        let Some(r) = rows.next()? else { continue };
        let date: NaiveDate = r.get(0)?;
        let value: f64 = r.get(1)?;
        let mut past = |days: u64| -> Result<Option<f64>> {
            let mut rows = at.query(params![s.id, date - chrono::Days::new(days)])?;
            Ok(match rows.next()? {
                Some(r) => Some(value - r.get::<_, f64>(0)?),
                None => None,
            })
        };
        let (c1m, c1y) = (past(30)?, past(365)?);
        macro_series.push(MacroSnapshot {
            series_id: s.id.clone(),
            name: s.name.clone(),
            unit: s.unit.clone(),
            date,
            value,
            change_1m: c1m,
            change_1y: c1y,
        });
    }

    let breadth = {
        let mut st = conn.prepare(
            "SELECT date, pct_above_sma200, pct_above_sma50, avg_ret_21d, avg_vol_21d FROM market_breadth WHERE date <= ? ORDER BY date DESC LIMIT 1",
        )?;
        let mut rows = st.query(params![as_of])?;
        match rows.next()? {
            Some(r) => {
                let date: NaiveDate = r.get(0)?;
                let prev: Option<f64> = conn
                    .query_row(
                        "SELECT pct_above_sma200 FROM market_breadth WHERE date <= ? ORDER BY date DESC LIMIT 1",
                        params![date - chrono::Days::new(30)],
                        |r| r.get(0),
                    )
                    .unwrap_or(None);
                Some(BreadthSnapshot {
                    date,
                    pct_above_sma200: r.get(1)?,
                    pct_above_sma50: r.get(2)?,
                    avg_ret_21d: r.get(3)?,
                    avg_vol_21d: r.get(4)?,
                    pct_above_sma200_1m_ago: prev,
                })
            }
            None => None,
        }
    };

    let correlation = correlation(cfg, conn, as_of, 63)?;

    let mut headlines = vec![];
    let mut st = conn.prepare(
        "SELECT strftime(published_at, '%Y-%m-%d %H:%M'), feed_name, title, link FROM news
         WHERE published_at <= CAST(? AS DATE) + INTERVAL 1 DAY AND published_at >= CAST(? AS DATE) - to_days(CAST(? AS INTEGER))
         ORDER BY published_at DESC LIMIT 60",
    )?;
    let rows = st.query_map(params![as_of, as_of, news_days], |r| {
        Ok(Headline { published_at: r.get(0)?, source: r.get(1)?, title: r.get(2)?, link: r.get(3)? })
    })?;
    for h in rows {
        headlines.push(h?);
    }

    Ok(Snapshot { as_of, data_through, instruments, macro_series, breadth, correlation, headlines })
}

/// 投資対象銘柄の日次リターン相関 (直近 window 営業日)
pub fn correlation(cfg: &Config, conn: &Connection, as_of: NaiveDate, window: usize) -> Result<Correlation> {
    let symbols: Vec<String> =
        cfg.fetchable_instruments().filter(|i| i.investable).map(|i| i.symbol.clone()).collect();
    let mut st = conn.prepare(
        "SELECT date, ret_1d FROM indicators_daily WHERE symbol = ? AND date <= ? AND ret_1d IS NOT NULL ORDER BY date DESC LIMIT ?",
    )?;
    let mut rets: Vec<BTreeMap<NaiveDate, f64>> = vec![];
    for s in &symbols {
        let m: BTreeMap<NaiveDate, f64> = st
            .query_map(params![s, as_of, (window + 40) as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        rets.push(m);
    }
    let n = symbols.len();
    let mut matrix = vec![vec![None; n]; n];
    for i in 0..n {
        for j in i..n {
            // 共通の取引日で比較 (東京と米国の休日差を吸収)
            let common: Vec<&NaiveDate> = rets[i].keys().filter(|d| rets[j].contains_key(*d)).collect();
            let common = &common[common.len().saturating_sub(window)..];
            let a: Vec<f64> = common.iter().map(|d| rets[i][*d]).collect();
            let b: Vec<f64> = common.iter().map(|d| rets[j][*d]).collect();
            let c = indicators::correlation(&a, &b);
            matrix[i][j] = c;
            matrix[j][i] = c;
        }
    }
    Ok(Correlation { window_days: window, symbols, matrix })
}

pub fn latest_market_date(conn: &Connection) -> Result<Option<NaiveDate>> {
    Ok(conn.query_row("SELECT max(date) FROM prices_daily", [], |r| r.get(0))?)
}
