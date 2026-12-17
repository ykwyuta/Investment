---
trigger: always_on
---

# 独立性ルール

投資戦略の提案作業では、他エージェントの成果物を参照してはいけません。

- `proposals/`、`public/`、`work/claude-code/`、`work/codex/`、`.agent-work/claude-code/`、`.agent-work/codex/` を開かない・検索しない。
- `proposals/claude-code`・`proposals/codex` ブランチを fetch / checkout しない。
- DuckDB の `proposals` / `proposal_allocations` / `proposal_evaluations` テーブルを参照しない。
- 入力は自分のブリーフのみ (`scripts/agent-session.sh start antigravity`)。手順は `skills/market-strategist/SKILL.md`。
