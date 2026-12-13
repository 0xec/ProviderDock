import { useCallback } from "react";
import { App as AntApp } from "antd";

export function useToastState() {
  const { message } = AntApp.useApp();
  return useCallback(
    (msg: string) => {
      if (!msg) return;
      const clean = msg.replace(/^[✓⟳★↺⚠]\s*/u, "").trim() || msg;
      if (msg.startsWith("⚠") || msg.includes("失败")) {
        message.warning(clean);
      } else {
        message.success(clean);
      }
    },
    [message]
  );
}
