# 運用・CI/CD 設計

前提: 実行サーバーは Arm64 Linux で、**インターネットからのインバウンドは全面的に閉じている**。
したがって「GitHub からサーバーへ push する」通常の CD は使えない。サーバーがすべて **outbound** で取りに行く設計にする。

```
          開発者 / エージェント                               GitHub (ykwyuta/Investment)
 ┌──────────────────────────────┐   push / PR    ┌──────────────────────────────────────────────┐
 │ Claude Code / Codex /        │ ─────────────▶ │ main ............ コード・設定・スキル          │
 │ Antigravity (各自の環境)      │                │ Actions ......... arm64 でテスト・ビルド         │
 │                              │ ◀── fetch ──── │ Releases ........ build-<code_sha> (バイナリ+sha256 │
 │  agent-session.sh start      │                │                   +来歴証明)                    │
 │  agent-session.sh submit ────┼── push ──────▶ │ proposals/<agent> 各エージェント専用ブランチ      │
 └──────────────────────────────┘                │ market-data ..... サーバーが公開するブリーフ      │
                                                 └───────────────▲───────────────┬──────────────────┘
                                                     push briefs │               │ fetch (5分ごと)
                                                 ┌───────────────┴───────────────▼──────────────────┐
  閲覧者 ── Google ログイン ──▶ Cloudflare Access │ サーバー (Arm64 Linux, inbound 無し)              │
                                  │               │  invest-ops.timer  : ops-tick (deploy+sync+site) │
                                  ▼               │  invest-daily.timer: collect → briefs → site     │
                          Cloudflare Tunnel ◀─────│  cloudflared (outbound) → invest serve :8080     │
                                                 └──────────────────────────────────────────────────┘
```

## 1. CI/CD の提案: プル型 (GitOps 風) デプロイ

### 方針
1. **CI は GitHub Actions のみ**。`ubuntu-24.04-arm` ランナーでテストとビルドを行い、サーバーではビルドしない
   (DuckDB のソースビルドは重く、本番機で行うとバッチと競合するため)。
2. **ビルド成果物は Releases に置く**。タグは `build-<code_sha>`。`code_sha` は「コードに関係するパス
   (`src templates assets build.rs Cargo.toml Cargo.lock`) を最後に変更したコミット」。設定やドキュメントだけの変更では再ビルドしない。
3. **サーバーは 5 分ごとに取りに行く** (`invest ops-tick`):
   1. `git fetch origin main` → 新しいコミットがあるか確認
   2. そのコミットの `code_sha` を計算し、Release `build-<code_sha>` の有無を確認。
      無ければ CI 待ち (`waiting_ci`) とし、**チェックアウトも進めない** (設定とバイナリの不整合を防ぐ)
   3. バイナリと `.sha256` をダウンロード → ハッシュ検証 → `--version` に埋め込まれた code_sha を照合 (スモークテスト)
   4. `/opt/invest/releases/<code_sha>/invest` に配置し、`/opt/invest/bin/invest` のシンボリックリンクを**アトミックに切替**
   5. `git merge --ff-only` でチェックアウトを更新 (ローカル変更があれば停止してエラー表示)
   6. `proposals/*` ブランチを同期し、変化があればサイトを再生成
   7. `invest serve` は自分のバイナリが差し替わったことを検知して終了し、systemd が新版で再起動
4. **ロールバック**: `invest deploy rollback --to <code_sha>` で旧版に戻して固定 (pin)。
   `invest deploy unpin` で自動追従に戻す。過去 5 版を保持 (`keep_releases`)。
5. **排他**: バッチ・同期・デプロイは `state/invest.lock` で直列化 (DuckDB は単一プロセス書込みのため)。

### なぜこの方式か (代替案との比較)

