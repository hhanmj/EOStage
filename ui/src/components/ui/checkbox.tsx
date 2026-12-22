import * as React from "react";
import { Check } from "lucide-react";

import { cn } from "@/lib/utils";

export interface CheckboxProps extends Omit<React.InputHTMLAttributes<HTMLInputElement>, "type"> {
  boxClassName?: string;
}

/**
 * Canonical rounded-square checkbox matching CatalogResultRow / ManualWorkbench:
 * uses `--sp-accent-strong` fill + `--sp-accent-ink` checkmark so both light
 * and dark themes maintain crisp >= 7:1 checkmark contrast.
 */
export const Checkbox = React.forwardRef<HTMLInputElement, CheckboxProps>(
  ({ className, boxClassName, checked, disabled, ...props }, ref) => {
    const isChecked = Boolean(checked);
    return (
      <span className={cn("relative inline-flex shrink-0 items-center justify-center", className)}>
        <input
          ref={ref}
          type="checkbox"
          checked={checked}
          disabled={disabled}
          className="peer absolute inset-0 z-10 m-0 h-full w-full cursor-pointer opacity-0 disabled:cursor-not-allowed"
          {...props}
        />
        <span
          aria-hidden="true"
          data-checkbox-shape="rounded-square"
          className={cn(
            "inline-flex h-4 w-4 items-center justify-center rounded-[4px] transition-colors duration-fast ease-sp",
            "peer-focus-visible:ring-2 peer-focus-visible:ring-sp-accent peer-focus-visible:ring-offset-1",
            disabled
              ? "bg-sp-surface-muted ring-1 ring-sp-line text-sp-text-disabled opacity-60"
              : isChecked
                ? "bg-sp-accent-strong text-sp-accent-ink"
                : "bg-sp-surface ring-1 ring-sp-line text-transparent group-hover:ring-sp-accent",
            boxClassName,
          )}
        >
          {isChecked && <Check className="h-3 w-3 stroke-[2.5]" />}
        </span>
      </span>
    );
  },
);
Checkbox.displayName = "Checkbox";
