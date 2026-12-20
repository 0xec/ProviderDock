//! Harness thinking-tier definitions and incoming request detection helpers.

use crate::model::WireProtocol;
use serde_json::Value;

/// Harness 向用户暴露的思考档位（用于自动映射预览表列）。
///
/// `id` 是 harness 私有命名空间（如 `off`、`low`、`xhigh`），
/// 在网关运行时按自动映射规则落到模型实际声明的 `ModelSpec.reasoningLevels`。
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessThinkingTier {
    pub id: String,
    pub label: String,
    pub desc: String,
    /// 0.0 ~ 1.0，保留供档位语义权重参考。
    pub target_weight: f64,
    /// 语义色键："off" | "low" | "medium" | "high" | "max"。
    pub tone: String,
}

/// Harness 的思考参数转发模式；网关运行时按此分派自动映射改写策略。
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThinkingForwardMode {
    /// schema 与 PD 七档同构：缺失档位按方向自动映射后改写，命中则透传（opencode/omp/codex/kimi/dsh）。
    CanonicalPassthrough,
    /// 档位清单是 harness 私有的，但线协议字段与标准同名：缺失档位自动映射后写同名字段。
    PrivateSchema,
    /// 别名继承架构：配置层无法逐档声明（behavesAs），仅在网关运行时按方向自动映射改写
    /// （claude-desktop / claude）。
    AliasInherited,
    /// harness 配置无思考字段：任何情况下不干预请求。
    PassthroughIdentity,
}

/// 入站请求携带的思考状态（网关 Step 1 识别产出）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IncomingThinking {
    /// 未携带任何思考字段——不主动注入，除非 off 档显式映射且目标非 none。
    Absent,
    /// 显式关闭（`"none"`/`"off"`/`thinking.type == "disabled"` 等）。
    ExplicitOff,
    /// 携带档位（已归一化为 harness 标准档位 ID；Anthropic budget 经桶划分后的桶名）。
    Tier(String),
}

/// 与 PD 七档同构的 harness（OpenCode / omp / Codex / DSH / Kimi / Pi 等）的标准档位清单，
/// 含关闭档。各子类直接复用，避免跨文件硬编码。
pub fn canonical_thinking_tiers() -> Vec<HarnessThinkingTier> {
    vec![
        HarnessThinkingTier {
            id: "off".into(),
            label: "Off".into(),
            desc: "不启用思考，直接输出".into(),
            target_weight: 0.0,
            tone: "off".into(),
        },
        HarnessThinkingTier {
            id: "minimal".into(),
            label: "minimal".into(),
            desc: "极轻量校验".into(),
            target_weight: 0.15,
            tone: "low".into(),
        },
        HarnessThinkingTier {
            id: "low".into(),
            label: "low".into(),
            desc: "低预算快速响应".into(),
            target_weight: 0.3,
            tone: "low".into(),
        },
        HarnessThinkingTier {
            id: "medium".into(),
            label: "medium".into(),
            desc: "标准推理".into(),
            target_weight: 0.55,
            tone: "medium".into(),
        },
        HarnessThinkingTier {
            id: "high".into(),
            label: "high".into(),
            desc: "高预算深度推理".into(),
            target_weight: 0.8,
            tone: "high".into(),
        },
        HarnessThinkingTier {
            id: "xhigh".into(),
            label: "xhigh".into(),
            desc: "超高预算".into(),
            target_weight: 0.92,
            tone: "high".into(),
        },
        HarnessThinkingTier {
            id: "max".into(),
            label: "max".into(),
            desc: "最大思考预算".into(),
            target_weight: 1.0,
            tone: "max".into(),
        },
    ]
}

/// Claude Code / Desktop 的 Effort 界面名称（英文标题式）。
pub fn claude_thinking_tiers() -> Vec<HarnessThinkingTier> {
    let mut tiers: Vec<HarnessThinkingTier> = canonical_thinking_tiers()
        .into_iter()
        .filter(|t| t.id != "minimal")
        .collect();
    for tier in &mut tiers {
        let label = match tier.id.as_str() {
            "low" => "Low",
            "medium" => "Medium",
            "high" => "High",
            "xhigh" => "Xhigh",
            "max" => "Max",
            _ => "Off",
        };
        tier.label = label.into();
    }
    tiers
}

