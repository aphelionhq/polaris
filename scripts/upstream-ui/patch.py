# Applied inside a throwaway copy of upstream before `next build` (output: export).
import os, re, shutil
D = "src/app/(dashboard)/dashboard"
shutil.rmtree("src/app/api"); os.remove("src/proxy.js"); os.remove("src/app/manifest.js")
def write(p, s): open(p, "w").write(s)
def sub(p, old, new):
    s = open(p).read(); assert old in s, (p, old); write(p, s.replace(old, new))
# Server components that read machineId (unused by the clients).
write(f"{D}/endpoint/page.js", 'import C from "./EndpointPageClient";\nexport default function P() { return <C machineId="" />; }\n')
write(f"{D}/cli-tools/page.js", 'import C from "./CLIToolsPageClient";\nexport default function P() { return <C machineId="" />; }\n')
sub(f"{D}/console-log/page.js", 'export const dynamic = "force-dynamic";', "")
# Dynamic routes: prerender one "_" placeholder; navShim reads the real params from the URL.
for r in ["providers/[id]", "cli-tools/[toolId]", "media-providers/[kind]", "media-providers/[kind]/[id]", "media-providers/combo/[id]"]:
    keys = re.findall(r"\[(\w+)\]", r); d = f"{D}/{r}"
    os.rename(f"{d}/page.js", f"{d}/PageClient.js")
    params = "{" + ",".join(f'"{k}":"_"' for k in keys) + "}"
    write(f"{d}/page.js", f'import PageClient from "./PageClient";\nexport function generateStaticParams() {{ return [{params}]; }}\nexport default function Page() {{ return <PageClient />; }}\n')
write(f"{D}/cli-tools/[toolId]/PageClient.js", '"use client";\nimport { useParams } from "next/navigation";\nimport ToolDetailClient from "./ToolDetailClient";\nexport default function PageClient() { const { toolId } = useParams(); return <ToolDetailClient toolId={toolId} machineId="" />; }\n')
# Root layout: drop server bootstrap imports and analytics.
for l in ['import "@/lib/network/initOutboundProxy"; // Auto-initialize outbound proxy env\n', 'import "@/shared/services/bootstrap"; // Auto-run initializeApp (watchdog, auto-resume tunnel)\n', 'import { initConsoleLogCapture } from "@/lib/consoleLogBuffer";\n', 'initConsoleLogCapture();\n', 'import { GoogleAnalytics } from "@next/third-parties/google";\n', '        <GoogleAnalytics gaId={"G-LC959F603F"} />\n']:
    sub("src/app/layout.js", l, "")
# next.config: static export, no rewrites (Rust serves /v1), navShim alias.
p = "next.config.mjs"; s = open(p).read()
s = s.replace('output: "standalone",', 'output: "export",\n  trailingSlash: true,')
i = s.index("  async rewrites()"); j = s.index("\n};\n\nexport default")
s = s[:i].rstrip().rstrip(",") + "\n" + s[j:]
s = s.replace("    // Exclude non-source dirs", "    if (!isServer) config.resolve.alias = { ...config.resolve.alias, 'next/navigation$': join(projectRoot, 'src/navShim.js') };\n    // Exclude non-source dirs", 1)
write(p, s)
# Dark + blue theme (Rust build): append overrides, default accent azure, blue usage chart.
with open("src/app/globals.css", "a") as f:
    f.write("\n" + open(os.environ["THEME_CSS"]).read())
sub("src/app/layout.js", "document.documentElement.setAttribute('data-accent','violet')", "document.documentElement.setAttribute('data-accent','azure')")
sub("src/shared/constants/accents.js", 'export const PRO_DEFAULT_ACCENT = "violet";', 'export const PRO_DEFAULT_ACCENT = "azure";')
for f in ["src/app/(dashboard)/dashboard/usage/components/UsageChart.js"]:
    s = open(f).read(); assert "#8B5CF6" in s; write(f, s.replace("#8B5CF6", "#3B82F6"))
# Branding (Rust build): name "Polaris", our repo, "Built with Rust", no Telegram/modder credit.
REPO = "https://github.com/aphelion31/polaris"
for src_rel, dst_rel in [
    ("../../assets/public/favicon.svg", "public/favicon.svg"),
    ("../../assets/public/favicon.ico", "public/favicon.ico"),
    ("../../assets/public/favicon.svg", "public/icons/icon-192.svg"),
    ("../../assets/public/favicon.svg", "public/icons/icon-512.svg"),
]:
    src_p = os.path.join(os.environ["UI_SCRIPTS"], src_rel)
    if os.path.isfile(src_p):
        os.makedirs(os.path.dirname(dst_rel), exist_ok=True)
        shutil.copyfile(src_p, dst_rel)
import tomllib
with open(os.path.join(os.environ["UI_SCRIPTS"], "../../Cargo.toml"), "rb") as crate:
    rust_version = tomllib.load(crate)["package"]["version"]
