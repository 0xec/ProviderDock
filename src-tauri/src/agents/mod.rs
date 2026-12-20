pub mod antigravity;
// pub mod antigravity_cli; // Antigravity CLI 已停用：wrapper 与独立配置目录已清理，与桌面版共用 ~/.gemini
pub mod claude_code;
pub mod claude_desktop;
pub mod codebuddy;
pub mod codex;
pub mod config_io;
pub mod env_policy;
pub mod dsh;
pub mod grok_build;
pub mod kimi;
pub mod mcp_bridge_config;
pub mod mimocode;
pub mod omp;
pub mod opencode;
pub mod pi;
pub mod probe;
pub mod qwen;
pub mod zcode;

pub use probe::BackgroundProbeKind;

use crate::model::{
    ordered_bindings_default_first, AgentBinding, AgentConfigPlan, ModelSpec, SubscriptionAccount,
    WireProtocol,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::env;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDescriptor {
    pub id: String,
    pub display_name: String,
    pub icon_glyph: String,
    pub supports_multi_provider: bool,
    pub primary_config_path: String,
    pub skills_dir: String,
}

pub struct PlanCtx<'a> {
    pub plan: &'a AgentConfigPlan,
    pub subscriptions: &'a [SubscriptionAccount],
}

impl<'a> PlanCtx<'a> {
    pub fn find_sub(&self, sub_id: &str) -> Option<&'a SubscriptionAccount> {
        self.subscriptions.iter().find(|s| s.id == sub_id)
    }
    pub fn find_spec(&self, sub_id: &str, model_id: &str) -> Option<&'a ModelSpec> {
        self.find_sub(sub_id)
            .and_then(|s| s.models.iter().find(|m| m.id == model_id))
    }
    pub fn ordered(&self) -> Vec<AgentBinding> {
        ordered_bindings_default_first(self.plan)
    }
    /// 返回写入 Agent 配置时的模型显示名称：与用户设置完全一致，未设置时回退为模型 ID。
    pub fn model_display_name(&self, sub_id: &str, model_id: &'a str) -> &'a str {
        self.find_spec(sub_id, model_id)
            .map(|sp| sp.display_name_for_user())
            .unwrap_or(model_id)
    }
    /// 在代理模式下为跨订阅同名的模型生成不冲突的暴露 ID 与区分显示名。
    pub fn exposed_model_map(&self) -> HashMap<(String, String), ExposedBindingInfo> {
        build_exposed_model_map(self.plan, self.subscriptions)
    }
}

/// 代理模式下单个绑定对外暴露的模型 ID 与展示名称。
#[derive(Clone, Debug)]
pub struct ExposedBindingInfo {
    pub exposed_id: String,
    pub display_name: String,
}

/// 将任意名称规范化为小写 ASCII slug（`[a-z0-9-]`），为空时返回 `None`。
pub fn sanitize_ascii_slug(raw: &str) -> Option<String> {
    let mut base = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch);
            prev_dash = false;
        } else if !prev_dash && !base.is_empty() {
            base.push('-');
            prev_dash = true;
        }
    }
    while base.ends_with('-') {
        base.pop();
    }
    if base.is_empty() {
        None
    } else {
        Some(base)
    }
}

