"use client";

// Adapted from Ruixen UI's url-input: the bordered, focus-aware input surface.
// Favicon requests and sound are omitted to avoid leaking URLs and adding effects.
import { cn } from "@/shared/utils/cn";

export default function RuixenInput({ className, ...props }) {
  return (
    <input
      className={cn(
        "w-full min-w-0 rounded-xl border border-border-subtle bg-surface-2 px-3 py-2.5 text-[16px] text-text-main placeholder:text-text-muted/70 sm:text-sm",
        "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-blue-500 disabled:cursor-not-allowed disabled:opacity-50",
        className
      )}
      {...props}
    />
  );
}
