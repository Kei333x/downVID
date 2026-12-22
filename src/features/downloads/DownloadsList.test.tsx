import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { DownloadsList } from "./DownloadsList";
import { makeRow } from "./fixtures";

vi.mock("@/bindings", () => ({ commands: {}, events: {} }));

beforeAll(() => {
  // jsdom has no layout: the virtualizer needs a fake visible window.
  Object.defineProperty(HTMLElement.prototype, "clientHeight", { configurable: true, value: 600 });
  Object.defineProperty(HTMLElement.prototype, "clientWidth", { configurable: true, value: 800 });
  Object.defineProperty(HTMLElement.prototype, "offsetHeight", { configurable: true, value: 600 });
  Object.defineProperty(HTMLElement.prototype, "offsetWidth", { configurable: true, value: 800 });
});

afterEach(cleanup);

describe("DownloadsList: selection announcement", () => {
  it("updates only when the selection changes, not when the rows change", () => {
    const a = makeRow({ id: "a", title: "One" });
    const b = makeRow({ id: "b", title: "Two" });
    const props = { hasMore: false, onLoadMore: vi.fn(), onSelect: vi.fn(), onAction: vi.fn() };
    const { rerender } = render(<DownloadsList rows={[a, b]} selectedId="b" {...props} />);
    expect(screen.getByRole("status").textContent).toBe("Selected: Two, 2 of 2");
    const c = makeRow({ id: "c", title: "Three" });
    rerender(<DownloadsList rows={[c, a, b]} selectedId="b" {...props} />);
    expect(screen.getByRole("status").textContent).toBe("Selected: Two, 2 of 2");
    rerender(<DownloadsList rows={[c, a, b]} selectedId="c" {...props} />);
    expect(screen.getByRole("status").textContent).toBe("Selected: Three, 1 of 3");
  });
});

describe("DownloadsList: focus", () => {
  it("if the focused row is removed, the focus moves to the list", () => {
    const a = makeRow({ id: "a", title: "One", status: "done" });
    const b = makeRow({ id: "b", title: "Two", status: "done" });
    const props = {
      selectedId: null,
      hasMore: false,
      onLoadMore: vi.fn(),
      onSelect: vi.fn(),
      onAction: vi.fn(),
    };
    const { rerender } = render(<DownloadsList rows={[a, b]} {...props} />);
    screen.getByRole("button", { name: "Remove: One" }).focus();
    rerender(<DownloadsList rows={[b]} {...props} />);
    expect(document.activeElement).toBe(screen.getByRole("list"));
  });
});

describe("DownloadsList: row height", () => {
  it("places each row after the measured height of the previous one", () => {
    Object.defineProperty(HTMLElement.prototype, "offsetHeight", {
      configurable: true,
      get(this: HTMLElement) {
        return this.hasAttribute("data-index") ? 200 : 600;
      },
    });
    const rows = [makeRow({ id: "a", title: "One" }), makeRow({ id: "b", title: "Two" })];
    const { container } = render(
      <DownloadsList
        rows={rows}
        selectedId={null}
        hasMore={false}
        onLoadMore={vi.fn()}
        onSelect={vi.fn()}
        onAction={vi.fn()}
      />,
    );
    const second = container.querySelectorAll('[role="listitem"]')[1]?.parentElement;
    expect(second?.style.transform).toBe("translateY(200px)");
    expect(second?.style.height).toBe("");
  });
});