| 方式 | 評価 |
|---|---|
| **A. プル型 + Releases (採用)** | inbound 不要。サーバーは GitHub への 443 outbound のみ。ビルドは CI に集約、サーバーは検証済みバイナリを入れ替えるだけ。履歴・ロールバックが明確 |
| B. self-hosted runner をサーバーに置く | outbound のみで動くが、**本番機上で PR のコードが実行されうる**。公開リポジトリでは特に危険。ランナーの更新管理も必要 |
| C. Cloudflare Tunnel 経由で SSH し Actions から push デプロイ | Service Token の管理が増え、本番への書込み経路を外部に開くことになる |
| D. サーバーで git pull + cargo build | 実装は簡単だが、ビルドが重く (DuckDB)、失敗時に中途半端な状態になりやすい |

### サプライチェーン対策
- ダウンロードしたバイナリは `sha256` で検証し、CI は `actions/attest-build-provenance` で来歴証明を付与する。
  より厳密にするには初回セットアップ時に `INVEST_VERIFY_ATTESTATION=1` (要 `gh`) を指定し、手動で `gh attestation verify` を実行する。
- `main` は Rulesets で保護 (PR 必須、`ci` 成功必須、force push 禁止)。`build-*` タグは Actions のみが作成。
- サーバー用トークンは Fine-grained PAT (対象リポジトリ1つ、`Contents: Read and write` と `Metadata: Read` のみ)。
  git には `GIT_CONFIG_*` 環境変数で渡し、プロセス引数やログに出さない。
- `proposals/<agent>` ブランチから来たファイルは、**パス・エージェント名・日付・スキーマを検証してから**取り込む
  (他のエージェント名のファイル・未来日付・スキーマ違反は拒否され、稼働状況画面に理由が表示される)。

### ワークフロー
- `.github/workflows/ci.yml` — PR と作業ブランチ: arm64 でテスト + デモデータでのサイト生成スモークテスト
- `.github/workflows/release.yml` — main への push: `build-<code_sha>` が無ければ arm64 サーバー用バイナリをビルドし
  Release を作成。あわせてエージェント用 CLI (x86_64 Linux / macOS arm64 / Windows) も添付。古いビルドは 20 件残して削除。

## 2. データ受け渡しの流れ (GitHub をハブにする)

| ブランチ | 書き込み | 内容 |
|---|---|---|
| `main` | 開発者 (PR) | コード・設定・スキル。**提案データは置かない** |
| `market-data` | サーバー | `briefs/<date>/<agent>/{brief.md,brief.json,proposal.template.json}`、`briefs/latest.txt` (直近 30 日分) |
| `proposals/<agent>` | 各エージェント | `proposals/<date>/<agent>.json` のみ |

エージェント側の手順 (詳しくは `skills/market-strategist/SKILL.md`):

```bash
scripts/agent-session.sh start claude-code          # 自分のブリーフだけを .agent-work/claude-code/<date>/ に取り出す
# ... 分析して proposal.json を作成 ...
scripts/agent-session.sh submit claude-code .agent-work/claude-code/<date>/proposal.json
```

独立性: エージェントは他のエージェントのブランチを fetch しない (`.claude/settings.json` の deny、`.agent/rules/` で明示)。
ブリーフには他エージェントの提案は一切含まれない。提案の比較はサーバーが取り込んだ後に静的サイト上でのみ行う。

## 3. 認証: Cloudflare Tunnel + Access (Google)

1. Zero Trust ダッシュボード → Settings → Authentication → Login methods に **Google** を追加
   (Google Cloud Console で OAuth クライアントを作成し、リダイレクト URI に `https://<team>.cloudflareaccess.com/cdn-cgi/access/callback`)
2. Access → Applications → Self-hosted を作成 (ドメイン `invest.example.com`)。
   Policy: Allow / Include: Emails (または Emails ending in / Google Workspace グループ)。Session Duration は 24h 程度
3. アプリケーションの **AUD タグ** を控え、`/etc/invest/access.env` の `CF_ACCESS_AUD` に設定
4. サーバーで `cloudflared` をインストールし、`deploy/cloudflared/config.yml` を参考にトンネルを作成 (outbound のみ)

