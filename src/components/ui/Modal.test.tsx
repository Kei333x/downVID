import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { useState } from "react";
import { afterEach, describe, expect, it } from "vitest";
import { Modal } from "./Modal";

afterEach(cleanup);

interface HostProps {
  restoreFocusTo?: () => HTMLElement | null;
}

/** Page with an opener that disappears from the DOM on confirm, like "Remove" on a row. */
function Host({ restoreFocusTo }: HostProps) {
  const [open, setOpen] = useState(false);
  const [removed, setRemoved] = useState(false);
  return (
    <main>
      <h1 tabIndex={-1}>Page</h1>
      <ul aria-label="List" tabIndex={0} />
      {removed ? null : (
        <button type="button" onClick={() => setOpen(true)}>
          Open
        </button>
      )}
      {open ? (
        <Modal title="Confirm" onClose={() => setOpen(false)} restoreFocusTo={restoreFocusTo}>
          <button type="button" onClick={() => setOpen(false)}>
            Cancel
          </button>
          <button
            type="button"
            onClick={() => {
              setRemoved(true);
              setOpen(false);
            }}
          >
            Confirm
          </button>
        </Modal>
      ) : null}
    </main>
  );
}

function openFromButton() {
  const opener = screen.getByRole("button", { name: "Open" });
  opener.focus();
  fireEvent.click(opener);
  return opener;
}

describe("Modal: focus on close", () => {
  it("returns to the element that opened it", () => {
    render(<Host />);
    const opener = openFromButton();
    fireEvent.click(screen.getByRole("button", { name: "Cancel", hidden: true }));
    expect(document.activeElement).toBe(opener);
  });

  it("if the opener is gone it uses the indicated fallback", () => {
    render(<Host restoreFocusTo={() => screen.getByRole("list", { name: "List" })} />);
    const opener = openFromButton();
    const confirm = screen.getByRole("button", { name: "Confirm", hidden: true });
    act(() => confirm.focus());
    fireEvent.click(confirm);
    expect(opener.isConnected).toBe(false);
    expect(document.activeElement).toBe(screen.getByRole("list", { name: "List" }));
  });

  it("without a fallback the focus goes to main, not body", () => {
    render(<Host />);
    openFromButton();
    fireEvent.click(screen.getByRole("button", { name: "Confirm", hidden: true }));
    expect(document.activeElement).toBe(document.querySelector("main"));
  });
});
