//! invest — 市場データ収集バッチ・ペルソナ向け投資戦略提案の管理・静的サイト生成
mod brief;
mod collect;
mod config;
mod db;
mod demo;
mod evaluate;
mod export;
mod fetch;
mod indicators;
mod proposal;
mod serve;
mod site;
mod stats;

use anyhow::{Context, Result};
use chrono::NaiveDate;
use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "invest", version, about = "市場データ収集・投資戦略提案・分析サイト生成")]
struct Cli {
    /// リポジトリのルート (config/ があるディレクトリ)
    #[arg(long, global = true, env = "INVEST_ROOT", default_value = ".")]
    root: PathBuf,
    /// DuckDB ファイル (省略時は config/settings.toml の paths.database)
    #[arg(long, global = true, env = "INVEST_DB")]
    db: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum PartArg {
    Prices,
    Macro,
    News,
}

#[derive(Subcommand)]
enum Cmd {
    /// DuckDB を初期化し、設定 (銘柄・ペルソナ) を同期する
    Init,
    /// データ収集バッチ: 価格・マクロ・ニュースを取得し、指標を計算して DuckDB に蓄積
    Collect {
        /// 取得対象 (複数指定可。省略時はすべて)
        #[arg(long, value_enum)]
        only: Vec<PartArg>,
    },
    /// 蓄積済み価格から指標・ブレッドスを再計算する
    Process,
    /// エージェント用の分析ブリーフを生成 (他エージェントの提案は含まない)
    Brief {
        #[arg(long)]
        agent: String,
        /// 基準日 (省略時は最新の市場データ日)
        #[arg(long)]
        date: Option<NaiveDate>,
        /// 出力先 (省略時は work/<agent>/<date>/)
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 提案 JSON を検証する (保存しない)
    Validate {
        file: PathBuf,
    },
    /// 提案 JSON を検証して proposals/<date>/<agent>.json に保存する
    Submit {
        #[arg(long)]
        agent: String,
        #[arg(long)]
        file: PathBuf,
        /// 既存の提案を上書きする
        #[arg(long)]
        force: bool,
    },
    /// 提案を DuckDB に取り込み、事後評価を更新する
    Evaluate,
    /// 提案取り込み・評価・データエクスポート・静的サイト生成をまとめて行う
    BuildSite {
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 日次バッチ: collect + build-site
    Daily {
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 生成済みサイトをローカル配信する
    Serve {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long, default_value = "127.0.0.1:8080")]
        addr: String,
    },
    /// DuckDB に対して SQL を実行し結果を JSON Lines で表示する
    Query {
        sql: String,
        /// 更新系の SQL (DELETE/UPDATE など) を実行する
        #[arg(long)]
        write: bool,
    },
    /// オフライン確認用のデモデータを生成する (source='demo')
    DemoData {
        #[arg(long)]
        end: Option<NaiveDate>,
        #[arg(long, default_value_t = 800)]
        days: u32,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let root = cli.root.canonicalize().with_context(|| format!("root {}", cli.root.display()))?;
    let cfg = config::Config::load(&root)?;
    let db_path = cli.db.clone().unwrap_or_else(|| cfg.db_path());
    let open = || -> Result<duckdb::Connection> {
        let conn = db::open(&db_path)?;
        db::sync_reference(&conn, &cfg)?;
        Ok(conn)
    };
    let site_out = |o: Option<PathBuf>| o.unwrap_or_else(|| cfg.path(&cfg.settings.paths.site_out));

    match cli.cmd {
        Cmd::Init => {
            open()?;
            println!("initialized {}", db_path.display());
        }
        Cmd::Collect { only } => {
            let conn = open()?;
            let parts = parts(&only);
            let r = collect::run(&cfg, &conn, &parts)?;
            println!("prices: {} rows, macro: {} rows, news: {} new, errors: {}", r.prices_rows, r.macro_rows, r.news_rows, r.errors.len());
        }
        Cmd::Process => collect::process(&cfg, &open()?)?,
        Cmd::Brief { agent, date, out } => {
            let conn = open()?;
            let as_of = match date {
                Some(d) => d,
                None => stats::latest_market_date(&conn)?.context("no market data. Run `invest collect` first")?,
            };
            let b = brief::build(&cfg, &conn, &agent, as_of)?;
            let out = out.unwrap_or_else(|| cfg.path(&cfg.settings.paths.work).join(&agent).join(as_of.to_string()));
            for f in brief::write(&cfg, &b, &out)? {
                println!("{}", f.display());
            }
            eprintln!("brief_id: {}", b.brief_id);
        }
        Cmd::Validate { file } => {
            let p = proposal::load(&file)?;
            let v = proposal::validate(&cfg, &p);
            for w in &v.warnings {
                println!("warning: {w}");
            }
            for e in &v.errors {
                println!("error: {e}");
            }
            anyhow::ensure!(v.ok(), "invalid proposal");
            println!("OK: {} personas", p.personas.len());
        }
        Cmd::Submit { agent, file, force } => {
            let dest = proposal::submit(&cfg, &agent, &file, force)?;
            println!("saved {}", dest.display());
        }
        Cmd::Evaluate => {
            let conn = open()?;
            let ps = proposal::ingest(&cfg, &conn)?;
            let n = evaluate::evaluate_all(&cfg, &conn, &ps)?;
            println!("{} proposal files, {n} evaluations", ps.len());
        }
        Cmd::BuildSite { out } => build_site(&cfg, &open()?, &site_out(out))?,
        Cmd::Daily { out } => {
            let conn = open()?;
            let r = collect::run(&cfg, &conn, &parts(&[]))?;
            eprintln!("collect: {} errors", r.errors.len());
            build_site(&cfg, &conn, &site_out(out))?;
        }
        Cmd::Serve { dir, addr } => serve::serve(&site_out(dir), &addr)?,
        Cmd::Query { sql, write } => {
            let conn = open()?;
            if write {
                conn.execute_batch(&sql)?;
                println!("OK");
            } else {
                query(&conn, &sql)?
            }
        }
        Cmd::DemoData { end, days } => {
            let conn = open()?;
            let end = end.unwrap_or_else(|| chrono::Local::now().date_naive());
            demo::generate(&cfg, &conn, end, days)?;
            println!("demo data generated up to {end}");
        }
    }
    Ok(())
}

fn parts(only: &[PartArg]) -> Vec<collect::Part> {
    let all = [PartArg::Prices, PartArg::Macro, PartArg::News];
    let sel = if only.is_empty() { &all[..] } else { only };
    sel.iter()
        .map(|p| match p {
            PartArg::Prices => collect::Part::Prices,
            PartArg::Macro => collect::Part::Macro,
            PartArg::News => collect::Part::News,
        })
        .collect()
}

fn build_site(cfg: &config::Config, conn: &duckdb::Connection, out: &std::path::Path) -> Result<()> {
    let ps = proposal::ingest(cfg, conn)?;
    let n = evaluate::evaluate_all(cfg, conn, &ps)?;
    export::export_all(cfg, conn, out)?;
    site::build(cfg, conn, &ps, out)?;
    println!("site built at {} ({} proposal files, {n} evaluations)", out.display(), ps.len());
    Ok(())
}

fn query(conn: &duckdb::Connection, sql: &str) -> Result<()> {
    // 結果を JSON Lines で出力 (DuckDB の to_json を利用して型を問わず表示)
    let wrapped = format!("SELECT to_json(t)::VARCHAR FROM ({}) t", sql.trim().trim_end_matches(';'));
    let mut st = conn.prepare(&wrapped)?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        println!("{}", r.get::<_, String>(0)?);
    }
    Ok(())
}

#[cfg(test)]
mod pipeline_tests {
    use super::*;

