// Static export: dynamic routes are prerendered once with "_" placeholders,
// so derive params from the real URL instead.
import * as real from "next/dist/client/components/navigation";
export * from "next/dist/client/components/navigation";
const ROUTES = [
  ["/dashboard/media-providers/combo/", ["id"]],
  ["/dashboard/media-providers/", ["kind", "id"]],
  ["/dashboard/providers/", ["id"]],
  ["/dashboard/cli-tools/", ["toolId"]],
];
export function useParams() {
  const p = real.useParams();
  const path = real.usePathname() || "";
  for (const [prefix, keys] of ROUTES) {
    if (!path.startsWith(prefix)) continue;
    const parts = path.slice(prefix.length).split("/").filter(Boolean).map(decodeURIComponent);
    const out = { ...p };
    keys.forEach((k, i) => { if (parts[i] !== undefined) out[k] = parts[i]; });
    return out;
  }
  return p;
}
