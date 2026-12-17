#!/usr/bin/env bash
# 初回セットアップ (Arm64 Linux, root で実行)。以降の更新は invest-ops.timer が GitHub から自動で取り込む。
#
#   sudo INVEST_REPO=owner/name bash deploy/bootstrap.sh
#
# 前提: /etc/invest/{invest,github,access}.env を deploy/env/*.example から作成済みであること。
set -euo pipefail
REPO=${INVEST_REPO:?INVEST_REPO=owner/name を指定してください}
PREFIX=${INVEST_PREFIX:-/opt/invest}
ASSET=${INVEST_ASSET:-invest-aarch64-unknown-linux-gnu}
CODE_PATHS=(src templates assets build.rs Cargo.toml Cargo.lock)

[[ $(id -u) == 0 ]] || { echo "root で実行してください" >&2; exit 1; }
[[ -f /etc/invest/github.env ]] || { echo "/etc/invest/github.env がありません" >&2; exit 1; }
set -a; . /etc/invest/github.env; set +a
: "${INVEST_GITHUB_TOKEN:?}"

id invest >/dev/null 2>&1 || useradd --system --create-home --home-dir /var/lib/invest --shell /usr/sbin/nologin invest
install -d -o invest -g invest "$PREFIX" "$PREFIX/bin" "$PREFIX/releases"
chgrp invest /etc/invest/*.env && chmod 0640 /etc/invest/*.env

# トークンを argv に出さずに git に渡す
basic=$(printf 'x-access-token:%s' "$INVEST_GITHUB_TOKEN" | base64 -w0)
export GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=http.https://github.com/.extraheader GIT_CONFIG_VALUE_0="AUTHORIZATION: basic $basic"
export GIT_TERMINAL_PROMPT=0

if [[ ! -d "$PREFIX/repo/.git" ]]; then
  sudo -u invest --preserve-env=GIT_CONFIG_COUNT,GIT_CONFIG_KEY_0,GIT_CONFIG_VALUE_0,GIT_TERMINAL_PROMPT \
    git clone --branch main "https://github.com/$REPO.git" "$PREFIX/repo"
fi
cd "$PREFIX/repo"
CODE_SHA=$(sudo -u invest git log -1 --format=%H -- "${CODE_PATHS[@]}")
TAG="build-$CODE_SHA"
DEST="$PREFIX/releases/$CODE_SHA"

api() { curl -fsSL -H "Authorization: Bearer $INVEST_GITHUB_TOKEN" -H "X-GitHub-Api-Version: 2022-11-28" "$@"; }
if [[ ! -x "$DEST/invest" ]]; then
  echo "== downloading $TAG"
  tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
  api -H "Accept: application/vnd.github+json" "https://api.github.com/repos/$REPO/releases/tags/$TAG" > "$tmp/release.json"
  url() { python3 -c 'import json,sys; r=json.load(open(sys.argv[1])); print(next(a["url"] for a in r["assets"] if a["name"]==sys.argv[2]))' "$tmp/release.json" "$1"; }
  api -H "Accept: application/octet-stream" -o "$tmp/invest" "$(url "$ASSET")"
  api -H "Accept: application/octet-stream" -o "$tmp/invest.sha256" "$(url "$ASSET.sha256")"
  echo "$(cut -d' ' -f1 "$tmp/invest.sha256")  $tmp/invest" | sha256sum -c -
  if command -v gh >/dev/null && [[ "${INVEST_VERIFY_ATTESTATION:-0}" == 1 ]]; then
    GH_TOKEN=$INVEST_GITHUB_TOKEN gh attestation verify "$tmp/invest" --repo "$REPO"
  fi
  install -d -o invest -g invest "$DEST"
  install -o invest -g invest -m 0755 "$tmp/invest" "$DEST/invest"
fi
"$DEST/invest" --version
ln -sfn "$DEST/invest" "$PREFIX/bin/invest.tmp" && mv -T "$PREFIX/bin/invest.tmp" "$PREFIX/bin/invest"
chown -h invest:invest "$PREFIX/bin/invest"

echo "== init + first batch (数分かかります)"
sudo -u invest env INVEST_INSTALL_DIR="$PREFIX" "$PREFIX/bin/invest" --root "$PREFIX/repo" init
cp deploy/systemd/invest-{serve.service,ops.service,ops.timer,daily.service,daily.timer} /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now invest-serve.service invest-ops.timer invest-daily.timer
systemctl start --no-block invest-daily.service
echo "done. 状況: journalctl -u invest-daily -f / http://127.0.0.1:8080/status.html (cloudflared 経由)"
