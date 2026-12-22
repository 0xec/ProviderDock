import { Tooltip } from "antd";
import { DisconnectOutlined } from "@ant-design/icons";
import type { SubscriptionSignal } from "../../api";

function errorColor(selected: boolean): string {
  return selected ? "#FECACA" : "#EF4444";
}

function errorTooltipText(signal: SubscriptionSignal): string {
  return signal.message || "服务器无响应";
}

export function SignalIcon({
  signal,
  selected = false,
}: {
  signal?: SubscriptionSignal;
  selected?: boolean;
}) {
  if (!signal || signal.ok) return null;

  const color = errorColor(selected);
  const label = errorTooltipText(signal);

  return (
    <Tooltip title={label}>
      <span
        aria-label={label}
        style={{
          display: "inline-flex",
          flex: "0 0 auto",
          color,
        }}
      >
        <DisconnectOutlined aria-hidden="true" style={{ fontSize: 14, display: "block" }} />
      </span>
    </Tooltip>
  );
}
