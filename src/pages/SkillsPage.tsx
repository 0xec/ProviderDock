import { useState } from "react";
import {
  Button,
  Card,
  Checkbox,
  Empty,
  Flex,
  Input,
  List,
  Popconfirm,
  Space,
  Spin,
  Tag,
  Typography,
} from "antd";
import { SearchOutlined } from "@ant-design/icons";
import { useApp } from "../store";
import { api, type SkillSearchResult } from "../api";

const { Text, Title } = Typography;

export default function SkillsPage() {
  const { skills, skillAgents, centralSkillsDir, run, reload, toast } = useApp();
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<SkillSearchResult[]>([]);
  const [searching, setSearching] = useState(false);
  const [installing, setInstalling] = useState(false);
  const [selected, setSelected] = useState<Record<string, boolean>>({});
  const [searched, setSearched] = useState(false);

  const updatable = skills.filter((s) => s.updateAvailable).length;
  const selectedCount = results.filter((r) => !r.installed && selected[r.id]).length;

  const doSearch = async () => {
    if (!query.trim()) {
      setResults([]);
      setSearched(false);
      return;
    }
    setSearching(true);
    setSearched(true);
    try {
      const r = await api.searchSkills(query.trim());
      if (!r.ok) {
        toast(`⚠ skills.sh 搜索失败: ${r.error ?? ""}`);
        setResults([]);
        return;
      }
      const installedIds = new Set(skills.flatMap((s) => [s.id.toLowerCase(), s.name.toLowerCase()]));
      setResults(
        r.results.map((x) => ({
          ...x,
          installed: installedIds.has(x.skillId.toLowerCase()) || installedIds.has(x.name.toLowerCase()),
        }))
      );
    } finally {
      setSearching(false);
    }
  };

  const installSelected = async () => {
    const items = results.filter((r) => !r.installed && selected[r.id]);
    if (items.length === 0) return;
    setInstalling(true);
    try {
      toast(await api.installSkills(items));
      setSelected({});
      setResults((prev) => prev.map((r) => (items.some((i) => i.id === r.id) ? { ...r, installed: true } : r)));
      await reload();
    } finally {
      setInstalling(false);
    }
  };

  const formatInstalls = (n: number) => {
    if (n >= 1000000) return `${(n / 1000000).toFixed(1)}M 安装`;
    if (n >= 1000) return `${(n / 1000).toFixed(1)}k 安装`;
    return `${n} 安装`;
  };

  return (
    <Flex vertical gap={16} style={{ flex: 1, overflow: "auto", padding: 16 }}>
      <Flex align="flex-start" gap={8}>
        <Flex vertical flex={1}>
          <Title level={4} style={{ margin: 0 }}>统一 Skills 技能库</Title>
          <Text type="secondary">
            集中存放于 <Text code>{centralSkillsDir}</Text>，通过符号链接按需分发至各 Agent
          </Text>
        </Flex>
        {updatable > 0 && (
          <Button type="primary" onClick={() => run(() => api.updateAllSkills())}>一键更新 ({updatable})</Button>
        )}
        <Button onClick={() => run(() => api.checkSkillUpdates())}>检查更新</Button>
        <Button type={updatable === 0 ? "primary" : "default"} onClick={() => run(() => api.scanSkills())}>扫描本地</Button>
      </Flex>

      <Card>
        <Space.Compact style={{ width: "100%" }}>
          <Input
            prefix={<SearchOutlined />}
            placeholder="搜索 skills.sh 在线技能库（例如: react, python, playwright, git...）"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onPressEnter={doSearch}
          />
          <Button type="primary" loading={searching} onClick={doSearch}>搜索 skills.sh</Button>
        </Space.Compact>

        {searched && (
          <Spin spinning={searching} style={{ marginTop: 12 }}>
            <Flex justify="space-between" align="center" style={{ marginBottom: 8 }}>
              <Text type="secondary">{searching ? "搜索中…" : `共 ${results.length} 条结果`}</Text>
              {selectedCount > 0 && (
                <Button type="primary" size="small" loading={installing} onClick={installSelected}>
                  安装选中 ({selectedCount})
                </Button>
              )}
            </Flex>
            <List
              dataSource={results}
              locale={{ emptyText: <Empty image={Empty.PRESENTED_IMAGE_SIMPLE} description="无搜索结果" /> }}
              renderItem={(r) => (
                <List.Item
                  actions={[r.installed ? <Tag key="i" color="success">✓ 已安装</Tag> : <Text key="n" type="secondary">{formatInstalls(r.installs)}</Text>]}
                >
                  <Space align="start">
                    <Checkbox
                      disabled={r.installed}
                      checked={!!selected[r.id]}
                      onChange={(e) => setSelected((p) => ({ ...p, [r.id]: e.target.checked }))}
                    />
                    <Flex vertical>
                      <Text strong>{r.name || r.skillId}</Text>
                      <Text code type="secondary">{r.source}</Text>
                    </Flex>
                  </Space>
                </List.Item>
              )}
            />
          </Spin>
        )}
      </Card>

      {skills.length === 0 ? (
        <Card>
          <Flex align="center" gap={16}>
            <Flex vertical flex={1}>
              <Text strong>暂无已纳管的 Skill</Text>
              <Text type="secondary">点击「扫描本地」迁移各 Agent 已有 Skill，或在上方搜索 skills.sh 一键安装</Text>
            </Flex>
            <Button type="primary" onClick={() => run(() => api.scanSkills())}>立即扫描</Button>
          </Flex>
        </Card>
      ) : (
        <List
          dataSource={skills}
          renderItem={(s) => (
            <Card size="small" style={{ marginBottom: 8 }}>
              <Flex align="center" gap={16} wrap>
                <Flex vertical flex={1} style={{ minWidth: 220 }}>
                  <Space>
                    <Text strong>{s.name}</Text>
                    {s.updateAvailable && <Tag color="blue">有更新</Tag>}
                  </Space>
                  {s.desc && <Text type="secondary" style={{ fontSize: 12 }}>{s.desc}</Text>}
                  <Text code type="secondary" ellipsis style={{ maxWidth: 560 }}>{s.source}</Text>
                </Flex>
                <Space size={4} wrap>
                  {skillAgents.map((a) => {
                    const on = !!s.targets?.[a.id];
                    return (
                      <Tag.CheckableTag
                        key={a.id}
                        checked={on}
                        onChange={() => run(() => api.toggleSkillTarget(s.id, a.id))}
                        style={on ? { background: "#1677ff", color: "#fff" } : undefined}
                      >
                        {on ? "✓ " : ""}{a.name}
                      </Tag.CheckableTag>
                    );
                  })}
                </Space>
                <Space>
                  {s.updateAvailable && (
                    <Button size="small" type="primary" onClick={() => run(() => api.updateSkill(s.id))}>更新</Button>
                  )}
                  <Popconfirm title={`删除 Skill「${s.name}」？`} okText="删除" cancelText="取消" okButtonProps={{ danger: true }} onConfirm={() => run(() => api.deleteSkill(s.id))}>
                    <Button size="small" danger>删除</Button>
                  </Popconfirm>
                </Space>
              </Flex>
            </Card>
          )}
        />
      )}
    </Flex>
  );
}