/// 为模型展示名附带 Provider（订阅）名称：`模型名 (Provider)`。
/// 若基础展示名已包含该 Provider 名称（忽略大小写），则不重复追加。
pub fn format_model_display_with_provider(
    base_display: &str,
    sub: Option<&SubscriptionAccount>,
    sub_id: &str,
) -> String {
    let sub_label = sub
        .map(|s| s.name.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(sub_id);
    if sub_label.is_empty()
        || base_display
            .to_ascii_lowercase()
            .contains(&sub_label.to_ascii_lowercase())
    {
        base_display.to_string()
    } else {
        format!("{} ({})", base_display, sub_label)
    }
}

/// 为 `plan` 中的所有 `(sub_id, model_id)` 绑定计算暴露给 Agent 的模型 ID 与显示名。
///
/// 所有绑定在展示名称中附带 ` (Provider)` 后缀，便于区分不同 Provider 下的模型；
/// 当同一 `model_id` 在代理模式下出现在多个不同订阅中时，暴露 ID 自动追加 `@<sub_slug>` 后缀，
/// 避免按模型 ID 索引的 Agent 将多个 Provider 的同名模型合并。
pub fn build_exposed_model_map(
    plan: &AgentConfigPlan,
    subscriptions: &[SubscriptionAccount],
) -> HashMap<(String, String), ExposedBindingInfo> {
    let ordered = ordered_bindings_default_first(plan);
    let mut result = HashMap::new();

    if plan.route_mode != "proxy" {
        for b in &ordered {
            if b.model_id.trim().is_empty() {
                continue;
            }
            let sub = subscriptions.iter().find(|s| s.id == b.sub_id);
            let base_display = sub
                .and_then(|s| s.models.iter().find(|m| m.id == b.model_id))
                .map(|m| m.display_name_for_user().to_string())
                .unwrap_or_else(|| b.model_id.clone());
            let display_name = format_model_display_with_provider(&base_display, sub, &b.sub_id);
            result
                .entry((b.sub_id.clone(), b.model_id.clone()))
                .or_insert(ExposedBindingInfo {
                    exposed_id: b.model_id.clone(),
                    display_name,
                });
        }
        return result;
    }

    let mut subs_per_model: HashMap<&str, HashSet<&str>> = HashMap::new();
    for b in &ordered {
        if !b.model_id.trim().is_empty() {
            subs_per_model
                .entry(b.model_id.as_str())
                .or_default()
                .insert(b.sub_id.as_str());
        }
    }

    let mut used_sub_slugs = HashSet::new();
    let mut sub_slugs: HashMap<String, String> = HashMap::new();
    for b in &ordered {
        if b.model_id.trim().is_empty() || sub_slugs.contains_key(&b.sub_id) {
            continue;
        }
        let sub = subscriptions.iter().find(|s| s.id == b.sub_id);
        let base_slug = sub
            .and_then(|s| sanitize_ascii_slug(&s.name))
            .or_else(|| sanitize_ascii_slug(&b.sub_id))
            .unwrap_or_else(|| "sub".to_string());
        let slug = if used_sub_slugs.insert(base_slug.clone()) {
            base_slug
        } else {
            let mut idx = 2usize;
            loop {
                let candidate = format!("{}-{}", base_slug, idx);
                if used_sub_slugs.insert(candidate.clone()) {
                    break candidate;
                }
                idx += 1;
            }
        };
        sub_slugs.insert(b.sub_id.clone(), slug);
    }

    let mut used_exposed_ids: HashSet<String> = HashSet::new();
    // 先保留非冲突的原始 model_id，避免后续生成的带后缀 ID 意外碰撞。
    for b in &ordered {
        if b.model_id.trim().is_empty() {
            continue;
        }
        let is_colliding = subs_per_model
            .get(b.model_id.as_str())
            .is_some_and(|s| s.len() > 1);
        if !is_colliding {
            used_exposed_ids.insert(b.model_id.clone());
        }
    }

    for b in &ordered {
        if b.model_id.trim().is_empty() {
            continue;
        }
        let key = (b.sub_id.clone(), b.model_id.clone());
        if result.contains_key(&key) {
            continue;
        }
        let sub = subscriptions.iter().find(|s| s.id == b.sub_id);
        let base_display = sub
            .and_then(|s| s.models.iter().find(|m| m.id == b.model_id))
            .map(|m| m.display_name_for_user().to_string())
            .unwrap_or_else(|| b.model_id.clone());
        let is_colliding = subs_per_model
            .get(b.model_id.as_str())
            .is_some_and(|s| s.len() > 1);
        let display_name = format_model_display_with_provider(&base_display, sub, &b.sub_id);
        if !is_colliding {
            result.insert(
                key,
                ExposedBindingInfo {
                    exposed_id: b.model_id.clone(),
                    display_name,
                },
            );
            continue;
        }

        let slug = sub_slugs
            .get(&b.sub_id)
            .map(String::as_str)
            .unwrap_or("sub");
        let base_exposed = format!("{}@{}", b.model_id, slug);
        let exposed_id = if used_exposed_ids.insert(base_exposed.clone()) {
            base_exposed
        } else {
            let mut idx = 2usize;
            loop {
                let candidate = format!("{}-{}", base_exposed, idx);
                if used_exposed_ids.insert(candidate.clone()) {
                    break candidate;
                }
                idx += 1;
            }
        };

        result.insert(
            key,
            ExposedBindingInfo {
                exposed_id,
                display_name,
            },
        );
    }

    result
}

pub struct GatewayLocalResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrentConfigView {
    pub path: String,
    pub exists: bool,
    pub content: String,
}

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

/// 检查命令是否存在于 PATH 或常见安装目录，避免 GUI 应用继承的 PATH 不完整。
pub fn command_exists(command: &str) -> bool {
    let mut dirs = vec![];
    if let Some(path) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path));
    }
    if let Some(home) = env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.extend([
            home.join(".local/bin"),
            home.join(".bun/bin"),
            home.join(".npm-global/bin"),
        ]);
    }
    if let Some(profile) = env::var_os("USERPROFILE") {
        let profile = PathBuf::from(profile);
        dirs.extend([
            profile.join(".local/bin"),
            profile.join(".bun/bin"),
            profile.join("AppData/Roaming/npm"),
            profile.join(".cargo/bin"),
            profile.join("scoop/shims"),
        ]);
    }
    if let Some(scoop) = env::var_os("SCOOP") {
        dirs.push(PathBuf::from(scoop).join("shims"));
    }
    if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local_app_data).join("Microsoft/WinGet/Links"));
    }
    if let Some(choco) = env::var_os("ChocolateyInstall") {
        dirs.push(PathBuf::from(choco).join("bin"));
    } else if let Some(program_data) = env::var_os("ProgramData") {
        dirs.push(PathBuf::from(program_data).join("chocolatey/bin"));
    }
    dirs.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    let dirs_check = |dir: &PathBuf| {
        if cfg!(windows) {
            ["exe", "cmd", "bat", "ps1"]
                .iter()
                .any(|ext| dir.join(format!("{}.{}", command, ext)).is_file())
        } else {
            dir.join(command).is_file()
        }
    };
    dirs.iter().any(dirs_check)
}

