# Bklit area, bar and sparkline styling adapted to the existing Recharts/SVG charts.
base = "src/app/(dashboard)/dashboard/usage/components/"
charts = [base + name + ".js" for name in ("UsageChart", "ProviderBarChart", "TopModelsChart")]
for p in charts:
    sub(p, '  ResponsiveContainer,\n', '  ResponsiveContainer,\n  CartesianGrid,\n')
    sub(p, '            <XAxis\n', '            <CartesianGrid stroke="var(--color-border)" strokeDasharray="4 4" %s />\n            <XAxis\n' % ('horizontal={false}' if p.endswith('TopModelsChart.js') else 'vertical={false}'))
    for opacity in ('0.5', '0.6', '0.7'):
        old = 'tick={{ fontSize: 10, fill: "currentColor", fillOpacity: %s }}' % opacity
        s = open(p).read()
        if old in s:
            sub(p, old, 'tick={{ fontSize: 10, fill: "var(--color-text-muted)", fontFamily: "monospace" }}')
    sub(p, 'border: "none",\n                borderRadius: "8px",\n                fontSize: "12px",', 'border: "1px solid var(--color-border)",\n                borderRadius: "8px",\n                color: "var(--color-text)",\n                padding: "8px 12px",\n                fontSize: "12px",')
    sub(p, '              formatter={(value)', '              labelStyle={{ color: "var(--color-text-muted)", fontFamily: "monospace" }}\n              itemStyle={{ color: "var(--color-text)" }}\n              formatter={(value)')

p = charts[0]
for color in ('#14b8a6', '#f59e0b'):
    sub(p, color, '#E56A4A')
sub(p, 'stopOpacity={0.38}', 'stopOpacity={0.24}')
sub(p, '              activeDot={{ r: 4 }}', '              activeDot={{ r: 4 }}\n              isAnimationActive={false}')

for p in charts[1:]:
    s = open(p).read()
    colors = re.search(r'const COLORS = \[[^\n]+\];', s).group(0)
    sub(p, colors, 'const COLORS = ["#E56A4A", "#9CA3AF", "#8A9099", "#737983", "#5F646D", "#4B5058", "#3D4148", "#32353B"];')
    sub(p, 'COLORS[i % COLORS.length]', 'COLORS[Math.min(i, COLORS.length - 1)]')
    sub(p, '<Bar dataKey={viewMode} radius=', '<Bar dataKey={viewMode} isAnimationActive={false} radius=')

# MonitoringPageClient renders these through OverviewCards, also used by usage.
p = base + 'OverviewCards.js'
sub(p, 'import PropTypes from "prop-types";', 'import { useId } from "react";\nimport PropTypes from "prop-types";')
sub(p, '  const vals = (values || []).map(Number).filter(Number.isFinite);', '  const gradientId = useId();\n  const vals = (values || []).map(Number).filter(Number.isFinite);')
sub(p, '      <path d={fill} fill="currentColor" fillOpacity="0.12" stroke="none" />', '      <defs><linearGradient id={gradientId} x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stopColor="currentColor" stopOpacity="0.3" /><stop offset="100%" stopColor="currentColor" stopOpacity="0" /></linearGradient></defs>\n      <path d={fill} fill={`url(#${gradientId})`} stroke="none" />')
for old in ('text-primary', 'text-info', 'text-success', 'text-warning'):
    sub(p, '<span className="w-full %s"><Sparkline' % old, '<span className="w-full text-text-muted"><Sparkline')
