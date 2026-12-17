//! 首都圏 (1都3県) の不動産市況: 取得・保存・四半期集計・品質調整価格指数・ブリーフ用スナップショット。
//!
//! データは国土交通省「不動産情報ライブラリ」の不動産取引価格情報 / 成約価格情報 (四半期)。
//! 集計はエリア (config/realestate.toml) × 種類 (中古マンション等 / 宅地(土地) / 宅地(土地と建物)) × 価格区分 × 四半期。
//!
//! 品質調整指数 (ヘドニック・時点ダミー法): ln(㎡単価) = Σ 四半期ダミー + 市区町村ダミー + 物件属性 を最小二乗で推定し、
//! 四半期ダミーの係数から指数 (最初の四半期 = 100) を作る。中央値は取引の構成 (築年数・立地・広さ) が変わると動くが、
//! 指数はそれらを揃えた上での価格水準の変化を表す。属性はマンションが 築年数・築年数²・ln(専有面積)、土地が ln(面積)。
use crate::config::{Config, RealEstate};
use crate::fetch::{self, reinfolib};
use anyhow::Result;
use chrono::{Datelike, NaiveDate, NaiveDateTime, Utc};
use duckdb::{params, Connection, OptionalExt};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

pub const KINDS: [(&str, &str); 3] = [("condo", "中古マンション等"), ("land", "宅地(土地)"), ("house", "宅地(土地と建物)")];
pub const CATEGORIES: [(&str, &str); 2] = [("transaction", "取引価格"), ("contract", "成約価格")];
pub const API_KEY_ENV: &str = "REINFOLIB_API_KEY";

/// 2024-04-01 → "2024年Q2"
pub fn period_label(p: NaiveDate) -> String {
    format!("{}年Q{}", p.year(), p.month0() / 3 + 1)
}

pub fn kind_label(k: &str) -> &str {
    KINDS.iter().find(|(key, _)| *key == k).map(|(_, l)| *l).unwrap_or(k)
}

fn quarters_from(start_year: i32, today: NaiveDate) -> Vec<(i32, u32)> {
    let mut out = vec![];
    for y in start_year..=today.year() {
        for q in 1..=4u32 {
            if reinfolib::quarter_start(y, q) <= today {
                out.push((y, q));
            }
        }
    }
    out
}

#[derive(Debug, Default, Serialize)]
pub struct FetchReport {
    pub requests: usize,
    pub rows: usize,
    pub skipped: bool,
    pub errors: Vec<String>,
}

/// 取得計画: 未取得の四半期と、直近 refresh_quarters 四半期のうち refresh_days 以上取り直していないもの
pub fn plan(re: &RealEstate, conn: &Connection, now: NaiveDateTime) -> Result<Vec<(String, i32, u32)>> {
    let s = &re.realestate;
    let today = now.date();
    let all = quarters_from(s.start_year, today);
    let recent: Vec<(i32, u32)> = all.iter().rev().take(s.refresh_quarters as usize + 1).copied().collect();
    let mut st = conn.prepare("SELECT fetched_at FROM re_fetch_log WHERE prefecture_code = ? AND year = ? AND quarter = ? AND status IN ('ok', 'empty')")?;
    let mut out = vec![];
    for pref in &s.prefectures {
        for &(y, q) in &all {
            let last: Option<NaiveDateTime> = st.query_row(params![pref, y, q], |r| r.get(0)).optional()?;
            let due = match last {
                None => true,
                Some(t) => recent.contains(&(y, q)) && (now - t).num_days() >= s.refresh_days,
            };
            if due {
                out.push((pref.clone(), y, q));
            }
        }
    }
    // 新しい四半期から取る (打ち切られても直近の市況は揃う)
    out.sort_by(|a, b| (b.1, b.2).cmp(&(a.1, a.2)).then(a.0.cmp(&b.0)));
    Ok(out)
}

