import { cn } from "@/lib/cn";

/** Container for pills (filters, tabs): inset background and rounded corners. */
export const PILL_GROUP = "flex gap-1 rounded-xl bg-inset p-1";

/** A pill; the active one is the raised "tab". */
export function pillClass(selected: boolean): string {
  return cn(
    "inline-flex h-9 items-center justify-center rounded-[9px] px-3.5 text-sm",
    selected ? "bg-tab-active font-semibold text-fg shadow-sm" : "text-muted hover:text-fg",
  );
}
