//! サイト向けデータのエクスポート
//! - data/parquet/*.parquet : ブラウザ上の DuckDB-WASM で SQL 分析するためのテーブル
//! - data/market/*.json     : ダッシュボード (時系列チャート) 用の列指向 JSON
use crate::config::{symbol_slug, Config};
use crate::stats;
use anyhow::Result;
use chrono::NaiveDate;
use duckdb::{params, Connection};
use serde_json::{json, Value};
use std::path::Path;

pub const TABLES: &[(&str, &str)] = &[
    ("instruments", "銘柄マスタ (投資対象フラグ・資産クラス)"),
    ("prices_daily", "日足価格 (Yahoo Finance)"),
    ("indicators_daily", "加工済みテクニカル指標。close は異常値除去・分割調整済みの調整後終値"),
    ("data_quality_events", "データ品質の補正履歴 (異常値除去・分割調整)"),
    ("market_breadth", "市場の広がり (投資対象のうち移動平均を上回る割合など)"),
    ("macro_series", "マクロ指標マスタ"),
    ("macro_observations", "マクロ指標の観測値 (FRED)"),
    ("news", "ニュース見出し"),
    ("personas", "ペルソナ"),
    ("proposals", "エージェントの提案 (ペルソナ単位)"),
    ("proposal_allocations", "提案のアロケーション"),
    ("proposal_evaluations", "提案の事後評価 (円建てリターン・ベンチマーク比)"),
    ("batch_runs", "バッチ実行履歴"),
];

pub fn export_all(cfg: &Config, conn: &Connection, out: &Path) -> Result<()> {
    export_parquet(conn, &out.join("data/parquet"))?;
    export_market_json(cfg, conn, &out.join("data/market"))?;
    Ok(())
}

fn export_parquet(conn: &Connection, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut manifest = vec![];
    for (table, desc) in TABLES {
        let path = dir.join(format!("{table}.parquet"));
        let p = path.to_string_lossy().replace('\'', "''");
        conn.execute_batch(&format!("COPY (SELECT * FROM {table}) TO '{p}' (FORMAT parquet, COMPRESSION zstd)"))?;
        let rows: i64 = conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
        let mut st = conn.prepare(&format!("DESCRIBE {table}"))?;
        let cols: Vec<Value> = st
            .query_map([], |r| Ok(json!({"name": r.get::<_, String>(0)?, "type": r.get::<_, String>(1)?})))?
            .collect::<Result<_, _>>()?;
        manifest.push(json!({"table": table, "description": desc, "rows": rows, "file": format!("{table}.parquet"), "columns": cols}));
    }
    std::fs::write(dir.join("manifest.json"), serde_json::to_string(&manifest)?)?;
    Ok(())
}

fn write_json(path: &Path, v: &Value) -> Result<()> {
    std::fs::write(path, serde_json::to_string(v)?)?;
    Ok(())
}

fn round(v: Option<f64>, digits: i32) -> Value {
    match v {
        Some(x) if x.is_finite() => {
            let f = 10f64.powi(digits);
            json!((x * f).round() / f)
        }
        _ => Value::Null,
    }
}

