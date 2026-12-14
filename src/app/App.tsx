import { useEffect, useRef, useState } from "react";
import { useSidecarUpdateEvents } from "@/features/components/api";
import { useClipboardUrlEvents, useDownloadEvents } from "@/features/downloads/api";
import { DownloadsPage } from "@/features/downloads/DownloadsPage";
import { NoticeBanner } from "@/features/downloads/NoticeBanner";
import { useAnalyzeTarget } from "@/features/downloads/store";
import { Toaster } from "@/features/downloads/Toaster";
import { useApplyAppearance } from "@/features/settings/appearance";
import { SettingsPage } from "@/features/settings/SettingsPage";
import { useSubscriptionEvents } from "@/features/subscriptions/api";
import { SubscriptionsPage } from "@/features/subscriptions/SubscriptionsPage";

type Page = "downloads" | "settings" | "subscriptions";

export function App() {
  useDownloadEvents();
  useClipboardUrlEvents();
  useSubscriptionEvents();
  useSidecarUpdateEvents();
  useApplyAppearance();
  const [page, setPage] = useState<Page>("downloads");
  const setAnalyzeUrl = useAnalyzeTarget((s) => s.setUrl);

  // On page change the focus moves to the new view's title (so the screen reader announces it);
  // when going back, to the Downloads button the user came from.
  const returnTo = useRef<Page | null>(null);
  const shownPage = useRef(page);
  useEffect(() => {
    if (shownPage.current === page) return;
    shownPage.current = page;
    const origin = returnTo.current;
    returnTo.current = null;
    const target =
      (origin && document.querySelector<HTMLElement>(`[data-nav="${origin}"]`)) ||
      document.querySelector<HTMLElement>("main h1");
    target?.focus();
  }, [page]);

  const open = (next: Page) => {
    returnTo.current = null;
    setPage(next);
  };
  const back = () => {
    returnTo.current = page;
    setPage("downloads");
  };

  return (
    <>
      {page === "settings" ? (
        <SettingsPage onBack={back} />
      ) : page === "subscriptions" ? (
        <SubscriptionsPage onBack={back} />
      ) : (
        <DownloadsPage
          onOpenSettings={() => open("settings")}
          onOpenSubscriptions={() => open("subscriptions")}
        />
      )}
      <NoticeBanner />
      <Toaster
        onAnalyze={(url) => {
          open("downloads");
          setAnalyzeUrl(url);
        }}
      />
    </>
  );
}
