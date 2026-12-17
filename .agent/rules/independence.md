---
trigger: always_on
---

# 独立性ルール

投資戦略の提案作業では、他エージェントの成果物を参照してはいけません。

- `proposals/`、`public/`、`work/claude-code/`、`work/codex/` を開かない・検索しない。
- DuckDB の `proposals` / `proposal_allocations` / `proposal_evaluations` テーブルを参照しない。
- 入力は `./target/release/invest brief --agent antigravity` が生成するブリーフのみ。手順は `skills/market-strategist/SKILL.md`。
