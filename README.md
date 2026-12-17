# 投資戦略ラボ (invest)

市場データを毎日収集して DuckDB に蓄積し、**Claude Code / Codex / Antigravity が互いの結果を見ずに独立して**
事前定義したペルソナ向けの投資戦略を提案し、その提案を静的サイトで蓄積・振り返る仕組みです。
主要ロジック (収集・加工・指標計算・ブリーフ生成・検証・事後評価・データエクスポート・サイト生成・配信) はすべて Rust で実装しています。
Arm64 Linux (aarch64) での稼働を想定しています。

**投資対象の方針**: 提案の配分は ETF (と現金) で行います。個別株は配分には使わず、ETF の中身を理解するための
**構成銘柄の分析** (上昇の裾野の広さ・牽引役・業種の強弱) にだけ使います。

```
            ┌──────────────── invest collect (日次バッチ) ────────────────┐
 Yahoo Finance (日足) ─┐                                                  │
 FRED (マクロ指標)  ───┼─▶ 取得 ─▶ 加工 (リターン/移動平均/ボラ/RSI/DD/ブレッドス) ─▶ DuckDB (data/market.duckdb)
 RSS (ニュース見出し) ─┘                                                  │
            └──────────────────────────────────────────────────────────┘
                                         │
             invest brief --agent X  ────┤  (市場データ + ペルソナ + 「自分の」過去提案と事後評価のみ)
                                         ▼
   ┌─ Claude Code ─┐  ┌──── Codex ────┐  ┌─ Antigravity ─┐   スキル: skills/market-strategist/SKILL.md
   │ 独立に分析    │  │ 独立に分析    │  │ 独立に分析    │   (互いの提案は参照禁止)
   └──────┬────────┘  └──────┬────────┘  └──────┬────────┘
          └── invest submit (検証して proposals/<日付>/<agent>.json に保存) ──┘
                                         │
             invest build-site ──────────┴─▶ 提案の取り込み・事後評価 (円建て, 対ベンチマーク)
                                             Parquet/JSON エクスポート・静的サイト生成 (public/)
```

## 画面 (静的サイト `public/`)

| ページ | 内容 |
|---|---|
| 最新の提案 / 日付別 | エージェント別の市場見通し、ペルソナ別に3エージェントの配分を並べて比較、エージェント間の合意度 |
| 提案の全文 | 根拠データ、自己レビュー、配分理由、アクション、リスク、見直しトリガー、事後評価 |
| アーカイブ | 日付 × エージェントの提出状況とレジーム判断 |
| ペルソナ別の振り返り | リスク資産比率の推移チャート、過去の全提案と 1週〜1年後の成績 |
| 成績 | エージェント別・ペルソナ別の平均リターン、ベンチマーク超過、勝率、最悪値 |
| 首都圏不動産 | 1都3県のエリア別 (都心6区・23区・多摩・横浜・川崎・さいたま・千葉など) の中古マンション・土地・戸建ての㎡単価と品質調整指数の推移、分布、取引件数、最新四半期の一覧 |
| マーケット | KPI、相対パフォーマンス、銘柄詳細 (終値・移動平均・DD・ボラ・RSI。構成銘柄も選択可)、市場の広がり、ETF の構成銘柄 (移動平均超え比率の推移・ETF と等ウェイト平均の比較・業種別・銘柄別)、マクロ指標、相関の推移と相関行列、銘柄一覧、ニュース。表示期間フィルタで時系列の変化を確認 |
| SQL分析 | ブラウザ内 DuckDB-WASM で全テーブル (Parquet) を自由に SQL 分析。サンプルクエリ、結果のグラフ化、CSV ダウンロード |

## セットアップ (Arm64 Linux)

```bash
# Rust (rustup) と C++ コンパイラが必要 (DuckDB をソースからビルドするため初回は 10 分程度)
sudo apt-get install -y build-essential
cargo build --release
./target/release/invest init
./target/release/invest collect        # 初回は約5年分を取得
./target/release/invest build-site
./target/release/invest serve          # http://127.0.0.1:8080/
```

ネットワークに出られない環境での動作確認には、`invest demo-data` で疑似データ (source='demo') を生成できます。
実データと混ざらないよう `--db /tmp/demo.duckdb` のように別 DB を指定してください。