/// API から取得して保存する。API キーが無い場合は何もしない (skipped)。
pub fn collect(cfg: &Config, conn: &Connection, client: &reqwest::blocking::Client) -> Result<FetchReport> {
    let mut report = FetchReport::default();
    let Some(re) = &cfg.realestate else {
        report.skipped = true;
        return Ok(report);
    };
    sync_areas(conn, re)?;
    let Some(key) = std::env::var(API_KEY_ENV).ok().filter(|k| !k.trim().is_empty()) else {
        eprintln!("[realestate] {API_KEY_ENV} が未設定のため取得をスキップします");
        report.skipped = true;
        return Ok(report);
    };
    let wait = Duration::from_millis(re.realestate.request_interval_ms);
    let todo = plan(re, conn, Utc::now().naive_utc())?;
    eprintln!("[realestate] {} requests planned", todo.len());
    for (i, (pref, y, q)) in todo.iter().enumerate() {
        if i > 0 {
            std::thread::sleep(wait);
        }
        report.requests += 1;
        match reinfolib::fetch(client, &key, pref, *y, *q) {
            Ok(recs) => {
                let n = store(conn, pref, *y, *q, recs.as_deref().unwrap_or(&[]), "reinfolib")?;
                eprintln!("[realestate] {pref} {y}Q{q}: {n} rows");
                report.rows += n;
            }
            Err(e) if fetch::rate_limited(&e).is_some() => {
                let rest = todo.len() - i;
                report.errors.push(format!("realestate: レート制限のため {rest} 件を次回に持ち越し"));
                break;
            }
            Err(e) => {
                eprintln!("[realestate] {pref} {y}Q{q}: ERROR {e:#}");
                report.errors.push(format!("realestate {pref} {y}Q{q}: {e:#}"));
                conn.execute(
                    "INSERT OR REPLACE INTO re_fetch_log VALUES (?, ?, ?, 0, 'error', (SELECT first_seen_at FROM re_fetch_log WHERE prefecture_code = ? AND year = ? AND quarter = ?), ?)",
                    params![pref, y, q, pref, y, q, Utc::now().naive_utc()],
                )?;
                // 認証エラーなどは全件同じ結果になるので打ち切る
                if format!("{e}").contains("HTTP 401") || format!("{e}").contains("HTTP 403") {
                    break;
                }
            }
        }
    }
    Ok(report)
}

pub fn sync_areas(conn: &Connection, re: &RealEstate) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM re_areas", [])?;
    for a in &re.areas {
        let ranges: Vec<String> = a.ranges.iter().map(|[x, y]| format!("{x}-{y}")).collect();
        tx.execute("INSERT INTO re_areas VALUES (?, ?, ?, ?)", params![a.id, a.name, a.codes.join(","), ranges.join(",")])?;
    }
    tx.commit()?;
    Ok(())
}

/// 1 都道府県・1 四半期分を置き換えて保存する
pub fn store(conn: &Connection, pref: &str, year: i32, quarter: u32, recs: &[reinfolib::RawRecord], source: &str) -> Result<usize> {
    let txs: Vec<reinfolib::Transaction> = recs.iter().map(|r| reinfolib::normalize(r, year, quarter)).collect();
    store_normalized(conn, pref, year, quarter, &txs, source, Utc::now().naive_utc())
}

pub fn store_normalized(
    conn: &Connection,
    pref: &str,
    year: i32,
    quarter: u32,
    txs: &[reinfolib::Transaction],
    source: &str,
    now: NaiveDateTime,
) -> Result<usize> {
    let period = reinfolib::quarter_start(year, quarter);
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM re_transactions WHERE prefecture_code = ? AND year = ? AND quarter = ?", params![pref, year, quarter])?;
    {
        let mut app = tx.appender("re_transactions")?;
        for t in txs {
            app.append_row(params![
                pref, year, quarter, period, t.category, t.kind, t.kind_label, t.region, t.municipality_code, t.prefecture,
                t.municipality, t.district_name, t.trade_price, t.unit_price_m2, t.area_m2, t.area_capped,
                t.total_floor_area_m2, t.floor_plan, t.building_year, t.structure, t.use_, t.purpose, t.city_planning,
                t.coverage_ratio, t.floor_area_ratio, t.renovation, t.remarks, source, now
            ])?;
        }
        app.flush()?;
    }
    // first_seen_at: その四半期のデータを初めて取得した時刻 (過去日付のブリーフで未公表データを使わないために使う)
    tx.execute(
        "INSERT OR REPLACE INTO re_fetch_log VALUES (?, ?, ?, ?, ?,
           COALESCE((SELECT first_seen_at FROM re_fetch_log WHERE prefecture_code = ? AND year = ? AND quarter = ?),
                    CASE WHEN CAST(? AS BIGINT) > 0 THEN CAST(? AS TIMESTAMP) END), ?)",
        params![pref, year, quarter, txs.len() as i64, if txs.is_empty() { "empty" } else { "ok" }, pref, year, quarter,
                txs.len() as i64, now, now],
    )?;
    tx.commit()?;
    Ok(txs.len())
}

