//! FRED (セントルイス連銀) の CSV エンドポイントから時系列を取得する。APIキー不要。
use anyhow::{Context, Result};
use chrono::NaiveDate;

pub fn url(series_id: &str, start: Option<NaiveDate>) -> String {
    let mut u = format!("https://fred.stlouisfed.org/graph/fredgraph.csv?id={series_id}");
    if let Some(s) = start {
        u.push_str(&format!("&cosd={s}"));
    }
    u
}

/// 公式 API (要 API キー、無料登録)。設定されていれば CSV より優先して使う。
pub fn api_url(series_id: &str, start: Option<NaiveDate>, api_key: &str) -> String {
    let mut u = format!(
        "https://api.stlouisfed.org/fred/series/observations?series_id={series_id}&api_key={api_key}&file_type=json"
    );
    if let Some(s) = start {
        u.push_str(&format!("&observation_start={s}"));
    }
    u
}

pub fn parse_api(json: &str) -> Result<Vec<(NaiveDate, f64)>> {
    #[derive(serde::Deserialize)]
    struct Obs {
        date: String,
        value: String,
    }
    #[derive(serde::Deserialize)]
    struct Resp {
        observations: Vec<Obs>,
    }
    let r: Resp = serde_json::from_str(json).context("fred api json")?;
    Ok(r.observations
        .into_iter()
        .filter_map(|o| Some((NaiveDate::parse_from_str(&o.date, "%Y-%m-%d").ok()?, o.value.parse::<f64>().ok()?)))
        .collect())
}

pub fn parse(csv_text: &str) -> Result<Vec<(NaiveDate, f64)>> {
    let mut rdr = csv::ReaderBuilder::new().has_headers(true).from_reader(csv_text.as_bytes());
    let mut out = vec![];
    for rec in rdr.records() {
        let rec = rec.context("fred csv")?;
        let (Some(d), Some(v)) = (rec.get(0), rec.get(1)) else { continue };
        let Ok(date) = NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d") else { continue };
        // 欠損値は "." や空文字で表現される
        if let Ok(value) = v.trim().parse::<f64>() {
            out.push((date, value));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_csv() {
        let rows = super::parse("observation_date,DGS10\n2024-01-02,3.95\n2024-01-03,.\n2024-01-04,3.99\n").unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].1, 3.99);
    }

    #[test]
    fn parses_api() {
        let rows = super::parse_api(r#"{"observations":[{"date":"2024-01-02","value":"3.95"},{"date":"2024-01-03","value":"."}]}"#).unwrap();
        assert_eq!(rows.len(), 1);
    }
}
