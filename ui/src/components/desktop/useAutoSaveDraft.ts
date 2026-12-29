import { useCallback, useEffect, useRef, useState } from "react";
import { formatBridgeErrorValue } from "@/lib/bridgeErrorFormat";

export const ACCOUNT_AUTO_SAVE_DELAY_MS = 600;
export const ACCOUNT_SAVED_NOTICE_DURATION_MS = 2500;

type SaveResult = { ok: boolean; error?: unknown };
type AutoSaveState =
  | { status: "idle" | "saving" | "saved"; error: null }
  | { status: "error"; error: string };

/** Save only the latest complete draft; stale responses never overwrite newer feedback. */
export function useAutoSaveDraft({
  draftKey,
  complete,
  save,
  onSaved,
}: {
  draftKey: string;
  complete: boolean;
  save: () => Promise<SaveResult>;
  onSaved?: () => void | Promise<void>;
}) {
  const [state, setState] = useState<AutoSaveState>({ status: "idle", error: null });
  const [savedNoticeVisible, setSavedNoticeVisible] = useState(false);
  const latest = useRef({ draftKey, complete, save, onSaved });
  latest.current = { draftKey, complete, save, onSaved };
  const generation = useRef(0);
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const noticeTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const inFlightDraft = useRef<{ key: string; promise: Promise<boolean> } | null>(null);
  const lastSavedDraft = useRef<string | null>(null);
  const mounted = useRef(true);

  const clearNoticeTimer = useCallback(() => {
    if (noticeTimer.current) {
      clearTimeout(noticeTimer.current);
      noticeTimer.current = null;
    }
  }, []);

  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      if (timer.current) clearTimeout(timer.current);
      clearNoticeTimer();
    };
  }, [clearNoticeTimer]);

  const saveNow = useCallback(async (): Promise<boolean> => {
    const current = latest.current;
    if (!current.complete) return false;
    if (inFlightDraft.current?.key === current.draftKey) {
      return inFlightDraft.current.promise;
    }
    if (lastSavedDraft.current === current.draftKey) return true;
    if (timer.current) clearTimeout(timer.current);
    clearNoticeTimer();
    const ticket = ++generation.current;
    const draftKey = current.draftKey;
    const promise = (async (): Promise<boolean> => {
      if (mounted.current) {
        setSavedNoticeVisible(false);
        setState({ status: "saving", error: null });
      }
      try {
        const result = await current.save();
        if (!mounted.current || generation.current !== ticket) return false;
        if (!result.ok) {
          setSavedNoticeVisible(false);
          setState({ status: "error", error: formatBridgeErrorValue(result) });
          return false;
        }
        lastSavedDraft.current = draftKey;
        setState({ status: "saved", error: null });
        setSavedNoticeVisible(true);
        noticeTimer.current = setTimeout(() => {
          noticeTimer.current = null;
          if (mounted.current) setSavedNoticeVisible(false);
        }, ACCOUNT_SAVED_NOTICE_DURATION_MS);
        await current.onSaved?.();
        return mounted.current && generation.current === ticket;
      } catch (error) {
        if (mounted.current && generation.current === ticket) {
          setSavedNoticeVisible(false);
          setState({ status: "error", error: formatBridgeErrorValue(error) });
        }
        return false;
      }
    })();
    inFlightDraft.current = { key: draftKey, promise };
    try {
      return await promise;
    } finally {
      if (inFlightDraft.current?.promise === promise) inFlightDraft.current = null;
    }
  }, [clearNoticeTimer]);

  useEffect(() => {
    if (inFlightDraft.current?.key === draftKey || lastSavedDraft.current === draftKey) return;
    generation.current += 1;
    lastSavedDraft.current = null;
    clearNoticeTimer();
    setSavedNoticeVisible(false);
    setState({ status: "idle", error: null });
    if (complete) timer.current = setTimeout(() => void saveNow(), ACCOUNT_AUTO_SAVE_DELAY_MS);
    return () => {
      if (timer.current) clearTimeout(timer.current);
    };
  }, [draftKey, complete, saveNow, clearNoticeTimer]);

  const reset = useCallback(() => {
    generation.current += 1;
    lastSavedDraft.current = null;
    if (timer.current) clearTimeout(timer.current);
    clearNoticeTimer();
    setSavedNoticeVisible(false);
    setState({ status: "idle", error: null });
  }, [clearNoticeTimer]);

  return { state, savedNoticeVisible, saveNow, reset };
}
