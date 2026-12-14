import { useState } from "react";
import type { DownloadRow_Serialize } from "@/bindings";
import { Button } from "@/components/ui/Button";
import { Modal } from "@/components/ui/Modal";
import { useTranslation } from "@/i18n";

interface RemoveDialogProps {
  row: DownloadRow_Serialize;
  onConfirm: (deleteFile: boolean) => void;
  onClose: () => void;
}

export function RemoveDialog({ row, onConfirm, onClose }: RemoveDialogProps) {
  const { t } = useTranslation();
  const [deleteFile, setDeleteFile] = useState(false);

  return (
    <Modal title={t("downloads.removeTitle")} onClose={onClose} className="w-[min(28rem,92vw)]">
      <p className="mb-3 text-sm">{row.title ?? row.url}</p>
      {row.status === "done" ? (
        <label className="mb-3 flex items-center gap-2 text-sm">
          <input
            type="checkbox"
            checked={deleteFile}
            onChange={(e) => setDeleteFile(e.target.checked)}
          />
          {t("downloads.deleteFile")}
        </label>
      ) : null}
      <div className="flex justify-end gap-2">
        <Button onClick={onClose}>{t("common.cancel")}</Button>
        <Button variant="danger" onClick={() => onConfirm(deleteFile)}>
          {t("common.remove")}
        </Button>
      </div>
    </Modal>
  );
}
