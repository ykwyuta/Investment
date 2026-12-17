#!/usr/bin/env bash
# 日次バッチ: データ収集 → 加工 → (任意) エージェントによる提案 → サイト生成
#   INVEST_RUN_AGENTS=1 を指定すると scripts/run-agents.sh も実行する
#   INVEST_PUBLISH_DIR を指定すると生成したサイトをそのディレクトリへ rsync する
set -euo pipefail
cd "$(dirname "$0")/.."
BIN=${INVEST_BIN:-./target/release/invest}
[[ -x "$BIN" ]] || cargo build --release

echo "== collect $(date -Is)"
"$BIN" collect

if [[ "${INVEST_RUN_AGENTS:-0}" == "1" ]]; then
  echo "== agents"
  scripts/run-agents.sh || echo "warning: some agents failed" >&2
fi

echo "== build-site"
"$BIN" build-site

if [[ -n "${INVEST_PUBLISH_DIR:-}" ]]; then
  rsync -a --delete public/ "$INVEST_PUBLISH_DIR"/
fi
echo "== done $(date -Is)"
