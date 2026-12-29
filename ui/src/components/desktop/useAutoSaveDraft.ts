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
  const inFlightDraft = useRef<string | null>(null);
  const inFlightPromise = useRef<Promise<SaveResult> | null>(null);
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

  const saveNow = useCallback(async (): Promise<SaveResult | null> => {
    const current = latest.current;
    if (!current.complete) return null;
    if (lastSavedDraft.current === current.draftKey) return { ok: true };
    if (inFlightDraft.current === current.draftKey && inFlightPromise.current) {
      return inFlightPromise.current;
    }
    if (timer.current) clearTimeout(timer.current);
    clearNoticeTimer();
    const ticket = ++generation.current;
    inFlightDraft.current = current.draftKey;
    if (mounted.current) {
      setSavedNoticeVisible(false);
      setState({ status: "saving", error: null });
    }
    const run = (async (): Promise<SaveResult> => {
      try {
        const result = await current.save();
        if (!mounted.current || generation.current !== ticket) return result;
        if (!result.ok) {
          setSavedNoticeVisible(false);
          setState({ status: "error", error: formatBridgeErrorValue(result) });
          return result;
        }
        lastSavedDraft.current = current.draftKey;
        setState({ status: "saved", error: null });
        setSavedNoticeVisible(true);
        noticeTimer.current = setTimeout(() => {
          noticeTimer.current = null;
          if (mounted.current) setSavedNoticeVisible(false);
        }, ACCOUNT_SAVED_NOTICE_DURATION_MS);
        await current.onSaved?.();
        return result;
      } catch (error) {
        const message = formatBridgeErrorValue(error);
        if (mounted.current && generation.current === ticket) {
          setSavedNoticeVisible(false);
          setState({ status: "error", error: message });
        }
        return { ok: false, error: message };
      } finally {
        if (inFlightDraft.current === current.draftKey) {
          inFlightDraft.current = null;
          inFlightPromise.current = null;
        }
      }
    })();
    inFlightPromise.current = run;
    return run;
  }, [clearNoticeTimer]);

  useEffect(() => {
    if (inFlightDraft.current === draftKey || lastSavedDraft.current === draftKey) return;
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
