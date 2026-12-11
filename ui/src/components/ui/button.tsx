import * as React from "react";
import { cva, type VariantProps } from "class-variance-authority";
import { Loader2 } from "lucide-react";
import { cn } from "@/lib/utils";

const buttonVariants = cva(
  "inline-flex items-center justify-center gap-2 whitespace-nowrap rounded-sp-md text-sm font-medium transition-colors duration-150 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 focus-visible:ring-offset-background disabled:pointer-events-none disabled:opacity-50 [&_svg]:size-4 [&_svg]:shrink-0",
  {
    variants: {
      variant: {
        default: "bg-sp-accent-fill text-white shadow-xs hover:opacity-90",
        secondary: "bg-secondary text-secondary-foreground hover:bg-secondary/80",
        outline:
          "border border-sp-line bg-sp-surface text-sp-text shadow-xs hover:bg-sp-hover",
        ghost: "hover:bg-sp-hover hover:text-sp-text",
        destructive:
          "bg-destructive text-destructive-foreground shadow-xs hover:bg-destructive/90",
      },
      size: {
        default: "h-9 px-3.5 py-2",
        sm: "h-8 rounded-sp-sm px-3 text-xs",
        lg: "h-10 rounded-sp-md px-5",
        icon: "h-9 w-9",
      },
    },
    defaultVariants: { variant: "default", size: "default" },
  },
);

export interface StableButtonLabelProps {
  active: boolean;
  activeLabel: React.ReactNode;
  idleLabel: React.ReactNode;
  className?: string;
}

/**
 * 单格 inline-grid 标签叠层：同时渲染候选状态文本，保持按钮宽度稳定不跳动。
 */
export function StableButtonLabel({
  active,
  activeLabel,
  idleLabel,
  className,
}: StableButtonLabelProps) {
  return (
    <span className={cn("inline-grid items-center justify-items-center", className)}>
      <span
        aria-hidden={active ? undefined : true}
        className={cn("[grid-area:1/1] whitespace-nowrap", !active && "invisible select-none")}
      >
        {activeLabel}
      </span>
      <span
        aria-hidden={active ? true : undefined}
        className={cn("[grid-area:1/1] whitespace-nowrap", active && "invisible select-none")}
      >
        {idleLabel}
      </span>
    </span>
  );
}

export interface ButtonProps
  extends React.ButtonHTMLAttributes<HTMLButtonElement>,
    VariantProps<typeof buttonVariants> {
  loading?: boolean;
  loadingLabel?: React.ReactNode;
}

export const Button = React.forwardRef<HTMLButtonElement, ButtonProps>(
  ({ className, variant, size, loading, loadingLabel, disabled, children, ...props }, ref) => (
    <button
      ref={ref}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      className={cn(buttonVariants({ variant, size, className }))}
      {...props}
    >
      {loading !== undefined ? (
        <span className="inline-grid items-center justify-items-center">
          <span
            aria-hidden={loading || undefined}
            className={cn(
              "[grid-area:1/1] inline-flex items-center justify-center gap-2",
              loading && "invisible select-none",
            )}
          >
            {children}
          </span>
          {loadingLabel !== undefined ? (
            <span
              aria-hidden={!loading || undefined}
              className={cn(
                "[grid-area:1/1] inline-flex items-center justify-center gap-1.5",
                !loading && "invisible select-none",
              )}
            >
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
              <span>{loadingLabel}</span>
            </span>
          ) : loading ? (
            <span className="[grid-area:1/1] inline-flex items-center justify-center">
              <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" />
            </span>
          ) : null}
        </span>
      ) : (
        children
      )}
    </button>
  ),
);
Button.displayName = "Button";

export { buttonVariants };
