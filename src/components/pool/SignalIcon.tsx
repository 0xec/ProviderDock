import { Tooltip } from "antd";
import { DisconnectOutlined } from "@ant-design/icons";
import { useTranslation } from "react-i18next";
import type { SubscriptionSignal } from "../../api";

function errorColor(selected: boolean): string {
  return selected ? "#FECACA" : "#EF4444";
}

export function SignalIcon({
  signal,
  selected = false,
}: {
  signal?: SubscriptionSignal;
  selected?: boolean;
}) {
  const { t } = useTranslation();
  if (!signal || signal.ok) return null;

  const color = errorColor(selected);
  const label = signal.message || t("pool.signalNoResponse");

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
