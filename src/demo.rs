//! オフライン動作確認用のデモデータ生成。source = 'demo' として保存されるため実データと区別できる。
//! 実運用では `invest collect` を使うこと。
use crate::collect;
use crate::config::Config;
use crate::fetch::yahoo::Bar;
use anyhow::Result;
use chrono::{Datelike, NaiveDate, Weekday};
use duckdb::Connection;

/// 再現性のある疑似乱数 (xorshift64*) と Box-Muller による正規乱数
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545F4914F6CDD1D) >> 11) as f64) / (1u64 << 53) as f64
    }
    fn normal(&mut self) -> f64 {
        let (u1, u2) = (self.next().max(1e-12), self.next());
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }
}

pub fn generate(cfg: &Config, conn: &Connection, end: NaiveDate, days: u32) -> Result<()> {
    crate::db::sync_reference(conn, cfg)?;
    let mut dates = vec![];
    let mut d = end;
    while dates.len() < days as usize {
        if !matches!(d.weekday(), Weekday::Sat | Weekday::Sun) {
            dates.push(d);
        }
        d = d.pred_opt().unwrap();
    }
    dates.reverse();
    let mut rng = Rng(0x9E3779B97F4A7C15);
    // 共通ファクター (世界株式) を持たせて相関構造を作る
    let market: Vec<f64> = dates.iter().map(|_| rng.normal()).collect();
    for (k, inst) in cfg.fetchable_instruments().enumerate() {
        let (drift, vol, beta, start) = match inst.asset_class.as_str() {
            "jp_equity" | "dm_equity" => (0.07, 0.17, 0.9, 100.0),
            "em_equity" => (0.05, 0.21, 0.8, 50.0),
            "bond" => (0.02, 0.06, -0.1, 100.0),
            "reit" => (0.04, 0.18, 0.6, 20.0),
            "gold" => (0.05, 0.15, 0.0, 180.0),
            "crypto" => (0.3, 0.6, 0.5, 40_000.0),
            _ => (0.0, 0.12, 0.3, 100.0),
        };
        let start = if inst.symbol == "USDJPY=X" { 140.0 } else if inst.symbol == "^VIX" { 18.0 } else { start * (1.0 + k as f64 * 0.1) };
        let dt: f64 = 1.0 / 252.0;
        let mut px = start;
        let mut bars = vec![];
        for (i, date) in dates.iter().enumerate() {
            let shock = beta * market[i] + (1.0 - beta * beta).max(0.0).sqrt() * rng.normal();
            px *= (drift * dt + vol * dt.sqrt() * shock).exp();
            bars.push(Bar { date: *date, open: Some(px), high: Some(px * 1.005), low: Some(px * 0.995), close: px, adj_close: px, volume: Some(1e6) });
        }
        collect::store_bars(conn, &inst.symbol, &bars, "demo")?;
    }
    // 構成銘柄: 市場ファクター + 銘柄固有の変動
    for (k, st) in cfg.stocks.iter().enumerate() {
        let (drift, vol, beta) = (0.04 + 0.01 * (k % 7) as f64, 0.25 + 0.02 * (k % 5) as f64, 0.7);
        let dt: f64 = 1.0 / 252.0;
        let mut px = 50.0 + 13.0 * k as f64;
        let mut bars = vec![];
        for (i, date) in dates.iter().enumerate() {
            let shock = beta * market[i] + (1.0 - beta * beta as f64).sqrt() * rng.normal();
            px *= (drift * dt + vol * dt.sqrt() * shock).exp();
            bars.push(Bar { date: *date, open: Some(px), high: Some(px * 1.01), low: Some(px * 0.99), close: px, adj_close: px, volume: Some(1e6) });
        }
        collect::store_bars(conn, &st.symbol, &bars, "demo")?;
    }
    for (j, s) in cfg.sources.fred.iter().enumerate() {
        let mut v = 2.0 + j as f64 * 0.3;
        let rows: Vec<(NaiveDate, f64)> = dates.iter().map(|d| { v += 0.02 * rng.normal(); (*d, v) }).collect();
        collect::store_macro(conn, &s.id, &rows)?;
    }
    collect::process(cfg, conn)?;
    crate::realestate::demo(cfg, conn, end, &mut || rng.normal())?;
    Ok(())
}
