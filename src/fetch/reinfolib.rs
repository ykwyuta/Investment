//! 国土交通省「不動産情報ライブラリ」API (XIT001: 不動産価格（取引価格・成約価格）情報取得API)
//!
//! - GET https://www.reinfolib.mlit.go.jp/ex-api/external/XIT001?year=YYYY&quarter=N&area=NN
//! - 認証: ヘッダ `Ocp-Apim-Subscription-Key` (API キーは無料・要申請。公開してはならない)
//! - 応答: gzip でエンコードされた JSON。該当データが無い場合は HTTP 404
//! - 値はすべて文字列 (空文字のこともある)
use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::Deserialize;
use std::io::Read;

pub const ENDPOINT: &str = "https://www.reinfolib.mlit.go.jp/ex-api/external/XIT001";
/// 表示が必要な出典・クレジット (不動産情報ライブラリ利用規約 / API利用規約 第7条)
pub const SOURCE_NOTE: &str = "出典：国土交通省　不動産情報ライブラリ（https://www.reinfolib.mlit.go.jp/）の「不動産取引価格情報」「成約価格情報」をもとに本サイトが集計・加工して作成";
pub const API_CREDIT: &str = "このサービスは、国土交通省の不動産情報ライブラリのAPI機能を使用していますが、提供情報の最新性、正確性、完全性等が保証されたものではありません";

/// API の 1 レコード (必要な項目のみ。欠けている項目は空文字として扱う)
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct RawRecord {
    pub price_category: String,
    #[serde(rename = "Type")]
    pub kind: String,
    pub region: String,
    pub municipality_code: String,
    pub prefecture: String,
    pub municipality: String,
    pub district_name: String,
    pub trade_price: String,
    pub unit_price: String,
    pub floor_plan: String,
    pub area: String,
    pub total_floor_area: String,
    pub building_year: String,
    pub structure: String,
    #[serde(rename = "Use")]
    pub use_: String,
    pub purpose: String,
    pub city_planning: String,
    pub coverage_ratio: String,
    pub floor_area_ratio: String,
    pub period: String,
    pub renovation: String,
    pub remarks: String,
}

/// 保存用に正規化した取引 1 件
#[derive(Debug, Clone, PartialEq)]
pub struct Transaction {
    pub year: i32,
    pub quarter: u32,
    /// "transaction" (不動産取引価格情報) / "contract" (成約価格情報)
    pub category: &'static str,
    /// "condo" (中古マンション等) / "land" (宅地(土地)) / "house" (宅地(土地と建物)) / "other"
    pub kind: &'static str,
    pub kind_label: String,
    pub region: String,
    pub municipality_code: String,
    pub prefecture: String,
    pub municipality: String,
    pub district_name: String,
    pub trade_price: Option<i64>,
    pub unit_price_m2: Option<f64>,
    pub area_m2: Option<f64>,
    /// 面積が「2000㎡以上」のように上限で丸められている
    pub area_capped: bool,
    pub total_floor_area_m2: Option<f64>,
    pub floor_plan: String,
    pub building_year: Option<i32>,
    pub structure: String,
    pub use_: String,
    pub purpose: String,
    pub city_planning: String,
    pub coverage_ratio: Option<f64>,
    pub floor_area_ratio: Option<f64>,
    pub renovation: String,
    pub remarks: String,
}

pub fn quarter_start(year: i32, quarter: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, (quarter - 1) * 3 + 1, 1).expect("valid quarter")
}

pub fn quarter_end(year: i32, quarter: u32) -> NaiveDate {
    let (y, q) = if quarter == 4 { (year + 1, 1) } else { (year, quarter + 1) };
    quarter_start(y, q).pred_opt().unwrap()
}

/// 1 四半期・1 都道府県分を取得する。データが無い (HTTP 404) 場合は Ok(None)。
pub fn fetch(client: &reqwest::blocking::Client, api_key: &str, area: &str, year: i32, quarter: u32) -> Result<Option<Vec<RawRecord>>> {
    let url = format!("{ENDPOINT}?year={year}&quarter={quarter}&area={area}&language=ja");
    let resp = client
        .get(&url)
        .header("Ocp-Apim-Subscription-Key", api_key)
        .header("Accept-Encoding", "gzip")
        .send()
        .map_err(|e| anyhow::anyhow!("request to XIT001 failed: {}", e.without_url()))?;
    let status = resp.status();
    if status.as_u16() == 404 {
        return Ok(None);
    }
    if status.as_u16() == 429 {
        return Err(anyhow::Error::new(super::RateLimited { retry_after: None }));
    }
    anyhow::ensure!(status.is_success(), "XIT001 area={area} {year}Q{quarter}: HTTP {status}");
    let bytes = resp.bytes()?;
    Ok(Some(parse(&bytes).with_context(|| format!("XIT001 area={area} {year}Q{quarter}"))?))
}

