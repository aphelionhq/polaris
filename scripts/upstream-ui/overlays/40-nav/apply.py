# Overlay 40-nav: sidebar nav polish. Exec'd in the build copy with sub()/write()/os/re.
# CSS lives in src/app/nav-polish.css (copied from this overlay's src/).
SIDEBAR = "src/shared/components/Sidebar.js"

# 1. Remove the macOS traffic-light dots. "Built with Rust" + GitHub link stay.
sub(SIDEBAR, '''          <div className="w-3 h-3 rounded-full bg-[#FF5F56]" />
          <div className="w-3 h-3 rounded-full bg-[#FFBD2E]" />
          <div className="w-3 h-3 rounded-full bg-[#27C93F]" />

''', "")

# 2. Uniform 36px rows, quiet hover transition (class defined in nav-polish.css).
sub(SIDEBAR, "flex items-center gap-3 px-3 py-2 rounded-lg transition-all group", "nav-row flex items-center gap-3 px-3 rounded-lg transition-colors group")
sub(SIDEBAR, "flex items-center gap-3 px-4 py-2 rounded-lg transition-all group", "nav-row flex items-center gap-3 px-4 rounded-lg transition-colors group")

# 3. Active state: blue surface step + 2px left indicator (nav-active).
sub(SIDEBAR, '"bg-primary/10 text-primary"', '"nav-active"')

# 4. Icon column: fixed 18px box so labels align across rows.
sub(SIDEBAR, '"material-symbols-outlined text-[18px]"', '"material-symbols-outlined text-[18px] nav-icon"')

# 5. Import the overlay CSS into the root layout.
sub("src/app/layout.js", 'import "./globals.css";', 'import "./globals.css";\nimport "./nav-polish.css";')
