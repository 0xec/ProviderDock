import { Alert, Flex, Segmented, Typography } from "antd";
import { ArrowDownOutlined, ArrowUpOutlined } from "@ant-design/icons";
import { useTranslation } from "react-i18next";
import type { ThinkingFallbackDirection } from "../api";

const { Text } = Typography;

export interface ThinkingLevelMapperProps {
  direction: ThinkingFallbackDirection;
  routeMode: "proxy" | "direct";
  disabled?: boolean;
  onDirectionChange: (direction: ThinkingFallbackDirection) => void;
}

/** 思考档位自动映射设置：同名透传，缺失时按用户所选方向（向高 / 向低）自动映射到相邻可用档位。 */
export function ThinkingLevelMapper({
  direction,
  routeMode,
  disabled = false,
  onDirectionChange,
}: ThinkingLevelMapperProps) {
  const { t } = useTranslation();
  return (
    <Flex vertical gap={12} style={{ width: "100%", minWidth: 0, padding: "12px 0" }}>
      <Flex justify="space-between" align="center" gap={16} wrap>
        <Flex vertical style={{ minWidth: 0, flex: "1 1 240px" }}>
          <Text strong style={{ display: "block" }}>
            {t("agents.thinking.title")}
          </Text>
          <Text
            type="secondary"
            style={{ display: "block", marginTop: 4, fontSize: 12, lineHeight: 1.6 }}
          >
            {t("agents.thinking.desc")}
          </Text>
        </Flex>
        <Segmented<ThinkingFallbackDirection>
          value={direction}
          disabled={disabled}
          onChange={(value) => onDirectionChange(value)}
          options={[
            { value: "up", label: t("agents.thinking.up"), icon: <ArrowUpOutlined /> },
            { value: "down", label: t("agents.thinking.down"), icon: <ArrowDownOutlined /> },
          ]}
        />
      </Flex>

      {routeMode !== "proxy" && (
        <Alert
          type="info"
          showIcon
          message={t("agents.thinking.directModeAlert")}
        />
      )}
    </Flex>
  );
}
