import { type ReactNode, useId } from "react";
import type { SettingsError } from "@/bindings";

export const CONTROL =
  "min-h-10 rounded-ctl border border-line-strong bg-control px-3 text-sm text-fg aria-[invalid=true]:border-danger";

/** Errors concerning a field (or one of its sub-fields: `smartRequest.maxHeight`). */
export function errorsFor(errors: SettingsError[], name: string): SettingsError[] {
  return errors.filter(
    (e) => e.field === name || e.field.startsWith(`${name}.`) || e.field.startsWith(`${name}[`),
  );
}

export interface ControlProps {
  id: string;
  "aria-invalid": boolean;
  "aria-describedby": string | undefined;
}

interface FieldProps {
  label: string;
  errors: SettingsError[];
  hint?: string;
  children: (props: ControlProps) => ReactNode;
}

/** Field with label, hint and error messages next to the control. */
export function Field({ label, errors, hint, children }: FieldProps) {
  const id = useId();
  const messageId = `${id}-msg`;
  const hintId = `${id}-hint`;
  const describedBy =
    [hint ? hintId : null, errors.length > 0 ? messageId : null].filter(Boolean).join(" ") ||
    undefined;
  return (
    <div className="flex flex-col gap-1">
      <label htmlFor={id} className="text-sm font-medium">
        {label}
      </label>
      {children({ id, "aria-invalid": errors.length > 0, "aria-describedby": describedBy })}
      {hint ? (
        <p id={hintId} className="text-xs text-muted">
          {hint}
        </p>
      ) : null}
      {errors.length > 0 ? (
        <div id={messageId} role="alert" className="text-xs text-danger">
          {errors.map((e) => (
            <p key={`${e.field}:${e.message}`}>{e.message}</p>
          ))}
        </div>
      ) : null}
    </div>
  );
}

interface CheckProps {
  label: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  errors?: SettingsError[];
}

export function Check({ label, checked, onChange, errors = [] }: CheckProps) {
  const id = useId();
  const messageId = `${id}-msg`;
  return (
    <div className="flex flex-col gap-1">
      <label htmlFor={id} className="flex items-center gap-2 text-sm">
        <input
          id={id}
          type="checkbox"
          checked={checked}
          aria-invalid={errors.length > 0}
          aria-describedby={errors.length > 0 ? messageId : undefined}
          onChange={(e) => onChange(e.target.checked)}
        />
        {label}
      </label>
      {errors.length > 0 ? (
        <div id={messageId} role="alert" className="text-xs text-danger">
          {errors.map((e) => (
            <p key={`${e.field}:${e.message}`}>{e.message}</p>
          ))}
        </div>
      ) : null}
    </div>
  );
}

export function Section({ title, children }: { title: string; children: ReactNode }) {
  const id = useId();
  return (
    <section
      aria-labelledby={id}
      className="flex flex-col gap-3 rounded-card border border-line bg-surface p-5"
    >
      <h2 id={id} className="text-base font-semibold">
        {title}
      </h2>
      {children}
    </section>
  );
}
