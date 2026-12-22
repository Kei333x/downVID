import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  act,
  cleanup,
  fireEvent,
  render,
  renderHook,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Subscription_Serialize } from "@/bindings";
import { useToast } from "../downloads/store";
import { useSubscriptionEvents } from "./api";
import { makeSubscription } from "./fixtures";
import { SubscriptionsPage } from "./SubscriptionsPage";
import { CHECK_TIMEOUT_MS, useChecking } from "./store";

const mocks = vi.hoisted(() => {
  const handlers: Array<(event: { payload: unknown }) => Promise<void> | void> = [];
  return {
    handlers,
    commands: {
      listSubscriptions: vi.fn(),
      addSubscription: vi.fn(),
      updateSubscription: vi.fn(),
      removeSubscription: vi.fn(),
      checkSubscriptionNow: vi.fn(),
      pickFolder: vi.fn(),
    },
    events: {
      subsChecked: {
        listen: vi.fn(async (cb: (event: { payload: unknown }) => Promise<void> | void) => {
          handlers.push(cb);
          return () => {};
        }),
      },
    },
  };
});

vi.mock("@/bindings", () => ({ commands: mocks.commands, events: mocks.events }));

const ok = <T,>(data: T) => ({ status: "ok" as const, data });

function wrapper(client: QueryClient) {
  return ({ children }: { children: ReactNode }) => (
    <QueryClientProvider client={client}>{children}</QueryClientProvider>
  );
}

function newClient() {
  return new QueryClient({ defaultOptions: { queries: { retry: false } } });
}

function Harness() {
  // As in the app, where `subs://checked` is listened to at the top.
  useSubscriptionEvents();
  return <SubscriptionsPage onBack={vi.fn()} />;
}

async function emitChecked(id: string, error: unknown = null) {
  await act(async () => {
    await mocks.handlers[0]?.({ payload: { checked: { id, newItems: 0, error } } });
  });
}

function renderPage(subs: Subscription_Serialize[]) {
  mocks.commands.listSubscriptions.mockResolvedValue(ok(subs));
  const Wrapper = wrapper(newClient());
  render(
    <Wrapper>
      <Harness />
    </Wrapper>,
  );
}

beforeEach(() => {
  for (const fn of Object.values(mocks.commands)) fn.mockReset();
  mocks.handlers.length = 0;
  useToast.setState({ toast: null });
  useChecking.getState().clear();
});
afterEach(cleanup);

