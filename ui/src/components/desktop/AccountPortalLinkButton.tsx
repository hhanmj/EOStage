import React from "react";
import { ArrowUpRight } from "lucide-react";
import { useI18n } from "@/i18n";
import { openExternalUrl } from "@/lib/bridge";
import { formatBridgeErrorValue } from "@/lib/bridgeErrorFormat";
import { cn } from "@/lib/utils";
import {
  resolveAccountPortalLink,
  type AccountPortalTarget,
} from "@/shell/api/accountPortalLinks";

export interface AccountPortalLinkButtonProps {
  target: AccountPortalTarget | string;
  variant?: "icon" | "text";
  shortLabel?: string;
  testId?: string;
  className?: string;
  onError?: (message: string) => void;
}

/**
 * 简约透明底官网/凭据获取直达按钮。
 * 卡片头部使用 icon（右上斜向箭头），表单内部使用纯文字语义链避免双箭头重复。
 */
export function AccountPortalLinkButton({
  target,
  variant = "icon",
  shortLabel,
  testId,
  className,
  onError,
}: AccountPortalLinkButtonProps) {
  const { t } = useI18n();
  const spec = resolveAccountPortalLink(target);
  if (!spec) return null;

  const label = spec.label;
  const displayText = shortLabel ?? spec.shortLabel ?? label;
  const portalUrl = spec.url;

  async function handleClick(event: React.MouseEvent<HTMLAnchorElement>) {
    event.preventDefault();
    event.stopPropagation();
    try {
      const result = await openExternalUrl(portalUrl);
      if (!result.ok) {
        onError?.(formatBridgeErrorValue(result) || t("accounts.portalLinks.openFailed"));
      }
    } catch (error) {
      onError?.(formatBridgeErrorValue(error) || t("accounts.portalLinks.openFailed"));
    }
  }

  return (
    <a
      href={portalUrl}
      target="_blank"
      rel="noopener noreferrer"
      data-testid={testId ?? `account-portal-link-${spec.target}`}
      aria-label={label}
      title={`${label} (${spec.url})`}
      onClick={(event) => void handleClick(event)}
      className={cn(
        variant === "text"
          ? "inline-flex shrink-0 items-center rounded-sp-sm bg-transparent px-1 py-0 text-[13px] font-normal text-sp-accent hover:underline focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-sp-accent cursor-pointer"
          : "inline-flex h-6 w-6 shrink-0 items-center justify-center rounded-sp-sm bg-transparent text-[13px] text-sp-text-muted transition-colors hover:bg-sp-hover hover:text-sp-text focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-sp-accent cursor-pointer",
        className,
      )}
    >
      {variant === "text" ? (
        <span>{displayText}</span>
      ) : (
        <ArrowUpRight className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
      )}
    </a>
  );
}
