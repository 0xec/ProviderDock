import type { AgentInfo, Subscription } from "../api";

/** 原生思考档位标识，取值与 ModelSpec.reasoningLevels 保持一致。 */
export type CanonicalReasoningLevel =
  | "none"
  | "minimal"
  | "low"
  | "medium"
  | "high"
  | "xhigh"
  | "max";

/** 思考强度的视觉语义色键。 */
export type SemanticTone = "off" | "low" | "medium" | "high" | "max";

/** 同一 Agent 下唯一确定一条绑定的复合键：订阅 ID + 模型 ID。 */
export type BindingKey = `${string}::${string}`;

export interface NativeThinkingOption {
  id: CanonicalReasoningLevel;
  label: string;
  weight: number;
  tone: SemanticTone;
}

export interface ModelThinkingSchema {
  bindingKey: BindingKey;
  subId: string;
  subName: string;
  modelId: string;
  name: string;
  showSubBadge: boolean;
  options: NativeThinkingOption[];
}

export interface MappingItem {
  bindingKey: BindingKey;
  optionId: CanonicalReasoningLevel;
  tierId: string;
}

export interface ThinkingModelSource {
  bindingKey: BindingKey;
  subId: string;
  subName: string;
  modelId: string;
  name: string;
  reasoningLevels: string[];
}

export interface ThinkingSourceResult {
  models: ModelThinkingSchema[];
  hiddenNoThinkingCount: number;
}

/** 订阅池勾选项与桑基图共用的档位元数据；label 必须与订阅池展示完全一致。 */
export const REASONING_LEVEL_OPTIONS: readonly NativeThinkingOption[] = [
  { id: "none", label: "none", weight: 0, tone: "off" },
  { id: "minimal", label: "minimal", weight: 0.15, tone: "low" },
  { id: "low", label: "low", weight: 0.3, tone: "low" },
  { id: "medium", label: "medium", weight: 0.55, tone: "medium" },
  { id: "high", label: "high", weight: 0.8, tone: "high" },
  { id: "xhigh", label: "xhigh", weight: 0.92, tone: "high" },
  { id: "max", label: "max", weight: 1, tone: "max" },
];

const CANONICAL_OPTIONS = REASONING_LEVEL_OPTIONS;

/** 将后端字符串列表转换为与订阅池勾选项一致的原生档位。 */
export function buildNativeOptions(reasoningLevels: string[]): NativeThinkingOption[] {
  const declared = new Set(reasoningLevels);
  return CANONICAL_OPTIONS.filter((option) => declared.has(option.id));
}

/** 按 Agent 绑定顺序构建左侧数据，并过滤未开启思考能力的模型。 */
export function buildThinkingModels(
  agent: Pick<AgentInfo, "bindings">,
  subscriptions: Subscription[]
): ThinkingSourceResult {
  const subscriptionsById = new Map(subscriptions.map((sub) => [sub.id, sub]));
  const modelIdCounts = new Map<string, number>();
  for (const binding of agent.bindings) {
    modelIdCounts.set(binding.modelId, (modelIdCounts.get(binding.modelId) ?? 0) + 1);
  }

  const sources: ThinkingModelSource[] = [];
  let hiddenNoThinkingCount = 0;
  for (const binding of agent.bindings) {
    const spec = subscriptionsById
      .get(binding.subId)
      ?.models.find((model) => model.id === binding.modelId);
    const reasoningLevels = spec?.reasoningLevels ?? [];
    const bindingKey = `${binding.subId}::${binding.modelId}` as BindingKey;
    if (reasoningLevels.length === 0) {
      hiddenNoThinkingCount += 1;
      continue;
    }
    sources.push({
      bindingKey,
      subId: binding.subId,
      subName: binding.subName || subscriptionsById.get(binding.subId)?.name || binding.subId,
      modelId: binding.modelId,
      name: spec?.displayName || binding.modelDisplayName || binding.modelId,
      reasoningLevels,
    });
  }

  return {
    hiddenNoThinkingCount,
    models: sources.map((source) => ({
      bindingKey: source.bindingKey,
      subId: source.subId,
      subName: source.subName,
      modelId: source.modelId,
      name: source.name,
      showSubBadge: (modelIdCounts.get(source.modelId) ?? 0) > 1,
      options: buildNativeOptions(source.reasoningLevels),
    })),
  };
}

