import { Alert, Flex, Segmented, Typography } from "antd";
import { ArrowDownOutlined, ArrowUpOutlined } from "@ant-design/icons";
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
  return (
    <Flex vertical gap={12} style={{ width: "100%", minWidth: 0, padding: "12px 0" }}>
      <Flex justify="space-between" align="center" gap={16} wrap>
        <Flex vertical style={{ minWidth: 0, flex: "1 1 240px" }}>
          <Text strong style={{ display: "block" }}>
            思考档位自动映射
          </Text>
          <Text
            type="secondary"
            style={{ display: "block", marginTop: 4, fontSize: 12, lineHeight: 1.6 }}
          >
            同名档位直接透传；当模型缺少对应档位时，自动向所选方向映射到相邻可用档位。
          </Text>
        </Flex>
        <Segmented<ThinkingFallbackDirection>
          value={direction}
          disabled={disabled}
          onChange={(value) => onDirectionChange(value)}
          options={[
            { value: "up", label: "向高一档", icon: <ArrowUpOutlined /> },
            { value: "down", label: "向低一档", icon: <ArrowDownOutlined /> },
          ]}
        />
      </Flex>

      {routeMode !== "proxy" && (
        <Alert
          type="info"
          showIcon
          message="当前为「直写配置」模式，请求不经本地网关；自动映射仅在切换为「本地路由」后生效（当前选择仍会保存）"
        />
      )}
    </Flex>
  );
}