## コマンド

| コマンド | 説明 |
|---|---|
| `invest collect [--only prices\|macro\|news]` | 取得 → DuckDB に upsert → 指標・ブレッドス再計算。実行履歴は `batch_runs` |
| `invest process` | 蓄積済みデータから指標を再計算 |
| `invest brief --agent <ID> [--date D] [--out DIR]` | エージェント用ブリーフ (`brief.md` / `brief.json` / `proposal.template.json`) |
| `invest validate <file>` | 提案 JSON の検証 (スキーマ・銘柄・合計ウェイト・ペルソナ別上限) |
| `invest submit --agent <ID> --file <file> [--force]` | 検証して `proposals/<日付>/<ID>.json` に保存 (既存は上書きしない) |
| `invest evaluate` | 提案を DuckDB に取り込み、事後評価を更新 |
| `invest build-site [--out DIR]` | 取り込み・評価・Parquet/JSON 出力・HTML 生成 |
| `invest daily [--publish-briefs]` | `collect` (+ ブリーフを `market-data` ブランチへ公開) + `build-site` |
| `invest serve [--addr 127.0.0.1:8080]` | 生成済みサイトと稼働状況 API の配信 (Cloudflare Access の JWT を検証) |
| `invest ops-tick` / `invest deploy check\|rollback\|unpin` | プル型デプロイ・提案同期 ([docs/operations.md](docs/operations.md)) |
| `invest sync` / `invest publish-briefs` | `proposals/<agent>` ブランチの取り込み / ブリーフ公開 |
| `invest status` | 稼働状況 JSON の表示 |
| `invest query "<SQL>"` | DuckDB に SQL を実行 (JSON Lines 出力) |

## エージェントによる独立分析

スキル本体は `skills/market-strategist/SKILL.md` で、各ツールが見つけられる場所にシンボリックリンクしています。

| ツール | 読み込まれる場所 | エージェントID |
|---|---|---|
| Claude Code | `.claude/skills/market-strategist` (+ `CLAUDE.md`, `.claude/settings.json` で読み取り禁止ルール) | `claude-code` |
| Codex | `.agents/skills/`, `.codex/skills/` (+ `AGENTS.md`) | `codex` |
| Antigravity | `.agent/skills/` (+ `.agent/rules/independence.md`, `GEMINI.md`, `AGENTS.md`) | `antigravity` |

独立性の担保:

1. **入力の分離** — `invest brief` は市場データ・ペルソナ・そのエージェント自身の過去提案だけを出力し、他エージェントのファイルは開きません。
   `brief_id` は市場データ部分のハッシュで、全エージェントが同じ入力から分析したことを後から確認できます。
2. **出力の分離** — 各エージェントは自分専用ブランチ `proposals/<自分のID>` の `proposals/<日付>/<自分のID>.json` にのみ提出します
   (`scripts/agent-session.sh submit`)。サーバーはパス・ID・日付・スキーマを検証して取り込み、他エージェント名のファイルは拒否します。
   ブリーフはサーバーが `market-data` ブランチに公開し、`scripts/agent-session.sh start <ID>` が自分の分だけを取り出します。
3. **隔離実行** — `scripts/run-agents.sh` はリポジトリ外の一時ディレクトリにブリーフとスキルだけを置き、
   その中で `claude -p` / `codex exec --sandbox workspace-write` をヘッドレス実行してからランナーが提出します。
   Antigravity は IDE のため、用意した隔離フォルダを開いて実行します。
4. **ルール** — スキル・AGENTS.md・Antigravity ルール・Claude Code の deny 設定で `proposals/` などの参照を禁止しています。

対話的に使う場合は、各ツールでリポジトリを開いて「market-strategist スキルで今日の提案を作って」と依頼します。

## 運用 (サーバー・認証・CI/CD)

本番は「インバウンドを閉じた Arm64 Linux + Cloudflare Tunnel/Access (Google 認証) + GitHub からのプル型デプロイ」で運用します。
設計と手順は [docs/operations.md](docs/operations.md) を参照してください。

