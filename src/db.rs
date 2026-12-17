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
