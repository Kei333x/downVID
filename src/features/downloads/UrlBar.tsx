import { type FormEvent, useState } from "react";
import { Button } from "@/components/ui/Button";
import { useTranslation } from "@/i18n";
import { isLikelyUrl } from "./url";

interface UrlBarProps {
  onSubmit: (url: string) => void;
  /** With Smart Mode the button downloads right away instead of opening the analysis. */
  smart?: boolean;
}

export function UrlBar({ onSubmit, smart = false }: UrlBarProps) {
  const { t } = useTranslation();
  const [value, setValue] = useState("");
  const valid = isLikelyUrl(value);

  const submit = (e: FormEvent) => {
    e.preventDefault();
    if (!valid) return;
    onSubmit(value.trim());
    setValue("");
  };

  return (
    <form onSubmit={submit} className="flex min-w-0 flex-[1_1_420px] gap-2">
      <input
        type="url"
        value={value}
        onChange={(e) => setValue(e.target.value)}
        placeholder={t("downloads.urlPlaceholder")}
        aria-label={t("downloads.urlLabel")}
        className="h-11 min-w-0 flex-1 rounded-ctl border border-line-strong bg-control px-3.5 text-[15px] text-fg"
      />
      <Button type="submit" variant="primary" size="lg" disabled={!valid}>
        {smart ? t("common.download") : t("common.analyze")}
      </Button>
    </form>
  );
}