// ---------------------------------------------------------------- 集計

#[derive(Debug, Clone)]
struct Row {
    period: NaiveDate,
    year: i32,
    category: String,
    kind: String,
    muni: String,
    price: f64,
    unit: f64,
    area: Option<f64>,
    building_year: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct QuarterStat {
    pub area_id: String,
    pub kind: String,
    pub category: String,
    pub period: NaiveDate,
    pub n: i64,
    pub median_price: Option<f64>,
    pub median_unit_m2: Option<f64>,
    pub p25_unit_m2: Option<f64>,
    pub p75_unit_m2: Option<f64>,
    pub median_area_m2: Option<f64>,
    pub median_age: Option<f64>,
    pub hedonic_index: Option<f64>,
}

fn quantile(sorted: &[f64], q: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let pos = q * (sorted.len() - 1) as f64;
    let (lo, hi) = (pos.floor() as usize, pos.ceil() as usize);
    Some(sorted[lo] + (sorted[hi] - sorted[lo]) * (pos - lo as f64))
}

fn sorted(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(|a, b| a.total_cmp(b));
    v
}

/// 正規方程式 (X'X + λI) b = X'y をガウスの消去法 (部分ピボット) で解く
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<f64>) -> Option<Vec<f64>> {
    let n = b.len();
    for i in 0..n {
        let p = (i..n).max_by(|x, y| a[*x][i].abs().total_cmp(&a[*y][i].abs()))?;
        if a[p][i].abs() < 1e-12 {
            return None;
        }
        a.swap(i, p);
        b.swap(i, p);
        for r in i + 1..n {
            let f = a[r][i] / a[i][i];
            if f != 0.0 {
                for c in i..n {
                    a[r][c] -= f * a[i][c];
                }
                b[r] -= f * b[i];
            }
        }
    }
    let mut x = vec![0.0; n];
    for i in (0..n).rev() {
        let s: f64 = (i + 1..n).map(|c| a[i][c] * x[c]).sum();
        x[i] = (b[i] - s) / a[i][i];
    }
    Some(x)
}

/// 時点ダミー法による品質調整指数。返り値は 四半期 → 指数 (最初の四半期 = 100)。
/// rows: (四半期, 市区町村, ln(単価), 連続属性)
pub fn hedonic_index(rows: &[(NaiveDate, &str, f64, Vec<f64>)], min_n: usize) -> BTreeMap<NaiveDate, f64> {
    let mut count: BTreeMap<NaiveDate, usize> = BTreeMap::new();
    for r in rows {
        *count.entry(r.0).or_default() += 1;
    }
    let periods: Vec<NaiveDate> = count.iter().filter(|(_, n)| **n >= min_n).map(|(p, _)| *p).collect();
    if periods.len() < 2 {
        return BTreeMap::new();
    }
    let pidx: HashMap<NaiveDate, usize> = periods.iter().enumerate().map(|(i, p)| (*p, i)).collect();
    let mut munis: Vec<&str> = rows.iter().filter(|r| pidx.contains_key(&r.0)).map(|r| r.1).collect();
    munis.sort();
    munis.dedup();
    let midx: HashMap<&str, usize> = munis.iter().enumerate().map(|(i, m)| (*m, i)).collect();
    let nc = rows.first().map(|r| r.3.len()).unwrap_or(0);
    let (np, nm) = (periods.len(), munis.len());
    let dim = 1 + (np - 1) + (nm - 1) + nc;
    let mut xtx = vec![vec![0.0; dim]; dim];
    let mut xty = vec![0.0; dim];
    // 連続属性は平均を引いてスケールを揃える (数値的に安定させる)
    let used: Vec<&(NaiveDate, &str, f64, Vec<f64>)> = rows.iter().filter(|r| pidx.contains_key(&r.0)).collect();
    let mean: Vec<f64> = (0..nc).map(|k| used.iter().map(|r| r.3[k]).sum::<f64>() / used.len() as f64).collect();
    for r in &used {
        let mut f: Vec<(usize, f64)> = vec![(0, 1.0)];
        let p = pidx[&r.0];
        if p > 0 {
            f.push((p, 1.0));
        }
        let m = midx[r.1];
        if m > 0 {
            f.push((np - 1 + m, 1.0));
        }
        for k in 0..nc {
            f.push((np - 1 + nm - 1 + 1 + k, r.3[k] - mean[k]));
        }
        for &(i, vi) in &f {
            xty[i] += vi * r.2;
            for &(j, vj) in &f {
                xtx[i][j] += vi * vj;
            }
        }
    }
    for (i, row) in xtx.iter_mut().enumerate() {
        row[i] += 1e-9;
    }
    let Some(beta) = solve(xtx, xty) else { return BTreeMap::new() };
    periods.iter().enumerate().map(|(i, p)| (*p, 100.0 * if i == 0 { 1.0 } else { beta[i].exp() })).collect()
}

