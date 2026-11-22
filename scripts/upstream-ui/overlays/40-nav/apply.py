# Overlay 40-nav: sidebar nav polish. Exec'd in the build copy with sub()/write()/os/re.
# CSS lives in src/app/nav-polish.css (copied from this overlay's src/).
SIDEBAR = "src/shared/components/Sidebar.js"

# 1. macOS traffic-light dots stay (upstream look, matches prod).

# 1b. Neutral icons like decolua: drop pro's per-item inline colors; icons follow row text,
#     active row is primary via .nav-active.
s = open(SIDEBAR).read()
s = s.replace("style={item.color ? { color: item.color } : undefined}", "")
s = s.replace('style={{ color: "#60A5FA" }}', "")
write(SIDEBAR, s)

# 2. Uniform 36px rows, quiet hover transition (class defined in nav-polish.css).
sub(SIDEBAR, "flex items-center gap-3 px-3 py-2 rounded-lg transition-all group", "nav-row flex items-center gap-3 px-3 rounded-lg transition-colors group")
sub(SIDEBAR, "flex items-center gap-3 px-4 py-2 rounded-lg transition-all group", "nav-row flex items-center gap-3 px-4 rounded-lg transition-colors group")

# 3. Active state: blue surface step + 2px left indicator (nav-active).
sub(SIDEBAR, '"bg-primary/10 text-primary"', '"nav-active"')

# 4. Icon column: fixed 18px box so labels align across rows.
sub(SIDEBAR, '"material-symbols-outlined text-[18px]"', '"material-symbols-outlined text-[18px] nav-icon"')

# 5. Import the overlay CSS into the root layout.
sub("src/app/layout.js", 'import "./globals.css";', 'import "./globals.css";\nimport "./nav-polish.css";')
