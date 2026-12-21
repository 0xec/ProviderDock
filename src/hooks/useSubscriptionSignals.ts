import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { api, type SubscriptionSignal } from "../api";

function toSignalMap(list: SubscriptionSignal[]): Record<string, SubscriptionSignal> {
  const next: Record<string, SubscriptionSignal> = {};
  for (const item of list) next[item.subId] = item;
  return next;
}

async function mainWindowVisible(): Promise<boolean> {
  try {
    const win = getCurrentWindow();
    const [visible, minimized] = await Promise.all([win.isVisible(), win.isMinimized()]);
    // 以原生窗口可见性为准。静默启动后 hide() 再 show() 时，WKWebView 的
    // document.hidden 可能仍为 true，不能用来判断程序窗口是否打开。
    return visible && !minimized;
  } catch {
    return true;
  }
}

/** 主窗口打开且可见时展示订阅服务器响应状态；后端每 5 秒推送一次最新结果。 */
export function useSubscriptionSignalsState(subscriptionCount: number) {
  const [signals, setSignals] = useState<Record<string, SubscriptionSignal>>({});
  const seqRef = useRef(0);
  const inflightRef = useRef(false);

  const refresh = useCallback(async () => {
    if (inflightRef.current) return;
    if (!(await mainWindowVisible())) return;
    inflightRef.current = true;
    const seq = ++seqRef.current;
    try {
      const list = await api.probeSubscriptionSignals();
      if (seq !== seqRef.current) return;
      setSignals(toSignalMap(list));
    } catch {
      // 探测失败时保留上一次结果，避免图标闪烁成空白。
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
    const onVisible = () => {
      void refresh();
    };
    document.addEventListener("visibilitychange", onVisible);
    window.addEventListener("focus", onVisible);
    let disposed = false;
    let unlistenFocus: (() => void) | undefined;
    let unlistenSignals: (() => void) | undefined;
    getCurrentWindow()
      .onFocusChanged(({ payload: focused }) => {
        if (focused) void refresh();
      })
      .then((fn) => {
        if (disposed) fn();
        else unlistenFocus = fn;
      })
      .catch(() => {});
    listen<SubscriptionSignal[]>("subscription-signals", (event) => {
      if (disposed) return;
      setSignals(toSignalMap(event.payload ?? []));
    })
      .then((fn) => {
        if (disposed) fn();
        else unlistenSignals = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      seqRef.current += 1;
      document.removeEventListener("visibilitychange", onVisible);
      window.removeEventListener("focus", onVisible);
      unlistenFocus?.();
      unlistenSignals?.();
    };
  }, [refresh, subscriptionCount]);

  return signals;
}
