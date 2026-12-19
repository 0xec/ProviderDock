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

export interface NativeThinkingOption {
  id: CanonicalReasoningLevel;
  label: string;
  weight: number;
  tone: SemanticTone;
}

/** 订阅池勾选项共用的思考档位元数据；顺序即强度阶梯（rank 0..=6）。 */
export const REASONING_LEVEL_OPTIONS: readonly NativeThinkingOption[] = [
  { id: "none", label: "none", weight: 0, tone: "off" },
  { id: "minimal", label: "minimal", weight: 0.15, tone: "low" },
  { id: "low", label: "low", weight: 0.3, tone: "low" },
  { id: "medium", label: "medium", weight: 0.55, tone: "medium" },
  { id: "high", label: "high", weight: 0.8, tone: "high" },
  { id: "xhigh", label: "xhigh", weight: 0.92, tone: "high" },
  { id: "max", label: "max", weight: 1, tone: "max" },
];
