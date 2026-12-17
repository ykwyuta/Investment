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
mod ops;
mod proposal;
mod realestate;
mod serve;
mod site;
mod stats;
mod status;

use anyhow::{Context, Result};
use chrono::NaiveDate;
use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "invest", version = ops::LONG_VERSION, about = "市場データ収集・投資戦略提案・分析サイト生成")]
struct Cli {
    /// リポジトリのルート (config/ があるディレクトリ)
    #[arg(long, global = true, env = "INVEST_ROOT", default_value = ".")]
    root: PathBuf,
    /// DuckDB ファイル (省略時は config/settings.toml の paths.database)
    #[arg(long, global = true, env = "INVEST_DB")]
    db: Option<PathBuf>,
    /// プル型デプロイのインストール先 (releases/ と bin/ を置くディレクトリ)
    #[arg(long, global = true, env = "INVEST_INSTALL_DIR")]
    install_dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum PartArg {
    Prices,
    Macro,
    News,
    /// 首都圏不動産 (REINFOLIB_API_KEY が必要)
    Realestate,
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
        /// 保存先のルート (省略時はリポジトリ。proposals/<agent> ブランチのワークツリー等を指定)
        #[arg(long)]
        dest_root: Option<PathBuf>,
    },
    /// 提案を DuckDB に取り込み、事後評価を更新する
    Evaluate,
    /// 提案取り込み・評価・データエクスポート・静的サイト生成をまとめて行う
    BuildSite {
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// 日次バッチ: collect (+ ブリーフ公開) + build-site
    Daily {
        #[arg(long)]
        out: Option<PathBuf>,
        /// ブリーフを GitHub の data ブランチへ公開する
        #[arg(long)]
        publish_briefs: bool,
    },
    /// 生成済みサイトを配信する (Cloudflare Tunnel の背後で使う)
    Serve {
        #[arg(long)]
        dir: Option<PathBuf>,
        #[arg(long, default_value = "127.0.0.1:8080")]
        addr: String,
        #[arg(long, default_value_t = 4)]
        threads: usize,
        /// 認証設定なしでループバック以外に公開する (非推奨)
        #[arg(long)]
        insecure_no_auth: bool,
    },
    /// プル型デプロイ: GitHub を確認し、CI ビルド済みバイナリとチェックアウトを更新する
    Deploy {
        #[command(subcommand)]
        action: Option<DeployCmd>,
        /// GitHub Releases ではなくサーバー上で cargo build する
        #[arg(long)]
        build_local: bool,
    },
    /// 各エージェントの proposals/<agent> ブランチを取得・検証して取り込む
    Sync,
    /// 全エージェントのブリーフを生成し、GitHub の data ブランチへ公開する
    PublishBriefs {
        #[arg(long)]
        date: Option<NaiveDate>,
        /// commit のみ行い push しない
        #[arg(long)]
        no_push: bool,
    },
    /// 定期実行 (数分ごと): deploy + sync + 変更があれば build-site
    OpsTick {
        #[arg(long)]
        build_local: bool,
    },
    /// 状況確認用の status.json を表示する
    Status,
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

#[derive(Subcommand)]
enum DeployCmd {
    /// 更新を確認して適用する (既定)
    Check,
    /// 直前 (または指定) のリリースに戻し、自動更新を停止する
    Rollback {
        #[arg(long)]
        to: Option<String>,
    },
    /// ロールバックによる固定を解除する
    Unpin,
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
    // DuckDB と state/ を変更するコマンドは排他する (serve / validate / status 以外)
    let wait = std::time::Duration::from_secs(match &cli.cmd {
        Cmd::OpsTick { .. } => 30,
        _ => 900,
    });
    let _lock = match &cli.cmd {
        Cmd::Serve { .. } | Cmd::Validate { .. } | Cmd::Status => None,
        Cmd::Submit { .. } => None,
        Cmd::OpsTick { .. } => match ops::state::Lock::acquire(&root, wait) {
            Ok(l) => l,
            Err(e) => {
                let _ = ops::state::log_event(&root, "tick", "skipped", &format!("{e:#}"));
                eprintln!("skip: {e:#}");
                return Ok(());
            }
        },
        _ => ops::state::Lock::acquire(&root, wait)?,
    };
    let install_dir = cli.install_dir.clone();

    match cli.cmd {
        Cmd::Init => {
            open()?;
            println!("initialized {}", db_path.display());
        }
        Cmd::Collect { only } => {
            let conn = open()?;
            let parts = parts(&only);
            let r = collect::run(&cfg, &conn, &parts)?;
            println!("prices: {} rows, macro: {} rows, news: {} new, realestate: {} rows, errors: {}",
                r.prices_rows, r.macro_rows, r.news_rows, r.realestate_rows, r.errors.len());
        }
        Cmd::Process => {
            let conn = open()?;
            collect::process(&cfg, &conn)?;
            realestate::process(&cfg, &conn)?;
        }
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
        Cmd::Submit { agent, file, force, dest_root } => {
            let mut c = cfg.clone();
            if let Some(d) = dest_root {
                c.root = d;
            }
            let dest = proposal::submit(&c, &agent, &file, force)?;
            println!("saved {}", dest.display());
        }
        Cmd::Evaluate => {
            let conn = open()?;
            let ps = proposal::ingest(&cfg, &conn)?;
            let n = evaluate::evaluate_all(&cfg, &conn, &ps)?;
            println!("{} proposal files, {n} evaluations", ps.len());
        }
        Cmd::BuildSite { out } => build_site(&cfg, &open()?, &site_out(out))?,
        Cmd::Daily { out, publish_briefs } => {
            let conn = open()?;
            let r = collect::run(&cfg, &conn, &parts(&[]))?;
            eprintln!("collect: {} errors", r.errors.len());
            ops::state::log_event(&root, "collect", if r.errors.is_empty() { "ok" } else { "warning" },
                &format!("prices {} / macro {} / news {} / realestate {} / errors {}", r.prices_rows, r.macro_rows, r.news_rows, r.realestate_rows, r.errors.len()))?;
            if publish_briefs {
                publish(&cfg, &conn, None, true)?;
            }
            build_site(&cfg, &conn, &site_out(out))?;
        }
        Cmd::Serve { dir, addr, threads, insecure_no_auth } => serve::serve(serve::ServeOptions {
            root: root.clone(),
            site_dir: site_out(dir),
            addr,
            threads,
            insecure_no_auth,
        })?,
        Cmd::Deploy { action, build_local } => {
            let install = install_dir.context("--install-dir (INVEST_INSTALL_DIR) is required")?;
            let source = binary_source(&cfg, build_local)?;
            let d = ops::deploy::Deployer {
                root: &root,
                install_dir: &install,
                settings: &cfg.settings.deploy,
                source: source.as_ref(),
                verify_version: true,
            };
            match action.unwrap_or(DeployCmd::Check) {
                DeployCmd::Check => {
                    let o = d.tick();
                    let st: ops::deploy::DeployState = ops::state::read(&root, ops::deploy::STATE_FILE);
                    ops::state::log_event(&root, "deploy", &st.status, &st.message)?;
                    println!("{}: {}", st.status, st.message);
                    o?;
                }
                DeployCmd::Rollback { to } => {
                    let t = d.rollback(to)?;
                    ops::state::log_event(&root, "deploy", "rollback", &format!("rolled back to {t}"))?;
                    println!("rolled back to {t} (auto update paused; `invest deploy unpin` to resume)");
                }
                DeployCmd::Unpin => {
                    d.unpin()?;
                    ops::state::log_event(&root, "deploy", "unpin", "auto update resumed")?;
                }
            }
        }
        Cmd::Sync => {
            let changed = ops::sync::sync_proposals(&cfg)?;
            let st: ops::sync::SyncState = ops::state::read(&root, ops::sync::STATE_FILE);
            ops::state::log_event(&root, "sync", &st.status, &st.message)?;
            println!("{} (changed: {changed})", st.message);
        }
        Cmd::PublishBriefs { date, no_push } => publish(&cfg, &open()?, date, !no_push)?,
        Cmd::OpsTick { build_local } => ops_tick(&cfg, install_dir.as_deref(), build_local, &site_out(None))?,
        Cmd::Status => println!("{}", serde_json::to_string_pretty(&status::build(&cfg, &db::open(&db_path)?)?)?),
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
    let all = [PartArg::Prices, PartArg::Macro, PartArg::News, PartArg::Realestate];
    let sel = if only.is_empty() { &all[..] } else { only };
    sel.iter()
        .map(|p| match p {
            PartArg::Prices => collect::Part::Prices,
            PartArg::Macro => collect::Part::Macro,
            PartArg::News => collect::Part::News,
            PartArg::Realestate => collect::Part::RealEstate,
        })
        .collect()
}

fn build_site(cfg: &config::Config, conn: &duckdb::Connection, out: &std::path::Path) -> Result<()> {
    let started = chrono::Utc::now().naive_utc();
    let ps = proposal::ingest(cfg, conn)?;
    let n = evaluate::evaluate_all(cfg, conn, &ps)?;
    export::export_all(cfg, conn, out)?;
    site::build(cfg, conn, &ps, out)?;
    let msg = format!("{} proposal files, {n} evaluations", ps.len());
    conn.execute(
        "INSERT INTO batch_runs VALUES (?, ?, ?, 'ok', ?)",
        duckdb::params![format!("build-site-{}", chrono::Utc::now().format("%Y%m%dT%H%M%S%.3f")), started, chrono::Utc::now().naive_utc(),
                        serde_json::json!({"message": msg}).to_string()],
    )?;
    // status.json は batch_runs を含むため最後に書く
    // 稼働状況の生成に失敗してもサイト本体は公開済みなので、警告として記録する
    if let Err(e) = status::write(cfg, conn, out) {
        eprintln!("warning: status.json: {e:#}");
        ops::state::log_event(&cfg.root, "build-site", "warn", &format!("{msg} / status.json の生成に失敗: {e}"))?;
    } else {
        ops::state::log_event(&cfg.root, "build-site", "ok", &msg)?;
    }
    println!("site built at {} ({msg})", out.display());
    Ok(())
}

fn publish(cfg: &config::Config, conn: &duckdb::Connection, date: Option<NaiveDate>, push: bool) -> Result<()> {
    let as_of = match date {
        Some(d) => d,
        None => stats::latest_market_date(conn)?.context("no market data")?,
    };
    match ops::sync::publish_briefs(cfg, conn, as_of, push) {
        Ok(r) => {
            ops::state::log_event(&cfg.root, "publish-briefs", "ok", &format!("{as_of}: {} (pushed: {})", r.message, r.pushed))?;
            println!("briefs {as_of}: {} (pushed: {})", r.message, r.pushed);
            Ok(())
        }
        Err(e) => {
            ops::state::log_event(&cfg.root, "publish-briefs", "error", &format!("{e:#}"))?;
            Err(e)
        }
    }
}

fn binary_source(cfg: &config::Config, build_local: bool) -> Result<Box<dyn ops::deploy::BinarySource + '_>> {
    Ok(if build_local {
        Box::new(ops::deploy::LocalBuildSource { root: cfg.root.clone() })
    } else {
        anyhow::ensure!(!cfg.settings.deploy.github_repo.is_empty(), "deploy.github_repo is not set");
        let client = ops::github::Client::new(&cfg.settings.deploy.github_repo, std::env::var("INVEST_GITHUB_TOKEN").ok())?;
        Box::new(ops::deploy::ReleaseSource { client, settings: &cfg.settings.deploy })
    })
}

/// 定期実行の1回分。失敗しても次回に再試行されるよう、各段階のエラーは記録して続行する
fn ops_tick(cfg: &config::Config, install_dir: Option<&std::path::Path>, build_local: bool, out: &std::path::Path) -> Result<()> {
    let root = &cfg.root;
    let mut outcome = ops::deploy::Outcome::default();
    if let Some(install) = install_dir {
        let source = binary_source(cfg, build_local)?;
        let d = ops::deploy::Deployer { root, install_dir: install, settings: &cfg.settings.deploy, source: source.as_ref(), verify_version: true };
        let res = d.tick();
        let st: ops::deploy::DeployState = ops::state::read(root, ops::deploy::STATE_FILE);
        if res.is_err() || outcome_changed(&res) {
            ops::state::log_event(root, "deploy", &st.status, &st.message)?;
        }
        outcome = res.unwrap_or_default();
    }
    let synced = match ops::sync::sync_proposals(cfg) {
        Ok(c) => {
            if c {
                let st: ops::sync::SyncState = ops::state::read(root, ops::sync::STATE_FILE);
                ops::state::log_event(root, "sync", &st.status, &st.message)?;
            }
            c
        }
        Err(e) => {
            ops::state::log_event(root, "sync", "error", &format!("{e:#}"))?;
            false
        }
    };
    if outcome.binary_changed || outcome.checkout_changed || synced {
        if let (true, Some(install)) = (outcome.binary_changed, install_dir) {
            // 新しいバイナリでサイトを再生成する (テンプレート・アセットはバイナリに埋め込まれている)
            let st = std::process::Command::new(ops::deploy::bin_link(install))
                .args(["--root", &root.to_string_lossy(), "build-site", "--out", &out.to_string_lossy()])
                .env(ops::state::LOCK_HELD_ENV, "1")
                .status()?;
            anyhow::ensure!(st.success(), "build-site with new binary failed");
        } else {
            let conn = db::open(&cfg.db_path())?;
            db::sync_reference(&conn, cfg)?;
            build_site(cfg, &conn, out)?;
        }
    }
    Ok(())
}

fn outcome_changed(r: &Result<ops::deploy::Outcome>) -> bool {
    matches!(r, Ok(o) if o.binary_changed || o.checkout_changed)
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
        let md = brief::to_markdown(&b);
        assert!(md.contains("## 7. ペルソナ"));
        // 不動産: デモの公表日 (四半期末 + 100 日) より後の四半期は含めない
        let re = b.realestate.as_ref().expect("realestate snapshot");
        let latest = re.latest_period.unwrap();
        assert!(latest + chrono::Months::new(3) + chrono::Days::new(99) <= as_of, "realestate leaks unpublished quarter: {latest}");
        assert!(md.contains("## 4. 首都圏の不動産市況") && md.contains("不動産情報ライブラリ"));
        let condo = re.rows.iter().find(|r| r.area_id == "tokyo-23" && r.kind == "condo" && r.category == "transaction").unwrap();
        // デモの真の価格上昇は四半期 +1.2% (前年比 約 +4.9%)
        let yoy = condo.yoy_index.expect("index yoy");
        assert!((yoy - (0.048f64*1.0).exp_m1()).abs() < 0.03, "hedonic yoy {yoy}");
        assert!(md.contains("## 2. ETF の構成銘柄"));
        assert_eq!(b.snapshot.constituents.len(), cfg.groups.len());
        for g in &b.snapshot.constituents {
            assert!(g.date <= as_of && g.members.iter().all(|m| m.date <= as_of), "constituents must not leak future data");
            assert!(g.pct_above_sma200.is_some() && !g.sectors.is_empty() && !g.leaders.is_empty());
        }

        // 個別株は配分に使えない
        let mut bad = proposal::tests::sample(&cfg, "codex", "2026-01-15");
        bad.personas[0].allocation[0].symbol = cfg.stocks[0].symbol.clone();
        let v = proposal::validate(&cfg, &bad);
        assert!(!v.ok() && v.errors.iter().any(|e| e.contains("分析専用")), "{:?}", v.errors);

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
                  "dates/2026-01-15/codex.html", "data/parquet/prices_daily.parquet", "data/market/summary.json",
                  "data/market/constituents.json", "data/market/stocks.json", "data/parquet/constituent_breadth.parquet",
                  "realestate.html", "data/realestate/quarterly.json", "data/parquet/re_quarterly.parquet"] {
            assert!(out.path().join(f).exists(), "{f} missing");
        }
    }
}
