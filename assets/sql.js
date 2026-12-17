// SQL コンソール: DuckDB-WASM で Parquet (Rust バッチが出力) をブラウザ内で直接クエリする
import * as duckdb from 'https://cdn.jsdelivr.net/npm/@duckdb/duckdb-wasm@1.32.0/+esm';

const { line, responsive, fmt, h } = window.Charts;
const $ = (id) => document.getElementById(id);
const status = (t) => ($('status').textContent = t);

const SAMPLES = [
  ['直近1ヶ月リターンのランキング', `SELECT i.name, d.symbol, d.date, round(d.ret_21d * 100, 2) AS ret_1m_pct, round(d.vol_21d * 100, 1) AS vol_pct, round(d.rsi_14) AS rsi
FROM indicators_daily d JOIN instruments i USING (symbol)
WHERE d.date = (SELECT max(date) FROM indicators_daily WHERE symbol = d.symbol)
ORDER BY d.ret_21d DESC;`],
  ['資産クラス別の平均ボラティリティ (月次)', `SELECT date_trunc('month', d.date) AS month, i.asset_class, avg(d.vol_21d) AS avg_vol
FROM indicators_daily d JOIN instruments i USING (symbol)
WHERE i.investable
GROUP BY ALL ORDER BY month;`],
  ['米国金利の推移 (10年・2年)', `PIVOT (SELECT series_id, date, value FROM macro_observations WHERE series_id IN ('DGS10', 'DGS2') AND date >= DATE '2020-01-01')
ON series_id USING first(value) ORDER BY date;`],
  ['市場の広がりと平均ボラティリティ', `SELECT date, pct_above_sma200, pct_above_sma50 FROM market_breadth ORDER BY date;`],
  ['エージェント別の平均超過リターン', `SELECT p.agent, e.horizon_days, count(*) AS n, avg(e.portfolio_return) AS avg_return, avg(e.excess_return) AS avg_excess
FROM proposal_evaluations e JOIN proposals p USING (proposal_id)
GROUP BY ALL ORDER BY horizon_days, avg_excess DESC;`],
  ['ペルソナ別・エージェント別の株式比率の推移', `SELECT p.as_of, p.persona_id, p.agent,
  sum(a.weight) FILTER (WHERE a.asset_class LIKE '%equity') AS equity_weight
FROM proposals p JOIN proposal_allocations a USING (proposal_id)
GROUP BY ALL ORDER BY as_of, persona_id, agent;`],
  ['エージェント間で意見が割れた提案', `SELECT p.as_of, p.persona_id, a.asset_class, min(w) AS min_w, max(w) AS max_w, max(w) - min(w) AS spread
FROM (SELECT proposal_id, asset_class, sum(weight) AS w FROM proposal_allocations GROUP BY ALL) a
JOIN proposals p USING (proposal_id)
GROUP BY ALL HAVING count(*) > 1 ORDER BY spread DESC LIMIT 20;`],
  ['ニュース件数 (日別・ソース別)', `SELECT CAST(published_at AS DATE) AS day, feed_name, count(*) AS n FROM news GROUP BY ALL ORDER BY day DESC;`],
  ['ドル建て資産の円換算リターン (1年)', `WITH fx AS (SELECT date, adj_close AS usdjpy FROM prices_daily WHERE symbol = 'USDJPY=X')
SELECT p.symbol, min(p.date) AS start, max(p.date) AS "end",
  arg_max(p.adj_close * fx.usdjpy, p.date) / arg_min(p.adj_close * fx.usdjpy, p.date) - 1 AS ret_jpy
FROM prices_daily p JOIN instruments i USING (symbol) JOIN fx USING (date)
WHERE i.currency = 'USD' AND i.investable AND p.date >= current_date - INTERVAL 1 YEAR
GROUP BY ALL ORDER BY ret_jpy DESC;`],
];

let conn = null;
let last = null;

function cell(v, type) {
  if (v == null) return null;
  if (typeof v === 'bigint') return Number(v);
  const t = String(type);
  if (/^(Date|Timestamp)/.test(t)) {
    const d = new Date(typeof v === 'bigint' ? Number(v) : v);
    return t.startsWith('Date') ? d.toISOString().slice(0, 10) : d.toISOString().replace('T', ' ').slice(0, 19);
  }
  if (/^Decimal/.test(t)) return Number(String(v)) / Math.pow(10, type.scale || 0);
  if (v instanceof Uint32Array || v instanceof Int32Array) return String(v);
  if (typeof v === 'object') return JSON.stringify(v, (_, x) => (typeof x === 'bigint' ? Number(x) : x));
  return v;
}

async function init() {
  const bundle = await duckdb.selectBundle(duckdb.getJsDelivrBundles());
  const workerUrl = URL.createObjectURL(new Blob([`importScripts("${bundle.mainWorker}");`], { type: 'text/javascript' }));
  const db = new duckdb.AsyncDuckDB(new duckdb.VoidLogger(), new Worker(workerUrl));
  await db.instantiate(bundle.mainModule, bundle.pthreadWorker);
  URL.revokeObjectURL(workerUrl);
  conn = await db.connect();
  const manifest = await fetch('data/parquet/manifest.json').then((r) => r.json());
  for (const t of manifest) {
    const url = new URL('data/parquet/' + t.file, location.href).href;
    await db.registerFileURL(t.file, url, duckdb.DuckDBDataProtocol.HTTP, false);
    await conn.query(`CREATE OR REPLACE VIEW ${t.table} AS SELECT * FROM read_parquet('${t.file}')`);
  }
  status(`準備完了: ${manifest.length} テーブル`);
  $('run').disabled = false;
}

