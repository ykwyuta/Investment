#!/usr/bin/env bash
# 各エージェントを「隔離ディレクトリ」でヘッドレス実行し、独立に提案を作らせてから提出する。
#
#   scripts/run-agents.sh                 # 利用可能なエージェントすべて
#   scripts/run-agents.sh claude-code     # 指定したエージェントのみ
#
# 隔離の仕組み:
#   - リポジトリ外の一時ディレクトリに、そのエージェント用のブリーフ・スキル・スキーマだけを置く
#   - エージェントはそのディレクトリを作業ディレクトリとして起動され、proposals/ は配置されない
#   - 実行順序に依存しない (各エージェントは自分のブリーフだけを入力にする)
#   - 提出 (invest submit) はランナー側が行う
set -euo pipefail
REPO=$(cd "$(dirname "$0")/.." && pwd)
BIN=${INVEST_BIN:-$REPO/target/release/invest}
[[ -x "$BIN" ]] || (cd "$REPO" && cargo build --release)
SANDBOX_ROOT=${INVEST_SANDBOX_ROOT:-${TMPDIR:-/tmp}/invest-sandbox}
AS_OF=${INVEST_DATE:-$("$BIN" --root "$REPO" query "SELECT max(date) AS d FROM prices_daily" | sed -E 's/.*"d":"([0-9-]+)".*/\1/')}
AGENTS=("$@")
[[ ${#AGENTS[@]} -gt 0 ]] || AGENTS=(claude-code codex antigravity)

prompt() {
  cat <<P
あなたのエージェントIDは $1 です。カレントディレクトリの TASK.md (スキル market-strategist) に従い、
brief.md を読んで分析し、proposal.json を作成してください。
検証コマンド: $BIN --root $REPO validate proposal.json
提出はランナーが行うので不要です。カレントディレクトリの外のファイルは読まないでください。
P
}

prepare() {
  local agent=$1 dir="$SANDBOX_ROOT/$AS_OF/$1"
  rm -rf "$dir" && mkdir -p "$dir"
  "$BIN" --root "$REPO" brief --agent "$agent" --date "$AS_OF" --out "$dir" >/dev/null
  cp "$REPO/skills/market-strategist/SKILL.md" "$dir/TASK.md"
  cp "$REPO/docs/proposal-schema.md" "$dir/proposal-schema.md"
  echo "$dir"
}

submit() {
  local agent=$1 dir=$2
  if [[ -f "$dir/proposal.json" ]]; then
    # GitHub の proposals/<agent> ブランチへ push する (サーバー上でも main のチェックアウトは変更しない)
    INVEST_BIN="$BIN" "$REPO/scripts/agent-session.sh" submit "$agent" "$dir/proposal.json" ${INVEST_FORCE:+--force}
  else
    echo "[$agent] proposal.json was not produced" >&2
    return 1
  fi
}

status=0
for agent in "${AGENTS[@]}"; do
  case "$agent" in
    claude-code)
      command -v claude >/dev/null || { echo "[claude-code] claude CLI not found, skip"; continue; }
      dir=$(prepare "$agent")
      (cd "$dir" && INVEST_BRIEF_DIR="$dir" claude -p "$(prompt "$agent")" \
          --permission-mode acceptEdits \
          --allowedTools "Read" "Write" "Edit" "Bash($BIN --root $REPO validate:*)") || status=1
      submit "$agent" "$dir" || status=1
      ;;
    codex)
      command -v codex >/dev/null || { echo "[codex] codex CLI not found, skip"; continue; }
      dir=$(prepare "$agent")
      INVEST_BRIEF_DIR="$dir" codex exec --skip-git-repo-check --sandbox workspace-write -C "$dir" "$(prompt "$agent")" || status=1
      submit "$agent" "$dir" || status=1
      ;;
    antigravity)
      # Antigravity は IDE のためヘッドレス実行せず、隔離ディレクトリを用意して手動実行を案内する
      dir=$(prepare "$agent")
      echo "[antigravity] Antigravity でフォルダ $dir を開き、次の指示を与えてください:"
      prompt "$agent" | sed 's/^/    /'
      echo "    完了後: INVEST_BIN=$BIN $REPO/scripts/agent-session.sh submit antigravity $dir/proposal.json"
      ;;
    *) echo "unknown agent $agent" >&2; status=1 ;;
  esac
done
exit $status
