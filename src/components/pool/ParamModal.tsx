import { useEffect, useRef, useState } from "react";
import type { InputRef } from "antd";
import { App as AntApp, Checkbox, Col, Form, Input, InputNumber, Modal, Row } from "antd";
import { REASONING_LEVEL_OPTIONS } from "../../utils/thinkingMapping";
import { api, type ModelSpec, type Subscription } from "../../api";

export function ParamModal({ sub, model, onClose, onDone, onPartialError }: { sub: Subscription; model: ModelSpec; onClose: () => void; onDone: (msg: string) => void; onPartialError: () => void }) {
  const { message } = AntApp.useApp();
  const [ctx, setCtx] = useState<number | null>(model.contextLimitK);
  const [out, setOut] = useState<number | null>(model.maxOutputTokensK);
  const [modalities, setModalities] = useState<string[]>(model.inputModalities);
  const [reasoning, setReasoning] = useState<string[]>(model.reasoningLevels);
  const [name, setName] = useState(model.displayName || model.id);
  const [saving, setSaving] = useState(false);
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

  const save = async () => {
    if (saving) return;
    if (modalities.length === 0) {
      message.warning("至少保留一个输入模态");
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
      onDone(msg || "已保存参数");
      onClose();
    } catch (e) {
      message.error(`保存参数失败: ${e instanceof Error ? e.message : String(e)}`);
      onPartialError();
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal open title={`编辑模型 · ${model.id}`} onCancel={onClose} onOk={save} confirmLoading={saving} okText="保存" width={520}>
      <Form layout="vertical" style={{ marginTop: 12 }} onKeyDown={(e) => { if (e.key === "Enter" && !saving && !e.nativeEvent.isComposing) { e.preventDefault(); void save(); } }}>
        <Form.Item label="显示名称" extra="仅用于界面展示，留空则默认使用模型 ID">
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
            <Form.Item label="上下文 (K)">
              <InputNumber min={1} max={100000} precision={0} value={ctx} onChange={(v) => setCtx(typeof v === "number" ? v : null)} style={{ width: "100%" }} />
            </Form.Item>
          </Col>
          <Col span={12}>
            <Form.Item label="输出 (K)">
              <InputNumber min={1} max={100000} precision={0} value={out} onChange={(v) => setOut(typeof v === "number" ? v : null)} style={{ width: "100%" }} />
            </Form.Item>
          </Col>
        </Row>
        <Form.Item label="输入模态">
          <Checkbox.Group
            value={modalities}
            onChange={(v) => {
              const next = v as string[];
              if (next.length > 0) setModalities(next);
            }}
            options={["text", "image", "audio", "pdf", "video"]}
          />
        </Form.Item>
        <Form.Item label="思考强度">
          <Checkbox.Group
            value={reasoning}
            onChange={(v) => setReasoning(v as string[])}
            options={REASONING_LEVEL_OPTIONS.map((option) => ({
              label: option.label,
              value: option.id,
            }))}
          />
        </Form.Item>
      </Form>
    </Modal>
  );
}
