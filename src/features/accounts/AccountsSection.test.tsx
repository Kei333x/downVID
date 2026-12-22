import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account } from "@/bindings";
import { AccountsSection } from "./AccountsSection";
import { useLoginRequest, useLoginWindow } from "./store";

const mocks = vi.hoisted(() => ({
  openLoginWindow: vi.fn(),
  saveLogin: vi.fn(),
  cancelLogin: vi.fn(),
  listAccounts: vi.fn(),
  removeAccount: vi.fn(),
}));

vi.mock("@/bindings", () => ({ commands: mocks, events: {} }));

const YT: Account = {
  domain: "youtube.com",
  cookieCount: 12,
  savedAt: Date.now() - 3 * 86_400_000,
};
const ok = <T,>(data: T) => ({ status: "ok" as const, data });

function renderSection() {
  const client = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={client}>
      <AccountsSection />
    </QueryClientProvider>,
  );
}

beforeEach(() => {
  for (const fn of Object.values(mocks)) fn.mockReset();
  mocks.listAccounts.mockResolvedValue(ok([YT]));
  mocks.openLoginWindow.mockResolvedValue(ok(null));
  mocks.cancelLogin.mockResolvedValue(ok(null));
  useLoginRequest.getState().clear();
  useLoginWindow.setState({ pendingDomain: null });
});

afterEach(cleanup);

