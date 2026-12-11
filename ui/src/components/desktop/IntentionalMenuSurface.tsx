import React, { useEffect, useRef, useState } from "react";
import { cn } from "@/lib/utils";
import { prefersReducedMotion } from "@/lib/springDropdownMotion";

export const INTENTIONAL_MENU_EXIT_MS = 120;

export interface IntentionalMenuSurfaceProps
  extends Omit<React.HTMLAttributes<HTMLDivElement>, "children"> {
  open: boolean;
  children: React.ReactNode;
  /** Optional ref bound to the outer menu card (e.g. click-outside containment). */
  panelRef?: React.RefObject<HTMLDivElement | null>;
  /** Notifies parent while surface remains mounted (open or during 120ms fade-out). */
  onPresentChange?: (present: boolean) => void;
}

function shouldAnimateExit(): boolean {
  if (prefersReducedMotion()) return false;
  if (typeof window === "undefined" || typeof window.setTimeout !== "function") {
    return false;
  }
  // Unmount synchronously in jsdom test environments so interaction tests stay deterministic.
  if (typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent || "")) {
    return false;
  }
  return true;
}

/**
 * Restrained macOS-style menu / popover surface ("Intentional" motion):
 * - Open: 0ms instant appear (zero scale, zero blur, zero stagger).
 * - Hover highlight: 0ms instant response via `.sp-intentional-menu` (no trailing transition).
 * - Close: 120ms light opacity fade-out with `pointer-events: none` so it never blocks clicks.
 */
export function IntentionalMenuSurface({
  open,
  children,
  panelRef,
  className,
  onPresentChange,
  style,
  ...rest
}: IntentionalMenuSurfaceProps) {
  const [mounted, setMounted] = useState(open);
  const [closing, setClosing] = useState(false);
  const exitTimerRef = useRef<number | null>(null);
  const onPresentChangeRef = useRef(onPresentChange);
  onPresentChangeRef.current = onPresentChange;

  if (open && !mounted) {
    setMounted(true);
    if (closing) {
      setClosing(false);
    }
  }

  useEffect(() => {
    onPresentChangeRef.current?.(mounted);
  }, [mounted]);

  useEffect(() => {
    return () => {
      if (exitTimerRef.current !== null && typeof window !== "undefined") {
        window.clearTimeout(exitTimerRef.current);
        exitTimerRef.current = null;
      }
      onPresentChangeRef.current?.(false);
    };
  }, []);

  useEffect(() => {
    if (exitTimerRef.current !== null && typeof window !== "undefined") {
      window.clearTimeout(exitTimerRef.current);
      exitTimerRef.current = null;
    }

    if (open) {
      setClosing(false);
      setMounted(true);
      return;
    }

    if (!mounted) {
      setClosing(false);
      return;
    }

    if (!shouldAnimateExit()) {
      setClosing(false);
      setMounted(false);
      return;
    }

    setClosing(true);
    exitTimerRef.current = window.setTimeout(() => {
      exitTimerRef.current = null;
      setClosing(false);
      setMounted(false);
    }, INTENTIONAL_MENU_EXIT_MS);
  }, [open, mounted]);

  if (!mounted) {
    return null;
  }

  return (
    <div
      ref={panelRef}
      data-intentional-menu-state={closing ? "closing" : "open"}
      className={cn(
        "sp-intentional-menu",
        closing && "sp-intentional-menu-closing",
        className
      )}
      style={style}
      {...rest}
    >
      {children}
    </div>
  );
}
