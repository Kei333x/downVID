import type { KeyboardEvent } from "react";
import { cn } from "@/lib/cn";
import { PILL_GROUP, pillClass } from "./pill";

export interface TabItem<T extends string> {
  value: T;
  label: string;
}

interface TabListProps<T extends string> {
  tabs: TabItem<T>[];
  value: T;
  onChange: (value: T) => void;
  /** Accessible name of the tab set. */
  label: string;
  /** Id prefix: pass the same one to `tabPanelProps` to link tab and panel. */
  baseId: string;
  className?: string;
}

/** Id (and ARIA attributes) of the active tab's panel. */
export function tabPanelProps(baseId: string, value: string) {
  return {
    role: "tabpanel" as const,
    id: `${baseId}-panel`,
    "aria-labelledby": `${baseId}-tab-${value}`,
  };
}

/** Next tab (wrapping) for a navigation key, or `null` if the key is irrelevant. */
export function nextTabIndex(key: string, current: number, count: number): number | null {
  if (count === 0) return null;
  switch (key) {
    case "ArrowRight":
      return (current + 1) % count;
    case "ArrowLeft":
      return (current - 1 + count) % count;
    case "Home":
      return 0;
    case "End":
      return count - 1;
    default:
      return null;
  }
}

/**
 * Tabs following the WAI-ARIA pattern: only one tab is reachable with `Tab`,
 * the left/right arrow keys (and `Home`/`End`) move the selection.
 */
export function TabList<T extends string>({
  tabs,
  value,
  onChange,
  label,
  baseId,
  className,
}: TabListProps<T>) {
  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    const current = tabs.findIndex((t) => t.value === value);
    const next = nextTabIndex(e.key, current, tabs.length);
    const target = next === null ? undefined : tabs[next];
    if (!target) return;
    e.preventDefault();
    onChange(target.value);
    document.getElementById(`${baseId}-tab-${target.value}`)?.focus();
  };

  return (
    <div
      role="tablist"
      aria-label={label}
      onKeyDown={onKeyDown}
      className={cn(PILL_GROUP, "w-fit", className)}
    >
      {tabs.map((tab) => {
        const selected = tab.value === value;
        return (
          <button
            type="button"
            key={tab.value}
            role="tab"
            id={`${baseId}-tab-${tab.value}`}
            aria-selected={selected}
            aria-controls={selected ? `${baseId}-panel` : undefined}
            tabIndex={selected ? 0 : -1}
            className={pillClass(selected)}
            onClick={() => onChange(tab.value)}
          >
            {tab.label}
          </button>
        );
      })}
    </div>
  );
}