/// 检查桌面应用是否安装；不把残留配置目录视为安装依据。
pub fn application_exists(names: &[&str]) -> bool {
    #[cfg(target_os = "macos")]
    {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = env::var_os("HOME") {
            roots.push(PathBuf::from(home).join("Applications"));
        }
        names.iter().any(|name| {
            roots
                .iter()
                .any(|root| root.join(format!("{}.app", name)).is_dir())
        })
    }
    #[cfg(windows)]
    {
        let mut roots = vec![];
        for key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(value) = env::var_os(key) {
                let p = PathBuf::from(value);
                if key == "LOCALAPPDATA" {
                    roots.push(p.join("Programs"));
                }
                roots.push(p);
            }
        }
        names.iter().any(|name| {
            roots.iter().any(|root| {
                root.join(format!("{}.exe", name)).is_file()
                    || root.join(name).join(format!("{}.exe", name)).is_file()
            })
        })
    }
    #[cfg(target_os = "linux")]
    {
        let mut roots = vec![PathBuf::from("/usr/share/applications")];
        if let Some(data_home) = env::var_os("XDG_DATA_HOME") {
            roots.push(PathBuf::from(data_home).join("applications"));
        }
        if let Some(home) = env::var_os("HOME") {
            roots.push(PathBuf::from(home).join(".local/share/applications"));
        }
        return names.iter().any(|name| {
            let prefix = format!("{}.", name.to_lowercase());
            roots.iter().any(|root| {
                std::fs::read_dir(root).ok().is_some_and(|entries| {
                    entries.flatten().any(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .to_lowercase()
                            .starts_with(&prefix)
                    })
                })
            })
        });
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        let _ = names;
        false
    }
}

