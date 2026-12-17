#!/usr/bin/env bash
# エージェント実行環境 (開発PC・クラウド) 用: GitHub 経由でブリーフを受け取り、提案を提出する。
# サーバーへのインバウンド接続は不要。
#
#   scripts/agent-session.sh start  <agent> [YYYY-MM-DD]    # market-data ブランチから自分のブリーフだけを取り出す
#   scripts/agent-session.sh submit <agent> <proposal.json> [--force]
#                                                            # 検証して proposals/<agent> ブランチへ commit & push
#
# 独立性: 取り出すのは briefs/<日付>/<agent>/ のみ。他エージェントの proposals/<other> ブランチは fetch しない。
# invest バイナリ: $INVEST_BIN → ./target/release/invest → PATH の順に探す
# (GitHub Releases の build-<sha> に macOS / Windows / Linux 用があります)
set -euo pipefail
REPO=$(cd "$(dirname "$0")/.." && pwd)
WORK="$REPO/.agent-work"
DATA_BRANCH=${INVEST_DATA_BRANCH:-market-data}
PREFIX=${INVEST_PROPOSALS_PREFIX:-proposals/}

die() { echo "error: $*" >&2; exit 1; }
find_bin() {
  for b in "${INVEST_BIN:-}" "$REPO/target/release/invest" "$REPO/target/release/invest.exe" "$(command -v invest || true)"; do
    [[ -n "$b" && -x "$b" ]] && { echo "$b"; return; }
  done
  die "invest が見つかりません。cargo build --release するか、GitHub Releases (build-<sha>) から取得して INVEST_BIN を設定してください"
}
check_agent() {
  grep -q "\"$1\"" "$REPO/config/settings.toml" || die "unknown agent: $1"
}

cmd=${1:-}; agent=${2:-}
[[ -n "$cmd" && -n "$agent" ]] || { sed -n '2,12p' "$0"; exit 1; }
check_agent "$agent"

case "$cmd" in
  start)
    git -C "$REPO" fetch --quiet origin "+refs/heads/$DATA_BRANCH:refs/remotes/origin/$DATA_BRANCH" \
      || die "$DATA_BRANCH ブランチを取得できません (サーバーがまだブリーフを公開していない可能性があります)"
    ref="refs/remotes/origin/$DATA_BRANCH"
    date=${3:-$(git -C "$REPO" show "$ref:briefs/latest.txt" | tr -d '[:space:]')}
    dir="$WORK/$agent/$date"
    mkdir -p "$dir"
    for f in brief.md brief.json proposal.template.json; do
      git -C "$REPO" show "$ref:briefs/$date/$agent/$f" > "$dir/$f" || die "briefs/$date/$agent/$f がありません"
    done
    echo "$dir"
    ;;
  submit)
    file=${3:-}; [[ -f "$file" ]] || die "提案ファイルが見つかりません: $file"
    force=""; [[ "${4:-}" == "--force" ]] && force="--force"
    bin=$(find_bin)
    "$bin" --root "$REPO" validate "$file"
    branch="$PREFIX$agent"
    wt="$WORK/$agent/branch"
    git -C "$REPO" worktree prune
    if git -C "$REPO" fetch --quiet origin "+refs/heads/$branch:refs/remotes/origin/$branch" 2>/dev/null; then
      if [[ -d "$wt/.git" || -f "$wt/.git" ]]; then
        git -C "$wt" checkout --quiet -B "$branch" "refs/remotes/origin/$branch"
      else
        git -C "$REPO" worktree add --quiet -B "$branch" "$wt" "refs/remotes/origin/$branch"
      fi
    elif [[ ! -e "$wt/.git" ]]; then
      # 初回: 提案だけを持つ孤立ブランチを作る (main の履歴やコードを含めない)
      git -C "$REPO" worktree add --quiet --detach "$wt"
      git -C "$wt" checkout --quiet --orphan "$branch"
      git -C "$wt" rm -rfq --ignore-unmatch .
    fi
    saved=$("$bin" --root "$REPO" submit --agent "$agent" --file "$file" --dest-root "$wt" $force)
    echo "$saved"
    git -C "$wt" add -A proposals
    if git -C "$wt" diff --cached --quiet; then echo "変更なし"; exit 0; fi
    date=$(basename "$(dirname "${saved#saved }")")
    git -C "$wt" commit --quiet -m "$agent proposal $date"
    git -C "$wt" push --quiet origin "HEAD:refs/heads/$branch"
    echo "pushed to $branch (サーバーが数分以内に取り込みます。稼働状況ページで確認できます)"
    ;;
  *) die "unknown command: $cmd" ;;
esac