suffix = "" if os.environ.get("UI_RELEASE") == "1" else "-dev"  # release builds drop -dev
sub("src/shared/constants/config.js", "version: pkg.version,", f'version: "{rust_version}{suffix}",')
sub("src/shared/constants/config.js", 'name: "9Router Pro",', 'name: "Polaris",')
sub("src/shared/constants/config.js", 'description: "AI Infrastructure Management — by Gienetic",', 'description: "AI routing gateway. Built with Rust",')
sub("src/shared/constants/config.js", 'repoUrl: "https://github.com/giienew/9router-pro",', f'repoUrl: "{REPO}",')
sub("src/app/layout.js", 'title: "9Router Pro - AI Infrastructure Management",', 'title: "Polaris - Built with Rust",')
write("src/shared/components/ModderSocials.js", '''// Repo link shown next to the "Built with Rust" line in the sidebar and on the login page.
const REPO = "%s";
const GITHUB_PATH = %s;

export default function ModderSocials({ className = "" }) {
  return (
    <span className={`inline-flex items-center gap-2.5 ${className}`}>
      <a href={REPO} target="_blank" rel="noreferrer" aria-label="Polaris on GitHub" title="Polaris on GitHub"
        className="text-text-subtle transition-colors hover:text-brand-500">
        <svg viewBox="0 0 24 24" fill="currentColor" className="h-4 w-4" aria-hidden="true"><path d={GITHUB_PATH} /></svg>
      </a>
    </span>
  );
}
''' % (REPO, re.search(r'path: ("M12 \.297[^"]*")', open("src/shared/components/ModderSocials.js").read()).group(1)))
sub("src/shared/components/Sidebar.js", 'Modder by <span className="font-semibold text-brand-500">Gienetic</span>', 'Modder by <span className="font-semibold text-brand-500">aphelion31</span>')
sub("src/shared/constants/nameStyles.js", 'export const DEFAULT_NAME = "Gienetic";', 'export const DEFAULT_NAME = "aphelion31";')
sub("src/app/login/page.js", "9Router Pro", "Polaris")
sub("src/app/login/page.js", "Gienetic", "aphelion31")
f = "src/shared/components/Footer.js"; s = open(f).read()
s = re.sub(r'Pro edition by <span className="text-text-main font-medium">Gienetic</span>.*?</p>',
           'Modder by aphelion31. Built with Rust ·{" "}\n              <a href="%s" target="_blank" rel="noreferrer" className="underline hover:text-primary transition-colors">GitHub</a>\n            </p>' % REPO, s, count=1, flags=re.S)
s = s.replace("{APP_CONFIG.name} by Gienetic. Built on 9Router by decolua (MIT).", "{APP_CONFIG.name}. Built with Rust, UI from 9Router by decolua (MIT).")
assert "t.me/gienetic" not in s and "by Gienetic" not in s
write(f, s)
# Lane overlays: scripts/upstream-ui/overlays/<name>/ may hold `src/` (merged into the build's src/)
# and `apply.py` (exec'd with sub/write helpers). Applied in sorted order after the base patch.
OV = os.path.join(os.environ["UI_SCRIPTS"], "overlays")
for name in sorted(os.listdir(OV)) if os.path.isdir(OV) else []:
    d = os.path.join(OV, name)
    if os.path.isdir(os.path.join(d, "src")):
        shutil.copytree(os.path.join(d, "src"), "src", dirs_exist_ok=True)
    if os.path.isfile(os.path.join(d, "apply.py")):
        exec(compile(open(os.path.join(d, "apply.py")).read(), os.path.join(d, "apply.py"), "exec"), {"sub": sub, "write": write, "os": os, "re": re})
# Remaining upstream author links → our repo.
sub("src/shared/components/Sidebar.js", 'href="https://github.com/giienew/9router-pro#-quick-start-pro"', f'href="{REPO}#readme"')
f = "src/shared/components/Footer.js"; s = open(f).read()
write(f, s.replace('href="https://github.com/giienew"', f'href="{REPO}"'))
# Prompt Injection is free here: drop the PRO badge.
sub("src/shared/components/Sidebar.js", ', color: "#C084FC", badge: "PRO" }', ', color: "#C084FC" }')
# No Donate button in the header (and its modal is never opened).
f = "src/shared/components/Header.js"; s = open(f).read()
a = s.index('        <button\n          onClick={() => setDonateOpen(true)}'); b = s.index('</button>', a) + len('</button>\n')
s = s[:a] + s[b:]
s = s.replace('      <DonateModal isOpen={donateOpen} onClose={() => setDonateOpen(false)} />\n', '')
assert 'setDonateOpen(true)' not in s
write(f, s)
# Custom color: "Reset color" returns to our default (dark + blue). Default accent is not "custom".
f = "src/shared/components/HeaderMenu.js"; s = open(f).read()
anchor = '              Custom color\n            </p>'
assert anchor in s
s = s.replace(anchor, '''              Custom color
            </p>
            <div className="px-4 pb-2">
              <button
                type="button"
                onClick={() => {
                  try { localStorage.setItem(ACCENT_STORAGE_KEY, "azure"); localStorage.removeItem("9rp-accent-custom"); } catch {}
                  document.documentElement.style.removeProperty("--color-brand-base");
                  document.documentElement.setAttribute("data-accent", "azure");
                  setAccent("azure");
                  setCustomHex("#3B82F6");
                }}
                className="w-full rounded-lg border border-border-subtle px-3 py-1.5 text-xs text-text-main transition-colors hover:bg-surface-2"
              >
                Reset color (default blue)
              </button>
            </div>''', 1)