async function run() {
  if (!conn) return;
  const sql = $('sql').value;
  status('実行中…');
  $('run').disabled = true;
  const t0 = performance.now();
  try {
    const res = await conn.query(sql);
    const fields = res.schema.fields;
    const rows = res.toArray().map((r) => fields.map((f) => cell(r[f.name], f.type)));
    last = { cols: fields.map((f) => f.name), rows };
    render();
    status(`${rows.length.toLocaleString()} 行 ・ ${Math.round(performance.now() - t0)} ms`);
    $('csv').disabled = false;
  } catch (e) {
    status('エラー: ' + e.message);
  } finally {
    $('run').disabled = false;
  }
}

function render() {
  const t = $('result');
  t.replaceChildren();
  const head = h('tr');
  last.cols.forEach((c) => head.appendChild(h('th', null, c)));
  t.appendChild(head);
  last.rows.slice(0, 2000).forEach((r) => {
    const tr = h('tr');
    r.forEach((v) => tr.appendChild(h('td', typeof v === 'number' ? 'num' : null, v == null ? 'NULL' : typeof v === 'number' ? fmtNum(v) : String(v))));
    t.appendChild(tr);
  });
  if (last.rows.length > 2000) {
    const tr = h('tr');
    const td = h('td', 'muted', `… 先頭 2,000 行のみ表示 (全 ${last.rows.length.toLocaleString()} 行。CSV で全件取得できます)`);
    td.colSpan = last.cols.length;
    tr.appendChild(td);
    t.appendChild(tr);
  }
  setupChart();
}

const fmtNum = (v) => (Number.isInteger(v) ? v.toLocaleString('ja-JP') : Math.abs(v) < 1 ? v.toFixed(4) : v.toLocaleString('ja-JP', { maximumFractionDigits: 2 }));

// 結果のグラフ化: X に日付/文字列列、Y に数値列 (複数可) を選ぶ。行が多い場合は X でまとめずそのまま描画。
function setupChart() {
  const card = $('result-chart-card');
  const numeric = last.cols.filter((_, i) => last.rows.some((r) => typeof r[i] === 'number'));
  const xCands = last.cols.filter((_, i) => last.rows.some((r) => typeof r[i] === 'string'));
  if (!numeric.length || !xCands.length || last.rows.length < 2) { card.hidden = true; return; }
  card.hidden = false;
  const xs = $('chart-x'), ys = $('chart-y');
  xs.replaceChildren(...xCands.map((c) => { const o = h('option', null, c); o.value = c; return o; }));
  ys.replaceChildren(...numeric.map((c, i) => { const o = h('option', null, c); o.value = c; o.selected = numeric.length <= 4 || i === 0; return o; }));
  ys.size = Math.min(4, numeric.length);
  const dateLike = xCands.find((c) => /^\d{4}-\d{2}-\d{2}/.test(String(last.rows[0][last.cols.indexOf(c)])));
  if (dateLike) xs.value = dateLike;
  xs.onchange = ys.onchange = drawChart;
  drawChart();
}

function drawChart() {
  const xi = last.cols.indexOf($('chart-x').value);
  const yCols = [...$('chart-y').selectedOptions].map((o) => o.value).slice(0, 8);
  const rows = [...last.rows].sort((a, b) => String(a[xi]).localeCompare(String(b[xi])));
  // 同じ X が複数行ある場合 (例: 銘柄 × 日付) は、文字列の列 (X 以外) で系列を分ける
  const groupIdx = last.cols.findIndex((c, i) => i !== xi && rows.some((r) => typeof r[i] === 'string') && !/^\d{4}-\d{2}-\d{2}/.test(String(rows[0][i])));
  const x = [...new Set(rows.map((r) => String(r[xi])))];
  const pos = new Map(x.map((v, i) => [v, i]));
  const series = [];
  if (groupIdx >= 0 && new Set(rows.map((r) => r[groupIdx])).size > 1) {
    const yi = last.cols.indexOf(yCols[0]);
    const groups = [...new Set(rows.map((r) => r[groupIdx]))].slice(0, 8);
    groups.forEach((g) => {
      const values = new Array(x.length).fill(null);
      rows.filter((r) => r[groupIdx] === g).forEach((r) => (values[pos.get(String(r[xi]))] = r[yi]));
      series.push({ name: String(g), values });
    });
  } else {
    yCols.forEach((c) => {
      const yi = last.cols.indexOf(c);
      const values = new Array(x.length).fill(null);
      rows.forEach((r) => (values[pos.get(String(r[xi]))] = r[yi]));
      series.push({ name: c, values });
    });
  }
  const box = $('result-chart');
  responsive(box, () => line(box, { x, series, format: (v) => (v == null ? '–' : fmtNum(v)) }));
}

function csv() {
  const esc = (v) => (v == null ? '' : /[",\n]/.test(String(v)) ? '"' + String(v).replace(/"/g, '""') + '"' : String(v));
  const text = [last.cols.map(esc).join(','), ...last.rows.map((r) => r.map(esc).join(','))].join('\n');
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob(['\ufeff' + text], { type: 'text/csv' }));
  a.download = 'query.csv';
  a.click();
}

const ul = $('samples');
SAMPLES.forEach(([title, sql]) => {
  const li = h('li');
  const a = h('a', null, title);
  a.tabIndex = 0;
  a.addEventListener('click', () => { $('sql').value = sql; run(); });
  li.appendChild(a);
  ul.appendChild(li);
});
$('run').addEventListener('click', run);
$('csv').addEventListener('click', csv);
$('sql').addEventListener('keydown', (e) => { if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') { e.preventDefault(); run(); } });
init().catch((e) => status('DuckDB の初期化に失敗しました: ' + e.message));
