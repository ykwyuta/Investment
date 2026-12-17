//! 過去の提案の事後評価: 提案日から N 営業日後までの円建てリターンをベンチマークと比較する。
use crate::config::Config;
use crate::proposal::{self, ProposalFile};
use anyhow::Result;
use chrono::NaiveDate;
use duckdb::{params, Connection};
use std::collections::HashMap;

/// 銘柄ごとの (日付昇順) 調整後終値。異常値除去・分割調整済みの indicators_daily.close を使う
pub struct PriceBook {
    series: HashMap<String, Vec<(NaiveDate, f64)>>,
    pub currency: HashMap<String, String>,
    pub last_date: Option<NaiveDate>,
}

pub const FX_SYMBOL: &str = "USDJPY=X";

impl PriceBook {
    pub fn load(cfg: &Config, conn: &Connection) -> Result<Self> {
        let mut series: HashMap<String, Vec<(NaiveDate, f64)>> = HashMap::new();
        let mut st = conn.prepare("SELECT symbol, date, close FROM indicators_daily WHERE close > 0 ORDER BY symbol, date")?;
        let mut rows = st.query([])?;
        while let Some(r) = rows.next()? {
            series.entry(r.get(0)?).or_default().push((r.get(1)?, r.get(2)?));
        }
        let last_date = series.values().filter_map(|v| v.last().map(|x| x.0)).max();
        let currency = cfg.instruments.iter().map(|i| (i.symbol.clone(), i.currency.clone())).collect();
        Ok(PriceBook { series, currency, last_date })
    }

    #[cfg(test)]
    pub fn from_series(series: HashMap<String, Vec<(NaiveDate, f64)>>, currency: HashMap<String, String>) -> Self {
        let last_date = series.values().filter_map(|v| v.last().map(|x| x.0)).max();
        PriceBook { series, currency, last_date }
    }

    /// 指定日以前で最も新しい価格
    pub fn asof(&self, symbol: &str, date: NaiveDate) -> Option<f64> {
        let v = self.series.get(symbol)?;
        let idx = v.partition_point(|(d, _)| *d <= date);
        (idx > 0).then(|| v[idx - 1].1).filter(|_| {
            // 古すぎる価格 (10日以上前) は使わない
            (date - v[idx - 1].0).num_days() <= 10
        })
    }

    /// 円建ての期間リターン。CASH_JPY は 0、CASH_USD は為替のみ。
    pub fn jpy_return(&self, symbol: &str, start: NaiveDate, end: NaiveDate) -> Option<f64> {
        let fx = |d| self.asof(FX_SYMBOL, d);
        let ccy = self.currency.get(symbol).map(String::as_str).unwrap_or("JPY");
        let local = match symbol {
            "CASH_JPY" => return Some(0.0),
            "CASH_USD" => 0.0,
            _ => self.asof(symbol, end)? / self.asof(symbol, start)? - 1.0,
        };
        if ccy == "USD" {
            Some((1.0 + local) * fx(end)? / fx(start)? - 1.0)
        } else {
            Some(local)
        }
    }

    /// ウェイト付きポートフォリオのリターン。データのない銘柄は除外して再正規化し、カバー率を返す。
    pub fn portfolio_return<'a>(
        &self,
        weights: impl Iterator<Item = (&'a str, f64)>,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Option<(f64, f64)> {
        let (mut acc, mut covered, mut total) = (0.0, 0.0, 0.0);
        for (s, w) in weights {
            total += w;
            if let Some(r) = self.jpy_return(s, start, end) {
                acc += w * r;
                covered += w;
            }
        }
        (covered > 0.0 && total > 0.0).then(|| (acc / covered, covered / total))
    }
}

/// 営業日数を暦日に換算 (252営業日 ≒ 365日)
pub fn horizon_end(start: NaiveDate, trading_days: i64) -> NaiveDate {
    start + chrono::Days::new(((trading_days as f64) * 365.0 / 252.0).round() as u64)
}

pub fn evaluate_all(cfg: &Config, conn: &Connection, proposals: &[ProposalFile]) -> Result<usize> {
    let book = PriceBook::load(cfg, conn)?;
    let Some(last) = book.last_date else { return Ok(0) };
    let tx = conn.unchecked_transaction()?;
    tx.execute("DELETE FROM proposal_evaluations", [])?;
    let mut n = 0;
    for p in proposals {
        for pp in &p.personas {
            let Some(persona) = cfg.persona(&pp.persona_id) else { continue };
            for &h in &cfg.settings.evaluation.horizons {
                let end = horizon_end(p.as_of, h);
                if end > last {
                    continue;
                }
                let port = book.portfolio_return(pp.allocation.iter().map(|a| (a.symbol.as_str(), a.weight)), p.as_of, end);
                let bench = book.portfolio_return(persona.benchmark.iter().map(|(s, w)| (s.as_str(), *w)), p.as_of, end);
                let Some((pr, cov)) = port else { continue };
                let br = bench.map(|b| b.0);
                tx.execute(
                    "INSERT OR REPLACE INTO proposal_evaluations VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                    params![
                        proposal::proposal_id(p.as_of, &p.agent, &pp.persona_id),
                        h,
                        p.as_of,
                        end,
                        pr,
                        br,
                        br.map(|b| pr - b),
                        cov
                    ],
                )?;
                n += 1;
            }
        }
    }
    tx.commit()?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn jpy_conversion() {
        let mut series = HashMap::new();
        series.insert("VT".to_string(), vec![(d("2025-01-01"), 100.0), (d("2025-02-01"), 110.0)]);
        series.insert("1306.T".to_string(), vec![(d("2025-01-01"), 2000.0), (d("2025-02-01"), 1900.0)]);
        series.insert(FX_SYMBOL.to_string(), vec![(d("2025-01-01"), 150.0), (d("2025-02-01"), 135.0)]);
        let ccy = [("VT", "USD"), ("1306.T", "JPY"), ("CASH_USD", "USD"), ("CASH_JPY", "JPY")]
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
        let book = PriceBook::from_series(series, ccy);
        let (s, e) = (d("2025-01-01"), d("2025-02-01"));
        assert!((book.jpy_return("VT", s, e).unwrap() - (1.1 * 0.9 - 1.0)).abs() < 1e-12);
        assert!((book.jpy_return("1306.T", s, e).unwrap() + 0.05).abs() < 1e-12);
        assert!((book.jpy_return("CASH_USD", s, e).unwrap() + 0.1).abs() < 1e-12);
        let (r, cov) = book
            .portfolio_return([("1306.T", 0.5), ("CASH_JPY", 0.25), ("GLD", 0.25)].into_iter(), s, e)
            .unwrap();
        assert!((cov - 0.75).abs() < 1e-12);
        assert!((r - (0.5 * -0.05) / 0.75).abs() < 1e-12);
    }

    #[test]
    fn horizon() {
        assert_eq!(horizon_end(d("2025-01-01"), 252), d("2026-01-01"));
    }
}