`invest serve` は Cloudflare に任せきりにせず、**自分でも JWT を検証する** (多層防御):
`Cf-Access-Jwt-Assertion` ヘッダ (または `CF_Authorization` Cookie) を
`https://<team>/cdn-cgi/access/certs` の公開鍵で RS256 検証し、`aud`・`iss`・有効期限、任意で `INVEST_ALLOWED_EMAILS` を確認する。
Access 設定が無い状態では 127.0.0.1 以外で待ち受けない (`--insecure-no-auth` を明示しない限り起動を拒否)。
`/api/health` のみ認証不要 (死活監視用、情報は返さない)。

## 4. 稼働状況画面 (`/status.html`)

- **デプロイ**: 稼働中のバイナリ・main の最新コミット・CI 待ちか・固定中か・履歴
- **提案の同期**: ブランチごとの最終コミット、取り込み/拒否件数と拒否理由、ブリーフ公開状況
- **データ収集**: バッチ実行履歴 (成功/失敗/件数)、銘柄・マクロ・ニュースの鮮度 (古いものを警告)
- **エージェント提出**: 直近 14 日のエージェント × 日付の提出マトリクス
- **運用ログ**: deploy / sync / batch のイベント (直近 60 件)、データ品質イベント、DuckDB のテーブルサイズ

静的部分 (`data/status.json`) はサイト生成時に作られ、デプロイ・同期の状態は `/api/runtime` でリアルタイムに取得する
(配信プロセスは DuckDB を開かない)。60 秒ごとに自動更新。

## 5. サーバーの outbound 要件

| 宛先 | 用途 |
|---|---|
| `github.com`, `api.github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com` | fetch/push、Releases |
| `query1.finance.yahoo.com`, `fred.stlouisfed.org` (`api.stlouisfed.org`), 各 RSS | 市場データ収集 |
| `www.reinfolib.mlit.go.jp` | 首都圏不動産 (国土交通省 不動産情報ライブラリ API。`REINFOLIB_API_KEY` 設定時のみ) |
| `*.cloudflareaccess.com` | JWT 公開鍵 (JWKS) |
| Cloudflare Tunnel (`region1.v2.argotunnel.com` 等, 443/7844) | cloudflared |

閲覧者のブラウザは SQL 画面で `cdn.jsdelivr.net` から DuckDB-WASM を読み込む。

## 6. セットアップ手順

```bash
# 1) 設定ファイル
sudo install -d -m 0750 /etc/invest
sudo cp deploy/env/invest.env.example /etc/invest/invest.env
sudo cp deploy/env/github.env.example /etc/invest/github.env   # PAT を設定
sudo cp deploy/env/access.env.example /etc/invest/access.env   # チームドメインと AUD を設定
# 2) 初回デプロイ (main の code_sha に対応する Release が必要。無ければ Actions の完了を待つ)
sudo INVEST_REPO=ykwyuta/Investment bash deploy/bootstrap.sh
# 3) Cloudflare Tunnel
sudo cp deploy/cloudflared/config.yml /etc/cloudflared/config.yml && sudo cloudflared service install
```

配置:

```
/opt/invest/
  bin/invest -> ../releases/<code_sha>/invest    (切替はシンボリックリンクのみ)
  releases/<code_sha>/invest
  repo/                                          (main のチェックアウト。data/ proposals/ public/ state/ は gitignore)
```

## 7. 運用コマンド

| 操作 | コマンド (`sudo -u invest` で実行、`INVEST_INSTALL_DIR=/opt/invest`) |
|---|---|
| 状態確認 | `invest deploy check` / 画面 `/status.html` / `journalctl -u invest-ops` |
| 即時デプロイ | `systemctl start invest-ops.service` |
| ロールバック | `invest deploy rollback --to <code_sha>` (以後固定) → 復帰は `invest deploy unpin` |
| 提案の再取り込み | `invest sync && invest build-site` |
| ブリーフの再公開 | `invest publish-briefs --date <YYYY-MM-DD>` |
| CI を経ずに試す (緊急時) | `invest deploy check --build-local` (サーバー上で cargo build) |
