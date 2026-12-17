//! Yahoo Finance chart API (v8) から日足を取得する。
use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate};
use serde::Deserialize;

#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub date: NaiveDate,
    pub open: Option<f64>,
    pub high: Option<f64>,
    pub low: Option<f64>,
    pub close: f64,
    pub adj_close: f64,
    pub volume: Option<f64>,
}

#[derive(Deserialize)]
struct Resp {
    chart: Chart,
}
#[derive(Deserialize)]
struct Chart {
    result: Option<Vec<ChartResult>>,
    error: Option<serde_json::Value>,
}
#[derive(Deserialize)]
struct ChartResult {
    meta: Meta,
    timestamp: Option<Vec<i64>>,
    indicators: Indicators,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Meta {
    #[serde(default)]
    gmtoffset: i64,
}
#[derive(Deserialize)]
struct Indicators {
    quote: Vec<Quote>,
    adjclose: Option<Vec<AdjClose>>,
}
#[derive(Deserialize)]
struct Quote {
    open: Option<Vec<Option<f64>>>,
    high: Option<Vec<Option<f64>>>,
    low: Option<Vec<Option<f64>>>,
    close: Option<Vec<Option<f64>>>,
    volume: Option<Vec<Option<f64>>>,
}
#[derive(Deserialize)]
struct AdjClose {
    adjclose: Option<Vec<Option<f64>>>,
}

pub fn url(symbol: &str, range: &str) -> String {
    let enc: String = symbol
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    format!("https://query1.finance.yahoo.com/v8/finance/chart/{enc}?range={range}&interval=1d&includeAdjustedClose=true&events=div%2Csplit")
}

pub fn parse(json: &str) -> Result<Vec<Bar>> {
    let resp: Resp = serde_json::from_str(json).context("parse yahoo chart json")?;
    if let Some(err) = resp.chart.error {
        if !err.is_null() {
            anyhow::bail!("yahoo error: {err}");
        }
    }
    let Some(result) = resp.chart.result.and_then(|mut r| r.pop()) else {
        return Ok(vec![]);
    };
    let ts = result.timestamp.unwrap_or_default();
    let q = result.indicators.quote.into_iter().next().context("no quote")?;
    let adj = result
        .indicators
        .adjclose
        .and_then(|mut a| a.pop())
        .and_then(|a| a.adjclose);
    let at = |v: &Option<Vec<Option<f64>>>, i: usize| v.as_ref().and_then(|v| v.get(i).copied().flatten());
    let mut bars: Vec<Bar> = Vec::with_capacity(ts.len());
    for (i, t) in ts.iter().enumerate() {
        let Some(close) = at(&q.close, i) else { continue };
        if !close.is_finite() || close <= 0.0 {
            continue;
        }
        let local = DateTime::from_timestamp(t + result.meta.gmtoffset, 0).context("bad timestamp")?;
        let adj_close = at(&adj, i).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(close);
        let bar = Bar {
            date: local.date_naive(),
            open: at(&q.open, i),
            high: at(&q.high, i),
            low: at(&q.low, i),
            close,
            adj_close,
            volume: at(&q.volume, i),
        };
        // 同じ日付が重複した場合 (取引時間中の最新値など) は後のものを採用
        if bars.last().map(|b| b.date) == Some(bar.date) {
            bars.pop();
        }
        bars.push(bar);
    }
    Ok(bars)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chart() {
        let json = r#"{"chart":{"result":[{"meta":{"gmtoffset":32400},
          "timestamp":[1700006400,1700092800,1700179200],
          "indicators":{"quote":[{"open":[1,2,null],"high":[1,2,3],"low":[1,2,3],"close":[10.0,null,12.0],"volume":[100,200,300]}],
          "adjclose":[{"adjclose":[9.5,null,11.5]}]}}],"error":null}}"#;
        let bars = parse(json).unwrap();
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].close, 10.0);
        assert_eq!(bars[0].adj_close, 9.5);
        assert_eq!(bars[1].date.to_string(), "2023-11-17");
    }

    #[test]
    fn encodes_symbol() {
        assert!(url("^N225", "1y").contains("/%5EN225?"));
        assert!(url("USDJPY=X", "1y").contains("/USDJPY%3DX?"));
    }
}