/// 応答本文を解析する。Content-Encoding なしで gzip のまま届いた場合も展開する。
pub fn parse(body: &[u8]) -> Result<Vec<RawRecord>> {
    let text = if body.starts_with(&[0x1f, 0x8b]) {
        let mut s = String::new();
        flate2::read::GzDecoder::new(body).read_to_string(&mut s).context("gunzip")?;
        s
    } else {
        String::from_utf8(body.to_vec()).context("utf-8")?
    };
    let v: serde_json::Value = serde_json::from_str(&text).context("json")?;
    let arr = match &v {
        serde_json::Value::Array(_) => v,
        serde_json::Value::Object(o) => o.get("data").cloned().context("response has no `data` array")?,
        _ => anyhow::bail!("unexpected response shape"),
    };
    Ok(serde_json::from_value(arr).context("records")?)
}

fn num(s: &str) -> Option<f64> {
    let t: String = s.chars().filter(|c| !matches!(c, ',' | ' ' | '　')).collect();
    t.parse::<f64>().ok().filter(|x| x.is_finite())
}

/// 「80」「2000㎡以上」「2,000m^2以上」→ (面積, 上限で丸められているか)
pub fn parse_area(s: &str) -> (Option<f64>, bool) {
    let capped = s.contains("以上");
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit() || *c == '.' || *c == ',').collect();
    (num(&digits), capped)
}

/// 「1972年」「平成5年」「昭和45年」「令和2年」→ 西暦。「戦前」や不明は None。
pub fn parse_building_year(s: &str) -> Option<i32> {
    let s = s.trim();
    let n = |t: &str| t.trim_end_matches('年').trim().parse::<i32>().ok();
    if let Some(r) = s.strip_prefix("令和") {
        return n(r).or_else(|| r.starts_with('元').then_some(1)).map(|x| 2018 + x);
    }
    if let Some(r) = s.strip_prefix("平成") {
        return n(r).or_else(|| r.starts_with('元').then_some(1)).map(|x| 1988 + x);
    }
    if let Some(r) = s.strip_prefix("昭和") {
        return n(r).or_else(|| r.starts_with('元').then_some(1)).map(|x| 1925 + x);
    }
    n(s).filter(|y| (1800..2200).contains(y))
}

/// 「2024年第1四半期」→ (2024, 1)。英語表記 "1st quarter 2024" にも対応。
pub fn parse_period(s: &str) -> Option<(i32, u32)> {
    if let Some((y, rest)) = s.split_once('年') {
        let q: String = rest.chars().filter(|c| c.is_ascii_digit()).collect();
        return Some((y.trim().parse().ok()?, q.parse().ok().filter(|q| (1..=4).contains(q))?));
    }
    let digits: Vec<String> = s.split(|c: char| !c.is_ascii_digit()).filter(|t| !t.is_empty()).map(String::from).collect();
    match digits.as_slice() {
        [q, y] if q.len() == 1 => Some((y.parse().ok()?, q.parse().ok().filter(|q| (1..=4).contains(q))?)),
        _ => None,
    }
}

pub fn kind_key(label: &str) -> &'static str {
    match label {
        l if l.contains("マンション") => "condo",
        "宅地(土地)" | "宅地（土地）" => "land",
        "宅地(土地と建物)" | "宅地（土地と建物）" => "house",
        _ => "other",
    }
}

