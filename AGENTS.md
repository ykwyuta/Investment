# AGENTS.md

このリポジトリは、市場データを収集して DuckDB に蓄積し、AI エージェント (Claude Code / Codex / Antigravity) が
**互いの結果を見ずに独立して** ペルソナ別の投資戦略を提案し、静的サイトで振り返る仕組みです。

## 投資戦略の提案を依頼されたら

`skills/market-strategist/SKILL.md` の手順に従ってください (Codex のエージェント ID は `codex`、Antigravity は `antigravity`)。

最重要ルール:
- `proposals/`、`public/`、`work/<他のエージェント>/` は読まない。DuckDB の `proposals*` テーブルも参照しない。
- 入力は `invest brief --agent <ID>` が生成するブリーフのみ。提出は `invest submit` のみ。
- 配分は ETF・現金等 (`config/universe.toml` の investable) のみ。個別株 (`config/constituents.toml`) は構成銘柄の分析専用で、配分には使わない。

## 開発時の情報

- 主要ロジックはすべて Rust (`src/`)。ビルド: `cargo build --release`、テスト: `cargo test --release`
  (DuckDB をソースからビルドするため debug/release 両方をビルドすると時間がかかる。release に統一している)
- テンプレート: `templates/` (minijinja)、フロントエンド: `assets/` (依存なしの JS。SQL 画面のみ DuckDB-WASM を CDN から読み込む)
- 設定: `config/*.toml` (銘柄・構成銘柄・首都圏不動産・ペルソナ・データソース・エージェント)
