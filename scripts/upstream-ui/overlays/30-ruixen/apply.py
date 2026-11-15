# Replace only the shared input surface, retaining the upstream wrapper and API.
path = "src/shared/components/Input.js"
sub(path, 'import { cn } from "@/shared/utils/cn";', 'import { cn } from "@/shared/utils/cn";\nimport RuixenInput from "@/shared/components/ruixen/RuixenInput";')
sub(path, '        <input\n', '        <RuixenInput\n')
sub(path, '''            "w-full py-2.5 px-3 text-sm text-text-main bg-surface-2 rounded-[14px]",
            "border border-transparent placeholder-text-muted/70",
            "focus:outline-none focus:ring-2 focus:ring-brand-500/30 focus:border-brand-500/40",
            "transition-all duration-150 ease-out disabled:opacity-50 disabled:cursor-not-allowed",
            // iOS zoom fix
            "text-[16px] sm:text-sm",
''', '')