- `invest-ops.timer` (5分ごと): GitHub の Release `build-<code_sha>` を取得・検証してバイナリを切替、各エージェントの `proposals/<agent>` ブランチを取り込み、サイト再生成
- `invest-daily.timer`: データ収集 → ブリーフを `market-data` ブランチへ公開 → サイト生成
- `invest-serve.service`: 127.0.0.1:8080 で配信し、Cloudflare Access の JWT を検証。稼働状況は `/status.html`

`public/` は単体の静的サイトとしても任意のホスティングに配置できます (`scripts/daily-batch.sh` の `INVEST_PUBLISH_DIR`)。
SQL 画面は DuckDB-WASM を jsDelivr から読み込みます。

## 首都圏の不動産市況

国土交通省「不動産情報ライブラリ」API の不動産取引価格情報・成約価格情報を、1都3県について四半期ごとに取得します
(`REINFOLIB_API_KEY` が必要。無料・要申請。未設定なら取得をスキップ)。

- 取得: 未取得の四半期と、直近4四半期を週1回取り直し (公表後の追加・修正を反映)。`invest collect --only realestate`
- 集計 (`re_quarterly`): エリア × 種類 (中古マンション / 土地 / 土地と建物) × 価格区分 × 四半期の件数・㎡単価の分位点・総額・築年数
- **品質調整指数**: ln(㎡単価) を 四半期ダミー + 市区町村ダミー + 築年数・面積 で回帰するヘドニック法 (時点ダミー法)。
  取引物件の構成変化 (築浅が多い四半期など) に左右されない価格水準の変化を表す
- ブリーフ第4節に掲載し、J-REIT (1343.T) の判断と住宅購入・住宅ローンに関わるペルソナへの助言に使う (不動産は配分対象外)。
  過去日付のブリーフでは、その時点で公表済みだった四半期だけを使う
- 不動産株・J-REIT は構成銘柄グループ「日本の不動産株・J-REIT」(ETF 1343.T) として分析
- 表示時は利用規約に従い出典とクレジットを表示 (サイトとブリーフに自動で記載)。サイトには集計値のみを出力し、個別の取引データは DuckDB (`re_transactions`) にのみ保存

## データ

- DuckDB: `data/market.duckdb` (git 管理外。サーバー上で蓄積)。スキーマは `src/db.rs`
- 提案: `proposals/<日付>/<agent>.json` (git 管理。サイトと評価の元データ)
- 設定: `config/settings.toml` (パス・エージェント・評価期間)、`config/universe.toml` (ETF・指標などの銘柄。`investable = true` が配分に使える)、`config/constituents.toml` (構成銘柄の分析用の個別株と ETF ごとのグループ)、`config/realestate.toml` (首都圏不動産の取得・集計エリア)、`config/sources.toml` (FRED・RSS)、`config/personas.toml` (ペルソナ)

データ品質: Yahoo Finance の国内ETFには、未調整の株式分割 (例: 2559.T の 10:1 分割) や桁違いの一時的な異常値が含まれることがあります。
加工処理 (`invest process`) で、3日以内に元の水準へ戻る桁違いの値は除去し、戻らない整数比の水準変化は分割として過去の価格を調整します。
構成銘柄は ETF ごとのグループ単位で日次集計し `constituent_breadth` テーブルに保存します (等ウェイト。ETF のリターンが等ウェイト平均を上回り、
ETF に勝つ銘柄の割合が低いほど、少数の大型株が指数を牽引している状態)。

補正内容は `data_quality_events` テーブルに記録され、`indicators_daily.close` (と事後評価) は補正後の値を使います。生データは `prices_daily` にそのまま残ります。

FRED: APIキー不要の CSV エンドポイントは混雑時に応答しないことがあります。2系列連続で失敗すると残りはスキップし、バッチが長時間止まらないようにしています。
安定運用には無料の API キーを取得し、環境変数 `FRED_API_KEY` を設定してください (設定時は公式 API を使用。キーはログに出力しません)。

データ取得元: Yahoo Finance chart API (日足)、FRED (APIキー不要の CSV)、各社 RSS (見出し・リンクのみ保存)。各サービスの利用規約の範囲で利用してください。

> 本システムの出力は架空のペルソナを対象とした研究・教育目的の分析例であり、投資助言ではありません。
