import { Tooltip } from "antd";
import type { SubscriptionSignal } from "../../api";

function signalLevel(signal: SubscriptionSignal | undefined): number {
  if (!signal) return 0;
  if (!signal.ok) return 0;
  if (signal.latencyMs < 300) return 4;
  if (signal.latencyMs < 800) return 3;
  if (signal.latencyMs < 1500) return 2;
  return 1;
}

function signalColor(signal: SubscriptionSignal | undefined, selected: boolean, dark: boolean): string {
  if (!signal) return selected ? "rgba(255,255,255,0.55)" : dark ? "rgba(255,255,255,0.35)" : "rgba(0,0,0,0.28)";
  if (!signal.ok) return selected ? "#FECACA" : "#EF4444";
  const level = signalLevel(signal);
  if (level >= 3) return selected ? "#BBF7D0" : "#22C55E";
  if (level === 2) return selected ? "#FDE68A" : "#EAB308";
  return selected ? "#FDBA74" : "#F97316";
}

function tooltipText(signal: SubscriptionSignal | undefined): string {
  if (!signal) return "正在检测服务器响应…";
  if (signal.ok) {
    return `服务器响应正常 · ${signal.latencyMs} ms`;
  }
  return signal.message || "服务器无响应";
}

// Material Symbols "nest_remote_comfort_sensor" (24dp fill), inlined so the
// level colors below apply via `fill`.
const SENSOR_PATH =
  "M9.18,19.83Q8,18.65 8,17t1.18-2.83T12,13t2.83,1.17T16,17t-1.17,2.82T12,21T9.18,19.83Zm4.24-1.41Q14,17.83 14,17t-0.59-1.41T12,15t-1.41,0.59T10,17t0.59,1.41T12,19t1.41-0.59ZM3.05,8.6L1.58,7.22q2.03-1.97 4.7-3.1T12,3t5.73,1.13t4.7,3.1L20.95,8.6Q19.18,6.93 16.9,5.96T12,5T7.1,5.96Q4.83,6.93 3.05,8.6ZM17.3,12.02q-1.05-0.95-2.4-1.49T12,10T9.11,10.54T6.7,12.02L5.23,10.65Q6.58,9.4 8.31,8.7T12,8t3.68,0.7t3.07,1.95L17.3,12.02ZM12,17Z";

export function SignalIcon({
  signal,
  selected = false,
  dark = false,
}: {
  signal?: SubscriptionSignal;
  selected?: boolean;
  dark?: boolean;
}) {
  const color = signalColor(signal, selected, dark);

  return (
    <Tooltip title={tooltipText(signal)}>
      <span
        aria-label={tooltipText(signal)}
        style={{
          display: "inline-flex",
          flex: "0 0 auto",
        }}
      >
        <svg
          width={16}
          height={16}
          viewBox="0 0 24 24"
          fill={color}
          aria-hidden="true"
          style={{ display: "block" }}
        >
          <path d={SENSOR_PATH} />
        </svg>
      </span>
    </Tooltip>
  );
}
