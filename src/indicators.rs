//! テクニカル指標・統計量の計算 (純粋関数)。
use chrono::NaiveDate;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct IndicatorRow {
    pub date: NaiveDate,
    pub close: f64,
    pub ret_1d: Option<f64>,
    pub ret_5d: Option<f64>,
    pub ret_21d: Option<f64>,
    pub ret_63d: Option<f64>,
    pub ret_252d: Option<f64>,
    pub sma_20: Option<f64>,
    pub sma_50: Option<f64>,
    pub sma_200: Option<f64>,
    pub vol_21d: Option<f64>,
    pub vol_63d: Option<f64>,
    pub rsi_14: Option<f64>,
    pub drawdown_252d: Option<f64>,
}

pub const TRADING_DAYS: f64 = 252.0;

fn ret(closes: &[f64], i: usize, n: usize) -> Option<f64> {
    (i >= n).then(|| closes[i] / closes[i - n] - 1.0)
}

fn sma(closes: &[f64], i: usize, n: usize) -> Option<f64> {
    (i + 1 >= n).then(|| closes[i + 1 - n..=i].iter().sum::<f64>() / n as f64)
}

/// 標本標準偏差
pub fn stdev(xs: &[f64]) -> Option<f64> {
    if xs.len() < 2 {
        return None;
    }
    let m = xs.iter().sum::<f64>() / xs.len() as f64;
    let var = xs.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (xs.len() - 1) as f64;
    Some(var.sqrt())
}

/// 年率換算ボラティリティ (対数リターンの標準偏差 × √252)
fn vol(log_rets: &[f64], i: usize, n: usize) -> Option<f64> {
    // log_rets[i] は i-1 -> i のリターン (log_rets[0] は未定義のため 0 を入れている)
    (i >= n).then(|| stdev(&log_rets[i + 1 - n..=i]).map(|s| s * TRADING_DAYS.sqrt())).flatten()
}

/// Wilder の RSI(period)
pub fn rsi_series(closes: &[f64], period: usize) -> Vec<Option<f64>> {
    let mut out = vec![None; closes.len()];
    if closes.len() <= period {
        return out;
    }
    let (mut gain, mut loss) = (0.0, 0.0);
    for i in 1..=period {
        let d = closes[i] - closes[i - 1];
        if d > 0.0 { gain += d } else { loss -= d }
    }
    let p = period as f64;
    let (mut avg_g, mut avg_l) = (gain / p, loss / p);
    let calc = |g: f64, l: f64| if l == 0.0 { 100.0 } else { 100.0 - 100.0 / (1.0 + g / l) };
    out[period] = Some(calc(avg_g, avg_l));
    for i in period + 1..closes.len() {
        let d = closes[i] - closes[i - 1];
        avg_g = (avg_g * (p - 1.0) + d.max(0.0)) / p;
        avg_l = (avg_l * (p - 1.0) + (-d).max(0.0)) / p;
        out[i] = Some(calc(avg_g, avg_l));
    }
    out
}

/// 日付昇順の (日付, 調整後終値) から指標を計算する。
pub fn compute(series: &[(NaiveDate, f64)]) -> Vec<IndicatorRow> {
    let closes: Vec<f64> = series.iter().map(|(_, c)| *c).collect();
    let mut log_rets = vec![0.0; closes.len()];
    for i in 1..closes.len() {
        log_rets[i] = (closes[i] / closes[i - 1]).ln();
    }
    let rsi = rsi_series(&closes, 14);
    series
        .iter()
        .enumerate()
        .map(|(i, (date, close))| {
            let start = i.saturating_sub(251);
            let peak = closes[start..=i].iter().cloned().fold(f64::MIN, f64::max);
            IndicatorRow {
                date: *date,
                close: *close,
                ret_1d: ret(&closes, i, 1),
                ret_5d: ret(&closes, i, 5),
                ret_21d: ret(&closes, i, 21),
                ret_63d: ret(&closes, i, 63),
                ret_252d: ret(&closes, i, 252),
                sma_20: sma(&closes, i, 20),
                sma_50: sma(&closes, i, 50),
                sma_200: sma(&closes, i, 200),
                vol_21d: vol(&log_rets, i, 21),
                vol_63d: vol(&log_rets, i, 63),
                rsi_14: rsi[i],
                drawdown_252d: Some(close / peak - 1.0),
            }
        })
        .collect()
}

/// 2系列の日次リターンの相関係数 (共通日付のみ使用)
pub fn correlation(a: &[f64], b: &[f64]) -> Option<f64> {
    let n = a.len().min(b.len());
    if n < 10 {
        return None;
    }
    let (a, b) = (&a[..n], &b[..n]);
    let ma = a.iter().sum::<f64>() / n as f64;
    let mb = b.iter().sum::<f64>() / n as f64;
    let (mut cov, mut va, mut vb) = (0.0, 0.0, 0.0);
    for i in 0..n {
        cov += (a[i] - ma) * (b[i] - mb);
        va += (a[i] - ma).powi(2);
        vb += (b[i] - mb).powi(2);
    }
    (va > 0.0 && vb > 0.0).then(|| cov / (va.sqrt() * vb.sqrt()))
}

/// データクレンジングで検出した事象
#[derive(Debug, Clone, PartialEq)]
pub enum Anomaly {
    /// 前後の値と桁違いの一時的な異常値 (削除)
    Spike { date: NaiveDate, price: f64 },
    /// 未調整の株式分割・併合 (それ以前の価格を factor 倍して調整)
    Split { date: NaiveDate, factor: f64 },
}

