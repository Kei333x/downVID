import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { SETTINGS_KEY } from "./api";
import { makeSettings } from "./fixtures";
import { RemoteImage } from "./RemoteImage";

vi.mock("@/bindings", () => ({ commands: { getSettings: vi.fn(() => new Promise(() => {})) } }));

afterEach(cleanup);

function show(settings?: ReturnType<typeof makeSettings>) {
  const client = new QueryClient();
  if (settings) client.setQueryData(SETTINGS_KEY, settings);
  const { container } = render(
    <QueryClientProvider client={client}>
      <RemoteImage src="https://img.example/t.jpg" className="c" fallback={<i>none</i>} />
    </QueryClientProvider>,
  );
  return container.querySelector("img");
}

describe("RemoteImage", () => {
  it("loads the image without a proxy, without telling the site where it is shown", () => {
    const image = show(makeSettings({ proxy: null }));
    expect(image?.getAttribute("src")).toBe("https://img.example/t.jpg");
    expect(image?.getAttribute("referrerpolicy")).toBe("no-referrer");
  });

  it("never connects directly when a proxy is set", () => {
    expect(show(makeSettings({ proxy: "socks5://127.0.0.1:9050" }))).toBeNull();
    expect(screen.getByText("none")).toBeTruthy();
  });

  it("waits for the settings before loading anything", () => {
    expect(show()).toBeNull();
  });
});
