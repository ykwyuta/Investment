// マーケットダッシュボード: Rust バッチが出力した JSON (data/market/*.json) を描画する
(function () {
  'use strict';
  const { line, responsive, fmt, h, bindTips } = Charts;
  const base = 'data/market/';
  const state = { range: 252, selected: [], slots: {}, cache: {}, detail: null, macro: 'DGS10' };
  const DEFAULT_PERF = ['^N225', '^GSPC', 'USDJPY=X', 'GC=F'];
  const MAX_SERIES = 8;

  const getJSON = (p) => fetch(base + p).then((r) => { if (!r.ok) throw new Error(p + ': ' + r.status); return r.json(); });
  async function series(inst) {
    if (!state.cache[inst.slug]) state.cache[inst.slug] = await getJSON('series/' + inst.slug + '.json');
    return state.cache[inst.slug];
  }
  // 表示期間: 最新日から (営業日数 × 365/252) 暦日さかのぼった日付
  function cutoff(lastDate) {
    if (!state.range) return '0000-00-00';
    const d = new Date(lastDate);
    d.setDate(d.getDate() - Math.round((state.range * 365) / 252));
    return d.toISOString().slice(0, 10);
  }
  function sliceBy(dates, cols, from) {
    let i = dates.findIndex((d) => d >= from);
    if (i < 0) i = dates.length;
    return { x: dates.slice(i), cols: cols.map((c) => c.slice(i)) };
  }

  let summary, instruments, lastDate;

  function tiles() {
    const box = document.getElementById('tiles');
    box.replaceChildren();
    const inst = (s) => summary.instruments.find((i) => i.symbol === s);
    const mac = (s) => summary.macro_series.find((m) => m.series_id === s);
    const add = (label, value, sub) => {
      const t = h('div', 'tile');
      t.append(h('div', 'label', label), h('div', 'value', value), h('div', 'sub', sub || ''));
      box.appendChild(t);
    };
    const b = summary.breadth;
    if (b) add('200日線を上回る投資対象', fmt.pct(b.pct_above_sma200), '1ヶ月前 ' + fmt.pct(b.pct_above_sma200_1m_ago));
    if (b) add('平均ボラティリティ (21日)', fmt.pct(b.avg_vol_21d), '平均1ヶ月リターン ' + fmt.spct(b.avg_ret_21d));
    const vix = inst('^VIX');
    if (vix) add('VIX', fmt.num(1)(vix.close), '1ヶ月 ' + fmt.spct(vix.ret_21d));
    const fx = inst('USDJPY=X');
    if (fx) add('ドル円', fmt.num(2)(fx.close), '1ヶ月 ' + fmt.spct(fx.ret_21d));
    const y10 = mac('DGS10');
    if (y10) add('米10年金利', fmt.num(2)(y10.value) + '%', '1ヶ月 ' + (y10.change_1m == null ? '–' : (y10.change_1m >= 0 ? '+' : '') + y10.change_1m.toFixed(2) + 'pt'));
    const sp = mac('T10Y2Y');
    if (sp) add('米10年-2年スプレッド', fmt.num(2)(sp.value) + 'pt', sp.date);
  }

  function picker() {
    const box = document.getElementById('perf-picker');
    box.replaceChildren();
    instruments.forEach((inst) => {
      const lab = h('label');
      const cb = document.createElement('input');
      cb.type = 'checkbox';
      cb.checked = state.selected.includes(inst.symbol);
      cb.disabled = !cb.checked && state.selected.length >= MAX_SERIES;
      cb.addEventListener('change', () => {
        if (cb.checked) {
          state.selected.push(inst.symbol);
          // 色は銘柄に固定: 空いている最小のスロットを割り当て、選択解除しても他の色は変えない
          const used = new Set(state.selected.map((s) => state.slots[s]).filter((v) => v != null));
          if (state.slots[inst.symbol] == null || [...state.selected].filter((s) => state.slots[s] === state.slots[inst.symbol]).length > 1) {
            let k = 0; while (used.has(k)) k++;
            state.slots[inst.symbol] = k;
          }
        } else {
          state.selected = state.selected.filter((s) => s !== inst.symbol);
        }
        picker();
        perf();
      });
      lab.append(cb, document.createTextNode(inst.name));
      lab.title = inst.symbol;
      box.appendChild(lab);
    });
  }

  async function perf() {
    const box = document.getElementById('perf-chart');
    const chosen = instruments.filter((i) => state.selected.includes(i.symbol));
    const data = await Promise.all(chosen.map(series));
    const from = cutoff(lastDate);
    // 取引日の異なる市場を合わせるため日付の和集合を作り、前日値で補完する
    const all = new Set();
    data.forEach((d) => d.date.forEach((x) => { if (x >= from) all.add(x); }));
    const x = [...all].sort();
    const out = data.map((d, k) => {
      const map = new Map(d.date.map((dt, i) => [dt, d.close[i]]));
      let last = null, first = null;
      const values = x.map((dt) => {
        if (map.has(dt) && map.get(dt) != null) last = map.get(dt);
        if (last == null) return null;
        if (first == null) first = last;
        return (last / first) * 100;
      });
      return { name: chosen[k].name, values, slot: state.slots[chosen[k].symbol] };
    });
    responsive(box, () => line(box, { x, series: out, format: fmt.num(1), refLines: [100], label: '相対パフォーマンス' }));
  }

  async function detail() {
    const inst = instruments.find((i) => i.symbol === state.detail);
    if (!inst) return;
    const d = await series(inst);
    const s = sliceBy(d.date, [d.close, d.sma_50, d.sma_200, d.drawdown_252d, d.vol_21d, d.rsi_14], cutoff(lastDate));
    const [close, s50, s200, dd, vol, rsi] = s.cols;
    const p = document.getElementById('detail-price');
    responsive(p, () => line(p, { x: s.x, series: [
      { name: '終値', values: close, slot: 0 }, { name: '50日移動平均', values: s50, slot: 1 }, { name: '200日移動平均', values: s200, slot: 2 }],
      format: fmt.num(2), label: inst.name }));
    const a = document.getElementById('detail-dd');
    responsive(a, () => line(a, { x: s.x, series: [{ name: 'ドローダウン', values: dd }], format: fmt.pct, yMax: 0 }));
    const b = document.getElementById('detail-vol');
    responsive(b, () => line(b, { x: s.x, series: [{ name: 'ボラティリティ', values: vol }], format: fmt.pct, yMin: 0 }));
    const c = document.getElementById('detail-rsi');
    responsive(c, () => line(c, { x: s.x, series: [{ name: 'RSI', values: rsi }], format: fmt.num(0), yMin: 0, yMax: 100, refLines: [30, 70] }));
  }

  let breadthData, macroData, corrData;
  function breadth() {
    const box = document.getElementById('breadth-chart');
    const s = sliceBy(breadthData.date, [breadthData.pct_above_sma200, breadthData.pct_above_sma50], cutoff(lastDate));
    responsive(box, () => line(box, { x: s.x, series: [
      { name: '200日線より上', values: s.cols[0] }, { name: '50日線より上', values: s.cols[1] }],
      format: fmt.pct, yMin: 0, yMax: 1, refLines: [0.5], label: '市場の広がり' }));
  }
  function macro() {
    const m = macroData.find((x) => x.series_id === state.macro) || macroData[0];
    const box = document.getElementById('macro-chart');
    if (!m) { box.textContent = 'データがありません'; return; }
    const s = sliceBy(m.date, [m.value], cutoff(lastDate));
    responsive(box, () => line(box, { x: s.x, series: [{ name: m.name, values: s.cols[0] }], format: fmt.num(2), label: m.name }));
  }
  function corrHistory() {
    const box = document.getElementById('corr-history');
    if (!corrData.length) { box.textContent = 'データがありません'; return; }
    const from = cutoff(lastDate);
    const all = new Set();
    corrData.forEach((c) => c.date.forEach((d) => { if (d >= from) all.add(d); }));
    const x = [...all].sort();
    const series = corrData.map((c) => { const mp = new Map(c.date.map((d, i) => [d, c.value[i]])); return { name: c.pair, values: x.map((d) => mp.has(d) ? mp.get(d) : null) }; });
    responsive(box, () => line(box, { x, series, format: fmt.num(2), yMin: -1, yMax: 1, zero: true, label: '相関の推移' }));
  }

  function corrMatrix() {
    const c = summary.correlation;
    const box = document.getElementById('corr-matrix');
    document.getElementById('corr-note').textContent = '直近' + c.window_days + '営業日・青=負 / 赤=正';
    const t = h('table', 'heatmap');
    const head = h('tr');
    head.appendChild(h('th'));
    c.symbols.forEach((s) => head.appendChild(h('th', null, s)));
    t.appendChild(head);
    c.matrix.forEach((row, i) => {
      const tr = h('tr');
      tr.appendChild(h('th', null, c.symbols[i]));
      row.forEach((v, j) => {
        const td = h('td', null, v == null ? '' : v.toFixed(2));
        if (v != null) {
          const p = Math.round(Math.min(1, Math.abs(v)) * 100);
          td.style.background = `color-mix(in oklab, var(${v >= 0 ? '--div-pos' : '--div-neg'}) ${p}%, var(--div-mid))`;
          if (Math.abs(v) > 0.6) td.style.color = '#fff';
          td.tabIndex = 0;
          td.dataset.tip = `${c.symbols[i]} × ${c.symbols[j]}|${v.toFixed(2)}|相関係数`;
        }
        tr.appendChild(td);
      });
      t.appendChild(tr);
    });
    box.replaceChildren(t);
    bindTips(box);
  }

  function table() {
    const cols = [
      ['symbol', '銘柄', (v) => v], ['name', '名称', (v) => v], ['asset_class', '区分', (v) => v], ['date', '日付', (v) => v],
      ['close', '終値', fmt.num(2)], ['ret_1d', '1日', fmt.spct], ['ret_5d', '1週', fmt.spct], ['ret_21d', '1ヶ月', fmt.spct],
      ['ret_63d', '3ヶ月', fmt.spct], ['ret_252d', '1年', fmt.spct], ['vol_21d', 'ボラ21日', fmt.pct], ['rsi_14', 'RSI', fmt.num(0)],
      ['drawdown_252d', 'DD(1年)', fmt.spct], ['above_sma200', '200日線', (v) => (v == null ? '–' : v ? '上' : '下')],
    ];
    const t = document.getElementById('snapshot-table');
    let sortKey = 'ret_21d', desc = true;
    function render() {
      const rows = [...summary.instruments].sort((a, b) => {
        const x = a[sortKey], y = b[sortKey];
        if (x == null) return 1; if (y == null) return -1;
        return (x > y ? 1 : x < y ? -1 : 0) * (desc ? -1 : 1);
      });
      t.replaceChildren();
      const head = h('tr');
      cols.forEach(([k, label]) => {
        const th = h('th', 'sortable' + (typeof summary.instruments[0]?.[k] === 'number' ? ' num' : ''), label + (k === sortKey ? (desc ? ' ▼' : ' ▲') : ''));
        th.addEventListener('click', () => { if (sortKey === k) desc = !desc; else { sortKey = k; desc = true; } render(); });
        head.appendChild(th);
      });
      t.appendChild(head);
      rows.forEach((r) => {
        const tr = h('tr');
        cols.forEach(([k, , f]) => {
          const v = r[k];
          const td = h('td', typeof v === 'number' ? 'num' : null, f(v));
          if (k.startsWith('ret_') || k === 'drawdown_252d') td.classList.add(v == null ? 'muted' : v >= 0 ? 'pos' : 'neg');
          tr.appendChild(td);
        });
        t.appendChild(tr);
      });
    }
    render();
  }

  function headlines() {
    const ul = document.getElementById('headlines');
    ul.replaceChildren();
    if (!summary.headlines.length) ul.appendChild(h('li', 'muted', '見出しはありません'));
    summary.headlines.slice(0, 30).forEach((n) => {
      const li = h('li');
      li.appendChild(h('span', 'muted small', n.published_at + ' ・ ' + n.source + ' ・ '));
      const a = h('a', null, n.title);
      if (/^https?:\/\//.test(n.link)) a.href = n.link;
      a.target = '_blank'; a.rel = 'noopener noreferrer';
      li.appendChild(a);
      ul.appendChild(li);
    });
  }

  function renderRanged() { perf(); detail(); breadth(); macro(); corrHistory(); }

  document.addEventListener('DOMContentLoaded', async () => {
    try {
      [summary, instruments, breadthData, macroData, corrData] = await Promise.all([
        getJSON('summary.json'), getJSON('instruments.json'), getJSON('breadth.json'), getJSON('macro.json'), getJSON('correlation_history.json')]);
    } catch (e) {
      document.getElementById('asof').textContent = 'データを読み込めませんでした (' + e.message + ')。invest build-site を実行し、HTTP サーバー経由で開いてください。';
      return;
    }
    if (!summary) { document.getElementById('asof').textContent = 'データがありません。invest collect を実行してください。'; return; }
    lastDate = summary.data_through;
    document.getElementById('asof').textContent = 'データ最終日: ' + lastDate;
    state.selected = DEFAULT_PERF.filter((s) => instruments.some((i) => i.symbol === s));
    state.selected.forEach((s, i) => (state.slots[s] = i));
    state.detail = instruments.some((i) => i.symbol === '^GSPC') ? '^GSPC' : instruments[0].symbol;

    const sel = document.getElementById('detail-symbol');
    instruments.forEach((i) => { const o = h('option', null, i.name + ' (' + i.symbol + ')'); o.value = i.symbol; sel.appendChild(o); });
    sel.value = state.detail;
    sel.addEventListener('change', () => { state.detail = sel.value; detail(); });
    const ms = document.getElementById('macro-select');
    macroData.forEach((m) => { const o = h('option', null, m.name); o.value = m.series_id; ms.appendChild(o); });
    ms.value = state.macro;
    ms.addEventListener('change', () => { state.macro = ms.value; macro(); });

    document.querySelectorAll('.filters button').forEach((b) => b.addEventListener('click', () => {
      document.querySelectorAll('.filters button').forEach((x) => x.classList.remove('active'));
      b.classList.add('active');
      state.range = Number(b.dataset.range);
      renderRanged();
    }));
    tiles(); picker(); table(); corrMatrix(); headlines(); renderRanged();
  });
})();
