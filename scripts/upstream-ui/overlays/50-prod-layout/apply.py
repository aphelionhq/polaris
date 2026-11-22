# Overlay 50-prod-layout: Token Saver page laid out like prod (9router-pro v0.5.109-pro.15).
# Upstream 07a8eb72 ("proof-first order + collapsible setup") moved settings below stats.
# ponytail: drop this overlay once prod ships >= that commit.
D = "src/app/(dashboard)/dashboard/token-saver/"

# 1. Settings card first, stats/bench below.
sub(D + "page.js", "      <TokenSaverPro />\n      <TokenSaverClient />", "      <TokenSaverClient />\n      <TokenSaverPro />")

# 2. Brief Mode before Test Bench.
sub(D + "TokenSaverPro.js", "      <TestBench />\n      <BriefMode />", "      <BriefMode />\n      <TestBench />")

# 3. No collapsible "Setup" wrapper.
sub(D + "TokenSaverClient.js", '''        <details className="group" open>
          <summary className="cursor-pointer select-none text-xs font-semibold text-text-muted hover:text-primary transition-colors">
            <span className="material-symbols-outlined align-middle text-[16px] text-text-muted group-open:rotate-90 transition-transform">chevron_right</span>
            Setup
          </summary>
''', "")
sub(D + "TokenSaverClient.js", "        </details>\n      </Card>", "      </Card>")