describe("AccountsSection", () => {
  it("lists the accounts with cookies and date", async () => {
    renderSection();
    expect(await screen.findByText("youtube.com")).toBeTruthy();
    expect(screen.getByText(/12 cookies · saved 3 days ago/)).toBeTruthy();
  });

  it("shows the empty state", async () => {
    mocks.listAccounts.mockResolvedValue(ok([]));
    renderSection();
    expect(await screen.findByText("No saved accounts.")).toBeTruthy();
  });

  it("deletes only after confirmation", async () => {
    mocks.removeAccount.mockResolvedValue(ok(null));
    renderSection();
    fireEvent.click(await screen.findByRole("button", { name: "Delete the account youtube.com" }));
    await act(async () => {});
    expect(mocks.removeAccount).not.toHaveBeenCalled();
    mocks.listAccounts.mockResolvedValue(ok([]));
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(mocks.removeAccount).toHaveBeenCalledWith("youtube.com"));
    expect(await screen.findByText("No saved accounts.")).toBeTruthy();
  });

  it("canceling the confirmation deletes nothing", async () => {
    renderSection();
    fireEvent.click(await screen.findByRole("button", { name: "Delete the account youtube.com" }));
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await act(async () => {});
    expect(mocks.removeAccount).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Delete the account youtube.com" })).toBeTruthy();
  });

  it("normalizes the site before opening the sign-in window", async () => {
    renderSection();
    fireEvent.change(await screen.findByLabelText("Add account"), {
      target: { value: "www.vimeo.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    await waitFor(() =>
      expect(mocks.openLoginWindow).toHaveBeenCalledWith("https://www.vimeo.com/"),
    );
    expect(
      await screen.findByText(/Sign in using the window that opened \(vimeo\.com\)/),
    ).toBeTruthy();
  });

  it("the shortcuts fill in the field", async () => {
    renderSection();
    fireEvent.click(await screen.findByRole("button", { name: "Twitch" }));
    expect((screen.getByLabelText("Add account") as HTMLInputElement).value).toBe("twitch.tv");
  });

  it("rejects an invalid site without calling the backend", async () => {
    renderSection();
    fireEvent.change(await screen.findByLabelText("Add account"), {
      target: { value: "not valid" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    expect(await screen.findByText(/Enter a valid site/)).toBeTruthy();
    await act(async () => {});
    expect(mocks.openLoginWindow).not.toHaveBeenCalled();
  });

  it("open, I've signed in, updated list", async () => {
    const vimeo: Account = { domain: "vimeo.com", cookieCount: 4, savedAt: Date.now() };
    mocks.saveLogin.mockResolvedValue(ok(vimeo));
    renderSection();
    fireEvent.change(await screen.findByLabelText("Add account"), {
      target: { value: "vimeo.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    const done = await screen.findByRole("button", { name: "I've signed in" });
    mocks.listAccounts.mockResolvedValue(ok([YT, vimeo]));
    fireEvent.click(done);
    expect(await screen.findByText("Sign-in saved for vimeo.com")).toBeTruthy();
    expect(await screen.findByText(/4 cookie/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "I've signed in" })).toBeNull();
  });

  it("while saving the buttons are disabled", async () => {
    let resolve: (v: unknown) => void = () => {};
    mocks.saveLogin.mockReturnValue(
      new Promise((r) => {
        resolve = r;
      }),
    );
    renderSection();
    fireEvent.change(await screen.findByLabelText("Add account"), {
      target: { value: "vimeo.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    fireEvent.click(await screen.findByRole("button", { name: "I've signed in" }));
    await waitFor(() =>
      expect(
        (screen.getByRole("button", { name: "I've signed in" }) as HTMLButtonElement).disabled,
      ).toBe(true),
    );
    expect((screen.getByRole("button", { name: "Cancel" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
    expect(screen.getByText("Saving…")).toBeTruthy();
    await act(async () => {
      resolve(ok({ domain: "vimeo.com", cookieCount: 1, savedAt: 1 }));
    });
  });

  it("if saveLogin fails the panel stays open and it can be retried", async () => {
    mocks.saveLogin.mockResolvedValueOnce({
      status: "error",
      error: { code: "loginRequired", message: "Sign-in not completed.", detail: null },
    });
    renderSection();
    fireEvent.change(await screen.findByLabelText("Add account"), {
      target: { value: "vimeo.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    fireEvent.click(await screen.findByRole("button", { name: "I've signed in" }));
    expect(await screen.findByText("Sign-in not completed.")).toBeTruthy();
    const retry = screen.getByRole("button", { name: "I've signed in" }) as HTMLButtonElement;
    expect(retry.disabled).toBe(false);
    mocks.saveLogin.mockResolvedValueOnce(
      ok({ domain: "vimeo.com", cookieCount: 2, savedAt: Date.now() }),
    );
    fireEvent.click(retry);
    expect(await screen.findByText("Sign-in saved for vimeo.com")).toBeTruthy();
  });

  it("window closed manually: the panel returns to its initial state with a message", async () => {
    mocks.saveLogin.mockResolvedValueOnce({
      status: "error",
      error: { code: "unknown", message: "No login window is open.", detail: null },
    });
    renderSection();
    fireEvent.change(await screen.findByLabelText("Add account"), {
      target: { value: "vimeo.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    fireEvent.click(await screen.findByRole("button", { name: "I've signed in" }));
    expect(await screen.findByText("The sign-in window was closed")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "I've signed in" })).toBeNull();
    expect(screen.getByRole("button", { name: "Add" })).toBeTruthy();
  });

  it("Cancel closes the panel without saving", async () => {
    renderSection();
    fireEvent.change(await screen.findByLabelText("Add account"), {
      target: { value: "vimeo.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    await screen.findByRole("button", { name: "I've signed in" });
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(mocks.cancelLogin).toHaveBeenCalled());
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "I've signed in" })).toBeNull(),
    );
    await act(async () => {});
    expect(mocks.saveLogin).not.toHaveBeenCalled();
  });

  it("a request from the Downloads list fills in the site and opens the sign-in", async () => {
    act(() => useLoginRequest.getState().request("instagram.com"));
    renderSection();
    await waitFor(() =>
      expect(mocks.openLoginWindow).toHaveBeenCalledWith("https://instagram.com/"),
    );
    expect(await screen.findByText(/\(instagram\.com\)/)).toBeTruthy();
    expect(useLoginRequest.getState().site).toBeNull();
  });
});

describe("AccountsSection: leaving while the sign-in window is open", () => {
  async function openVimeo() {
    const view = renderSection();
    fireEvent.change(await screen.findByLabelText("Add account"), {
      target: { value: "vimeo.com" },
    });
    fireEvent.click(screen.getByRole("button", { name: "Add" }));
    return view;
  }

  it("the confirmation is there again on return", async () => {
    const view = await openVimeo();
    await screen.findByRole("button", { name: "I've signed in" });
    view.unmount();
    renderSection();
    expect(await screen.findByRole("button", { name: "I've signed in" })).toBeTruthy();
  });

  it("also when the window opens after leaving", async () => {
    let opened: (value: unknown) => void = () => {};
    mocks.openLoginWindow.mockReturnValue(new Promise((r) => (opened = r)));
    const view = await openVimeo();
    await waitFor(() => expect(mocks.openLoginWindow).toHaveBeenCalled());
    view.unmount();
    await act(async () => opened(ok(null)));
    renderSection();
    expect(await screen.findByRole("button", { name: "I've signed in" })).toBeTruthy();
  });
});

describe("AccountsSection: focus while deleting", () => {
  const trigger = () => screen.getByRole("button", { name: "Delete the account youtube.com" });

  async function ask() {
    renderSection();
    const button = await screen.findByRole("button", { name: "Delete the account youtube.com" });
    button.focus();
    fireEvent.click(button);
  }

  it("goes to the confirmation and back on cancel", async () => {
    await ask();
    expect(document.activeElement).toBe(screen.getByRole("button", { name: "Delete" }));
    fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
    expect(document.activeElement).toBe(trigger());
  });

  it("goes to the add field once the account is gone", async () => {
    mocks.removeAccount.mockResolvedValue(ok(null));
    await ask();
    mocks.listAccounts.mockResolvedValue(ok([]));
    fireEvent.click(screen.getByRole("button", { name: "Delete" }));
    await screen.findByText("No saved accounts.");
    await waitFor(() => expect(document.activeElement).toBe(screen.getByLabelText("Add account")));
  });
});
