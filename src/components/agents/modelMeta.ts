import type { ModelSpec } from "../../api";

const MODALITY_LABELS: Record<string, string> = {
  text: "文本",
  image: "图片",
  video: "视频",
  audio: "音频",
  pdf: "PDF",
};

/** 将模型上下文长度（单位 K）格式化为紧凑标签，例如 200K、1M。 */
export function formatContextLimit(contextLimitK: number): string {
  if (!Number.isFinite(contextLimitK) || contextLimitK <= 0) return "";
  if (contextLimitK >= 1000) {
    const m = contextLimitK / 1000;
    return `${Number.isInteger(m) ? m : +m.toFixed(1)}M`;
  }
  return `${contextLimitK}K`;
}

/** 提取用于模型选择卡片展示的紧凑能力标签。 */
export function getModelCapabilityTags(model: ModelSpec): {
  label: string;
  tooltip?: string;
}[] {
  const tags: { label: string; tooltip?: string }[] = [];
  const mods = (model.inputModalities ?? []).map((m) => m.toLowerCase());
  const richMods = mods.filter((m) => m !== "text");

  if (richMods.length > 0) {
    for (const mod of richMods) {
      tags.push({ label: MODALITY_LABELS[mod] ?? mod });
    }
  } else if (mods.includes("text")) {
    tags.push({ label: MODALITY_LABELS.text });
  }

  const reasoning = (model.reasoningLevels ?? []).filter(
    (lv) => lv.toLowerCase() !== "none"
  );
  if (reasoning.length > 0) {
    tags.push({
      label: "思考",
      tooltip: `支持思考档位：${reasoning.join(" / ")}`,
    });
  }

  return tags;
}
