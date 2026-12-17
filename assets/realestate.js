// 首都圏の不動産市況: data/realestate/*.json (Rust バッチが国土交通省の取引価格情報から集計) を描画する
(function () {
  'use strict';
  const { line, responsive, fmt, h } = Charts;
  const base = 'data/realestate/';
  const DEFAULT_AREAS = ['tokyo-central', 'tokyo-23', 'tokyo-tama', 'yokohama', 'saitama-city', 'chiba-city'];
  const MAX_SERIES = 8;
  const state = { kind: 'condo', cat: 'transaction', metric: 'hedonic_index', selected: [], slots: {}, area: 'tokyo-23' };
  let data, summary;

  const qlabel = (p) => (p ? p.slice(0, 4) + '年Q' + (Math.floor((+p.slice(5, 7) - 1) / 3) + 1) : '–');
  const man = (v) => (v == null ? '–' : (v / 10000).toLocaleString('ja-JP', { maximumFractionDigits: 1 }) + '万円');
  const METRICS = {
    hedonic_index: { label: '品質調整指数', format: fmt.num(1), note: '各エリアの最初の四半期 = 100' },
    median_unit_m2: { label: '㎡単価 中央値', format: man, note: '万円 / ㎡' },
    median_price: { label: '総額 中央値', format: man, note: '万円' },
    n: { label: '取引件数', format: (v) => (v == null ? '–' : v.toLocaleString('ja-JP')), note: '件 / 四半期' },
  };
  const areaName = (id) => (data.areas.find((a) => a.id === id) || { name: id }).name;
  const find = (area) => data.series.find((s) => s.area_id === area && s.kind === state.kind && s.category === state.cat);

  function assignSlot(id) {
    const used = new Set(state.selected.filter((s) => s !== id).map((s) => state.slots[s]));
    if (state.slots[id] == null || used.has(state.slots[id])) {
      let k = 0; while (used.has(k)) k++;
      state.slots[id] = k;
    }
  }

  function tiles() {
    const box = document.getElementById('re-tiles');
    box.replaceChildren();
    const rows = (summary && summary.rows) || [];
    ['shutoken', 'tokyo-23', 'tokyo-central'].forEach((id) => {
      const r = rows.find((x) => x.area_id === id && x.kind === state.kind && x.category === state.cat);
      if (!r) return;
      const t = h('div', 'tile');
      t.append(h('div', 'label', areaName(id) + ' ・ ㎡単価 中央値'), h('div', 'value', man(r.median_unit_m2)),
        h('div', 'sub', '前年比 ' + fmt.spct(r.yoy_median_unit) + ' ・ 指数前年比 ' + fmt.spct(r.yoy_index) + ' ・ ' + r.n + '件'));
      box.appendChild(t);
    });
  }

  function picker() {
    const box = document.getElementById('re-picker');
    box.replaceChildren();
    data.areas.forEach((a) => {
      const lab = h('label');
      const cb = document.createElement('input');
      cb.type = 'checkbox';
      cb.checked = state.selected.includes(a.id);
      cb.disabled = !cb.checked && state.selected.length >= MAX_SERIES;
      cb.addEventListener('change', () => {
        if (cb.checked) { state.selected.push(a.id); assignSlot(a.id); }
        else state.selected = state.selected.filter((s) => s !== a.id);
        picker(); chart();
      });
      lab.append(cb, document.createTextNode(a.name));
      box.appendChild(lab);
    });
  }

  function chart() {
    const m = METRICS[state.metric];
    document.getElementById('re-chart-title').textContent = 'エリア別の推移：' + m.label;
    document.getElementById('re-chart-note').textContent = m.note;
    const chosen = state.selected.map((id) => ({ id, s: find(id) })).filter((x) => x.s);
    const all = new Set();
    chosen.forEach((x) => x.s.period.forEach((p) => all.add(p)));
    const x = [...all].sort();
    const series = chosen.map(({ id, s }) => {
      const mp = new Map(s.period.map((p, i) => [p, s[state.metric][i]]));
      return { name: areaName(id), values: x.map((p) => (mp.has(p) ? mp.get(p) : null)), slot: state.slots[id] };
    });
    const box = document.getElementById('re-chart');
    responsive(box, () => line(box, { x, series, format: m.format, label: m.label, refLines: state.metric === 'hedonic_index' ? [100] : undefined }));
  }

  function detail() {
    const s = find(state.area);
    const a = document.getElementById('re-dist');
    const b = document.getElementById('re-count');
    if (!s) { a.textContent = b.textContent = 'データがありません'; return; }
    const toMan = (v) => (v == null ? null : v / 10000);
    responsive(a, () => line(a, { x: s.period, series: [
      { name: '75%', values: s.p75_unit_m2.map(toMan), slot: 2 }, { name: '中央値', values: s.median_unit_m2.map(toMan), slot: 0 },
      { name: '25%', values: s.p25_unit_m2.map(toMan), slot: 1 }],
      format: (v) => (v == null ? '–' : v.toFixed(1) + '万円'), label: areaName(state.area) + ' の㎡単価' }));
    responsive(b, () => line(b, { x: s.period, series: [{ name: '取引件数', values: s.n }], format: METRICS.n.format, yMin: 0 }));
  }

  function table() {
    const t = document.getElementById('re-table');
    const rows = ((summary && summary.rows) || []).filter((r) => r.kind === state.kind && r.category === state.cat);
    const latest = rows.reduce((p, r) => (r.period > p ? r.period : p), '');
    document.getElementById('re-table-note').textContent = latest ? '最新: ' + qlabel(latest) : '';
    const cols = [
      ['area_name', 'エリア', (v) => v], ['period', '四半期', qlabel], ['n', '件数', (v) => v.toLocaleString('ja-JP'), true],
      ['median_unit_m2', '㎡単価 中央値', man, true], ['yoy_median_unit', '前年比', fmt.spct, true],
      ['yoy_index', '指数 前年比', fmt.spct, true], ['median_price', '総額 中央値', man, true],
      ['median_age', '築年数 中央値', (v) => (v == null ? '–' : v.toFixed(0) + '年'), true],
    ];
    t.replaceChildren();
    const head = h('tr');
    cols.forEach(([, label, , num]) => head.appendChild(h('th', num ? 'num' : null, label)));
    t.appendChild(head);
    rows.forEach((r) => {
      const tr = h('tr', 'clickable');
      tr.tabIndex = 0;
      cols.forEach(([k, , f, num]) => {
        const td = h('td', num ? 'num' : null, f(r[k]));
        if (k.startsWith('yoy')) td.classList.add(r[k] == null ? 'muted' : r[k] >= 0 ? 'pos' : 'neg');
        tr.appendChild(td);
      });
      const pick = () => { state.area = r.area_id; document.getElementById('re-area').value = r.area_id; detail(); };
      tr.addEventListener('click', pick);
      tr.addEventListener('keydown', (e) => { if (e.key === 'Enter') pick(); });
      t.appendChild(tr);
    });
  }

  function render() { tiles(); chart(); detail(); table(); }

  document.addEventListener('DOMContentLoaded', async () => {
    try {
      [data, summary] = await Promise.all([
        fetch(base + 'quarterly.json').then((r) => (r.ok ? r.json() : null)),
        fetch(base + 'summary.json').then((r) => (r.ok ? r.json() : null))]);
    } catch (e) { data = null; }
    if (!data || !data.series || !data.series.length) {
      document.getElementById('re-empty').hidden = false;
      document.getElementById('re-body').hidden = true;
      return;
    }
    document.getElementById('re-asof').textContent = summary && summary.latest_period ? '最新の四半期: ' + qlabel(summary.latest_period) + '（取引時点。四半期ごとに数ヶ月遅れて公表）' : '';
    document.getElementById('re-credit').textContent = data.source_note + '。' + data.api_credit;
    state.selected = DEFAULT_AREAS.filter((id) => data.areas.some((a) => a.id === id));
    state.selected.forEach((id, i) => (state.slots[id] = i));
    const sel = document.getElementById('re-area');
    data.areas.forEach((a) => { const o = h('option', null, a.name); o.value = a.id; sel.appendChild(o); });
    sel.value = state.area;
    sel.addEventListener('change', () => { state.area = sel.value; detail(); });
    [['re-kind', 'kind'], ['re-cat', 'cat'], ['re-metric', 'metric']].forEach(([id, key]) => {
      const el = document.getElementById(id);
      el.addEventListener('change', () => { state[key] = el.value; render(); });
    });
    picker(); render();
  });
})();
