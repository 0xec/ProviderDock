import type { TFunction } from "i18next";
import type { ModelSpec } from "../../api";

/** 将模型上下文长度（单位 K）格式化为紧凑标签，例如 200K、1M。 */
export function formatContextLimit(contextLimitK: number): string {
  if (!Number.isFinite(contextLimitK) || contextLimitK <= 0) return "";
  if (contextLimitK >= 1000) {
    const m = contextLimitK / 1000;
    return `${Number.isInteger(m) ? m : +m.toFixed(1)}M`;
  }
  return `${contextLimitK}K`;
}

function modalityLabel(mod: string, t: TFunction): string {
  switch (mod) {
    case "text":
      return t("agents.modality.text");
    case "image":
      return t("agents.modality.image");
    case "video":
      return t("agents.modality.video");
    case "audio":
      return t("agents.modality.audio");
    case "pdf":
      return t("agents.modality.pdf");
    default:
      return mod;
  }
}

/** 提取用于模型选择卡片展示的紧凑能力标签。 */
export function getModelCapabilityTags(model: ModelSpec, t: TFunction): {
  label: string;
  tooltip?: string;
}[] {
  const tags: { label: string; tooltip?: string }[] = [];
  const mods = (model.inputModalities ?? []).map((m) => m.toLowerCase());
  const richMods = mods.filter((m) => m !== "text");

  if (richMods.length > 0) {
    for (const mod of richMods) {
      tags.push({ label: modalityLabel(mod, t) });
    }
  } else if (mods.includes("text")) {
    tags.push({ label: modalityLabel("text", t) });
  }

  const reasoning = (model.reasoningLevels ?? []).filter(
    (lv) => lv.toLowerCase() !== "none"
  );
  if (reasoning.length > 0) {
    tags.push({
      label: t("agents.capability.thinking"),
      tooltip: t("agents.capability.thinkingTooltip", {
        levels: reasoning.join(" / "),
      }),
    });
  }

  return tags;
}