/// 检查用户主目录下的配置目录是否存在（兼容 Scoop / Winget / Store / 便携版等非标准安装）。
pub fn config_dir_exists(path: &str) -> bool {
    crate::paths::expand_home(path).is_dir()
}

/// Core Agent abstraction.
///
/// Adding a new Agent only requires implementing `Agent` in `agents/<name>.rs`
/// and registering it in `AgentRegistry::init` — zero edits needed in gateway, ops, or state.
pub trait Agent: Send + Sync {
    fn id(&self) -> &str;
    fn descriptor(&self) -> AgentDescriptor;
    fn icon_file(&self) -> &str;

    /// 是否真实安装在系统中；默认按同名的 CLI 命令检测。
    fn is_installed(&self) -> bool {
        command_exists(self.id())
    }

    /// Path shown in UI (can be dynamic, e.g. Claude Desktop).
    fn display_config_path(&self) -> String {
        self.descriptor().primary_config_path
    }

    // ---- Local config / MCP management ----

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String;
    /// 生成与最终写入磁盘一致的完整主配置预览（对将 MCP 合并进同一主配置文件的 Agent 额外合并 `mcp_servers`）。
    fn preview_config_with_mcp(&self, ctx: &PlanCtx<'_>, _mcp_servers: &[Value]) -> String {
        self.preview_config(ctx)
    }
    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String>;
    fn restore(&self) -> Result<(), String>;
    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String>;
    fn scan_mcp(&self) -> Vec<Value>;

    /// 读取当前磁盘上的主配置文件原始内容（供未启用态与已启用态双视图预览）。
    fn read_current_config(&self) -> Result<CurrentConfigView, String> {
        let raw_path = self.display_config_path();
        if raw_path.trim().is_empty() {
            return Ok(CurrentConfigView {
                path: String::new(),
                exists: false,
                content: String::new(),
            });
        }
        let real = crate::paths::expand_home(&raw_path);
        if !real.is_file() {
            return Ok(CurrentConfigView {
                path: raw_path,
                exists: false,
                content: String::new(),
            });
        }
        let content = std::fs::read_to_string(&real)
            .map_err(|e| format!("无法读取配置文件 {}：{}", real.display(), e))?;
        Ok(CurrentConfigView {
            path: raw_path,
            exists: true,
            content,
        })
    }

    /// 恢复对应 harness 的本地配置文件为官方出厂默认配置。
    fn reset_to_factory_default(&self) -> Result<String, String>;

    // ---- Gateway ingress / egress adaptation ----

