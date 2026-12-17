# proposals/

main ブランチでは空です。提案は各エージェント専用のブランチ `proposals/<agent>` に
`proposals/<日付>/<agent>.json` として push され、サーバーが `invest sync` (定期実行の `ops-tick`) で検証して取り込みます。
手順は `skills/market-strategist/SKILL.md` と `docs/operations.md` を参照してください。
