# 提案ファイルのスキーマ (schema_version 1)

保存先: `proposals/<as_of>/<agent>.json` (`invest submit` が保存。直接編集しない)

```jsonc
{
  "schema_version": 1,
  "agent": "claude-code",            // claude-code | codex | antigravity (config/settings.toml)
  "model": "モデル名",
  "as_of": "2026-12-15",             // ブリーフの基準日
  "brief_id": "3f2a…",               // ブリーフの ID (全エージェント共通の入力であることの証跡)
  "generated_at": "",                // 空なら submit 時に自動設定
  "market_view": {
    "regime": "risk_on",             // risk_on | neutral | risk_off
    "summary": "市場全体の見通し (20文字以上)",
    "key_drivers": ["…"],
    "risks": ["…"],
    "evidence": [ { "metric": "S&P500 200日線乖離", "value": "+6.2%", "interpretation": "上昇トレンド継続" } ]
  },
  "self_review": "過去の自分の提案の振り返り (Markdown)",
  "personas": [                      // config/personas.toml の全ペルソナが必須
    {
      "persona_id": "young-nisa",
      "stance": "growth",            // aggressive | growth | balanced | conservative | defensive
      "confidence": 0.6,             // 0〜1
      "horizon": "3m",               // 提案の想定期間 (自由記述)
      "summary": "一文の要約",
      "allocation": [                // 合計 1.0、universe.toml の investable 銘柄のみ
        { "symbol": "2559.T", "weight": 0.7, "rationale": "…" },
        { "symbol": "CASH_JPY", "weight": 0.3, "rationale": "…" }
      ],
      "actions": ["新NISAつみたて枠で月5万円を継続", "…"],
      "rationale": "配分の根拠 (Markdown)",
      "risks": ["…"],
      "review_triggers": ["VIXが30を超えたら防御的配分へ見直し"]
    }
  ]
}
```

## 検証ルール (`invest validate`)

- `agent` が設定済みのエージェントであること、`brief_id` が空でないこと
- `regime` / `stance` が列挙値であること、`confidence` が 0〜1
- 全ペルソナを重複なく含むこと
- `allocation`: 投資対象銘柄のみ (`config/universe.toml` の investable な ETF・現金等。`config/constituents.toml` の個別株は分析専用のため不可)、重複なし、ウェイト >= 0、合計 1.0 (±0.005)
- ペルソナの `max_weight_per_asset_class` / `max_weight_per_symbol` を超えないこと

## 事後評価

`invest evaluate` (または `build-site`) が、提案日 (`as_of`) の終値で提案どおりに保有した場合の **円建て** リターンを
5 / 21 / 63 / 126 / 252 営業日後について計算し、ペルソナのベンチマークと比較します。
ドル建て資産は USDJPY で円換算し、`CASH_JPY` は 0%、`CASH_USD` は為替変動のみを反映します。取引コスト・税・配当課税は考慮しません。