    /// Default wire protocol this agent speaks when path detection is ambiguous.
    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiChat
    }

    /// Detect incoming wire protocol for a gateway request path.
    fn detect_ingress_protocol(&self, path: &str) -> WireProtocol {
        WireProtocol::detect_from_path(path).unwrap_or_else(|| self.default_ingress_protocol())
    }

    /// Public model identifier exposed to this agent (e.g. Claude Desktop alias mapping).
    fn public_model_id(&self, _index: usize, model_id: &str) -> String {
        model_id.to_string()
    }

    /// Normalize an incoming model id from this agent before matching against bindings.
    fn normalize_incoming_model(&self, model_id: &str) -> String {
        model_id.to_string()
    }

    /// Extract a client-provided session id from headers/body if available.
    fn extract_session_id(&self, headers: &[(String, String)], _body: &Value) -> Option<String> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("commandcode-session-id"))
            .or_else(|| {
                headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("x-session-id"))
            })
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    /// 该 Agent 是否提供「锁定辅助模型」开关。默认没有。
    fn supports_auxiliary_model_lock(&self) -> bool {
        false
    }

    /// 是否由网关把“无非空 tools/functions 的单轮小请求”判定为客户端后台探针，
    /// 并改道到该 Agent 的当前活跃模型（默认绑定）。
    ///
    /// 默认关闭。支持该特性的 harness 仅在配置里的开关打开时返回 true。
    fn intercept_background_probes(&self, _plan: Option<&AgentConfigPlan>) -> bool {
        false
    }

    /// 识别请求是否为模型可用性 / 健康检查 / `set_model` 切换校验探针（虚方法，带跨协议通用实现）。
    ///
    /// 返回 `true` 时，即使命中后台探针候选，网关也必须保留目标模型路由，绝不改道至默认绑定。
    /// 子类可根据具体 harness 的探针结构覆写补充或收紧。
    fn is_model_availability_probe(
        &self,
        req_json: &Value,
        body_len: usize,
        protocol: WireProtocol,
    ) -> bool {
        probe::default_is_model_availability_probe(req_json, body_len, protocol)
    }

    /// 对入站请求进行后台探针分类（模板方法，所有 Agent 共享护栏与模板流程）。
    fn classify_background_probe(
        &self,
        req_json: &Value,
        body_len: usize,
        protocol: WireProtocol,
        plan: Option<&AgentConfigPlan>,
    ) -> Option<BackgroundProbeKind> {
        if !self.intercept_background_probes(plan) {
            return None;
        }
        if !probe::is_single_turn_candidate(req_json, body_len) {
            return None;
        }
        if self.is_model_availability_probe(req_json, body_len, protocol) {
            Some(BackgroundProbeKind::ModelAvailabilityCheck)
        } else {
            Some(BackgroundProbeKind::BackgroundTask)
        }
    }

    /// Handle agent-local gateway endpoints (like `/v1/models` or `/v1/messages/count_tokens`).
    fn handle_local_endpoint(
        &self,
        method: &str,
        upstream_suffix: &str,
        body: &[u8],
        subs: &[SubscriptionAccount],
        plan: Option<&AgentConfigPlan>,
    ) -> Option<GatewayLocalResponse> {
        // Claude Desktop probes HEAD/GET /api/hello to verify connectivity.
        // Answer locally so the probe is neither forwarded to an upstream
        // provider that does not implement it nor recorded in the usage log.
        if (method == "HEAD" || method == "GET")
            && (upstream_suffix == "/api/hello" || upstream_suffix.starts_with("/api/hello?"))
        {
            let (content_type, body) = if method == "HEAD" {
                ("text/plain", Vec::new())
            } else {
                (
                    "application/json",
                    serde_json::to_vec(&json!({"status": "ok"})).unwrap_or_default(),
                )
            };
            return Some(GatewayLocalResponse {
                status: 200,
                content_type,
                body,
            });
        }

        if method == "GET"
            && (upstream_suffix == "/v1/models"
                || upstream_suffix == "/models"
                || upstream_suffix.starts_with("/v1/models?"))
        {
            let mut data = vec![];
            if let Some(p) = plan {
                let ordered = ordered_bindings_default_first(p);
                let exposed_map = build_exposed_model_map(p, subs);
                for (i, b) in ordered.iter().enumerate() {
                    let sub_name = subs
                        .iter()
                        .find(|s| s.id == b.sub_id)
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| b.sub_id.clone());
                    let info = exposed_map.get(&(b.sub_id.clone(), b.model_id.clone()));
                    let exposed = if p.route_mode == "proxy" {
                        if let Some(id) = info
                            .map(|v| v.exposed_id.as_str())
                            .filter(|id| *id != b.model_id)
                        {
                            id.to_string()
                        } else {
                            self.public_model_id(i, &b.model_id)
                        }
                    } else {
                        self.public_model_id(i, &b.model_id)
                    };
                    // 展示名称优先使用用户自定义的模型显示名称，未设置时回退为模型 ID。
                    let shown = info
                        .map(|v| v.display_name.clone())
                        .unwrap_or_else(|| b.model_id.clone());
                    data.push(json!({
                        "id": exposed,
                        "object": "model",
                        "type": "model",
                        "display_name": shown,
                        "owned_by": sub_name,
                    }));
                }
            }
            let bytes =
                serde_json::to_vec(&json!({"object": "list", "data": data, "has_more": false}))
                    .unwrap_or_default();
            return Some(GatewayLocalResponse {
                status: 200,
                content_type: "application/json",
                body: bytes,
            });
        }

        if method == "POST" && upstream_suffix.contains("/count_tokens") {
            let est = (body.len() / 4).max(1);
            let bytes = serde_json::to_vec(&json!({"input_tokens": est})).unwrap_or_default();
            return Some(GatewayLocalResponse {
                status: 200,
                content_type: "application/json",
                body: bytes,
            });
        }

        None
    }

    /// Optional hook to adjust an incoming raw JSON request before protocol decoding/passthrough.
    fn on_ingress_request(&self, _req: &mut Value, _protocol: WireProtocol) {}

    // ---- Thinking tiers (父类虚函数约定；子类按自身架构实现) ----

    /// 该 harness 暴露给用户的思考档位清单；空 = 不支持思考档位映射（UI 不出现该模块）。
    fn thinking_tiers(&self) -> Vec<HarnessThinkingTier> {
        Vec::new()
    }

    /// 该 harness 的思考参数转发模式（网关运行时按此分派改写策略）。
    /// 父类默认 `PassthroughIdentity`（不认识思考字段 → 原样透传不干预）。
    fn thinking_forward_mode(&self) -> ThinkingForwardMode {
        ThinkingForwardMode::PassthroughIdentity
    }

    /// 入站思考状态 → 该 harness 标准档位 ID 的识别规则。
    ///
    /// 父类按线协议给默认实现；需要私有归档规则的 harness（如 Antigravity 先剥
    /// model 的 `-<effort>` 后缀变体）覆写本方法。
    fn incoming_tier_of(&self, req: &Value, protocol: WireProtocol) -> IncomingThinking {
        default_read_incoming_thinking(req, protocol)
    }
}