describe("SubscriptionsPage", () => {
  it("shows title, quality, interval, last check and total queued", async () => {
    renderPage([makeSubscription()]);
    await screen.findByRole("heading", { name: "Test channel" });
    expect(screen.getByText(/1080p · MP4 · every 6 hours/)).toBeTruthy();
    expect(screen.getByText(/3 items queued in total/)).toBeTruthy();
    expect(screen.getByText("Last check: 5 min ago")).toBeTruthy();
  });

  it("without a title it uses the URL and shows the last check's error", async () => {
    renderPage([
      makeSubscription({
        title: null,
        lastCheckAt: null,
        lastError: { code: "network", message: "Network unavailable.", detail: "timeout" },
      }),
    ]);
    await screen.findByRole("heading", { name: "https://www.youtube.com/@channel" });
    expect(screen.getByText("Not checked yet")).toBeTruthy();
    expect(screen.getByText("Network unavailable.")).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("empty list: suggests adding one", async () => {
    renderPage([]);
    await screen.findByText("No subscriptions");
  });

  it("the switch saves the enabled subscription right away", async () => {
    const sub = makeSubscription();
    mocks.commands.updateSubscription.mockResolvedValue(ok({ ...sub, enabled: false }));
    renderPage([sub]);
    const toggle = await screen.findByRole("switch", { name: /Subscription enabled/ });
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(mocks.commands.updateSubscription).toHaveBeenCalledWith({ ...sub, enabled: false }),
    );
  });

  it("Check now calls the command with the id", async () => {
    const sub = makeSubscription();
    mocks.commands.checkSubscriptionNow.mockResolvedValue(ok(null));
    renderPage([sub]);
    fireEvent.click(await screen.findByRole("button", { name: /^Check now: / }));
    await waitFor(() => expect(mocks.commands.checkSubscriptionNow).toHaveBeenCalledWith(sub.id));
  });

  it("during a check 'Check now' is disabled on all rows", async () => {
    const first = makeSubscription({ id: "s1", title: "First" });
    const second = makeSubscription({ id: "s2", title: "Second" });
    let finish: (value: unknown) => void = () => {};
    mocks.commands.checkSubscriptionNow.mockReturnValue(new Promise((r) => (finish = r)));
    renderPage([first, second]);
    const buttons = await screen.findAllByRole("button", { name: /^Check now: / });
    fireEvent.click(buttons[0] as HTMLElement);
    await waitFor(() => expect(screen.getByRole("button", { name: /^Checking…: / })).toBeTruthy());
    const others = screen.getAllByRole("button", { name: /^Check now: / }) as HTMLButtonElement[];
    expect(others).toHaveLength(1);
    expect(others[0]?.disabled).toBe(true);
    fireEvent.click(others[0] as HTMLElement);
    expect(mocks.commands.checkSubscriptionNow).toHaveBeenCalledTimes(1);
    // The command only wakes the scheduler: the check ends with its event.
    await act(async () => finish(ok(null)));
    expect(screen.getByRole("button", { name: /^Checking…: / })).toBeTruthy();
    await emitChecked("s1");
    await waitFor(() =>
      expect(
        (screen.getAllByRole("button", { name: /^Check now: / }) as HTMLButtonElement[]).every(
          (b) => !b.disabled,
        ),
      ).toBe(true),
    );
  });

  it("after removal the focus moves to the page title, not to body", async () => {
    const sub = makeSubscription();
    mocks.commands.removeSubscription.mockResolvedValue(ok(null));
    renderPage([sub]);
    const opener = await screen.findByRole("button", { name: /^Remove: / });
    opener.focus();
    fireEvent.click(opener);
    const dialog = await screen.findByRole("dialog", { name: "Delete the subscription?" });
    const confirm = Array.from(dialog.querySelectorAll("button")).find(
      (b) => b.textContent === "Remove",
    );
    mocks.commands.listSubscriptions.mockResolvedValue(ok([]));
    if (confirm) fireEvent.click(confirm);
    await waitFor(() => expect(mocks.commands.removeSubscription).toHaveBeenCalledWith(sub.id));
    await waitFor(() => expect(screen.queryByRole("button", { name: /^Remove: / })).toBeNull());
    expect(document.activeElement).toBe(screen.getByRole("heading", { level: 1 }));
  });

  it("deletes only after confirmation", async () => {
    const sub = makeSubscription();
    mocks.commands.removeSubscription.mockResolvedValue(ok(null));
    renderPage([sub]);
    fireEvent.click(await screen.findByRole("button", { name: /^Remove: / }));
    await act(async () => {});
    expect(mocks.commands.removeSubscription).not.toHaveBeenCalled();
    const dialog = await screen.findByRole("dialog", { name: "Delete the subscription?" });
    const confirm = Array.from(dialog.querySelectorAll("button")).find(
      (b) => b.textContent === "Remove",
    );
    expect(confirm).toBeTruthy();
    if (confirm) fireEvent.click(confirm);
    await waitFor(() => expect(mocks.commands.removeSubscription).toHaveBeenCalledWith(sub.id));
  });

  it("add: sends the expected NewSubscription and disables the button during the check", async () => {
    let finish: (value: unknown) => void = () => {};
    mocks.commands.addSubscription.mockReturnValue(new Promise((resolve) => (finish = resolve)));
    renderPage([]);
    fireEvent.click(await screen.findByRole("button", { name: "Add subscription" }));
    fireEvent.change(await screen.findByLabelText("Channel or playlist link"), {
      target: { value: "https://www.youtube.com/@new" },
    });
    fireEvent.change(screen.getByLabelText("Subtitle languages (comma separated)"), {
      target: { value: "it" },
    });
    fireEvent.change(screen.getByLabelText("Check"), { target: { value: "60" } });
    fireEvent.change(screen.getByLabelText(/On the first check, also download/), {
      target: { value: "3" },
    });
    fireEvent.click(screen.getByLabelText("Skip Shorts"));
    fireEvent.click(screen.getByRole("button", { name: "Add" }));

    await waitFor(() => expect(mocks.commands.addSubscription).toHaveBeenCalledTimes(1));
    expect(mocks.commands.addSubscription).toHaveBeenCalledWith({
      url: "https://www.youtube.com/@new",
      request: {
        mode: "video",
        maxHeight: null,
        maxFps: null,
        codec: "any",
        hdr: false,
        container: "mp4",
      },
      subtitles: { languages: ["it"], automatic: false, mode: "file" },
      outputDir: null,
      checkEveryM: 60,
      downloadLatest: 3,
      skipShorts: true,
      skipLive: false,
    });
    const busy = (await screen.findByRole("button", { name: "Adding…" })) as HTMLButtonElement;
    expect(busy.disabled).toBe(true);
    expect(screen.getByRole("status").textContent).toContain("First check in progress");

    mocks.commands.listSubscriptions.mockResolvedValue(ok([makeSubscription()]));
    finish(ok(makeSubscription()));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("add without a link: does not call the backend", async () => {
    renderPage([]);
    fireEvent.click(await screen.findByRole("button", { name: "Add subscription" }));
    fireEvent.click(await screen.findByRole("button", { name: "Add" }));
    await screen.findByText("Enter a link.");
    await act(async () => {});
    expect(mocks.commands.addSubscription).not.toHaveBeenCalled();
  });

  it("edit: sends the subscription with the new values, without URL or 'latest N'", async () => {
    const sub = makeSubscription();
    mocks.commands.updateSubscription.mockResolvedValue(ok(sub));
    renderPage([sub]);
    fireEvent.click(await screen.findByRole("button", { name: /^Edit: / }));
    expect(screen.queryByLabelText("Channel or playlist link")).toBeNull();
    expect(screen.queryByLabelText(/On the first check, also download/)).toBeNull();
    fireEvent.change(await screen.findByLabelText("Check"), { target: { value: "1440" } });
    fireEvent.click(screen.getByLabelText("Skip live streams"));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(mocks.commands.updateSubscription).toHaveBeenCalledWith({
        ...sub,
        checkEveryM: 1440,
        skipLive: true,
      }),
    );
  });
});

describe("SubscriptionsPage: checking state", () => {
  const checking = () => screen.queryByRole("button", { name: /^Checking…: / });

  async function startCheck() {
    mocks.commands.checkSubscriptionNow.mockResolvedValue(ok(null));
    renderPage([makeSubscription()]);
    fireEvent.click(await screen.findByRole("button", { name: /^Check now: / }));
    await act(async () => {});
  }

  it("lasts until the event of that subscription", async () => {
    await startCheck();
    expect(checking()).toBeTruthy();
    await emitChecked("another");
    expect(checking()).toBeTruthy();
    await emitChecked(makeSubscription().id);
    expect(checking()).toBeNull();
  });

  it("ends when the command fails", async () => {
    mocks.commands.checkSubscriptionNow.mockResolvedValue({
      status: "error",
      error: { code: "unknown", message: "Not found.", detail: null },
    });
    renderPage([makeSubscription()]);
    fireEvent.click(await screen.findByRole("button", { name: /^Check now: / }));
    await screen.findByText("Not found.");
    expect(checking()).toBeNull();
  });

  it("ends when the subscription is removed", async () => {
    mocks.commands.removeSubscription.mockResolvedValue(ok(null));
    await startCheck();
    fireEvent.click(screen.getByRole("button", { name: /^Remove: / }));
    const dialog = await screen.findByRole("dialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(useChecking.getState().ids.size).toBe(0));
  });

  it("ends if no event arrives for a few minutes", () => {
    vi.useFakeTimers();
    useChecking.getState().start("s1");
    vi.advanceTimersByTime(CHECK_TIMEOUT_MS - 1);
    expect(useChecking.getState().ids.has("s1")).toBe(true);
    vi.advanceTimersByTime(1);
    expect(useChecking.getState().ids.has("s1")).toBe(false);
    vi.useRealTimers();
  });
});

describe("SubscriptionsPage: pending requests", () => {
  it("two quick clicks on the switch send one update", async () => {
    mocks.commands.updateSubscription.mockReturnValue(new Promise(() => {}));
    renderPage([makeSubscription()]);
    const toggle = await screen.findByRole("switch");
    fireEvent.click(toggle);
    await act(() => new Promise((r) => setTimeout(r, 10)));
    fireEvent.click(toggle);
    await act(() => new Promise((r) => setTimeout(r, 10)));
    expect(mocks.commands.updateSubscription).toHaveBeenCalledTimes(1);
    expect(toggle.getAttribute("aria-disabled")).toBe("true");
  });

  it("Esc keeps the dialog open while the subscription is being added", async () => {
    let finish: (value: unknown) => void = () => {};
    mocks.commands.addSubscription.mockReturnValue(new Promise((r) => (finish = r)));
    renderPage([]);
    fireEvent.click(await screen.findByRole("button", { name: "Add subscription" }));
    fireEvent.change(await screen.findByLabelText("Channel or playlist link"), {
      target: { value: "https://example.com/v" },
    });
    const submit = screen.getByRole("button", { name: "Add" });
    submit.focus();
    fireEvent.click(submit);
    const busy = await screen.findByRole("button", { name: "Adding…" });
    const dialog = screen.getByRole("dialog") as HTMLDialogElement;
    // The focused button is disabled: the focus must not end up outside the dialog.
    await waitFor(() => expect(document.activeElement).not.toBe(busy));
    expect(dialog.contains(document.activeElement)).toBe(true);
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(screen.queryByRole("dialog")).toBeTruthy();
    // A second Esc can close a <dialog> natively even if the first was cancelled.
    dialog.removeAttribute("open");
    fireEvent(dialog, new Event("close"));
    expect(dialog.hasAttribute("open")).toBe(true);
    await act(async () =>
      finish({
        status: "error",
        error: { code: "unsupported", message: "Not a channel.", detail: null },
      }),
    );
    expect(await screen.findByText("Not a channel.")).toBeTruthy();
  });

  it("the row buttons name their subscription", async () => {
    renderPage([makeSubscription()]);
    for (const name of ["Check now", "Edit", "Remove"]) {
      expect(await screen.findByRole("button", { name: `${name}: Test channel` })).toBeTruthy();
    }
  });
});

describe("useSubscriptionEvents", () => {
  it("re-reads the list again when a second check ends during the first read", async () => {
    let queued = 0;
    mocks.commands.listSubscriptions.mockImplementation(async () => {
      const snapshot = queued;
      await new Promise((r) => setTimeout(r, 40));
      return ok([makeSubscription({ queuedTotal: snapshot })]);
    });
    const client = newClient();
    renderHook(() => useSubscriptionEvents(), { wrapper: wrapper(client) });
    await waitFor(() => expect(mocks.handlers).toHaveLength(1));
    const send = (id: string) =>
      mocks.handlers[0]?.({ payload: { checked: { id, newItems: 0, error: null } } });
    queued = 1;
    send("a");
    await new Promise((r) => setTimeout(r, 10));
    queued = 2;
    send("b");
    await waitFor(() =>
      expect(
        client.getQueryData<Subscription_Serialize[]>(["subscriptions"])?.[0]?.queuedTotal,
      ).toBe(2),
    );
  });

  async function setup(list: Subscription_Serialize[]) {
    mocks.commands.listSubscriptions.mockResolvedValue(ok(list));
    renderHook(() => useSubscriptionEvents(), { wrapper: wrapper(newClient()) });
    await waitFor(() => expect(mocks.handlers).toHaveLength(1));
    return mocks.handlers[0];
  }

  it("with new items it re-reads the list and shows the notice", async () => {
    const sub = makeSubscription();
    const handler = await setup([sub]);
    await handler?.({ payload: { checked: { id: sub.id, newItems: 2, error: null } } });
    expect(mocks.commands.listSubscriptions).toHaveBeenCalledTimes(1);
    expect(useToast.getState().toast).toMatchObject({
      kind: "info",
      message: "2 new items from Test channel",
    });
  });

  it("without new items it only refreshes", async () => {
    const sub = makeSubscription();
    const handler = await setup([sub]);
    await handler?.({ payload: { checked: { id: sub.id, newItems: 0, error: null } } });
    expect(mocks.commands.listSubscriptions).toHaveBeenCalledTimes(1);
    expect(useToast.getState().toast).toBeNull();
  });
});