write(f, s)
# Changelog: read our own merge log, served by the Rust backend from the UI dir.
sub("src/shared/constants/config.js", 'changelogUrl: "https://raw.githubusercontent.com/giienew/9router-pro/refs/heads/master/CHANGELOG-PRO.md",', 'changelogUrl: "/CHANGELOG.md",')
# List Muse alongside the existing Web providers without implying API-key support.
sub(f"{D}/providers/page.js", '        {apikeyConnected.length > 0 && (',
    '        {(apikeyConnected.length > 0 || webCookieEntries.length > 0) && (')
sub(f"{D}/providers/page.js", '!info.hidden &&\n        (info.serviceKinds ?? ["llm"]).includes("llm") &&\n        matchSearch(info.name)',
    '!info.hidden &&\n        (key === "muse-web" || (info.serviceKinds ?? ["llm"]).includes("llm")) &&\n        matchSearch(info.name)')
sub(f"{D}/providers/page.js", '{allDisabled ? (\n                  <Badge variant="default" size="sm">',
    '''{providerId === "muse-web" ? (
                  <Badge variant="default" size="sm">Browser session · Unsupported</Badge>
                ) : allDisabled ? (
                  <Badge variant="default" size="sm">''')
sub(f"{D}/providers/page.js", '{stats.total > 0 && (', '{providerId !== "muse-web" && stats.total > 0 && (')
sub(f"{D}/media-providers/[kind]/[id]/PageClient.js", 'loginProviderId={!isCustom && WEB_LOGIN_PROVIDERS.has(id) ? id : null}',
    'loginProviderId={!isCustom && id !== "muse-web" && WEB_LOGIN_PROVIDERS.has(id) ? id : null}')
sub(f"{D}/providers/page.js", "stats={getProviderStats(key, authType)}\n                  authType={authType}",
    'stats={getProviderStats(key, key === "deepseek-web" && authType === "cookie" ? ["cookie", "apikey"] : authType)}\n                  authType={authType}')
# Rust has no interactive browser login. Keep existing connections and manual controls intact.
sub(f"{D}/providers/[id]/PageClient.js", '<WebLoginButton providerId={providerId} onConnected={fetchConnections} />',
    '''providerId === "deepseek-web" ? (
                      <p className="text-sm text-text-muted">Browser login is unavailable on this server. For new API connections, use the <a className="underline" href="https://platform.deepseek.com/">official DeepSeek API</a>.</p>
                    ) : providerId === "muse-web" ? (
                      <p className="text-sm text-text-muted">Browser login is unavailable on this server. Sign in directly at <a className="underline" href="https://muse.ai/">Muse AI</a>. Signing in there does not connect your account to 9Router. <a className="underline" href="/dashboard/media-providers/image/muse-web/">Image settings</a> · <a className="underline" href="/dashboard/media-providers/video/muse-web/">Video settings</a>.</p>
                    ) : <WebLoginButton providerId={providerId} onConnected={fetchConnections} />''')
# Claude reset grants: the Fable launch grant clears only seven_day_overage_included, a full reset clears
# seven_day too. Upstream labels both "weekly", so users read a Fable-only reset as a full reset.
PL = f"{D}/usage/components/ProviderLimits/index.js"
sub(PL, '  seven_day_overage_included: "weekly",\n', '  seven_day_overage_included: "Fable weekly",\n')
sub(PL, '''  const names = [...new Set((clears || []).map((c) => CLAUDE_RESET_LIMIT_NAMES[c]).filter(Boolean))];
  return names.length ? `${names.join(" + ")} limits` : "limits";''', '''  const keys = clears || [];
  if (keys.includes("seven_day") && keys.includes("seven_day_overage_included")) return "ALL weekly limits (incl. Fable)";
  if (keys.length && keys.every((c) => c === "seven_day_overage_included")) return "Fable weekly limit ONLY (other limits unchanged)";
  const names = [...new Set(keys.map((c) => CLAUDE_RESET_LIMIT_NAMES[c]).filter(Boolean))];
  return names.length ? `${names.join(" + ")} limits` : "limits";''')
sub(PL, 'title={resetConfirmState?.connection?.provider === "claude" ? "Reset Claude limits?" : "Reset Codex limit?"}',
    'title={resetConfirmState?.connection?.provider === "claude" ? `Reset Claude: ${formatClaudeResetClears(quotaData[resetConfirmState.connection.id]?.raw?.resetCredits?.clears)}?` : "Reset Codex limit?"}')
