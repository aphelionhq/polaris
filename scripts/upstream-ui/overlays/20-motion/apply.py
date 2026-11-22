import json

with open('package.json', encoding='utf-8') as f:
    package = json.load(f)
package['dependencies']['motion'] = '^12'
with open('package.json', 'w', encoding='utf-8') as f:
    json.dump(package, f, indent=2)
    f.write('\n')

# Adapted from https://beui.dev/components/motion/switch.
path = 'src/shared/components/Toggle.js'
sub(path, 'import { cn }', 'import { motion, useReducedMotion } from "motion/react";\nimport { useId } from "react";\nimport { cn }')
sub(path, '  const sizes = {', '  const reduceMotion = useReducedMotion();\n  const labelId = useId();\n  const descriptionId = useId();\n  const sizes = {')
sub(path, '    sm: { track: "w-8 h-4", thumb: "size-3", translate: "translate-x-4" },', '    sm: { track: "w-8 h-4", thumb: "size-3", x: 16 },')
sub(path, '    md: { track: "w-11 h-6", thumb: "size-5", translate: "translate-x-5" },', '    md: { track: "w-11 h-6", thumb: "size-5", x: 20 },')
sub(path, '    lg: { track: "w-14 h-7", thumb: "size-6", translate: "translate-x-7" },', '    lg: { track: "w-14 h-7", thumb: "size-6", x: 28 },')
sub(path, '        aria-checked={checked}', '        aria-checked={checked}\n        aria-labelledby={label ? labelId : undefined}\n        aria-describedby={description ? descriptionId : undefined}')
sub(path, '        <span\n          className={cn(\n            "pointer-events-none inline-block rounded-full bg-white shadow-sm",\n            "transform transition duration-200 ease-in-out",\n            checked ? sizes[size].translate : "translate-x-0.5",', '        <motion.span\n          initial={false}\n          animate={{ x: checked ? sizes[size].x : 2 }}\n          transition={reduceMotion ? { duration: 0 } : { type: "spring", stiffness: 800, damping: 80, mass: 4 }}\n          className={cn(\n            "pointer-events-none inline-block rounded-full bg-white shadow-sm",')
sub(path, '<span className="text-sm font-medium text-text-main">{label}</span>', '<span id={labelId} className="text-sm font-medium text-text-main">{label}</span>')
sub(path, '<span className="text-xs text-text-muted">{description}</span>', '<span id={descriptionId} className="text-xs text-text-muted">{description}</span>')

# The beUI segment indicator is scoped to each control, with transform-only feedback.
path = 'src/shared/components/SegmentedControl.js'
sub(path, 'import { cn }', 'import { motion, useReducedMotion } from "motion/react";\nimport { cn }')
sub(path, '  const sizes = {', '  const reduceMotion = useReducedMotion();\n  const sizes = {')
sub(path, '          onClick={() => onChange(option.value)}', '          type="button"\n          aria-pressed={value === option.value}\n          onClick={() => onChange(option.value)}')
sub(path, '"shrink-0 px-4 rounded-[8px] font-medium transition-all",', '"relative shrink-0 px-4 rounded-[8px] font-medium transition-colors focus-visible:outline-2 focus-visible:outline-brand-500",')
sub(path, '              ? "bg-surface text-text-main shadow-sm"', '              ? "text-text-main"')
sub(path, '          {option.icon && (', '          {value === option.value && (\n            <motion.span aria-hidden="true" initial={reduceMotion ? false : { opacity: 0, scale: 0.95 }} animate={{ opacity: 1, scale: 1 }} transition={reduceMotion ? { duration: 0 } : { type: "spring", stiffness: 360, damping: 32, mass: 0.6 }} className="absolute inset-0 rounded-[8px] bg-surface shadow-sm" />\n          )}\n          <span className="relative">\n          {option.icon && (')
sub(path, '          {option.label}\n        </button>', '          {option.label}\n          </span>\n        </button>')

# Adapted from https://beui.dev/components/motion/animated-badge.
path = 'src/shared/components/Badge.js'
sub(path, 'import { cn }', 'import { motion, useReducedMotion } from "motion/react";\nimport { cn }')
sub(path, '  return (\n    <span', '  const reduceMotion = useReducedMotion();\n  return (\n    <span')
sub(path, '    <span\n      className={cn(', '    <motion.span\n      key={variant}\n      initial={reduceMotion ? false : { opacity: 0.85, scale: 0.98 }}\n      animate={{ opacity: 1, scale: 1 }}\n      transition={reduceMotion ? { duration: 0 } : { duration: 0.18 }}\n      className={cn(')
sub(path, '    </span>\n  );', '    </motion.span>\n  );')
sub(path, '        <span\n          className={cn(\n            "size-1.5 rounded-full",', '        <motion.span\n          key={variant}\n          initial={reduceMotion ? false : { opacity: 0, scale: 0.7 }}\n          animate={{ opacity: 1, scale: 1 }}\n          transition={reduceMotion ? { duration: 0 } : { duration: 0.18 }}\n          aria-hidden="true"\n          className={cn(\n            "size-1.5 rounded-full",')

# Preserve the upstream formatting and static initial value for SSR/no-JS.
path = 'src/app/(dashboard)/dashboard/usage/components/OverviewCards.js'
sub(path, 'import Card from "@/shared/components/Card";', 'import Card from "@/shared/components/Card";\nimport AnimatedNumber from "@/shared/components/AnimatedNumber";')
for name in ('totalRequests', 'totalPromptTokens', 'totalCachedTokens', 'totalCompletionTokens'):
    sub(path, '{fmt(stats.' + name + ')}</span>', '<AnimatedNumber value={stats.' + name + '} format={(n) => fmt(Math.round(n))} /></span>')
sub(path, '~{fmtCost(stats.totalCost)}</span>', '<AnimatedNumber value={stats.totalCost} format={(n) => `~${fmtCost(n)}`} /></span>')
