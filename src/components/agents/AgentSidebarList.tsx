import { Flex, List, Typography, theme as antdTheme } from "antd";
import { useTranslation } from "react-i18next";
import { useSelection } from "../../store";
import { BrandAvatar } from "../ui";
import type { AgentInfo } from "../../api";

const { Text } = Typography;

export function AgentSidebarList({ agents }: { agents: AgentInfo[] }) {
  const { t } = useTranslation();
  const { selectedAgentId, setSelectedAgentId } = useSelection();
  const { token } = antdTheme.useToken();
  if (agents.length === 0) {
    return (
      <Text type="secondary" style={{ fontSize: 12 }}>
        {t("agents.empty")}
      </Text>
    );
  }
  return (
    <List
      size="small"
      dataSource={agents}
      split={false}
      renderItem={(a) => {
        const selected = a.id === selectedAgentId;
        return (
          <List.Item
            onClick={() => setSelectedAgentId(a.id)}
            style={{
              cursor: "pointer",
              padding: "7px 10px",
              margin: "2px 2px",
              borderRadius: 8,
              background: selected ? token.colorPrimary : undefined,
              transition: "background-color var(--ui-motion-fast) ease",
            }}
          >
            <Flex
              align="center"
              gap={10}
              style={{ width: "100%", minWidth: 0, opacity: a.installed && a.enabled ? 1 : 0.55 }}
            >
              <BrandAvatar
                name={a.id}
                glyph={a.glyph}
                color={selected ? "#FFFFFF" : "currentColor"}
                size={26}
              />
              <Flex vertical style={{ minWidth: 0, flex: 1 }}>
                <Text
                  strong
                  ellipsis
                  style={{
                    fontSize: 13,
                    lineHeight: "18px",
                    color: selected ? "#FFFFFF" : undefined,
                  }}
                >
                  {a.name}
                </Text>
                <Text
                  ellipsis
                  style={{
                    fontSize: 11,
                    lineHeight: "15px",
                    color: selected ? "rgba(255,255,255,0.85)" : token.colorTextSecondary,
                  }}
                >
                  {!a.installed
                    ? t("agents.uninstalled")
                    : a.enabled
                    ? t("agents.enabledCount", { count: a.bindingCount })
                    : t("agents.disabledDefault")}
                </Text>
              </Flex>
            </Flex>
          </List.Item>
        );
      }}
    />
  );
}