const JUMP: f64 = 3.0; // 1日で3倍/3分の1を超える変化を異常候補とする
const AGREE: f64 = 1.5; // 異常区間の前後の値がこの比率以内なら一時的な異常値とみなす

fn ratio(a: f64, b: f64) -> f64 {
    (a / b).max(b / a)
}

/// 分割比率に近ければ整数比 (1/k または k) に丸める
fn split_factor(r: f64) -> Option<f64> {
    let (k, inv) = if r < 1.0 { (1.0 / r, true) } else { (r, false) };
    let kr = k.round();
    ((2.0..=1000.0).contains(&kr) && (k / kr - 1.0).abs() < 0.12).then(|| if inv { 1.0 / kr } else { kr })
}

/// 価格系列のクレンジング: 一時的な異常値 (最大3日) を除去し、未調整の分割を過去に遡って調整する。
pub fn clean(series: &[(NaiveDate, f64)]) -> (Vec<(NaiveDate, f64)>, Vec<Anomaly>) {
    let mut out: Vec<(NaiveDate, f64)> = Vec::with_capacity(series.len());
    let mut anomalies = vec![];
    let mut i = 0;
    while i < series.len() {
        let (d, p) = series[i];
        if let Some(&(_, prev)) = out.last() {
            if ratio(p, prev) > JUMP {
                // 3日以内に元の水準へ戻るなら一時的な異常値
                let back = (i + 1..(i + 4).min(series.len())).find(|&j| ratio(series[j].1, prev) < AGREE);
                if let Some(j) = back {
                    for k in i..j {
                        anomalies.push(Anomaly::Spike { date: series[k].0, price: series[k].1 });
                    }
                    i = j;
                    continue;
                }
                // 戻らず整数比の水準訂正 → 分割とみなし過去の価格を調整
                if let Some(f) = split_factor(p / prev) {
                    for x in out.iter_mut() {
                        x.1 *= f;
                    }
                    anomalies.push(Anomaly::Split { date: d, factor: f });
                }
            }
        }
        out.push((d, p));
        i += 1;
    }
    (out, anomalies)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn series(closes: &[f64]) -> Vec<(NaiveDate, f64)> {
        let d0 = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
        closes.iter().enumerate().map(|(i, c)| (d0 + chrono::Days::new(i as u64), *c)).collect()
    }

    #[test]
    fn returns_and_sma() {
        let c: Vec<f64> = (1..=30).map(|x| x as f64).collect();
        let rows = compute(&series(&c));
        assert_eq!(rows[0].ret_1d, None);
        assert!((rows[1].ret_1d.unwrap() - 1.0).abs() < 1e-12);
        assert!((rows[29].ret_5d.unwrap() - (30.0 / 25.0 - 1.0)).abs() < 1e-12);
        assert_eq!(rows[18].sma_20, None);
        assert!((rows[19].sma_20.unwrap() - 10.5).abs() < 1e-12);
        assert_eq!(rows[29].drawdown_252d, Some(0.0));
    }

    #[test]
    fn drawdown_and_vol() {
        let mut c = vec![100.0; 25];
        c.push(80.0);
        let rows = compute(&series(&c));
        assert!((rows.last().unwrap().drawdown_252d.unwrap() + 0.2).abs() < 1e-12);
        // 一定価格の区間ではボラティリティ 0
        assert_eq!(rows[24].vol_21d, Some(0.0));
        assert!(rows[25].vol_21d.unwrap() > 0.0);
    }

    #[test]
    fn rsi_extremes() {
        let up: Vec<f64> = (0..30).map(|x| 100.0 + x as f64).collect();
        assert_eq!(rsi_series(&up, 14)[29], Some(100.0));
        let down: Vec<f64> = (0..30).map(|x| 100.0 - x as f64).collect();
        assert!(rsi_series(&down, 14)[29].unwrap() < 1e-9);
    }

    #[test]
    fn cleans_spikes_and_splits() {
        // 2日間の 1/10 の異常値、その後 10:1 分割、分割直後に 1/10 の異常値 (実データで観測されたパターン)
        let c = [100.0, 101.0, 10.1, 10.2, 102.0, 103.0, 10.4, 1.04, 10.5, 10.6];
        let (out, an) = clean(&series(&c));
        let px: Vec<f64> = out.iter().map(|x| x.1).collect();
        assert_eq!(an.iter().filter(|a| matches!(a, Anomaly::Spike { .. })).count(), 3);
        assert!(an.contains(&Anomaly::Split { date: series(&c)[6].0, factor: 0.1 }));
        assert_eq!(px.len(), 7);
        assert!((px[0] - 10.0).abs() < 1e-9 && (px[3] - 10.3).abs() < 1e-9 && (px[6] - 10.6).abs() < 1e-9);
        // 通常の大きな変動 (VIX の +65% 等) は変更しない
        let v = [15.0, 24.0, 38.0, 27.0];
        assert_eq!(clean(&series(&v)).0.len(), 4);
    }

    #[test]
    fn corr() {
        let a: Vec<f64> = (0..20).map(|x| (x as f64).sin()).collect();
        let b: Vec<f64> = a.iter().map(|x| -2.0 * x).collect();
        assert!((correlation(&a, &a).unwrap() - 1.0).abs() < 1e-12);
        assert!((correlation(&a, &b).unwrap() + 1.0).abs() < 1e-12);
    }
}
