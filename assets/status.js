// 稼働状況: data/status.json (バッチが出力) と /api/runtime (配信プロセスが state/ から返す) を表示する
(function () {
  'use strict';
  const { h } = Charts;
  const $ = (id) => document.getElementById(id);
  // 状態は色だけでなく記号とラベルで示す
  const STATUS = {
    ok: ['st-ok', '✓', '正常'], warning: ['st-warn', '!', '注意'], partial: ['st-warn', '!', '一部失敗'],
    error: ['st-err', '×', 'エラー'], waiting_ci: ['st-wait', '…', 'CI待ち'], pinned: ['st-warn', '⏸', '固定中'],
    skipped: ['st-wait', '–', 'スキップ'], unknown: ['st-wait', '?', '不明'], rollback: ['st-warn', '↩', 'ロールバック'], unpin: ['st-ok', '▶', '再開'],
  };
  function badge(status) {
    const [cls, icon, label] = STATUS[status] || ['st-wait', '•', status || '–'];
    const b = h('span', 'status ' + cls);
    b.append(h('span', 'icon', icon), document.createTextNode(label));
    return b;
  }
  const short = (s) => (s ? String(s).slice(0, 10) : '–');
  const time = (s) => (s ? String(s).replace('T', ' ').slice(0, 19) : '–');
  function ago(s) {
    if (!s) return '–';
    const m = Math.round((Date.now() - new Date(s).getTime()) / 60000);
    if (isNaN(m)) return '–';
    return m < 60 ? m + '分前' : m < 2880 ? Math.round(m / 60) + '時間前' : Math.round(m / 1440) + '日前';
  }
  function table(el, head, rows) {
    el.replaceChildren();
    const tr = h('tr');
    head.forEach((x) => tr.appendChild(h('th', x.startsWith('#') ? 'num' : null, x.replace(/^#/, ''))));
    el.appendChild(tr);
    if (!rows.length) {
      const r = h('tr'); const td = h('td', 'muted', 'データがありません'); td.colSpan = head.length; r.appendChild(td); el.appendChild(r);
    }
    rows.forEach((cells) => {
      const r = h('tr');
      cells.forEach((c, i) => {
        const td = h('td', head[i].startsWith('#') ? 'num' : null);
        if (c instanceof Node) td.appendChild(c); else td.textContent = c == null ? '–' : String(c);
        r.appendChild(td);
      });
      el.appendChild(r);
    });
  }
  function kv(el, pairs) {
    el.replaceChildren();
    pairs.forEach(([k, v]) => {
      el.appendChild(h('dt', null, k));
      const dd = h('dd');
      if (v instanceof Node) dd.appendChild(v); else dd.textContent = v == null ? '–' : String(v);
      el.appendChild(dd);
    });
  }
  function tile(label, status, sub) {
    const t = h('div', 'tile');
    const v = h('div', 'value');
    v.appendChild(badge(status));
    t.append(h('div', 'label', label), v, h('div', 'sub', sub || ''));
    return t;
  }

  async function load() {
    const [st, rt, me] = await Promise.all([
      fetch('data/status.json', { cache: 'no-store' }).then((r) => (r.ok ? r.json() : null)).catch(() => null),
      fetch('api/runtime', { cache: 'no-store' }).then((r) => (r.ok ? r.json() : null)).catch(() => null),
      fetch('api/me', { cache: 'no-store' }).then((r) => (r.ok ? r.json() : null)).catch(() => null),
    ]);
    const meta = [];
    if (me && me.email) meta.push('ログイン中: ' + me.email);
    if (rt) meta.push('稼働中 ' + rt.version + ' (code ' + short(rt.code_sha) + ', 起動 ' + ago(rt.started_at) + ')');
    else meta.push('運用 API に接続できません (静的ホスティング時はバッチ出力のみ表示)');
    if (st) meta.push('バッチ集計 ' + time(st.generated_at));
    $('status-meta').textContent = meta.join(' ・ ');

    const deploy = (rt && rt.deploy) || {};
    const sync = (rt && rt.sync) || {};
    const runs = (st && st.batch_runs) || [];
    const lastCollect = runs.find((r) => r.run_id.startsWith('collect'));
    const fresh = (st && st.freshness) || { instruments: [], macro: [], news: [] };
    const stocks = fresh.stocks || { total: 0, fresh: 0, stale: [] };
    // 構成銘柄は 1 割以上が古いときだけ警告に数える (個別の取得失敗で全体を警告にしない)
    const staleStocks = stocks.total && stocks.stale.length * 10 >= stocks.total ? 1 : 0;
    const stale = fresh.instruments.filter((x) => x.stale).length + fresh.macro.filter((x) => x.stale).length + staleStocks;
    const agents = (st && st.agents) || { items: [], dates: [], ids: [] };
    const behind = agents.items.filter((a) => a.behind_days == null || a.behind_days > 3).length;

    const health = $('health');
    health.replaceChildren(
      tile('デプロイ', deploy.status || 'unknown', deploy.checked_at ? '確認 ' + ago(deploy.checked_at) : ''),
      tile('提案の同期', sync.status || 'unknown', sync.checked_at ? '確認 ' + ago(sync.checked_at) : ''),
      tile('データ収集', lastCollect ? lastCollect.status : 'unknown', lastCollect ? '実行 ' + ago(lastCollect.started_at.replace(' ', 'T') + 'Z') : ''),
      tile('データ鮮度', stale ? 'warning' : 'ok', stale ? stale + ' 系列が古い' : 'すべて最新'),
      tile('エージェント提出', behind ? 'warning' : 'ok', behind ? behind + ' エージェントが未提出/遅延' : '全員提出済み'),
    );

    kv($('deploy-kv'), [
      ['状態', badge(deploy.status || 'unknown')],
      ['メッセージ', deploy.message],
      ['稼働中のバイナリ', rt ? short(rt.code_sha) + ' (ビルド ' + rt.build_time + ')' : null],
      ['インストール済み', short(deploy.installed_code_sha)],
      ['最新のコード (' + (deploy.branch || 'main') + ')', short(deploy.target_code_sha)],
      ['チェックアウト / 最新コミット', short(deploy.checkout_sha) + ' / ' + short(deploy.target_sha)],
      ['固定 (ロールバック)', deploy.pinned_code_sha ? short(deploy.pinned_code_sha) : 'なし'],
      ['最終確認', time(deploy.checked_at)],
    ]);
    table($('deploy-history'), ['日時', '操作', 'コード', 'コミット'],
      (deploy.history || []).map((x) => [time(x.at), x.action, short(x.code_sha), short(x.checkout_sha)]));

    const b = sync.briefs || {};
    kv($('briefs-kv'), [
      ['最新の公開ブリーフ', b.as_of], ['brief_id', b.brief_id], ['公開', time(b.at) + (b.pushed ? ' (push 済み)' : ' (未 push)')],
      ['結果', b.message], ['提案の取り込み', (sync.message || '–') + ' / 確認 ' + time(sync.checked_at)],
    ]);
    table($('sync-agents'), ['エージェント', 'ブランチ', 'コミット', '#ファイル', '#取り込み', '最新の提案', '却下'],
      (sync.agents || []).map((a) => {
        let rej = '–';
        if (a.rejected && a.rejected.length) {
          rej = h('details');
          rej.appendChild(h('summary', null, a.rejected.length + ' 件'));
          a.rejected.forEach((r) => { rej.appendChild(h('div', 'small', r.path + ': ' + r.errors.join(' / '))); });
        }
        return [a.agent, a.branch, a.branch_sha ? short(a.branch_sha) : 'ブランチなし', a.files, a.accepted, a.latest_as_of, rej];
      }));

    $('agents-note').textContent = st ? '最新の市場データ日: ' + (st.latest_market_date || '–') : '';
    table($('agents-matrix'), ['エージェント', '最新の提案', '遅れ (日)', ...agents.dates],
      agents.items.map((a) => [a.agent, a.last_as_of, a.behind_days, ...agents.dates.map((d) => (a.submitted.includes(d) ? '✓' : '–'))]));

    table($('ops-log'), ['日時', '種類', '状態', '内容'],
      ((rt && rt.ops_log) || []).map((x) => [time(x.at), x.kind, badge(x.status), x.message]));

    table($('batch-runs'), ['開始 (UTC)', '種類', '#秒', '状態', '内容'], runs.map((r) => {
      const d = r.details || {};
      const msg = d.message || (d.prices_rows != null ? `価格 ${d.prices_rows} / マクロ ${d.macro_rows} / ニュース ${d.news_rows} / エラー ${(d.errors || []).length}` : '');
      let cell = msg;
      if (d.errors && d.errors.length) {
        cell = h('details');
        cell.appendChild(h('summary', null, msg));
        d.errors.forEach((e) => cell.appendChild(h('div', 'small', e)));
      }
      return [r.started_at, r.run_id.replace(/-\d{8}T.*/, ''), r.seconds, badge(r.status), cell];
    }));

    const fr = (x) => (x.stale ? badge('warning') : badge('ok'));
    table($('fresh-prices'), ['銘柄', '最終日', '#経過', '状態'], fresh.instruments.map((x) => [x.symbol, x.last_date, x.age_days, fr(x)]));
    const sb = $('fresh-stocks');
    if (sb) {
      sb.replaceChildren(h('span', null, '構成銘柄 (分析専用): ' + stocks.fresh + ' / ' + stocks.total + ' 銘柄が最新 '),
        stocks.stale.length ? badge('warning') : badge('ok'));
      if (stocks.stale.length) sb.appendChild(h('div', 'small muted', '古い/未取得: ' + stocks.stale.map((x) => x.symbol + (x.last_date ? ' (' + x.last_date + ')' : '')).join(', ')));
    }
    const rb = $('fresh-realestate');
    const re = fresh.realestate;
    if (rb && re && re.enabled) {
      const q = re.latest_period ? re.latest_period.slice(0, 4) + '年Q' + (Math.floor((+re.latest_period.slice(5, 7) - 1) / 3) + 1) : '未取得';
      const ok = re.api_key && re.latest_period && !re.errors;
      rb.replaceChildren(h('span', null, '首都圏不動産: 最新 ' + q + ' ・ ' + (re.rows || 0).toLocaleString() + ' 件 ・ 最終取得 ' + (re.last_fetch || '–') + ' '),
        badge(ok ? 'ok' : 'warning'));
      if (!re.api_key) rb.appendChild(h('div', 'small muted', 'REINFOLIB_API_KEY が未設定のため取得していません'));
      else if (re.errors) rb.appendChild(h('div', 'small muted', '取得エラー ' + re.errors + ' 件 (次回再試行)'));
    }
    table($('fresh-macro'), ['系列', '最終日', '#経過', '状態'], fresh.macro.map((x) => [x.series_id, x.last_date, x.age_days, fr(x)]));
    table($('fresh-news'), ['ソース', '最新記事', '#24h新着'], fresh.news.map((x) => [x.name, x.last_published, x.new_24h]));
    table($('quality'), ['日付', '銘柄', '内容', '#値'], ((st && st.data_quality) || []).map((q) =>
      [q.date, q.symbol, q.kind === 'split_adjusted' ? '分割調整' : '異常値除去', q.detail == null ? '–' : Number(q.detail).toPrecision(4)]));
    $('db-size').textContent = st && st.db_bytes ? 'DuckDB ' + (st.db_bytes / 1048576).toFixed(1) + ' MB' : '';
    table($('tables'), ['テーブル', '#行数'], ((st && st.tables) || []).map((t) => [t.table, t.rows.toLocaleString()]));
  }

  document.addEventListener('DOMContentLoaded', () => {
    load();
    $('refresh').addEventListener('click', load);
    setInterval(load, 60000);
  });
})();
