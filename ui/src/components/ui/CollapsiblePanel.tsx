import React, { useEffect, useState } from "react";
import { cn } from "@/lib/utils";

function isInstantCollapseEnvironment(): boolean {
  if (typeof window === "undefined") return true;
  if (typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent)) {
    return true;
  }
  if (typeof window.matchMedia === "function") {
    try {
      return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    } catch {
      return false;
    }
  }
  return false;
}

export interface CollapsiblePanelProps {
  open: boolean;
  children: React.ReactNode;
  className?: string;
  innerClassName?: string;
  duration?: "fast" | "base";
  "data-testid"?: string;
}

/**
 * 共享平滑折叠容器：基于 `grid-template-rows: 0fr -> 1fr` 与 `--sp-dur-base` / `--sp-ease` 过渡，
 * 在 `prefers-reduced-motion: reduce` 与 jsdom 环境下即时展开/卸载，避免正文垂直跳动或测试残留。
 */
export function CollapsiblePanel({
  open,
  children,
  className,
  innerClassName,
  duration = "base",
  "data-testid": dataTestId,
}: CollapsiblePanelProps) {
  const instant = isInstantCollapseEnvironment();
  const [mounted, setMounted] = useState(open);
  const [visualOpen, setVisualOpen] = useState(open);

  useEffect(() => {
    if (instant) {
      setMounted(open);
      setVisualOpen(open);
      return;
    }
    if (open) {
      setMounted(true);
      let raf1: number | null = null;
      let raf2: number | null = null;
      if (typeof requestAnimationFrame === "function") {
        raf1 = requestAnimationFrame(() => {
          raf2 = requestAnimationFrame(() => setVisualOpen(true));
        });
      } else {
        setVisualOpen(true);
      }
      return () => {
        if (raf1 !== null && typeof cancelAnimationFrame === "function") {
          cancelAnimationFrame(raf1);
        }
        if (raf2 !== null && typeof cancelAnimationFrame === "function") {
          cancelAnimationFrame(raf2);
        }
      };
    }
    setVisualOpen(false);
    const timeoutMs = duration === "fast" ? 180 : 240;
    const timer = setTimeout(() => {
      setMounted(false);
    }, timeoutMs);
    return () => clearTimeout(timer);
  }, [open, instant, duration]);

  if (!mounted) {
    return null;
  }

  if (instant) {
    return (
      <div
        data-testid={dataTestId}
        data-open={open ? "true" : "false"}
        className={className}
      >
        {children}
      </div>
    );
  }

  return (
    <div
      data-testid={dataTestId}
      data-open={visualOpen ? "true" : "false"}
      data-duration={duration}
      aria-hidden={!visualOpen || undefined}
      inert={!visualOpen ? true : undefined}
      onTransitionEnd={(e) => {
        if (e.target === e.currentTarget && e.propertyName === "grid-template-rows" && !open) {
          setMounted(false);
        }
      }}
      className={cn(
        "sp-collapsible-panel",
        !visualOpen && "pointer-events-none",
        className,
      )}
    >
      <div className={cn("sp-collapsible-panel-inner", innerClassName)}>{children}</div>
    </div>
  );
}
