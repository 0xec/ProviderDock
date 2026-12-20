import { Button, Checkbox, Dropdown, Flex, List, Space, Tooltip, Typography, theme as antdTheme } from "antd";
import { BrandAvatar, Pill, SurfaceCard } from "../ui";
import type { Subscription } from "../../api";

const { Text } = Typography;

export function SubRow({
  sub,
  bound,
  onToggle,
  onToggleAll,
}: {
  sub: Subscription;
  bound: string[];
  onToggle: (modelId: string) => void;
  onToggleAll: () => void;
}) {
  const { token } = antdTheme.useToken();
  const total = sub.models.length;

  const boundModelsText =
    bound.length > 0
      ? sub.models
          .filter((m) => bound.includes(m.id))
          .map((m) => m.displayName || m.id)
          .join(" · ")
      : "";

  const items = sub.models.map((m) => ({
    key: m.id,
    label: (
      <Checkbox checked={bound.includes(m.id)} onChange={() => onToggle(m.id)}>
        <Text>{m.displayName || m.id}</Text>
      </Checkbox>
    ),
  }));

  return (
    <List.Item style={{ padding: "8px 0" }}>
      <Flex align="center" gap={12} wrap style={{ width: "100%" }}>
        <BrandAvatar name={sub.providerId} glyph={sub.glyph} color="currentColor" size={28} />
        <Flex vertical style={{ minWidth: 160, flex: 1, overflow: "hidden" }}>
          <Space size={6}>
            <Text strong>{sub.name}</Text>
            <Pill tone={bound.length > 0 ? "accent" : "neutral"}>
              {bound.length > 0 ? `${bound.length}/${total}` : `${total}`} 个模型
            </Pill>
          </Space>
          <Tooltip title={bound.length > 0 ? boundModelsText : undefined}>
            <Text type="secondary" style={{ fontSize: 12, display: "block", maxWidth: "100%" }} ellipsis>
              {bound.length > 0
                ? boundModelsText
                : sub.isNoQuota
                ? "自定义接口 · 尚未选择模型"
                : `${sub.protocol} · 尚未选择模型`}
            </Text>
          </Tooltip>
        </Flex>

        <Flex align="center" gap={12} style={{ flex: 1, justifyContent: "flex-end" }}>
          <Dropdown
            trigger={["click"]}
            disabled={total === 0}
            dropdownRender={() => (
              <SurfaceCard
                size="small"
                style={{
                  minWidth: 240,
                  maxHeight: 320,
                  overflow: "auto",
                  background: token.colorBgElevated,
                  boxShadow: token.boxShadowSecondary,
                }}
              >
                <Flex justify="space-between" align="center" style={{ marginBottom: 8 }}>
                  <Button type="link" size="small" onClick={onToggleAll}>
                    {bound.length < total ? "全选" : "取消全选"}
                  </Button>
                  <Text type="secondary" style={{ fontSize: 12 }}>{sub.name}</Text>
                </Flex>
                {items.length > 0 ? (
                  <Flex vertical gap={6}>
                    {items.map((it) => (
                      <div key={it.key}>{it.label}</div>
                    ))}
                  </Flex>
                ) : (
                  <Text type="secondary">无可用模型</Text>
                )}
              </SurfaceCard>
            )}
          >
            <Button
              size="small"
              disabled={total === 0}
              type={bound.length > 0 ? "primary" : "default"}
              ghost={bound.length > 0}
            >
              {total === 0 ? "无可用模型" : bound.length > 0 ? `已选 ${bound.length} 个模型` : "选择模型"}
            </Button>
          </Dropdown>
        </Flex>
      </Flex>
    </List.Item>
  );
}



