import axe from "axe-core";

/**
 * axe rules that make no sense in jsdom: they need a real layout (contrast, scrollable
 * areas, target size) or they apply to the whole page rather than to a fragment.
 * Contrast is checked by hand.
 */
const NEEDS_LAYOUT = [
  "color-contrast",
  "color-contrast-enhanced",
  "scrollable-region-focusable",
  "target-size",
  "region",
  "landmark-one-main",
  "page-has-heading-one",
  "document-title",
  "html-has-lang",
];

export interface Violation {
  id: string;
  impact: string | null | undefined;
  nodes: string[];
}

/** `serious` and `critical` violations in the given subtree. */
export async function seriousViolations(root: Element = document.body): Promise<Violation[]> {
  const result = await axe.run(root, {
    rules: Object.fromEntries(NEEDS_LAYOUT.map((id) => [id, { enabled: false }])),
  });
  return result.violations
    .filter((v) => v.impact === "serious" || v.impact === "critical")
    .map((v) => ({ id: v.id, impact: v.impact, nodes: v.nodes.map((n) => n.html) }));
}

const TABBABLE =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), summary, [tabindex]:not([tabindex="-1"])';

/** Elements reachable with `Tab` in document order (positive tabindex excluded). */
export function tabbables(root: ParentNode = document.body): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(TABBABLE)).filter(
    (el) => el.getAttribute("tabindex") !== "-1" && !el.closest("[inert]"),
  );
}
