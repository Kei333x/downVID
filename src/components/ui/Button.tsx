import type { ButtonHTMLAttributes, Ref } from "react";
import { cn } from "@/lib/cn";

type Variant = "primary" | "secondary" | "ghost" | "danger";
type Size = "sm" | "md" | "lg" | "icon";

const VARIANTS: Record<Variant, string> = {
  primary: "bg-accent font-semibold text-on-accent hover:bg-accent-hover",
  secondary: "border border-line-strong bg-control text-fg-2 hover:bg-hover",
  ghost: "text-fg-2 hover:bg-hover",
  danger: "bg-danger font-semibold text-on-accent hover:opacity-90",
};

const SIZES: Record<Size, string> = {
  sm: "h-9 rounded-[9px] px-3",
  md: "h-10 rounded-ctl px-3.5",
  lg: "h-11 rounded-ctl px-5",
  icon: "h-11 w-11 shrink-0 rounded-ctl",
};

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  size?: Size;
  ref?: Ref<HTMLButtonElement>;
}

export function Button({
  variant = "secondary",
  size = "md",
  className,
  type = "button",
  ...props
}: ButtonProps) {
  return (
    <button
      type={type}
      className={cn(
        "inline-flex items-center justify-center gap-1.5 text-sm",
        "disabled:cursor-not-allowed disabled:opacity-50",
        SIZES[size],
        VARIANTS[variant],
        className,
      )}
      {...props}
    />
  );
}
