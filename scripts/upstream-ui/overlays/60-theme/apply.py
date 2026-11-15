# Overlay 60-theme: light/dark like decolua/9router. Pro is dark-only; we restore the toggle.
# src/store/themeStore.js is decolua's store (light/dark/system, persisted under "theme").

# 1. Drop pro's forced-dark pre-paint script; the generic persisted-theme script above it stays.
sub("src/app/layout.js", "localStorage.removeItem('9rp-preset');document.documentElement.removeAttribute('data-preset');document.documentElement.classList.add('dark')", "localStorage.removeItem('9rp-preset');document.documentElement.removeAttribute('data-preset')")

# 2. Theme item in the header menu (decolua: icon light_mode/dark_mode, label "Theme").
M = "src/shared/components/HeaderMenu.js"
sub(M, 'import { cn } from "@/shared/utils/cn";', 'import { cn } from "@/shared/utils/cn";\nimport { useTheme } from "@/shared/hooks/useTheme";')
sub(M, '''              label="Change Log"
              onClick={() => { close(); setChangelogOpen(true); }}
            />
''', '''              label="Change Log"
              onClick={() => { close(); setChangelogOpen(true); }}
            />
            <ThemeMenuItem onDone={close} />
''')
s = open(M).read()
s += '''
function ThemeMenuItem({ onDone }) {
  const { toggleTheme, isDark } = useTheme();
  return (
    <MenuItem
      icon={isDark ? "light_mode" : "dark_mode"}
      label="Theme"
      onClick={() => { toggleTheme(); onDone(); }}
    />
  );
}
ThemeMenuItem.propTypes = { onDone: PropTypes.func };
'''
write(M, s)

# 3. Pro pins `.dark body { background: #121214 }`; follow the palette variable instead.
sub("src/app/globals.css", ".dark body {\n  background: #121214;\n}", ".dark body {\n  background: var(--color-bg);\n}")

# 4. No saved choice -> dark (what users had before); toggle persists light.
sub("src/shared/constants/config.js", 'defaultTheme: "system",', 'defaultTheme: "dark",')
sub("src/app/layout.js", "(JSON.parse(s).state||{}).theme:'system';t=t||'system';", "(JSON.parse(s).state||{}).theme:'dark';t=t||'dark';")