export type ThinkingTier = NonNullable<AgentInfo["thinkingTiers"]>[number];

export type ThinkingForwardMode = NonNullable<AgentInfo["thinkingForwardMode"]>;

export type ThinkingLevelMappings = NonNullable<AgentInfo["thinkingLevelMappings"]>;

/** 将后端持久化结构转换为 UI 的受控映射数组。 */
export function normalizeMappings(mappings: ThinkingLevelMappings | undefined): MappingItem[] {
  if (!mappings) return [];
  const result: MappingItem[] = [];
  for (const [key, tiers] of Object.entries(mappings)) {
    for (const [tierId, optionId] of Object.entries(tiers)) {
      result.push({
        bindingKey: key as BindingKey,
        tierId,
        optionId: optionId as CanonicalReasoningLevel,
      });
    }
  }
  return result;
}

/** 将 UI 映射数组序列化为后端持久化结构，空订阅键不写入。 */
export function serializeMappings(mappings: MappingItem[]): ThinkingLevelMappings {
  const result: ThinkingLevelMappings = {};
  for (const mapping of mappings) {
    const tiers = result[mapping.bindingKey] ?? {};
    tiers[mapping.tierId] = mapping.optionId;
    result[mapping.bindingKey] = tiers;
  }
  return result;
}

/**
 * 智能推荐：遍历所有模型与档位组合，选取权重距离最小的原生档位。
 * 等距时选择权重更低的一项，保证结果确定且更保守。
 */
export function buildRecommendedMappings(
  models: ModelThinkingSchema[],
  tiers: ThinkingTier[]
): MappingItem[] {
  const result: MappingItem[] = [];
  for (const model of models) {
    for (const tier of tiers) {
      if (model.options.length === 0) continue;
      let best = model.options[0];
      for (const option of model.options) {
        const optionDistance = Math.abs(option.weight - tier.targetWeight);
        const bestDistance = Math.abs(best.weight - tier.targetWeight);
        if (
          optionDistance < bestDistance ||
          (optionDistance === bestDistance && option.weight < best.weight)
        ) {
          best = option;
        }
      }
      result.push({ bindingKey: model.bindingKey, optionId: best.id, tierId: tier.id });
    }
  }
  return result;
}

/** 生成两端水平切入的闭合三次贝塞尔桑基流带。 */
export function buildRibbonPath(
  x1: number,
  y1Top: number,
  y1Bottom: number,
  x2: number,
  y2Top: number,
  y2Bottom: number
): string {
  const dx = Math.max(24, (x2 - x1) * 0.48);
  return [
    `M ${x1} ${y1Top}`,
    `C ${x1 + dx} ${y1Top}, ${x2 - dx} ${y2Top}, ${x2} ${y2Top}`,
    `L ${x2} ${y2Bottom}`,
    `C ${x2 - dx} ${y2Bottom}, ${x1 + dx} ${y1Bottom}, ${x1} ${y1Bottom}`,
    "Z",
  ].join(" ");
}

/** 生成拖拽时固定宽度的实时预览流带。 */
export function buildDragPreviewPath(
  x1: number,
  y1Center: number,
  x2: number,
  y2Center: number,
  halfThickness = 9
): string {
  const dx = Math.max(28, Math.abs(x2 - x1) * 0.45);
  return [
    `M ${x1} ${y1Center - halfThickness}`,
    `C ${x1 + dx} ${y1Center - halfThickness}, ${x2 - dx} ${y2Center - halfThickness}, ${x2} ${y2Center - halfThickness}`,
    `L ${x2} ${y2Center + halfThickness}`,
    `C ${x2 - dx} ${y2Center + halfThickness}, ${x1 + dx} ${y1Center + halfThickness}, ${x1} ${y1Center + halfThickness}`,
    "Z",
  ].join(" ");
}