/// re_transactions から re_quarterly を作り直す
pub fn process(cfg: &Config, conn: &Connection) -> Result<usize> {
    let Some(re) = &cfg.realestate else { return Ok(0) };
    sync_areas(conn, re)?;
    let s = &re.realestate;
    let mut st = conn.prepare(
        "SELECT period, year, category, kind, municipality_code, trade_price, unit_price_m2, area_m2, building_year, remarks
         FROM re_transactions WHERE kind IN ('condo', 'land', 'house') AND trade_price > 0 AND unit_price_m2 > 0",
    )?;
    let mut rows = vec![];
    let mut q = st.query([])?;
    while let Some(r) = q.next()? {
        let remarks: String = r.get::<_, Option<String>>(9)?.unwrap_or_default();
        if s.exclude_remarks.iter().any(|k| remarks.contains(k.as_str())) {
            continue;
        }
        let row = Row {
            period: r.get(0)?,
            year: r.get(1)?,
            category: r.get(2)?,
            kind: r.get(3)?,
            muni: r.get(4)?,
            price: r.get::<_, i64>(5)? as f64,
            unit: r.get(6)?,
            area: r.get(7)?,
            building_year: r.get(8)?,
        };
        // 極端に小さいマンション (投資用ワンルーム等の一部は残す) と明らかな異常値を除外
        if row.kind == "condo" && row.area.map(|a| a < 15.0).unwrap_or(true) {
            continue;
        }
        rows.push(row);
    }
    // 市区町村 → 属するエリア
    let mut area_cache: HashMap<String, Vec<usize>> = HashMap::new();
    for r in &rows {
        area_cache.entry(r.muni.clone()).or_insert_with(|| {
            re.areas.iter().enumerate().filter(|(_, a)| a.contains(&r.muni)).map(|(k, _)| k).collect()
        });
    }
    let mut stats = vec![];
    for (ai, area) in re.areas.iter().enumerate() {
        for (kind, _) in KINDS {
            for (cat, _) in CATEGORIES {
                let sel: Vec<&Row> = rows
                    .iter()
                    .filter(|r| r.kind == kind && r.category == cat && area_cache[&r.muni].contains(&ai))
                    .collect();
                if sel.is_empty() {
                    continue;
                }
                let index = match kind {
                    "condo" => {
                        let feats: Vec<(NaiveDate, &str, f64, Vec<f64>)> = sel
                            .iter()
                            .filter_map(|r| {
                                let age = (r.year - r.building_year?).max(0) as f64;
                                Some((r.period, r.muni.as_str(), r.unit.ln(), vec![age, age * age / 10.0, r.area?.ln()]))
                            })
                            .collect();
                        hedonic_index(&feats, s.min_transactions)
                    }
                    "land" => {
                        let feats: Vec<(NaiveDate, &str, f64, Vec<f64>)> =
                            sel.iter().filter_map(|r| Some((r.period, r.muni.as_str(), r.unit.ln(), vec![r.area?.ln()]))).collect();
                        hedonic_index(&feats, s.min_transactions)
                    }
                    _ => BTreeMap::new(),
                };
                let mut by_period: BTreeMap<NaiveDate, Vec<&Row>> = BTreeMap::new();
                for r in &sel {
                    by_period.entry(r.period).or_default().push(r);
                }
                for (period, rs) in by_period {
                    let units = sorted(rs.iter().map(|r| r.unit).collect());
                    let prices = sorted(rs.iter().map(|r| r.price).collect());
                    let areas = sorted(rs.iter().filter_map(|r| r.area).collect());
                    let ages = sorted(rs.iter().filter_map(|r| r.building_year.map(|b| (r.year - b).max(0) as f64)).collect());
                    stats.push(QuarterStat {
                        area_id: area.id.clone(),
                        kind: kind.into(),
                        category: cat.into(),
                        period,
                        n: rs.len() as i64,
                        median_price: quantile(&prices, 0.5),
                        median_unit_m2: quantile(&units, 0.5),
                        p25_unit_m2: quantile(&units, 0.25),
                        p75_unit_m2: quantile(&units, 0.75),
                        median_area_m2: quantile(&areas, 0.5),
                        median_age: if kind == "land" { None } else { quantile(&ages, 0.5) },
                        hedonic_index: index.get(&period).copied(),
                    });
                }
            }
        }
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM re_quarterly", [])?;
    {
        let mut app = tx.appender("re_quarterly")?;
        for x in &stats {
            app.append_row(params![
                x.area_id, x.kind, x.category, x.period, x.n, x.median_price, x.median_unit_m2, x.p25_unit_m2,
                x.p75_unit_m2, x.median_area_m2, x.median_age, x.hedonic_index
            ])?;
        }
        app.flush()?;
    }
    tx.commit()?;
    eprintln!("[realestate] {} transactions → {} area-quarter stats", rows.len(), stats.len());
    Ok(stats.len())
}

// ---------------------------------------------------------------- スナップショット (ブリーフ・サイト)

#[derive(Debug, Clone, Serialize)]
pub struct AreaLatest {
    pub area_id: String,
    pub area_name: String,
    pub kind: String,
    pub category: String,
    pub period: NaiveDate,
    pub n: i64,
    pub median_unit_m2: Option<f64>,
    pub median_price: Option<f64>,
    pub median_age: Option<f64>,
    pub median_area_m2: Option<f64>,
    /// 前年同期比 (中央値 ㎡単価)
    pub yoy_median_unit: Option<f64>,
    /// 前年同期比 (品質調整指数)
    pub yoy_index: Option<f64>,
    /// 直近 8 四半期の品質調整指数 (古い順, 欠損は null)
    pub index_trend: Vec<(NaiveDate, Option<f64>)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RealEstateSnapshot {
    pub latest_period: Option<NaiveDate>,
    pub rows: Vec<AreaLatest>,
    pub source_note: &'static str,
    pub api_credit: &'static str,
}

/// as_of 時点で利用できた四半期: 初めて取得した日時が as_of 以前か、四半期末から 120 日を過ぎているもの
pub fn available_periods(conn: &Connection, as_of: NaiveDate) -> Result<Vec<NaiveDate>> {
    let mut st = conn.prepare(
        "SELECT make_date(year, (quarter - 1) * 3 + 1, 1) AS p, max(first_seen_at) FROM re_fetch_log
         WHERE rows > 0 GROUP BY 1 ORDER BY 1",
    )?;
    let rows: Vec<(NaiveDate, Option<NaiveDateTime>)> = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|(p, seen)| {
            let end = reinfolib::quarter_end(p.year(), p.month0() / 3 + 1);
            seen.map(|s| s.date() <= as_of).unwrap_or(false) || end + chrono::Days::new(120) <= as_of
        })
        .map(|(p, _)| p)
        .collect())
}

