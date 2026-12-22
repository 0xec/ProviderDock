import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { api, type SubscriptionSignal } from "../api";

function toSignalMap(list: SubscriptionSignal[]): Record<string, SubscriptionSignal> {
  const next: Record<string, SubscriptionSignal> = {};
  for (const item of list) next[item.subId] = item;
  return next;
}

/** 随订阅刷新一起探测服务器响应状态，不再单独设置定时器。 */
export function useSubscriptionSignalsState(subscriptionCount: number) {
  const [signals, setSignals] = useState<Record<string, SubscriptionSignal>>({});
  const seqRef = useRef(0);
  const inflightRef = useRef(false);

  const refresh = useCallback(async () => {
    if (inflightRef.current) return;
    inflightRef.current = true;
    const seq = ++seqRef.current;
    try {
      const list = await api.probeSubscriptionSignals();
      if (seq !== seqRef.current) return;
      setSignals(toSignalMap(list));
    } catch {
      // 探测失败时保留上一次结果，避免状态闪烁。
    } finally {
      inflightRef.current = false;
    }
  }, []);

  useEffect(() => {
    if (subscriptionCount === 0) {
      setSignals({});
      return;
    }
    void refresh();
    let disposed = false;
    let debounceTimer: number | undefined;
    let unlistenUpdated: (() => void) | undefined;
    listen("subscriptions-updated", () => {
      if (disposed) return;
      if (debounceTimer !== undefined) {
        window.clearTimeout(debounceTimer);
      }
      debounceTimer = window.setTimeout(() => {
        debounceTimer = undefined;
        void refresh();
      }, 300);
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenUpdated = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      seqRef.current += 1;
      if (debounceTimer !== undefined) {
        window.clearTimeout(debounceTimer);
      }
      unlistenUpdated?.();
    };
  }, [refresh, subscriptionCount]);

  return signals;
}