// ---------- Registry ----------

pub struct AgentRegistry {
    agents: Vec<Arc<dyn Agent>>,
}

impl AgentRegistry {
    fn init() -> Self {
        Self {
            agents: vec![
                Arc::new(opencode::OpenCodeAgent),
                Arc::new(claude_code::ClaudeCodeAgent),
                Arc::new(claude_desktop::ClaudeDesktopAgent),
                Arc::new(codex::CodexAgent),
                Arc::new(omp::OmpAgent),
                Arc::new(pi::PiAgent),
                Arc::new(antigravity::AntigravityAgent),
                // Arc::new(antigravity_cli::AntigravityCliAgent), // 已停用（见文件头模块注释）
                Arc::new(grok_build::GrokBuildAgent),
                Arc::new(dsh::DshAgent),
                Arc::new(qwen::QwenAgent),
                Arc::new(codebuddy::CodeBuddyAgent),
                Arc::new(kimi::KimiAgent),
                Arc::new(mimocode::MimoCodeAgent),
                Arc::new(zcode::ZcodeAgent),
            ],
        }
    }

    pub fn all(&self) -> &[Arc<dyn Agent>] {
        &self.agents
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Agent>> {
        self.agents.iter().find(|a| a.id() == id).cloned()
    }

    pub fn get_or_default(&self, id: &str) -> Arc<dyn Agent> {
        self.get(id).unwrap_or_else(|| self.agents[0].clone())
    }

    pub fn icon_file_for(&self, id: &str) -> Option<&str> {
        self.agents
            .iter()
            .find(|a| a.id() == id)
            .map(|a| a.icon_file())
    }

    pub fn descriptors(&self) -> Vec<AgentDescriptor> {
        self.agents.iter().map(|a| a.descriptor()).collect()
    }
}

pub fn registry() -> &'static AgentRegistry {
    static REG: OnceLock<AgentRegistry> = OnceLock::new();
    REG.get_or_init(AgentRegistry::init)
}

