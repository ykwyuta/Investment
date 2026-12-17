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
    ("stocks", "構成銘柄の分析用の個別株 (業種・所属グループ。配分には使えない)"),
    ("constituent_groups", "構成銘柄グループと対応する ETF"),
    ("constituent_breadth", "構成銘柄グループの日次集計 (移動平均超え比率・ETF と等ウェイト平均の比較など)"),
    ("re_areas", "首都圏不動産の集計エリア (市区町村コード)"),
    ("re_quarterly", "首都圏不動産の四半期集計 (エリア×種類×価格区分。㎡単価の分位点・品質調整指数)。出典: 国土交通省 不動産情報ライブラリをもとに集計・加工"),
    ("re_fetch_log", "首都圏不動産の取得履歴 (都道府県×四半期)"),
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
    export_realestate_json(cfg, conn, &out.join("data/realestate"))?;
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
    let mut write_series = |symbol: &str, name: &str| -> Result<Option<String>> {
        let mut cols: [Vec<Value>; 8] = Default::default();
        let mut rows = st.query(params![symbol])?;
        while let Some(r) = rows.next()? {
            cols[0].push(json!(r.get::<_, String>(0)?));
            cols[1].push(round(r.get(1)?, 4));
            for (k, digits) in [(2, 4), (3, 4), (4, 4), (5, 1), (6, 4), (7, 4)] {
                cols[k].push(round(r.get(k)?, digits));
            }
        }
        if cols[0].is_empty() {
            return Ok(None);
        }
        let slug = symbol_slug(symbol);
        let [date, close, sma50, sma200, vol21, rsi, dd, ret252] = cols;
        write_json(
            &dir.join("series").join(format!("{slug}.json")),
            &json!({"symbol": symbol, "name": name, "date": date, "close": close, "sma_50": sma50,
                    "sma_200": sma200, "vol_21d": vol21, "rsi_14": rsi, "drawdown_252d": dd, "ret_252d": ret252}),
        )?;
        Ok(Some(slug))
    };
    let mut index = vec![];
    for inst in cfg.fetchable_instruments() {
        let Some(slug) = write_series(&inst.symbol, &inst.name)? else { continue };
        index.push(json!({"symbol": inst.symbol, "slug": slug, "name": inst.name, "asset_class": inst.asset_class,
                          "currency": inst.currency, "investable": inst.investable}));
    }
    // 構成銘柄 (分析専用): 銘柄詳細チャートで選べるよう系列だけ出力する
    let mut stocks = vec![];
    for s in &cfg.stocks {
        let Some(slug) = write_series(&s.symbol, &s.name)? else { continue };
        stocks.push(json!({"symbol": s.symbol, "slug": slug, "name": s.name, "sector": s.sector, "groups": s.groups,
                           "currency": s.currency(), "investable": false}));
    }
    write_json(&dir.join("stocks.json"), &json!(stocks))?;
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

    // 構成銘柄グループの集計の推移
    let mut st = conn.prepare(
        "SELECT strftime(date, '%Y-%m-%d'), pct_above_sma50, pct_above_sma200, median_ret_21d, ew_ret_63d, etf_ret_63d,
                pct_beating_etf_63d, dispersion_63d
         FROM constituent_breadth WHERE group_id = ? ORDER BY date",
    )?;
    let mut groups = vec![];
    for g in &cfg.groups {
        let mut cols: [Vec<Value>; 8] = Default::default();
        let mut rows = st.query(params![g.id])?;
        while let Some(r) = rows.next()? {
            cols[0].push(json!(r.get::<_, String>(0)?));
            for k in 1..8 {
                cols[k].push(round(r.get(k)?, 4));
            }
        }
        let [date, a50, a200, m21, ew63, etf63, beat, disp] = cols;
        groups.push(json!({"id": g.id, "name": g.name, "etf": g.etf, "related_etfs": g.related_etfs, "date": date,
            "pct_above_sma50": a50, "pct_above_sma200": a200, "median_ret_21d": m21, "ew_ret_63d": ew63,
            "etf_ret_63d": etf63, "pct_beating_etf_63d": beat, "dispersion_63d": disp}));
    }
    write_json(&dir.join("constituents.json"), &json!(groups))?;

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

fn export_realestate_json(cfg: &Config, conn: &Connection, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let Some(re) = &cfg.realestate else {
        write_json(&dir.join("summary.json"), &json!(null))?;
        return Ok(());
    };
    let snap = crate::realestate::snapshot(cfg, conn, chrono::Utc::now().date_naive())?;
    write_json(&dir.join("summary.json"), &serde_json::to_value(&snap)?)?;
    let areas: Vec<Value> = re.areas.iter().map(|a| json!({"id": a.id, "name": a.name})).collect();
    let mut st = conn.prepare(
        "SELECT strftime(period, '%Y-%m-%d'), n, median_unit_m2, p25_unit_m2, p75_unit_m2, median_price, median_age, hedonic_index
         FROM re_quarterly WHERE area_id = ? AND kind = ? AND category = ? ORDER BY period",
    )?;
    let mut series = vec![];
    for a in &re.areas {
        for (kind, _) in crate::realestate::KINDS {
            for (cat, _) in crate::realestate::CATEGORIES {
                let mut cols: [Vec<Value>; 8] = Default::default();
                let mut rows = st.query(params![a.id, kind, cat])?;
                while let Some(r) = rows.next()? {
                    let p: String = r.get(0)?;
                    let d: NaiveDate = p.parse()?;
                    cols[0].push(json!(crate::realestate::period_label(d)));
                    cols[1].push(json!(r.get::<_, i64>(1)?));
                    for (k, digits) in [(2, 0), (3, 0), (4, 0), (5, -4), (6, 1), (7, 2)] {
                        cols[k].push(round(r.get(k)?, digits));
                    }
                }
                if cols[0].is_empty() {
                    continue;
                }
                let [period, n, med, p25, p75, price, age, index] = cols;
                series.push(json!({"area_id": a.id, "kind": kind, "category": cat, "period": period, "n": n,
                    "median_unit_m2": med, "p25_unit_m2": p25, "p75_unit_m2": p75, "median_price": price,
                    "median_age": age, "hedonic_index": index}));
            }
        }
    }
    write_json(&dir.join("quarterly.json"), &json!({"areas": areas, "series": series,
        "source_note": crate::fetch::reinfolib::SOURCE_NOTE, "api_credit": crate::fetch::reinfolib::API_CREDIT}))?;
    Ok(())
}
