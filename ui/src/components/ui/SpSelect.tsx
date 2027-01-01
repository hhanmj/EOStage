import React, { useState, useRef, useEffect, useLayoutEffect, useId, useCallback } from "react";
import { createPortal } from "react-dom";
import { ChevronDown, Check } from "lucide-react";
import { cn } from "@/lib/utils";

export interface SpSelectOption {
  value: string;
  label: string;
  disabled?: boolean;
  description?: string;
}

export interface SpSelectProps {
  value: string;
  onChange: (value: string) => void;
  options: readonly SpSelectOption[];
  placeholder?: string;
  disabled?: boolean;
  className?: string;
  triggerClassName?: string;
  popupClassName?: string;
  "aria-label"?: string;
  "data-testid"?: string;
  size?: "sm" | "md";
}

export function SpSelect({
  value,
  onChange,
  options,
  placeholder = "请选择",
  disabled = false,
  className,
  triggerClassName,
  popupClassName,
  "aria-label": ariaLabel,
  "data-testid": dataTestId,
  size = "sm",
}: SpSelectProps) {
  const [isOpen, setIsOpen] = useState(false);
  const [highlightedIndex, setHighlightedIndex] = useState(-1);
  const [popupStyle, setPopupStyle] = useState<React.CSSProperties | null>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const listboxRef = useRef<HTMLUListElement>(null);
  const listboxId = useId();

  const selectedOption = options.find((opt) => opt.value === value);

  const updatePopupPosition = useCallback(() => {
    const triggerEl = triggerRef.current;
    if (!triggerEl || typeof window === "undefined") {
      setPopupStyle(null);
      return;
    }
    const rect = triggerEl.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const margin = 8;
    const gap = 4;
    const maxAllowedHeight = 304;
    const spaceBelow = Math.max(0, vh - rect.bottom - margin - gap);
    const spaceAbove = Math.max(0, rect.top - margin - gap);
    const listEl = listboxRef.current;
    const measureRowHeight = (el: HTMLElement | undefined): number => {
      if (!el) return 0;
      const rectH =
        typeof el.getBoundingClientRect === "function" ? el.getBoundingClientRect().height : 0;
      return rectH > 0 ? rectH : el.offsetHeight;
    };
    const parseCssPx = (val: string | undefined): number => {
      const n = Number.parseFloat(val ?? "");
      return Number.isFinite(n) && n >= 0 ? n : 0;
    };
    const computedChrome =
      listEl && typeof window.getComputedStyle === "function"
        ? (() => {
            const cs = window.getComputedStyle(listEl);
            return (
              parseCssPx(cs.paddingTop) +
              parseCssPx(cs.paddingBottom) +
              parseCssPx(cs.borderTopWidth) +
              parseCssPx(cs.borderBottomWidth)
            );
          })()
        : 0;
    // Measure actual list padding + border (preserving fractional DPI scaling);
    // fall back to 8px (py-1) before the portal mounts or under CSS-less jsdom.
    const verticalChrome = computedChrome > 0 ? computedChrome : 8;
    const firstRenderedHeight =
      listEl && listEl.children.length > 0
        ? measureRowHeight(listEl.children[0] as HTMLElement)
        : 0;
    const fallbackFirstOptHeight = options[0]?.description ? 48 : 34;
    const minCompleteOptionHeight =
      (firstRenderedHeight > 0 ? firstRenderedHeight : fallbackFirstOptHeight) + verticalChrome;
    const estimatedHeight = Math.min(
      maxAllowedHeight,
      Math.max(
        minCompleteOptionHeight,
        options.reduce((sum, opt) => sum + (opt.description ? 48 : 34), verticalChrome),
      ),
    );
    const left = Math.max(margin, Math.min(rect.left, vw - margin - Math.min(rect.width, vw - margin * 2)));
    const maxWidth = `min(460px, ${Math.max(120, vw - left - margin)}px)`;

    const snapHeight = (limit: number): number => {
      const capped = Math.max(0, Math.floor(limit));
      if (!listEl || capped <= 0 || listEl.children.length === 0) return capped;
      let acc = verticalChrome;
      let fittedCount = 0;
      for (let i = 0; i < listEl.children.length; i += 1) {
        const childHeight = measureRowHeight(listEl.children[i] as HTMLElement);
        if (childHeight <= 0) break;
        const nextTotal = acc + childHeight;
        if (Math.ceil(nextTotal) <= capped) {
          acc = nextTotal;
          fittedCount += 1;
        } else {
          break;
        }
      }
      if (fittedCount > 0 && fittedCount < listEl.children.length) {
        return Math.ceil(acc);
      }
      return capped;
    };

    const updateIfChanged = (next: React.CSSProperties) => {
      setPopupStyle((prev) => {
        if (
          prev &&
          prev.left === next.left &&
          prev.top === next.top &&
          prev.bottom === next.bottom &&
          prev.minWidth === next.minWidth &&
          prev.maxWidth === next.maxWidth &&
          prev.maxHeight === next.maxHeight &&
          prev.overflowY === next.overflowY
        ) {
          return prev;
        }
        return next;
      });
    };

    // Ultra-cramped fallback: when neither above nor below can fit a single complete option,
    // clamp cleanly inside [margin, vh - margin] so the open listbox is always usable and never 0px.
    if (Math.max(spaceBelow, spaceAbove) < minCompleteOptionHeight) {
      const usableViewportHeight = Math.max(0, Math.floor(vh - margin * 2));
      const fallbackMaxHeight = Math.max(
        1,
        Math.min(
          maxAllowedHeight,
          usableViewportHeight > 0
            ? Math.min(usableViewportHeight, Math.max(minCompleteOptionHeight, usableViewportHeight))
            : minCompleteOptionHeight,
        ),
      );
      updateIfChanged({
        position: "fixed",
        left,
        top: margin,
        minWidth: rect.width,
        maxWidth,
        maxHeight: snapHeight(fallbackMaxHeight),
        overflowY: "auto",
      });
      return;
    }

    const flipUp =
      rect.top - gap >= margin &&
      spaceBelow < estimatedHeight &&
      spaceAbove > spaceBelow;
    const availableSpace = Math.max(0, flipUp ? spaceAbove : spaceBelow);
    const maxHeight = Math.min(maxAllowedHeight, availableSpace);
    const snappedMaxHeight = snapHeight(maxHeight);

    updateIfChanged(
      flipUp
        ? {
            position: "fixed",
            left,
            bottom: Math.max(margin, vh - rect.top + gap),
            minWidth: rect.width,
            maxWidth,
            maxHeight: snappedMaxHeight,
            overflowY: "auto",
          }
        : {
            position: "fixed",
            left,
            top: Math.max(margin, rect.bottom + gap),
            minWidth: rect.width,
            maxWidth,
            maxHeight: snappedMaxHeight,
            overflowY: "auto",
          },
    );
  }, [options]);

  useLayoutEffect(() => {
    if (!isOpen) {
      setPopupStyle(null);
      return;
    }
    updatePopupPosition();
    // Re-measure trigger rect and rendered option heights across two animation frames
    // so first-open after navigation/layout transitions never anchors against a stale rect.
    if (typeof window === "undefined" || typeof window.requestAnimationFrame !== "function") {
      return;
    }
    let raf2: number | null = null;
    const raf1 = window.requestAnimationFrame(() => {
      updatePopupPosition();
      raf2 = window.requestAnimationFrame(() => {
        updatePopupPosition();
      });
    });
    return () => {
      window.cancelAnimationFrame?.(raf1);
      if (raf2 !== null) {
        window.cancelAnimationFrame?.(raf2);
      }
    };
  }, [isOpen, updatePopupPosition]);

  // Reposition/close on ancestor scroll or window resize
  useEffect(() => {
    if (!isOpen || typeof window === "undefined") return;
    const handleScroll = (e: Event) => {
      if (listboxRef.current && e.target instanceof Node && listboxRef.current.contains(e.target)) {
        return;
      }
      const triggerEl = triggerRef.current;
      if (!triggerEl) {
        setIsOpen(false);
        return;
      }
      const rect = triggerEl.getBoundingClientRect();
      if (rect.bottom < 0 || rect.top > window.innerHeight || rect.right < 0 || rect.left > window.innerWidth) {
        setIsOpen(false);
        return;
      }
      updatePopupPosition();
    };
    const handleResize = () => updatePopupPosition();
    window.addEventListener("scroll", handleScroll, true);
    window.addEventListener("resize", handleResize);
    return () => {
      window.removeEventListener("scroll", handleScroll, true);
      window.removeEventListener("resize", handleResize);
    };
  }, [isOpen, updatePopupPosition]);

  // 点击外部关闭（同时检查 trigger 容器与 portaled listbox）
  useEffect(() => {
    if (!isOpen) return;
    const handleClickOutside = (e: MouseEvent) => {
      const target = e.target as Node;
      if (
        containerRef.current?.contains(target) ||
        listboxRef.current?.contains(target)
      ) {
        return;
      }
      setIsOpen(false);
    };
    document.addEventListener("mousedown", handleClickOutside);
    return () => document.removeEventListener("mousedown", handleClickOutside);
  }, [isOpen]);

  // 打开时初始化高亮项为当前选中项
  useEffect(() => {
    if (isOpen) {
      const idx = options.findIndex((opt) => opt.value === value);
      setHighlightedIndex(idx >= 0 ? idx : 0);
    }
  }, [isOpen, value, options]);

  // Keep keyboard-highlighted option visible inside scrollable listbox.
  useEffect(() => {
    if (!isOpen || highlightedIndex < 0) return;
    const optionEl = listboxRef.current?.children[highlightedIndex] as HTMLElement | undefined;
    optionEl?.scrollIntoView?.({ block: "nearest" });
  }, [isOpen, highlightedIndex]);

  // 键盘导航
  const handleKeyDown = (e: React.KeyboardEvent) => {
    if (disabled) return;

    if (!isOpen) {
      if (e.key === "Enter" || e.key === " " || e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        setIsOpen(true);
      }
      return;
    }

    switch (e.key) {
      case "Escape":
        e.preventDefault();
        e.stopPropagation();
        setIsOpen(false);
        triggerRef.current?.focus();
        break;
      case "Tab":
        setIsOpen(false);
        break;
      case "ArrowDown": {
        e.preventDefault();
        let nextIdx = (highlightedIndex + 1) % options.length;
        while (options[nextIdx]?.disabled && nextIdx !== highlightedIndex) {
          nextIdx = (nextIdx + 1) % options.length;
        }
        setHighlightedIndex(nextIdx);
        break;
      }
      case "ArrowUp": {
        e.preventDefault();
        let prevIdx = (highlightedIndex - 1 + options.length) % options.length;
        while (options[prevIdx]?.disabled && prevIdx !== highlightedIndex) {
          prevIdx = (prevIdx - 1 + options.length) % options.length;
        }
        setHighlightedIndex(prevIdx);
        break;
      }
      case "Enter":
      case " ": {
        e.preventDefault();
        const opt = options[highlightedIndex];
        if (opt && !opt.disabled) {
          onChange(opt.value);
          setIsOpen(false);
          triggerRef.current?.focus();
        }
        break;
      }
    }
  };

  const handleSelect = (opt: SpSelectOption) => {
    if (opt.disabled) return;
    onChange(opt.value);
    setIsOpen(false);
    triggerRef.current?.focus();
  };

  const sizeClasses =
    size === "sm"
      ? "h-7 px-2 text-xs"
      : "h-8 px-2.5 text-xs";

  return (
    <div
      ref={containerRef}
      className={cn("relative inline-block w-full text-xs select-none", className)}
      onKeyDown={handleKeyDown}
    >
      <button
        ref={triggerRef}
        type="button"
        role="combobox"
        aria-expanded={isOpen}
        aria-haspopup="listbox"
        aria-controls={listboxId}
        aria-activedescendant={
          isOpen && highlightedIndex >= 0 && options[highlightedIndex]
            ? `${listboxId}-opt-${highlightedIndex}`
            : undefined
        }
        aria-label={ariaLabel}
        data-testid={dataTestId}
        disabled={disabled}
        onClick={() => !disabled && setIsOpen((prev) => !prev)}
        className={cn(
          "w-full rounded-sp-sm border border-sp-line bg-sp-surface text-sp-text flex items-center justify-between gap-1.5 transition-colors duration-fast outline-none",
          "hover:bg-sp-hover focus-visible:border-sp-accent focus-visible:ring-1 focus-visible:ring-sp-accent",
          disabled && "opacity-50 cursor-not-allowed hover:bg-sp-surface",
          sizeClasses,
          triggerClassName
        )}
      >
        <span className={cn("truncate text-left flex-1", !selectedOption && "text-sp-text-muted")}>
          {selectedOption ? selectedOption.label : placeholder}
        </span>
        <ChevronDown
          className={cn(
            "w-3.5 h-3.5 text-sp-text-secondary shrink-0 transition-transform duration-fast",
            isOpen && "rotate-180 text-sp-text"
          )}
        />
      </button>

      {isOpen && (() => {
        const listboxNode = (
          <ul
            id={listboxId}
            ref={listboxRef}
            role="listbox"
            tabIndex={-1}
            aria-label={ariaLabel}
            style={popupStyle ?? { position: "fixed", left: 0, top: 0, minWidth: 160 }}
            className={cn(
              Boolean(triggerRef.current?.closest(".sp-modern")) && "sp-modern",
              "z-[3000] w-max overflow-y-auto eo-visible-scrollbar scroll-py-1 rounded-card border border-sp-line bg-sp-surface py-1 shadow-overlay animate-in fade-in-50 zoom-in-95 duration-fast outline-none",
              popupClassName
            )}
          >
            {options.map((opt, idx) => {
              const isSelected = opt.value === value;
              const isHighlighted = idx === highlightedIndex;

              return (
                <li
                  id={`${listboxId}-opt-${idx}`}
                  key={opt.value}
                  role="option"
                  title={opt.description ? `${opt.label} — ${opt.description}` : opt.label}
                  aria-selected={isSelected}
                  aria-disabled={opt.disabled}
                  onClick={() => handleSelect(opt)}
                  onMouseEnter={() => !opt.disabled && setHighlightedIndex(idx)}
                  className={cn(
                    "relative flex items-center justify-between gap-2 px-2.5 py-1.5 cursor-pointer text-xs transition-colors",
                    isHighlighted && !opt.disabled && "bg-sp-hover",
                    isSelected && "font-semibold text-sp-text",
                    !isSelected && "text-sp-text-secondary",
                    opt.disabled && "opacity-40 cursor-not-allowed hover:bg-transparent"
                  )}
                >
                  <div className="flex flex-col min-w-0 flex-1">
                    <span
                      className="eo-bold-reserve justify-items-start self-start max-w-full"
                      data-label={opt.label}
                    >
                      <span className="whitespace-nowrap">{opt.label}</span>
                    </span>
                    {opt.description && (
                      <span className="text-sp-text-muted text-xs whitespace-normal leading-tight">
                        {opt.description}
                      </span>
                    )}
                  </div>
                  <Check
                    aria-hidden="true"
                    className={cn(
                      "w-3.5 h-3.5 text-sp-accent shrink-0 transition-opacity duration-fast",
                      isSelected ? "opacity-100" : "opacity-0",
                    )}
                  />
                </li>
              );
            })}
          </ul>
        );
        return typeof document !== "undefined" ? createPortal(listboxNode, document.body) : listboxNode;
      })()}
    </div>
  );
}