fn export_market_json(cfg: &Config, conn: &Connection, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir.join("series"))?;
    let Some(last) = stats::latest_market_date(conn)? else {
        write_json(&dir.join("summary.json"), &json!(null))?;
        return Ok(());
    };
    let snap = stats::snapshot(cfg, conn, last, 7)?;
    write_json(&dir.join("summary.json"), &serde_json::to_value(&snap)?)?;

    // 銘柄ごとの時系列 (列指向)
    let mut st = conn.prepare(
        "SELECT strftime(date, '%Y-%m-%d'), close, sma_50, sma_200, vol_21d, rsi_14, drawdown_252d, ret_252d
         FROM indicators_daily WHERE symbol = ? ORDER BY date",
    )?;
    let mut index = vec![];
    for inst in cfg.fetchable_instruments() {
        let mut cols: [Vec<Value>; 8] = Default::default();
        let mut rows = st.query(params![inst.symbol])?;
        while let Some(r) = rows.next()? {
            cols[0].push(json!(r.get::<_, String>(0)?));
            cols[1].push(round(r.get(1)?, 4));
            for (k, digits) in [(2, 4), (3, 4), (4, 4), (5, 1), (6, 4), (7, 4)] {
                cols[k].push(round(r.get(k)?, digits));
            }
        }
        if cols[0].is_empty() {
            continue;
        }
        let slug = symbol_slug(&inst.symbol);
        let [date, close, sma50, sma200, vol21, rsi, dd, ret252] = cols;
        write_json(
            &dir.join("series").join(format!("{slug}.json")),
            &json!({"symbol": inst.symbol, "name": inst.name, "date": date, "close": close, "sma_50": sma50,
                    "sma_200": sma200, "vol_21d": vol21, "rsi_14": rsi, "drawdown_252d": dd, "ret_252d": ret252}),
        )?;
        index.push(json!({"symbol": inst.symbol, "slug": slug, "name": inst.name, "asset_class": inst.asset_class,
                          "currency": inst.currency, "investable": inst.investable}));
    }
    write_json(&dir.join("instruments.json"), &json!(index))?;

    // 市場の広がり
    let mut st = conn.prepare(
        "SELECT strftime(date, '%Y-%m-%d'), pct_above_sma200, pct_above_sma50, avg_ret_21d, avg_vol_21d FROM market_breadth ORDER BY date",
    )?;
    let mut cols: [Vec<Value>; 5] = Default::default();
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        cols[0].push(json!(r.get::<_, String>(0)?));
        for k in 1..5 {
            cols[k].push(round(r.get(k)?, 4));
        }
    }
    let [date, a200, a50, r21, v21] = cols;
    write_json(&dir.join("breadth.json"),
        &json!({"date": date, "pct_above_sma200": a200, "pct_above_sma50": a50, "avg_ret_21d": r21, "avg_vol_21d": v21}))?;

    // マクロ指標
    let mut st = conn.prepare("SELECT strftime(date, '%Y-%m-%d'), value FROM macro_observations WHERE series_id = ? ORDER BY date")?;
    let mut macros = vec![];
    for s in &cfg.sources.fred {
        let (mut d, mut v) = (vec![], vec![]);
        let mut rows = st.query(params![s.id])?;
        while let Some(r) = rows.next()? {
            d.push(r.get::<_, String>(0)?);
            v.push(round(r.get(1)?, 4));
        }
        if !d.is_empty() {
            macros.push(json!({"series_id": s.id, "name": s.name, "unit": s.unit, "date": d, "value": v}));
        }
    }
    write_json(&dir.join("macro.json"), &json!(macros))?;

    // 相関の推移: 月末ごとの 63 日相関 (株式代表 vs 債券・金・ドル円)
    let pairs = [("VT", "AGG"), ("VT", "GLD"), ("VT", "USDJPY=X"), ("1306.T", "VT")];
    let mut st = conn.prepare("SELECT date, ret_1d FROM indicators_daily WHERE symbol = ? AND ret_1d IS NOT NULL ORDER BY date")?;
    let mut load = |s: &str| -> Result<std::collections::BTreeMap<NaiveDate, f64>> {
        Ok(st.query_map(params![s], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?)
    };
    let mut corr_series = vec![];
    for (a, b) in pairs {
        let (ra, rb) = (load(a)?, load(b)?);
        let common: Vec<NaiveDate> = ra.keys().filter(|d| rb.contains_key(*d)).copied().collect();
        let (mut dates, mut vals) = (vec![], vec![]);
        for (i, d) in common.iter().enumerate() {
            let month_end = common.get(i + 1).map(|n| n.format("%Y%m").to_string() != d.format("%Y%m").to_string()).unwrap_or(true);
            if i >= 62 && month_end {
                let w = &common[i - 62..=i];
                let x: Vec<f64> = w.iter().map(|d| ra[d]).collect();
                let y: Vec<f64> = w.iter().map(|d| rb[d]).collect();
                dates.push(d.to_string());
                vals.push(round(crate::indicators::correlation(&x, &y), 3));
            }
        }
        if !dates.is_empty() {
            corr_series.push(json!({"pair": format!("{a} × {b}"), "date": dates, "value": vals}));
        }
    }
    write_json(&dir.join("correlation_history.json"), &json!(corr_series))?;
    Ok(())
}
