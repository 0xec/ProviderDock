import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import type { InputRef } from "antd";
import { App as AntApp, Button, Col, Divider, Dropdown, Flex, Form, Input, InputNumber, Modal, Row, Tag, Tooltip, Typography, theme } from "antd";
import type { MenuProps } from "antd";
import { ThunderboltOutlined } from "@ant-design/icons";
import { REASONING_LEVEL_OPTIONS } from "../../utils/thinkingMapping";
import { api, type ModelSpec, type ModelsDevCandidate, type Subscription } from "../../api";

const { Text } = Typography;

function candidateKey(c: ModelsDevCandidate): string {
  return `${c.provider}::${c.modelId}`;
}

export function ParamModal({ sub, model, onClose, onDone, onPartialError }: { sub: Subscription; model: ModelSpec; onClose: () => void; onDone: (msg: string) => void; onPartialError: () => void }) {
  const { t } = useTranslation();
  const { message } = AntApp.useApp();
  const { token } = theme.useToken();
  const [ctx, setCtx] = useState<number | null>(model.contextLimitK);
  const [out, setOut] = useState<number | null>(model.maxOutputTokensK);
  const [modalities, setModalities] = useState<string[]>(model.inputModalities);
  const [reasoning, setReasoning] = useState<string[]>(model.reasoningLevels);
  const [name, setName] = useState(model.displayName || model.id);
  const [saving, setSaving] = useState(false);
  const [enriching, setEnriching] = useState(false);
  const [candidates, setCandidates] = useState<ModelsDevCandidate[]>([]);
  const [dropdownOpen, setDropdownOpen] = useState(false);
  const [applyingCandidate, setApplyingCandidate] = useState(false);
  const nameInputRef = useRef<InputRef>(null);
  const baselineRef = useRef({
    displayName: model.displayName || model.id,
    modalities: new Set(model.inputModalities),
    reasoning: new Set(model.reasoningLevels),
  });

  // 打开时聚焦显示名称输入框并全选内容，方便直接改名。
  useEffect(() => {
    const t = window.setTimeout(() => {
      nameInputRef.current?.focus();
      nameInputRef.current?.select();
    }, 50);
    return () => window.clearTimeout(t);
  }, []);

  // 当从 models.dev 重新匹配后父组件刷新了 model 数据时，同步更新表单字段。
  useEffect(() => {
    setCtx(model.contextLimitK);
    setOut(model.maxOutputTokensK);
    setModalities(model.inputModalities);
    setReasoning(model.reasoningLevels);
    baselineRef.current.modalities = new Set(model.inputModalities);
    baselineRef.current.reasoning = new Set(model.reasoningLevels);
  }, [model.contextLimitK, model.maxOutputTokensK, model.inputModalities, model.reasoningLevels]);

  const enrichFromModelsDev = async () => {
    if (enriching || saving || applyingCandidate) return;
    if (dropdownOpen) {
      setDropdownOpen(false);
      return;
    }
    setEnriching(true);
    try {
      const list = await api.searchModelsDevCandidates(sub.id, model.id);
      if (!list || list.length === 0) {
        message.warning(t("pool.paramModal.matchNotFound", { modelId: model.id }));
        return;
      }
      setCandidates(list);
      setDropdownOpen(true);
    } catch (e) {
      message.error(
        t("pool.paramModal.matchFailed", { error: e instanceof Error ? e.message : String(e) })
      );
    } finally {
      setEnriching(false);
    }
  };

  const applyCandidate = async (candidate: ModelsDevCandidate) => {
    if (applyingCandidate) return;
    setDropdownOpen(false);
    setApplyingCandidate(true);
    try {
      const msg = await api.applyModelsDevCandidate(
        sub.id,
        model.id,
        candidate.provider,
        candidate.modelId,
      );
      if (msg) await onDone(msg);
    } catch (e) {
      message.error(
        t("pool.paramModal.applyFailed", { error: e instanceof Error ? e.message : String(e) })
      );
    } finally {
      setApplyingCandidate(false);
    }
  };

  const dropdownItems: MenuProps["items"] = candidates.map((c) => {
    const label = c.provider ? `${c.provider} / ${c.modelId}` : c.modelId;
    const mods = c.inputModalities.length > 0 ? c.inputModalities.join(", ") : "—";
    return {
      key: candidateKey(c),
      label: (
        <Flex vertical gap={2} style={{ padding: "2px 0", maxWidth: 420 }}>
          <Text strong ellipsis style={{ fontSize: 13 }}>
            {label}
          </Text>
          <Text type="secondary" ellipsis style={{ fontSize: 12 }}>
            {t("pool.paramModal.candidateMeta", {
              ctx: c.contextLimitK,
              out: c.maxOutputTokensK,
              mods,
            })}
          </Text>
        </Flex>
      ),
      onClick: () => void applyCandidate(c),
    };
  });

  const save = async () => {
    if (saving || enriching) return;
    if (modalities.length === 0) {
      message.warning(t("pool.paramModal.minOneModality"));
      return;
    }
    const finalCtx = ctx && ctx >= 1 ? Math.round(ctx) : model.contextLimitK || 200;
    const finalOut = out && out >= 1 ? Math.round(out) : model.maxOutputTokensK || 16;
    setSaving(true);
    try {
      const trimmedName = name.trim();
      const base = baselineRef.current;
      let msg = await api.updateModelLimits(sub.id, model.id, finalCtx, finalOut);
      // 显示名称变化时同步保存（留空恢复为模型 ID）。
      if (trimmedName !== base.displayName) {
        msg = (await api.updateModelDisplayName(sub.id, model.id, trimmedName)) || msg;
        base.displayName = trimmedName;
      }
      // Apply modality additions BEFORE removals so backend's "keep at least 1 modality" guard never blocks replacements.
      const allMods = ["text", "image", "audio", "pdf", "video"];
      for (const md of allMods) {
        if (!base.modalities.has(md) && modalities.includes(md)) {
          msg = (await api.toggleModelModality(sub.id, model.id, md)) || msg;
          base.modalities.add(md);
        }
      }
      for (const md of allMods) {
        if (base.modalities.has(md) && !modalities.includes(md)) {
          msg = (await api.toggleModelModality(sub.id, model.id, md)) || msg;
          base.modalities.delete(md);
        }
      }
      for (const lv of ["none", "minimal", "low", "medium", "high", "xhigh", "max"]) {
        if (base.reasoning.has(lv) !== reasoning.includes(lv)) {
          msg = (await api.toggleModelReasoning(sub.id, model.id, lv)) || msg;
          if (reasoning.includes(lv)) base.reasoning.add(lv);
          else base.reasoning.delete(lv);
        }
      }
      onDone(msg || t("pool.paramModal.savedFallback"));
      onClose();
    } catch (e) {
      message.error(
        t("pool.paramModal.saveFailed", { error: e instanceof Error ? e.message : String(e) })
      );
      onPartialError();
    } finally {
      setSaving(false);
    }
  };

  const checkableTagStyle = (checked: boolean) => ({
    margin: 0,
    padding: "3px 12px",
    fontSize: 13,
    lineHeight: "20px",
    borderRadius: 6,
    border: `1px solid ${checked ? token.colorPrimary : token.colorBorder}`,
    cursor: "pointer",
    userSelect: "none" as const,
  });

  return (
    <Modal
      open
      centered
      title={
        <Flex align="center" gap={8} wrap>
          <span>{t("pool.paramModal.title")}</span>
          <Tag style={{ margin: 0, fontWeight: 400 }}>{model.id}</Tag>
        </Flex>
      }
      onCancel={onClose}
      width={580}
      footer={
        <Flex justify="space-between" align="center">
          <Dropdown
            open={dropdownOpen}
            onOpenChange={(next) => {
              if (!next) setDropdownOpen(false);
            }}
            trigger={[]}
            placement="topLeft"
            menu={{
              items: dropdownItems,
              style: {
                maxHeight: 280,
                overflowY: "auto",
                minWidth: 340,
              },
            }}
          >
            <Tooltip title={dropdownOpen ? "" : t("pool.paramModal.matchTooltip")}>
              <Button
                icon={<ThunderboltOutlined />}
                loading={enriching || applyingCandidate}
                disabled={saving}
                onClick={() => void enrichFromModelsDev()}
              >
                {t("pool.paramModal.matchButton")}
              </Button>
            </Tooltip>
          </Dropdown>
          <Flex gap={8}>
            <Button onClick={onClose} disabled={saving || enriching || applyingCandidate}>
              {t("common.cancel")}
            </Button>
            <Button
              type="primary"
              onClick={() => void save()}
              loading={saving}
              disabled={enriching || applyingCandidate}
            >
              {t("common.save")}
            </Button>
          </Flex>
        </Flex>
      }
    >
      <Form
        layout="vertical"
        style={{ marginTop: 16 }}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !saving && !e.nativeEvent.isComposing) {
            e.preventDefault();
            void save();
          }
        }}
      >
        <Form.Item
          label={t("pool.paramModal.displayName")}
          tooltip={t("pool.paramModal.displayNameTooltip")}
          style={{ marginBottom: 16 }}
        >
          <Input
            ref={nameInputRef}
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={model.id}
            allowClear
          />
        </Form.Item>
        <Row gutter={12}>
          <Col span={12}>
            <Form.Item label={t("pool.paramModal.contextLength")} style={{ marginBottom: 16 }}>
              <InputNumber
                min={1}
                max={100000}
                precision={0}
                suffix="K"
                value={ctx}
                onChange={(v) => setCtx(typeof v === "number" ? v : null)}
                style={{ width: "100%" }}
              />
            </Form.Item>
          </Col>
          <Col span={12}>
            <Form.Item label={t("pool.paramModal.maxOutput")} style={{ marginBottom: 16 }}>
              <InputNumber
                min={1}
                max={100000}
                precision={0}
                suffix="K"
                value={out}
                onChange={(v) => setOut(typeof v === "number" ? v : null)}
                style={{ width: "100%" }}
              />
            </Form.Item>
          </Col>
        </Row>
        <Divider style={{ margin: "0 0 16px" }} />
        <Form.Item
          label={t("pool.paramModal.inputModalities")}
          tooltip={t("pool.paramModal.inputModalitiesTooltip")}
          style={{ marginBottom: 16 }}
        >
          <Flex wrap gap={8}>
            {["text", "image", "audio", "pdf", "video"].map((m) => {
              const checked = modalities.includes(m);
              return (
                <Tag.CheckableTag
                  key={m}
                  checked={checked}
                  style={checkableTagStyle(checked)}
                  onChange={(nextChecked) => {
                    if (nextChecked) {
                      setModalities((prev) => (prev.includes(m) ? prev : [...prev, m]));
                    } else if (modalities.length > 1) {
                      setModalities((prev) => prev.filter((item) => item !== m));
                    }
                  }}
                >
                  {m}
                </Tag.CheckableTag>
              );
            })}
          </Flex>
        </Form.Item>
        <Form.Item
          label={t("pool.paramModal.reasoningLevels")}
          tooltip={t("pool.paramModal.reasoningLevelsTooltip")}
          style={{ marginBottom: 0 }}
        >
          <Flex wrap gap={8}>
            {REASONING_LEVEL_OPTIONS.map((option) => {
              const checked = reasoning.includes(option.id);
              return (
                <Tag.CheckableTag
                  key={option.id}
                  checked={checked}
                  style={checkableTagStyle(checked)}
                  onChange={(nextChecked) => {
                    setReasoning((prev) =>
                      nextChecked
                        ? prev.includes(option.id)
                          ? prev
                          : [...prev, option.id]
                        : prev.filter((item) => item !== option.id)
                    );
                  }}
                >
                  {option.label}
                </Tag.CheckableTag>
              );
            })}
          </Flex>
        </Form.Item>
      </Form>
    </Modal>
  );
}
