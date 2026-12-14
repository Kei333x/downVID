import { Button } from "@/components/ui/Button";
import { ErrorMessage } from "@/components/ui/ErrorMessage";
import { useTranslation } from "@/i18n";
import { useNotice } from "./store";

/**
 * Latest error of an action (Download from the toast, Pause, Open…), visible on any page:
 * mounted in `App`, not in `DownloadsPage`.
 */
export function NoticeBanner() {
  const { t } = useTranslation();
  const notice = useNotice((s) => s.error);
  const setNotice = useNotice((s) => s.setError);
  if (!notice) return null;
  return (
    <div className="fixed inset-x-0 top-4 z-40 mx-auto flex w-[min(40rem,92vw)] items-start gap-2 rounded-card bg-surface shadow-lg">
      <ErrorMessage message={notice.message} detail={notice.detail} className="flex-1" />
      <Button variant="ghost" onClick={() => setNotice(null)}>
        {t("common.close")}
      </Button>
    </div>
  );
}
