//! DuckDB の接続とスキーマ定義。
use anyhow::{Context, Result};
use duckdb::Connection;
use std::path::Path;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS instruments (
    symbol      VARCHAR PRIMARY KEY,
    name        VARCHAR NOT NULL,
    asset_class VARCHAR NOT NULL,
    region      VARCHAR,
    currency    VARCHAR,
    investable  BOOLEAN,
    synthetic   BOOLEAN
);

CREATE TABLE IF NOT EXISTS prices_daily (
    symbol    VARCHAR NOT NULL,
    date      DATE NOT NULL,
    open      DOUBLE,
    high      DOUBLE,
    low       DOUBLE,
    close     DOUBLE,
    adj_close DOUBLE,
    volume    DOUBLE,
    source    VARCHAR,
    fetched_at TIMESTAMP,
    PRIMARY KEY (symbol, date)
);

CREATE TABLE IF NOT EXISTS indicators_daily (
    symbol    VARCHAR NOT NULL,
    date      DATE NOT NULL,
    close     DOUBLE,
    ret_1d    DOUBLE,
    ret_5d    DOUBLE,
    ret_21d   DOUBLE,
    ret_63d   DOUBLE,
    ret_252d  DOUBLE,
    sma_20    DOUBLE,
    sma_50    DOUBLE,
    sma_200   DOUBLE,
    vol_21d   DOUBLE,
    vol_63d   DOUBLE,
    rsi_14    DOUBLE,
    drawdown_252d DOUBLE,
    PRIMARY KEY (symbol, date)
);

CREATE TABLE IF NOT EXISTS macro_series (
    series_id VARCHAR PRIMARY KEY,
    name      VARCHAR,
    unit      VARCHAR,
    source    VARCHAR
);

CREATE TABLE IF NOT EXISTS macro_observations (
    series_id VARCHAR NOT NULL,
    date      DATE NOT NULL,
    value     DOUBLE,
    fetched_at TIMESTAMP,
    PRIMARY KEY (series_id, date)
);

CREATE TABLE IF NOT EXISTS news (
    id           VARCHAR PRIMARY KEY,
    feed_id      VARCHAR,
    feed_name    VARCHAR,
    published_at TIMESTAMP,
    title        VARCHAR,
    link         VARCHAR,
    fetched_at   TIMESTAMP
);

CREATE TABLE IF NOT EXISTS market_breadth (
    date             DATE PRIMARY KEY,
    n_instruments    INTEGER,
    pct_above_sma200 DOUBLE,
    pct_above_sma50  DOUBLE,
    avg_ret_21d      DOUBLE,
    avg_vol_21d      DOUBLE
);

-- 構成銘柄の分析用の個別株 (配分には使えない)
CREATE TABLE IF NOT EXISTS stocks (
    symbol   VARCHAR PRIMARY KEY,
    name     VARCHAR NOT NULL,
    sector   VARCHAR,
    region   VARCHAR,
    currency VARCHAR,
    groups   VARCHAR[]
);

CREATE TABLE IF NOT EXISTS constituent_groups (
    group_id     VARCHAR PRIMARY KEY,
    name         VARCHAR,
    etf          VARCHAR,
    related_etfs VARCHAR[]
);

CREATE TABLE IF NOT EXISTS constituent_breadth (
    group_id            VARCHAR NOT NULL,
    date                DATE NOT NULL,
    n_members           INTEGER,
    pct_above_sma50     DOUBLE,
    pct_above_sma200    DOUBLE,
    median_ret_21d      DOUBLE,
    median_ret_63d      DOUBLE,
    ew_ret_63d          DOUBLE,
    etf_ret_63d         DOUBLE,
    pct_beating_etf_63d DOUBLE,
    dispersion_63d      DOUBLE,
    PRIMARY KEY (group_id, date)
);

-- 首都圏不動産 (国土交通省 不動産情報ライブラリ)
CREATE TABLE IF NOT EXISTS re_transactions (
    prefecture_code     VARCHAR NOT NULL,
    year                INTEGER NOT NULL,
    quarter             INTEGER NOT NULL,
    period              DATE NOT NULL,
    category            VARCHAR,   -- transaction (取引価格) / contract (成約価格)
    kind                VARCHAR,   -- condo / land / house / other
    kind_label          VARCHAR,
    region              VARCHAR,
    municipality_code   VARCHAR,
    prefecture          VARCHAR,
    municipality        VARCHAR,
    district_name       VARCHAR,
    trade_price         BIGINT,
    unit_price_m2       DOUBLE,
    area_m2             DOUBLE,
    area_capped         BOOLEAN,
    total_floor_area_m2 DOUBLE,
    floor_plan          VARCHAR,
    building_year       INTEGER,
    structure           VARCHAR,
    use_                VARCHAR,
    purpose             VARCHAR,
    city_planning       VARCHAR,
    coverage_ratio      DOUBLE,
    floor_area_ratio    DOUBLE,
    renovation          VARCHAR,
    remarks             VARCHAR,
    source              VARCHAR,
    fetched_at          TIMESTAMP
);

CREATE TABLE IF NOT EXISTS re_fetch_log (
    prefecture_code VARCHAR NOT NULL,
    year            INTEGER NOT NULL,
    quarter         INTEGER NOT NULL,
    rows            BIGINT,
    status          VARCHAR,
    first_seen_at   TIMESTAMP,
    fetched_at      TIMESTAMP,
    PRIMARY KEY (prefecture_code, year, quarter)
);