/// レコードを正規化する。取引時点が読めないものは None。
/// `year`/`quarter` は要求した四半期 (Period が読めない場合の補完に使う)。
pub fn normalize(r: &RawRecord, year: i32, quarter: u32) -> Transaction {
    let (y, q) = parse_period(&r.period).unwrap_or((year, quarter));
    let (area_m2, area_capped) = parse_area(&r.area);
    let trade_price = num(&r.trade_price).map(|x| x as i64).filter(|x| *x > 0);
    let kind = kind_key(&r.kind);
    // ㎡単価: 土地は API の単価、無ければ総額 / 面積。マンションは総額 / 専有面積。戸建ては総額 / 延床面積。
    // 面積が上限で丸められている場合、その面積で割った単価は使わない
    let per_area = trade_price.zip(area_m2).filter(|(_, a)| *a > 0.0 && !area_capped).map(|(p, a)| p as f64 / a);
    let unit_price_m2 = match kind {
        "house" => trade_price.zip(parse_area(&r.total_floor_area).0).filter(|(_, a)| *a > 0.0).map(|(p, a)| p as f64 / a),
        "land" => num(&r.unit_price).or(per_area),
        _ => per_area,
    };
    Transaction {
        year: y,
        quarter: q,
        category: if r.price_category.contains("成約") { "contract" } else { "transaction" },
        kind,
        kind_label: r.kind.clone(),
        region: r.region.clone(),
        municipality_code: r.municipality_code.clone(),
        prefecture: r.prefecture.clone(),
        municipality: r.municipality.clone(),
        district_name: r.district_name.clone(),
        trade_price,
        unit_price_m2,
        area_m2,
        area_capped,
        total_floor_area_m2: parse_area(&r.total_floor_area).0,
        floor_plan: r.floor_plan.clone(),
        building_year: parse_building_year(&r.building_year),
        structure: r.structure.clone(),
        use_: r.use_.clone(),
        purpose: r.purpose.clone(),
        city_planning: r.city_planning.clone(),
        coverage_ratio: num(&r.coverage_ratio),
        floor_area_ratio: num(&r.floor_area_ratio),
        renovation: r.renovation.clone(),
        remarks: r.remarks.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"status":"OK","data":[
      {"PriceCategory":"不動産取引価格情報","Type":"中古マンション等","Region":"","MunicipalityCode":"13103","Prefecture":"東京都",
       "Municipality":"港区","DistrictName":"芝浦","TradePrice":"98000000","PricePerUnit":"","FloorPlan":"２ＬＤＫ","Area":"70",
       "UnitPrice":"","LandShape":"","Frontage":"","TotalFloorArea":"","BuildingYear":"2005年","Structure":"ＲＣ","Use":"住宅",
       "Purpose":"住宅","Direction":"","Classification":"","Breadth":"","CityPlanning":"商業地域","CoverageRatio":"80",
       "FloorAreaRatio":"500","Period":"2024年第1四半期","Renovation":"改装済み","Remarks":""},
      {"PriceCategory":"成約価格情報","Type":"宅地(土地)","MunicipalityCode":"13112","Prefecture":"東京都","Municipality":"世田谷区",
       "TradePrice":"60,000,000","UnitPrice":"500000","Area":"120","Period":"2024年第1四半期","Remarks":"関係者間取引"},
      {"PriceCategory":"不動産取引価格情報","Type":"宅地(土地と建物)","MunicipalityCode":"13201","Municipality":"八王子市",
       "TradePrice":"35000000","Area":"2000㎡以上","TotalFloorArea":"100","BuildingYear":"戦前","Period":"2024年第1四半期"}
    ]}"#;

    #[test]
    fn parses_and_normalizes() {
        let recs = parse(SAMPLE.as_bytes()).unwrap();
        assert_eq!(recs.len(), 3);
        let t: Vec<Transaction> = recs.iter().map(|r| normalize(r, 2024, 1)).collect();
        assert_eq!((t[0].kind, t[0].category, t[0].year, t[0].quarter), ("condo", "transaction", 2024, 1));
        assert_eq!(t[0].unit_price_m2, Some(1_400_000.0));
        assert_eq!(t[0].building_year, Some(2005));
        assert_eq!((t[1].kind, t[1].category), ("land", "contract"));
        assert_eq!(t[1].trade_price, Some(60_000_000));
        assert_eq!(t[1].unit_price_m2, Some(500_000.0));
        assert_eq!(t[2].kind, "house");
        assert!(t[2].area_capped && t[2].building_year.is_none());
        assert_eq!(t[2].unit_price_m2, Some(350_000.0));
    }

    #[test]
    fn parses_gzip_and_bare_array() {
        use std::io::Write;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(r#"[{"Type":"中古マンション等","Period":"2023年第4四半期"}]"#.as_bytes()).unwrap();
        let recs = parse(&enc.finish().unwrap()).unwrap();
        assert_eq!(recs.len(), 1);
        assert!(parse(br#"{"status":"OK"}"#).is_err());
    }

    #[test]
    fn field_formats() {
        assert_eq!(parse_building_year("昭和45年"), Some(1970));
        assert_eq!(parse_building_year("平成元年"), Some(1989));
        assert_eq!(parse_building_year("令和2年"), Some(2020));
        assert_eq!(parse_building_year("戦前"), None);
        assert_eq!(parse_period("2024年第3四半期"), Some((2024, 3)));
        assert_eq!(parse_period("3rd quarter 2024"), Some((2024, 3)));
        assert_eq!(parse_area("2,000㎡以上"), (Some(2000.0), true));
        assert_eq!(quarter_end(2024, 4), NaiveDate::from_ymd_opt(2024, 12, 31).unwrap());
        assert_eq!(quarter_end(2024, 1), NaiveDate::from_ymd_opt(2024, 3, 31).unwrap());
    }
}
