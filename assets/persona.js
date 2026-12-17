// ペルソナページ: リスク資産比率の推移 (エージェント別)
document.addEventListener('DOMContentLoaded', () => {
  const box = document.getElementById('risk-chart');
  if (!box) return;
  const data = JSON.parse(box.dataset.chart);
  Charts.responsive(box, () => Charts.line(box, {
    x: data.dates,
    series: data.series,
    format: Charts.fmt.pct,
    yMin: 0, yMax: 1,
    label: 'リスク資産比率の推移',
  }));
});