CREATE TABLE IF NOT EXISTS re_areas (
    area_id VARCHAR PRIMARY KEY,
    name    VARCHAR,
    codes   VARCHAR,
    ranges  VARCHAR
);

CREATE TABLE IF NOT EXISTS re_quarterly (
    area_id         VARCHAR NOT NULL,
    kind            VARCHAR NOT NULL,
    category        VARCHAR NOT NULL,
    period          DATE NOT NULL,
    n               BIGINT,
    median_price    DOUBLE,
    median_unit_m2  DOUBLE,
    p25_unit_m2     DOUBLE,
    p75_unit_m2     DOUBLE,
    median_area_m2  DOUBLE,
    median_age      DOUBLE,
    hedonic_index   DOUBLE,
    PRIMARY KEY (area_id, kind, category, period)
);

CREATE TABLE IF NOT EXISTS data_quality_events (
    symbol  VARCHAR NOT NULL,
    date    DATE NOT NULL,
    kind    VARCHAR NOT NULL,
    detail  DOUBLE,
    PRIMARY KEY (symbol, date, kind)
);

CREATE TABLE IF NOT EXISTS batch_runs (
    run_id      VARCHAR PRIMARY KEY,
    started_at  TIMESTAMP,
    finished_at TIMESTAMP,
    status      VARCHAR,
    details     VARCHAR
);

CREATE TABLE IF NOT EXISTS personas (
    persona_id     VARCHAR PRIMARY KEY,
    name           VARCHAR,
    age            INTEGER,
    risk_tolerance INTEGER,
    horizon_years  INTEGER,
    investable_assets_jpy BIGINT,
    monthly_contribution_jpy BIGINT,
    benchmark_json VARCHAR
);

CREATE TABLE IF NOT EXISTS proposals (
    proposal_id  VARCHAR PRIMARY KEY,
    as_of        DATE NOT NULL,
    agent        VARCHAR NOT NULL,
    model        VARCHAR,
    persona_id   VARCHAR NOT NULL,
    regime       VARCHAR,
    stance       VARCHAR,
    confidence   DOUBLE,
    horizon      VARCHAR,
    summary      VARCHAR,
    brief_id     VARCHAR,
    file_sha256  VARCHAR,
    submitted_at TIMESTAMP
);

CREATE TABLE IF NOT EXISTS proposal_allocations (
    proposal_id VARCHAR NOT NULL,
    symbol      VARCHAR NOT NULL,
    asset_class VARCHAR,
    weight      DOUBLE,
    rationale   VARCHAR,
    PRIMARY KEY (proposal_id, symbol)
);

CREATE TABLE IF NOT EXISTS proposal_evaluations (
    proposal_id      VARCHAR NOT NULL,
    horizon_days     INTEGER NOT NULL,
    start_date       DATE,
    end_date         DATE,
    portfolio_return DOUBLE,
    benchmark_return DOUBLE,
    excess_return    DOUBLE,
    coverage         DOUBLE,
    PRIMARY KEY (proposal_id, horizon_days)
);
"#;

pub fn open(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let conn = Connection::open(path).with_context(|| format!("open duckdb {}", path.display()))?;
    conn.execute_batch(SCHEMA).context("apply schema")?;
    Ok(conn)
}

#[cfg(test)]
pub fn open_in_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(SCHEMA)?;
    Ok(conn)
}

/// 設定ファイルの銘柄・ペルソナ定義を DB に同期する。
pub fn sync_reference(conn: &Connection, cfg: &crate::config::Config) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    for i in &cfg.instruments {
        tx.execute(
            "INSERT OR REPLACE INTO instruments VALUES (?, ?, ?, ?, ?, ?, ?)",
            duckdb::params![i.symbol, i.name, i.asset_class, i.region, i.currency, i.investable, i.synthetic],
        )?;
    }
    // 設定から外した個別株・グループは参照テーブルからも外す (価格履歴は残す)
    tx.execute("DELETE FROM stocks", [])?;
    for s in &cfg.stocks {
        tx.execute(
            "INSERT INTO stocks VALUES (?, ?, ?, ?, ?, ?::VARCHAR[])",
            duckdb::params![s.symbol, s.name, s.sector, s.region(), s.currency(), serde_json::to_string(&s.groups)?],
        )?;
    }
    tx.execute("DELETE FROM constituent_groups", [])?;
    for g in &cfg.groups {
        tx.execute(
            "INSERT INTO constituent_groups VALUES (?, ?, ?, ?::VARCHAR[])",
            duckdb::params![g.id, g.name, g.etf, serde_json::to_string(&g.related_etfs)?],
        )?;
    }
    for s in &cfg.sources.fred {
        tx.execute(
            "INSERT OR REPLACE INTO macro_series VALUES (?, ?, ?, 'FRED')",
            duckdb::params![s.id, s.name, s.unit],
        )?;
    }
    for p in &cfg.personas {
        tx.execute(
            "INSERT OR REPLACE INTO personas VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            duckdb::params![
                p.id,
                p.name,
                p.age,
                p.risk_tolerance,
                p.horizon_years,
                p.investable_assets_jpy,
                p.monthly_contribution_jpy,
                serde_json::to_string(&p.benchmark)?
            ],
        )?;
    }
    tx.commit()?;
    Ok(())
}