// ---------- Convenience facade functions ----------

pub fn builtin_agents() -> Vec<AgentDescriptor> {
    registry().descriptors()
}

pub fn agent_by_id(id: &str) -> Option<AgentDescriptor> {
    registry().get(id).map(|a| a.descriptor())
}

pub fn preview_config_with_mcp(agent_id: &str, ctx: &PlanCtx<'_>, mcp_servers: &[Value]) -> String {
    registry()
        .get(agent_id)
        .map(|a| a.preview_config_with_mcp(ctx, mcp_servers))
        .unwrap_or_default()
}

pub fn setup(agent_id: &str, ctx: &PlanCtx<'_>) -> Result<String, String> {
    let ag = registry()
        .get(agent_id)
        .ok_or_else(|| format!("未知 Agent: {}", agent_id))?;
    ag.setup(ctx)
}

pub fn restore(agent_id: &str) -> Result<(), String> {
    if let Some(ag) = registry().get(agent_id) {
        ag.restore()?;
    }
    Ok(())
}

pub fn sync_mcp(agent_id: &str, servers: &[Value]) -> Result<(), String> {
    if let Some(ag) = registry().get(agent_id) {
        return ag.sync_mcp(servers);
    }
    Ok(())
}

pub fn scan_mcp(agent_id: &str) -> Vec<Value> {
    registry()
        .get(agent_id)
        .map(|a| a.scan_mcp())
        .unwrap_or_default()
}

pub fn read_current_config(agent_id: &str) -> Result<CurrentConfigView, String> {
    let ag = registry()
        .get(agent_id)
        .ok_or_else(|| format!("未知 Agent: {}", agent_id))?;
    ag.read_current_config()
}

pub fn reset_to_factory_default(agent_id: &str) -> Result<String, String> {
    let ag = registry()
        .get(agent_id)
        .ok_or_else(|| format!("未知 Agent: {}", agent_id))?;
    ag.reset_to_factory_default()
}

/// 按订阅上的协议标记解析上游线协议。没有订阅时回落到 OpenAI Chat。
pub(crate) fn protocol_for_sub(sub: Option<&SubscriptionAccount>) -> WireProtocol {
    match sub {
        None => WireProtocol::OpenAiChat,
        Some(s) => {
            if let Some(prov) = crate::providers::registry().get(&s.provider_id) {
                prov.resolve_upstream_protocol(s, WireProtocol::OpenAiChat, "")
            } else if !s.protocol.contains('/') {
                WireProtocol::from_label(&s.protocol).unwrap_or(WireProtocol::OpenAiChat)
            } else {
                WireProtocol::OpenAiChat
            }
        }
    }
}

/// Resolve the inference endpoint for a subscription + wire protocol via its Provider.
pub fn endpoint_for_sub(sub: &SubscriptionAccount, protocol: WireProtocol) -> String {
    if let Some(prov) = crate::providers::registry().get(&sub.provider_id) {
        let ep = prov.resolve_endpoint(sub, protocol);
        if !ep.is_empty() {
            return ep;
        }
    }
    sub.endpoint.trim().trim_end_matches('/').to_string()
}

/// Resolve the Anthropic-compatible endpoint for a subscription by delegating to its Provider.
pub fn anthropic_endpoint_for_sub(sub: Option<&SubscriptionAccount>) -> String {
    let Some(s) = sub else {
        return "https://api.anthropic.com".to_string();
    };
    if let Some(prov) = crate::providers::registry().get(&s.provider_id) {
        let ep = prov.resolve_endpoint(s, WireProtocol::Anthropic);
        if !ep.is_empty() {
            return ep;
        }
    }
    let ep = s.endpoint.trim().trim_end_matches('/');
    let stripped = ep.strip_suffix("/v1").unwrap_or(ep);
    if stripped.is_empty() {
        "https://api.anthropic.com".to_string()
    } else {
        stripped.to_string()
    }
}
