// 依存ライブラリなしの小さなチャート描画 (SVG)。折れ線 + クロスヘア + ツールチップ + 凡例 + 表ビュー。
(function () {
  'use strict';
  const NS = 'http://www.w3.org/2000/svg';
  const tooltip = () => document.getElementById('tooltip');

  function el(tag, attrs, parent) {
    const e = document.createElementNS(NS, tag);
    for (const k in attrs) e.setAttribute(k, attrs[k]);
    if (parent) parent.appendChild(e);
    return e;
  }
  function h(tag, cls, text) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  }

  const fmt = {
    pct: (v) => (v == null ? '–' : (v * 100).toFixed(1) + '%'),
    spct: (v) => (v == null ? '–' : (v >= 0 ? '+' : '') + (v * 100).toFixed(1) + '%'),
    num: (d) => (v) => (v == null ? '–' : Number(v).toLocaleString('ja-JP', { minimumFractionDigits: d, maximumFractionDigits: d })),
  };

  function niceTicks(min, max, count) {
    if (min === max) { min -= 1; max += 1; }
    const span = max - min;
    const step0 = Math.pow(10, Math.floor(Math.log10(span / count)));
    const err = (count * step0) / span;
    const step = step0 * (err <= 0.15 ? 10 : err <= 0.35 ? 5 : err <= 0.75 ? 2 : 1);
    const ticks = [];
    for (let v = Math.ceil(min / step) * step; v <= max + step * 1e-9; v += step) ticks.push(+v.toFixed(10));
    return ticks;
  }

  function showTip(x, y, build) {
    const t = tooltip();
    if (!t) return;
    t.replaceChildren();
    build(t);
    t.hidden = false;
    const r = t.getBoundingClientRect();
    let left = x + 14, top = y + 14;
    if (left + r.width > window.innerWidth - 8) left = x - r.width - 14;
    if (top + r.height > window.innerHeight - 8) top = y - r.height - 14;
    t.style.left = Math.max(4, left) + 'px';
    t.style.top = Math.max(4, top) + 'px';
  }
  function hideTip() { const t = tooltip(); if (t) t.hidden = true; }

  function seriesColor(s, i) { return 'var(--series-' + ((s.slot != null ? s.slot : i) % 8 + 1) + ')'; }

  /**
   * opts: { x: [string], series: [{name, values, slot?}], format?, yMin?, yMax?, zero?, height?, endLabels? }
   * 単位の異なる系列を同じチャートに載せないこと (二軸は使わない)。
   */
  function line(container, opts) {
    container.replaceChildren();
    const series = opts.series.filter((s) => s.values.some((v) => v != null));
    if (!opts.x.length || !series.length) {
      container.appendChild(h('div', 'empty', 'データがありません'));
      return;
    }
    const format = opts.format || fmt.num(2);
    if (series.length >= 2) {
      const lg = h('ul', 'legend');
      series.forEach((s, i) => {
        const li = h('li');
        const k = h('span', 'line-key');
        k.style.background = seriesColor(s, i);
        li.append(k, document.createTextNode(s.name));
        lg.appendChild(li);
      });
      container.appendChild(lg);
    }
    const endLabels = opts.endLabels !== false && series.length >= 2 && series.length <= 4;
    const W = Math.max(320, container.clientWidth || 600);
    const H = opts.height || (container.classList.contains('small-chart') ? 170 : 300);
    const m = { l: 56, r: endLabels ? 110 : 16, t: 10, b: 26 };
    const svg = el('svg', { viewBox: `0 0 ${W} ${H}`, role: 'img', 'aria-label': opts.label || 'チャート' }, container);
    let lo = Infinity, hi = -Infinity;
    series.forEach((s) => s.values.forEach((v) => { if (v != null) { lo = Math.min(lo, v); hi = Math.max(hi, v); } }));
    if (opts.zero) { lo = Math.min(lo, 0); hi = Math.max(hi, 0); }
    if (opts.yMin != null) lo = opts.yMin;
    if (opts.yMax != null) hi = opts.yMax;
    const pad = (hi - lo) * 0.05 || 1;
    if (opts.yMin == null) lo -= pad;
    if (opts.yMax == null) hi += pad;
    const n = opts.x.length;
    const X = (i) => m.l + (n === 1 ? (W - m.l - m.r) / 2 : (i * (W - m.l - m.r)) / (n - 1));
    const Y = (v) => m.t + ((hi - v) * (H - m.t - m.b)) / (hi - lo);

    const axis = el('g', { class: 'axis' }, svg);
    niceTicks(lo, hi, 5).forEach((t) => {
      if (t < lo || t > hi) return;
      el('line', { class: 'gridline', x1: m.l, x2: W - m.r, y1: Y(t), y2: Y(t) }, axis);
      el('text', { x: m.l - 6, y: Y(t) + 4, 'text-anchor': 'end' }, axis).textContent = format(t);
    });
    const xt = Math.max(2, Math.min(6, n, Math.floor((W - m.l - m.r) / 95)));
    for (let k = 0; k < xt; k++) {
      const i = Math.round((k * (n - 1)) / Math.max(1, xt - 1));
      const tx = el('text', { x: X(i), y: H - 6, 'text-anchor': k === 0 ? 'start' : k === xt - 1 ? 'end' : 'middle' }, axis);
      tx.textContent = opts.x[i];
    }
    if (opts.zero && lo < 0 && hi > 0) el('line', { class: 'zero', x1: m.l, x2: W - m.r, y1: Y(0), y2: Y(0) }, svg);
    if (opts.refLines) opts.refLines.forEach((r) => {
      if (r > lo && r < hi) el('line', { class: 'zero', 'stroke-dasharray': '3 3', x1: m.l, x2: W - m.r, y1: Y(r), y2: Y(r) }, svg);
    });

    const ends = [];
    series.forEach((s, si) => {
      let d = '', pen = false, last = null;
      s.values.forEach((v, i) => {
        if (v == null) { pen = false; return; }
        d += (pen ? 'L' : 'M') + X(i).toFixed(1) + ' ' + Y(v).toFixed(1);
        pen = true; last = i;
      });
      el('path', { d, fill: 'none', 'stroke-width': 2, 'stroke-linejoin': 'round', 'stroke-linecap': 'round', style: 'stroke:' + seriesColor(s, si) }, svg);
      if (last != null) ends.push({ y: Y(s.values[last]), name: s.name, value: s.values[last] });
    });
    if (endLabels) {
      ends.sort((a, b) => a.y - b.y);
      for (let i = 1; i < ends.length; i++) if (ends[i].y - ends[i - 1].y < 13) ends[i].y = ends[i - 1].y + 13;
      ends.forEach((e) => {
        const t = el('text', { class: 'end-label', x: W - m.r + 6, y: e.y + 4 }, svg);
        t.textContent = e.name;
      });
    }

    // クロスヘアとツールチップ (ポインタ・キーボード)
    const cross = el('line', { class: 'crosshair', y1: m.t, y2: H - m.b, visibility: 'hidden' }, svg);
    const dots = series.map((s, si) => el('circle', { r: 4, visibility: 'hidden', style: 'fill:' + seriesColor(s, si) + ';stroke:var(--surface-1);stroke-width:2' }, svg));
    const overlay = el('rect', { x: m.l, y: m.t, width: W - m.l - m.r, height: H - m.t - m.b, fill: 'transparent', tabindex: 0 }, svg);
    let cur = n - 1;
    function show(i, cx, cy) {
      cur = Math.max(0, Math.min(n - 1, i));
      cross.setAttribute('x1', X(cur)); cross.setAttribute('x2', X(cur));
      cross.setAttribute('visibility', 'visible');
      series.forEach((s, si) => {
        const v = s.values[cur];
        if (v == null) { dots[si].setAttribute('visibility', 'hidden'); return; }
        dots[si].setAttribute('cx', X(cur)); dots[si].setAttribute('cy', Y(v));
        dots[si].setAttribute('visibility', 'visible');
      });
      showTip(cx, cy, (t) => {
        t.appendChild(h('div', 'tt-head', opts.x[cur]));
        series.forEach((s, si) => {
          const row = h('div', 'tt-row');
          const k = h('span', 'tt-key');
          k.style.background = seriesColor(s, si);
          row.append(k, h('strong', null, format(s.values[cur])), h('span', 'muted', s.name));
          t.appendChild(row);
        });
      });
    }
    function hide() { cross.setAttribute('visibility', 'hidden'); dots.forEach((d) => d.setAttribute('visibility', 'hidden')); hideTip(); }
    overlay.addEventListener('pointermove', (e) => {
      const r = svg.getBoundingClientRect();
      const px = ((e.clientX - r.left) * W) / r.width;
      show(Math.round(((px - m.l) * (n - 1)) / (W - m.l - m.r)), e.clientX, e.clientY);
    });
    overlay.addEventListener('pointerleave', hide);
    overlay.addEventListener('blur', hide);
    overlay.addEventListener('keydown', (e) => {
      if (e.key !== 'ArrowLeft' && e.key !== 'ArrowRight') return;
      e.preventDefault();
      const step = e.shiftKey ? 20 : 1;
      const i = cur + (e.key === 'ArrowLeft' ? -step : step);
      const r = svg.getBoundingClientRect();
      show(i, r.left + (X(Math.max(0, Math.min(n - 1, i))) * r.width) / W, r.top + 20);
    });
    overlay.addEventListener('focus', () => { const r = svg.getBoundingClientRect(); show(cur, r.left + (X(cur) * r.width) / W, r.top + 20); });

    // 表ビュー (色に頼らずに値を確認できる)
    const det = h('details', 'chart-table');
    det.appendChild(h('summary', null, 'データ表'));
    det.addEventListener('toggle', () => {
      if (!det.open || det.querySelector('table')) return;
      const wrap = h('div', 'table-scroll');
      const tb = h('table');
      const head = h('tr');
      head.appendChild(h('th', null, '日付'));
      series.forEach((s) => head.appendChild(h('th', 'num', s.name)));
      tb.appendChild(head);
      for (let i = n - 1; i >= Math.max(0, n - 500); i--) {
        const tr = h('tr');
        tr.appendChild(h('td', null, opts.x[i]));
        series.forEach((s) => tr.appendChild(h('td', 'num', format(s.values[i]))));
        tb.appendChild(tr);
      }
      wrap.appendChild(tb);
      det.appendChild(wrap);
    });
    container.appendChild(det);
  }

  /** 幅変更に追従して再描画する */
  function responsive(container, render) {
    render();
    let w = container.clientWidth;
    new ResizeObserver(() => {
      if (Math.abs(container.clientWidth - w) > 20) { w = container.clientWidth; render(); }
    }).observe(container);
  }

  // data-tip 属性を持つ要素 (アロケーション棒など) のツールチップ
  function bindTips(root) {
    (root || document).querySelectorAll('[data-tip]').forEach((node) => {
      const build = (t) => {
        const [title, value, sub] = node.dataset.tip.split('|');
        t.appendChild(h('div', 'tt-head', title));
        const row = h('div', 'tt-row');
        row.append(h('strong', null, value || ''), h('span', 'muted', sub || ''));
        t.appendChild(row);
      };
      node.addEventListener('pointermove', (e) => showTip(e.clientX, e.clientY, build));
      node.addEventListener('pointerleave', hideTip);
      node.addEventListener('focus', () => { const r = node.getBoundingClientRect(); showTip(r.left, r.bottom, build); });
      node.addEventListener('blur', hideTip);
    });
  }

  document.addEventListener('DOMContentLoaded', () => {
    bindTips();
    const btn = document.getElementById('theme-toggle');
    if (btn) btn.addEventListener('click', () => {
      const dark = getComputedStyle(document.documentElement).colorScheme.includes('dark');
      const next = dark ? 'light' : 'dark';
      document.documentElement.dataset.theme = next;
      try { localStorage.setItem('theme', next); } catch (e) {}
    });
  });

  window.Charts = { line, responsive, fmt, showTip, hideTip, bindTips, h };
})();