pub fn snapshot(cfg: &Config, conn: &Connection, as_of: NaiveDate) -> Result<Option<RealEstateSnapshot>> {
    let Some(re) = &cfg.realestate else { return Ok(None) };
    let periods = available_periods(conn, as_of)?;
    let Some(&latest) = periods.last() else { return Ok(None) };
    let mut st = conn.prepare(
        "SELECT period, n, median_unit_m2, median_price, median_age, median_area_m2, hedonic_index
         FROM re_quarterly WHERE area_id = ? AND kind = ? AND category = ? AND period <= ? ORDER BY period",
    )?;
    type QRow = (NaiveDate, i64, Option<f64>, Option<f64>, Option<f64>, Option<f64>, Option<f64>);
    let mut rows = vec![];
    for area in &re.areas {
        for (kind, _) in KINDS {
            for (cat, _) in CATEGORIES {
                let series: Vec<QRow> = st
                    .query_map(params![area.id, kind, cat, latest], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .filter(|x| periods.contains(&x.0))
                    .collect();
                let Some(last) = series.last() else { continue };
                let prev_year = series.iter().find(|x| x.0 == last.0 - chrono::Months::new(12));
                let ratio = |a: Option<f64>, b: Option<f64>| a.zip(b).filter(|(_, b)| *b > 0.0).map(|(a, b)| a / b - 1.0);
                let trend = series.iter().rev().take(8).rev().map(|x| (x.0, x.6)).collect();
                rows.push(AreaLatest {
                    area_id: area.id.clone(),
                    area_name: area.name.clone(),
                    kind: kind.into(),
                    category: cat.into(),
                    period: last.0,
                    n: last.1,
                    median_unit_m2: last.2,
                    median_price: last.3,
                    median_age: last.4,
                    median_area_m2: last.5,
                    yoy_median_unit: prev_year.and_then(|p| ratio(last.2, p.2)),
                    yoy_index: prev_year.and_then(|p| ratio(last.6, p.6)),
                    index_trend: trend,
                });
            }
        }
    }
    Ok(Some(RealEstateSnapshot { latest_period: Some(latest), rows, source_note: reinfolib::SOURCE_NOTE, api_credit: reinfolib::API_CREDIT }))
}

// ---------------------------------------------------------------- デモデータ

/// オフライン確認用: 市区町村ごとの水準と四半期のトレンドを持つ合成データ (source = 'demo')
pub fn demo(cfg: &Config, conn: &Connection, end: NaiveDate, rng: &mut dyn FnMut() -> f64) -> Result<()> {
    let Some(re) = &cfg.realestate else { return Ok(()) };
    let munis: [(&str, &str, f64); 10] = [
        ("13", "13103", 2.0), ("13", "13104", 1.6), ("13", "13112", 1.2), ("13", "13121", 0.7), ("13", "13201", 0.5),
        ("14", "14104", 0.9), ("14", "14133", 0.8), ("14", "14205", 0.5), ("11", "11103", 0.6), ("12", "12102", 0.5),
    ];
    let start = end.year() - 3;
    let now = Utc::now().naive_utc();
    for (y, q) in quarters_from(start, end) {
        if reinfolib::quarter_end(y, q) + chrono::Days::new(100) > end {
            continue;
        }
        let t = ((y - start) * 4 + q as i32) as f64;
        let trend = (0.012 * t).exp(); // 四半期 +1.2% の真の価格上昇
        for pref in &re.realestate.prefectures {
            let mut txs = vec![];
            for (p, code, level) in munis.iter().filter(|m| m.0 == pref) {
                for k in 0..40 {
                    let age = (rng() * 0.5 + 0.5).abs() * 30.0 % 40.0;
                    let area = 40.0 + (k % 6) as f64 * 10.0;
                    let unit = 900_000.0 * level * trend * (-0.012 * age).exp() * (0.1 * rng()).exp();
                    let kind = if k % 4 == 3 { "land" } else { "condo" };
                    txs.push(reinfolib::Transaction {
                        year: y,
                        quarter: q,
                        category: if k % 5 == 4 { "contract" } else { "transaction" },
                        kind,
                        kind_label: kind_label(kind).into(),
                        region: String::new(),
                        municipality_code: code.to_string(),
                        prefecture: p.to_string(),
                        municipality: code.to_string(),
                        district_name: String::new(),
                        trade_price: Some((unit * area) as i64),
                        unit_price_m2: Some(if kind == "land" { unit * 0.8 } else { unit }),
                        area_m2: Some(area),
                        area_capped: false,
                        total_floor_area_m2: None,
                        floor_plan: String::new(),
                        building_year: (kind == "condo").then(|| y - age as i32),
                        structure: String::new(),
                        use_: String::new(),
                        purpose: String::new(),
                        city_planning: String::new(),
                        coverage_ratio: None,
                        floor_area_ratio: None,
                        renovation: String::new(),
                        remarks: String::new(),
                    });
                }
            }
            store_normalized(conn, pref, y, q, &txs, "demo", now)?;
        }
    }
    // デモでは各四半期の公表日を四半期末 + 100 日とみなす
    conn.execute(
        "UPDATE re_fetch_log SET first_seen_at = make_date(year, (quarter - 1) * 3 + 1, 1) + INTERVAL 190 DAY",
        [],
    )?;
    process(cfg, conn)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hedonic_index_recovers_trend_despite_composition_shift() {
        // 真の価格: 四半期ごとに +5%。後半ほど築古の物件が多く取引される (中央値は下がって見える)
        let base = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        let mut rows = vec![];
        for t in 0..4u32 {
            let p = base + chrono::Months::new(3 * t);
            for k in 0..60 {
                let age = (k % 10) as f64 * 2.0 + t as f64 * 8.0;
                let muni = if k % 2 == 0 { "A" } else { "B" };
                let level = if muni == "A" { 1.5f64 } else { 1.0 };
                let y = (level * (1.05f64).powi(t as i32) * (-0.02 * age).exp()).ln();
                rows.push((p, muni, y, vec![age, age * age / 10.0, (50.0f64).ln()]));
            }
        }
        let idx = hedonic_index(&rows, 30);
        let v: Vec<f64> = idx.values().copied().collect();
        assert_eq!(v.len(), 4);
        for (t, x) in v.iter().enumerate() {
            let want = 100.0 * 1.05f64.powi(t as i32);
            assert!((x - want).abs() < 0.01, "q{t}: {x} vs {want}");
        }
        // 中央値ベースでは下落に見えることを確認 (指数を使う意味)
        let med = |t: u32| {
            let p = base + chrono::Months::new(3 * t);
            sorted(rows.iter().filter(|r| r.0 == p).map(|r| r.2.exp()).collect())[30]
        };
        assert!(med(3) < med(0));
    }

    #[test]
    fn quarters_and_availability_rules() {
        let qs = quarters_from(2024, NaiveDate::from_ymd_opt(2024, 7, 1).unwrap());
        assert_eq!(qs, vec![(2024, 1), (2024, 2), (2024, 3)]);
        assert_eq!(quantile(&[1.0, 2.0, 3.0, 4.0], 0.5), Some(2.5));
    }
}

#[cfg(test)]
mod perf_tests {
    use super::*;

    /// 首都圏全域に相当する規模 (約 75 万件・230 パラメータ) でも数秒で解けること
    #[test]
    #[ignore]
    fn hedonic_scale() {
        let base = NaiveDate::from_ymd_opt(2019, 1, 1).unwrap();
        let munis: Vec<String> = (0..200).map(|i| format!("M{i}")).collect();
        let mut rows = vec![];
        let mut seed = 1u64;
        let mut rnd = || { seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1); (seed >> 33) as f64 / (1u64 << 31) as f64 };
        for t in 0..30u32 {
            let p = base + chrono::Months::new(3 * t);
            for k in 0..25_000 {
                let m = &munis[k % 200];
                let age = rnd() * 40.0;
                rows.push((p, m.as_str(), 0.01 * t as f64 - 0.01 * age + 0.1 * rnd(), vec![age, age * age / 10.0, (30.0 + 80.0 * rnd()).ln()]));
            }
        }
        let t0 = std::time::Instant::now();
        let idx = hedonic_index(&rows, 30);
        let secs = t0.elapsed().as_secs_f64();
        let last = idx.values().last().copied().unwrap();
        eprintln!("{} rows, {} periods, {secs:.2}s, last index {last:.1}", rows.len(), idx.len());
        assert!((last - 100.0 * (0.29f64).exp()).abs() < 1.0);
        assert!(secs < 20.0);
    }
}