/// 父类默认的入站档位识别：按线协议读取字段并归一化为 `IncomingThinking`。
///
/// - `OpenAiChat`：`reasoning_effort`；
/// - `OpenAiResponses`：`reasoning.effort`；
/// - `Anthropic`：`output_config.effort` → `thinking.budget_tokens`（按桶）→ `thinking.type`。
///
/// 子类一般无需覆写；需要私有归档规则（如 Antigravity 剥 model 后缀）时覆写
/// `Agent::incoming_tier_of` 而非本函数。
pub fn default_read_incoming_thinking(req: &Value, protocol: WireProtocol) -> IncomingThinking {
    let off_like = |s: &str| {
        let l = s.trim().to_ascii_lowercase();
        l == "none" || l == "off" || l == "disabled"
    };
    match protocol {
        WireProtocol::OpenAiChat => {
            if let Some(s) = req
                .get("reasoning_effort")
                .or_else(|| req.pointer("/chat_template_kwargs/reasoning_effort"))
                .or_else(|| req.pointer("/reasoning/effort"))
                .and_then(|v| v.as_str())
            {
                return if off_like(s) {
                    IncomingThinking::ExplicitOff
                } else {
                    IncomingThinking::Tier(s.trim().to_ascii_lowercase())
                };
            }
            if req
                .get("enable_thinking")
                .or_else(|| req.pointer("/chat_template_kwargs/enable_thinking"))
                .and_then(|v| v.as_bool())
                == Some(false)
            {
                return IncomingThinking::ExplicitOff;
            }
            if let Some(ty) = req.pointer("/thinking/type").and_then(|v| v.as_str()) {
                if off_like(ty) {
                    return IncomingThinking::ExplicitOff;
                }
            }
            if let Some(effort) = req.pointer("/thinking/effort").and_then(|v| v.as_str()) {
                return if off_like(effort) {
                    IncomingThinking::ExplicitOff
                } else {
                    IncomingThinking::Tier(effort.trim().to_ascii_lowercase())
                };
            }
            IncomingThinking::Absent
        }
        WireProtocol::OpenAiResponses => req
            .get("reasoning")
            .and_then(|r| r.get("effort"))
            .and_then(|v| v.as_str())
            .map(|s| {
                if off_like(s) {
                    IncomingThinking::ExplicitOff
                } else {
                    IncomingThinking::Tier(s.trim().to_ascii_lowercase())
                }
            })
            .unwrap_or(IncomingThinking::Absent),
        WireProtocol::Anthropic => {
            if let Some(e) = req
                .pointer("/output_config/effort")
                .and_then(|v| v.as_str())
            {
                return if off_like(e) {
                    IncomingThinking::ExplicitOff
                } else {
                    IncomingThinking::Tier(e.trim().to_ascii_lowercase())
                };
            }
            let thinking = req.get("thinking");
            let ty = thinking
                .and_then(|t| t.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if off_like(ty) {
                return IncomingThinking::ExplicitOff;
            }
            if let Some(b) = thinking
                .and_then(|t| t.get("budget_tokens"))
                .and_then(|v| v.as_i64())
            {
                // 与 protocol/ir/effort.rs::bucket_budget 同尺：<=1024 minimal，<=3000 low，
                // <=12000 medium，<=24000 high，其余 xhigh（max 仅在显式 effort 时成立）。
                let tier = if b <= 1024 {
                    "minimal"
                } else if b <= 3000 {
                    "low"
                } else if b <= 12000 {
                    "medium"
                } else if b <= 24000 {
                    "high"
                } else {
                    "xhigh"
                };
                return IncomingThinking::Tier(tier.to_string());
            }
            if ty == "adaptive" {
                // adaptive 且未给 budget/effort：归均衡档；无 medium 档的 harness 由
                // incoming_tier_of 覆写就近归档。
                return IncomingThinking::Tier("medium".to_string());
            }
            if ty.is_empty() {
                IncomingThinking::Absent
            } else {
                IncomingThinking::Tier(ty.to_ascii_lowercase())
            }
        }
    }
}