    /// デモデータで 収集後の加工 → ブリーフ → 評価 → エクスポート → サイト生成 までを通す
    #[test]
    fn end_to_end_with_demo_data() {
        let cfg = config::Config::load(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        let conn = db::open_in_memory().unwrap();
        let end: NaiveDate = "2026-06-30".parse().unwrap();
        demo::generate(&cfg, &conn, end, 400).unwrap();

        let as_of: NaiveDate = "2026-01-15".parse().unwrap();
        let b = brief::build(&cfg, &conn, "codex", as_of).unwrap();
        assert!(b.snapshot.instruments.iter().all(|i| i.date <= as_of), "brief must not leak future data");
        assert!(brief::to_markdown(&b).contains("## 5. ペルソナ"));

        let mut p = proposal::tests::sample(&cfg, "codex", "2026-01-15");
        p.brief_id = b.brief_id.clone();
        assert!(proposal::validate(&cfg, &p).ok());
        let n = evaluate::evaluate_all(&cfg, &conn, &[p.clone()]).unwrap();
        assert!(n >= cfg.personas.len() * 3, "evaluations: {n}");
        // ベンチマークと同じ配分なので超過リターンは 0
        let max_excess: f64 = conn
            .query_row("SELECT max(abs(excess_return)) FROM proposal_evaluations", [], |r| r.get(0))
            .unwrap();
        assert!(max_excess < 1e-9);

        let out = tempfile::tempdir().unwrap();
        export::export_all(&cfg, &conn, out.path()).unwrap();
        site::build(&cfg, &conn, &[p], out.path()).unwrap();
        for f in ["index.html", "market.html", "sql.html", "scoreboard.html", "personas/young-nisa.html",
                  "dates/2026-01-15/codex.html", "data/parquet/prices_daily.parquet", "data/market/summary.json"] {
            assert!(out.path().join(f).exists(), "{f} missing");
        }
    }
}
