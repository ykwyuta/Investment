#!/usr/bin/env bash
# 日次バッチ: データ収集 → 加工 → ブリーフ公開 → (任意) エージェント実行 → サイト生成
#   INVEST_BIN            使用するバイナリ (既定: プル型デプロイの /opt/invest/bin/invest、無ければ target/release)
#   INVEST_PUBLISH_BRIEFS=1 (既定) ブリーフを GitHub の market-data ブランチへ公開する (INVEST_GITHUB_TOKEN が必要)
#   INVEST_RUN_AGENTS=1   サーバー上で scripts/run-agents.sh も実行する (提出は proposals/<agent> ブランチへ)
#   INVEST_PUBLISH_DIR    生成したサイトをこのディレクトリへ rsync する
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ -z "${INVEST_BIN:-}" ]]; then
  if [[ -n "${INVEST_INSTALL_DIR:-}" && -x "$INVEST_INSTALL_DIR/bin/invest" ]]; then
    INVEST_BIN="$INVEST_INSTALL_DIR/bin/invest"
  else
    INVEST_BIN=./target/release/invest
    [[ -x "$INVEST_BIN" ]] || cargo build --release --locked
  fi
fi
export INVEST_BIN

publish=()
[[ "${INVEST_PUBLISH_BRIEFS:-1}" == "1" ]] && publish=(--publish-briefs)

echo "== daily $(date -Is)"
"$INVEST_BIN" --root . daily "${publish[@]}"

if [[ "${INVEST_RUN_AGENTS:-0}" == "1" ]]; then
  echo "== agents"
  scripts/run-agents.sh || echo "warning: some agents failed" >&2
  echo "== sync + build-site"
  "$INVEST_BIN" --root . sync || echo "warning: sync failed" >&2
  "$INVEST_BIN" --root . build-site
fi

if [[ -n "${INVEST_PUBLISH_DIR:-}" ]]; then
  rsync -a --delete public/ "$INVEST_PUBLISH_DIR"/
fi
echo "== done $(date -Is)"
