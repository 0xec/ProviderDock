use crate::agents::config_io::*;
use crate::agents::{
    anthropic_endpoint_for_sub, application_exists, Agent, AgentDescriptor, CurrentConfigView,
    PlanCtx, ThinkingForwardMode,
};
use crate::model::WireProtocol;
use crate::paths::backups_dir;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub struct ClaudeDesktopAgent;

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn claude_desktop_dir(third_party: bool) -> PathBuf {
    // Windows 上两者分家：主程序配置在 APPDATA(Roaming)（deploymentMode 就在这份里），
    // 3p 版界面以 --user-data-dir 指向 LOCALAPPDATA 启动，configLibrary 也落在那边。
    let base = if cfg!(windows) && third_party {
        env_path("LOCALAPPDATA")
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("AppData/Local"))
    } else if cfg!(windows) {
        env_path("APPDATA")
            .or_else(dirs::config_dir)
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("AppData/Roaming"))
    } else if cfg!(target_os = "macos") {
        dirs::home_dir()
            .unwrap_or_default()
            .join("Library/Application Support")
    } else {
        dirs::config_dir().unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".config"))
    };
    base.join(if third_party { "Claude-3p" } else { "Claude" })
}

pub(crate) fn claude_desktop_config_path_for(third_party: bool) -> PathBuf {
    claude_desktop_dir(third_party).join("claude_desktop_config.json")
}

pub(crate) fn claude_desktop_mcp_config_path() -> PathBuf {
    claude_desktop_config_path_for(is_third_party_mode())
}

fn is_third_party_mode() -> bool {
    let main_cfg = claude_desktop_dir(false).join("claude_desktop_config.json");
    let p3p = claude_desktop_dir(true).join("claude_desktop_config.json");
    if !p3p.exists() {
        return false;
    }
    if main_cfg.exists() {
        let root = read_jsonc(&main_cfg);
        if let Some(mode) = root.get("deploymentMode").and_then(|v| v.as_str()) {
            return mode == "3p";
        }
    }
    true
}

/// 桌面端对无法识别的网关别名不显示 Effort（思考等级）控件；
/// behavesAs 声明别名背后的 Claude 模型后，选择器继承该模型的档位控制（Desktop 4.29+）。
///
/// 目标必须是 Desktop 模型目录里**带 effort 档位**的模型：`claude-*-4-5` 世代只有
/// Thinking 开关没有档位阶梯（目录中也不存在），4-6 世代起才有完整档位。
fn alias_behaves_as(alias: &str) -> Option<&'static str> {
    let lower = alias.to_lowercase();
    if lower.starts_with("claude-opus") {
        Some("claude-opus-5-5")
    } else if lower.starts_with("claude-haiku") {
        Some("claude-haiku-5-5")
    } else if lower.starts_with("claude-sonnet") {
        Some("claude-sonnet-5-5")
    } else {
        None
    }
}

fn profile_id() -> &'static str {
    "00000000-0000-4000-8000-000000157210"
}

/// supports1m 的门槛，单位与 `context_limit_k` 一致（tokens/1000）。低于此值不声明 1M：
/// 声明只是承诺，Desktop 会照此发请求，上游接不住 1M 请求就会在长对话中途失败；
/// 不声明只是按 200K 提前压缩，代价小得多。上限挡掉填错或异常的值。
const ONE_M_MIN_CTX_K: i32 = 900;
const CTX_K_SANITY_CEILING: i32 = 1_500_000;

fn ctx_declares_1m(ctx_k: Option<i32>) -> bool {
    match ctx_k {
        Some(k) => (ONE_M_MIN_CTX_K..=CTX_K_SANITY_CEILING).contains(&k),
        None => false,
    }
}

/// Desktop 的 effort 档位枚举只接受这五个值；其它值会被整条 drop 并报配置警告。
const EFFORT_LEVELS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

fn effort_rank(level: &str) -> u8 {
    EFFORT_LEVELS.iter().position(|&l| l == level).unwrap_or(0) as u8
}

fn normalize_effort_level(raw: &str) -> Option<&'static str> {
    EFFORT_LEVELS.iter().copied().find(|&l| l == raw)
}

fn profile_path() -> PathBuf {
    claude_desktop_dir(true)
        .join("configLibrary")
        .join(format!("{}.json", profile_id()))
}

fn meta_path() -> PathBuf {
    claude_desktop_dir(true)
        .join("configLibrary")
        .join("_meta.json")
}

fn write_deployment_mode(backup_key: &str, path: &Path, mode: &str) -> Result<(), String> {
    let mut root = read_jsonc_strict(path)?;
    if let Some(obj) = root.as_object_mut() {
        obj.insert("deploymentMode".into(), json!(mode));
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    // MCP entries are synced outside the proxy switch, so the "original config"
    // snapshot for disable must not capture entries this app wrote.
    ensure_mcp_free_backup(backup_key, path, "claude-desktop", "mcpServers");
    write_atomic(path, json_pretty(&root).as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", path.display(), e))
}

pub(crate) fn reset_claude_desktop_in(
    main_dir: &Path,
    p3p_dir: &Path,
    backup_root: &Path,
) -> Result<String, String> {
    let main_cfg = main_dir.join("claude_desktop_config.json");
    if main_cfg.is_file() {
        atomic_replace(&main_cfg, "{}\n")?;
    }
    let p3p_cfg = p3p_dir.join("claude_desktop_config.json");
    if p3p_cfg.is_file() {
        atomic_replace(&p3p_cfg, "{}\n")?;
    }
    let p3p_profile = p3p_dir
        .join("configLibrary")
        .join(format!("{}.json", profile_id()));
    remove_file_if_exists(&p3p_profile)?;

    let p3p_meta = p3p_dir.join("configLibrary").join("_meta.json");
    if p3p_meta.is_file() {
        if let Ok(mut meta) = read_jsonc_strict(&p3p_meta) {
            if let Some(entries) = meta.get("entries").and_then(|v| v.as_array()).cloned() {
                let remaining: Vec<Value> = entries
                    .iter()
                    .filter(|e| e.get("id").and_then(|v| v.as_str()) != Some(profile_id()))
                    .cloned()
                    .collect();
                if remaining.len() != entries.len() {
                    meta["entries"] = Value::Array(remaining.clone());
                    if meta.get("appliedId").and_then(|v| v.as_str()) == Some(profile_id()) {
                        if remaining.is_empty() {
                            if let Some(obj) = meta.as_object_mut() {
                                obj.remove("appliedId");
                            }
                        } else {
                            meta["appliedId"] =
                                remaining[0].get("id").cloned().unwrap_or(json!(null));
                        }
                    }
                    atomic_replace(&p3p_meta, &format!("{}\n", json_pretty(&meta)))?;
                }
            }
        }
    }

    clear_agent_backups_in(
        backup_root,
        &[
            "claude-desktop",
            "claude-desktop_main",
            "claude-desktop_main3p",
            "claude-desktop_meta",
            "claude-desktop_3p",
        ],
    );
    Ok("已重置 Claude Desktop 为官方默认配置".into())
}

impl Agent for ClaudeDesktopAgent {
    fn id(&self) -> &str {
        "claude-desktop"
    }

    fn icon_file(&self) -> &str {
        "claude-color.svg"
    }

    fn is_installed(&self) -> bool {
        application_exists(&["Claude"]) || claude_desktop_dir(false).is_dir()
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "claude-desktop".into(),
            display_name: "Claude Desktop".into(),
            icon_glyph: "✳".into(),
            supports_multi_provider: true,
            primary_config_path: String::new(),
            skills_dir: String::new(),
        }
    }

    fn display_config_path(&self) -> String {
        profile_path().display().to_string()
    }

    // ---- Thinking tiers ----

    fn thinking_tiers(&self) -> Vec<crate::agents::HarnessThinkingTier> {
        // 该 harness 的目录不包含 minimal 档；关闭 + low/medium/high/xhigh/max。
        crate::agents::claude_thinking_tiers()
    }

    fn thinking_forward_mode(&self) -> ThinkingForwardMode {
        ThinkingForwardMode::AliasInherited
    }

    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::Anthropic
    }

    fn supports_auxiliary_model_lock(&self) -> bool {
        true
    }

    fn intercept_background_probes(&self, plan: Option<&crate::model::AgentConfigPlan>) -> bool {
        plan.is_some_and(|p| p.lock_auxiliary_model)
    }

    fn public_model_id(&self, index: usize, model_id: &str) -> String {
        if model_id.to_lowercase().starts_with("claude-") {
            return model_id.to_string();
        }
        // Desktop 按模型 ID 判定 Auto 模式是否可用，claude-*-4-5 属于被排除的旧模型，
        // 因此别名与 behavesAs 一并使用当前受支持、且默认启用 Auto 的型号。
        match index {
            0 => "claude-sonnet-5-5".into(),
            1 => "claude-opus-5-5".into(),
            2 => "claude-haiku-5-5".into(),
            _ => format!("claude-sonnet-5-5-providerdock-{}", index),
        }
    }

    fn normalize_incoming_model(&self, model_id: &str) -> String {
        if model_id.to_lowercase().ends_with("[1m]") {
            model_id[..model_id.len() - 4].to_string()
        } else {
            model_id.to_string()
        }
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        let plan = ctx.plan;
        let mut root = read_jsonc(&profile_path());
        if !root.is_object() {
            root = json!({});
        }
        let def_sub = ctx.find_sub(&plan.default_binding.sub_id);
        root["inferenceProvider"] = json!("gateway");
        root["inferenceGatewayAuthScheme"] = json!("bearer");
        if plan.route_mode == "proxy" {
            root["inferenceGatewayBaseUrl"] = json!(format!(
                "http://127.0.0.1:{}/route/claude-desktop",
                plan.gateway_port
            ));
            root["inferenceGatewayApiKey"] = json!("local-gateway-token");
        } else {
            root["inferenceGatewayBaseUrl"] = json!(anthropic_endpoint_for_sub(def_sub));
            let key = match def_sub {
                Some(s) if !s.api_key.is_empty() => s.api_key.clone(),
                _ => "sk-••••".into(),
            };
            root["inferenceGatewayApiKey"] = json!(key);
        }
        let ordered = ctx.ordered();
        let exposed_map = ctx.exposed_model_map();
        let is_proxy = plan.route_mode == "proxy";
        let mut models = vec![];
        for (i, b) in ordered.iter().enumerate() {
            let spec = ctx.find_spec(&b.sub_id, &b.model_id);
            let info = exposed_map.get(&(b.sub_id.clone(), b.model_id.clone()));
            let public_id = self.public_model_id(i, &b.model_id);
            let alias = if is_proxy && public_id == b.model_id {
                info.map(|v| v.exposed_id.clone()).unwrap_or(public_id)
            } else {
                public_id
            };
            let display = info
                .map(|v| v.display_name.as_str())
                .unwrap_or_else(|| ctx.model_display_name(&b.sub_id, &b.model_id));
            let mut m = json!({
                "name": alias,
                "labelOverride": display,
            });
            if let Some(behaves) = alias_behaves_as(&alias) {
                m["behavesAs"] = json!(behaves);
            }
            // 上游目录里的模型窗口够大才声明 1M，与 behavesAs 无关：behavesAs 只是让桌面端
            // 认得这个别名（并继承目标模型的档位），窗口按条目声明走。
            // 窗口不够就不声明——声明是纯承诺，桌面端会照此发请求，上游接不住会在长对话
            // 中途失败；不声明则按默认窗口跑，由桌面端压缩兜底。
            if spec.is_some_and(|s| ctx_declares_1m(Some(s.context_limit_k))) {
                m["supports1m"] = json!(true);
                // prefer1m 让单条目直接用 1M；只有 supports1m 时桌面端会另开一个名字带 1M
                // 的次级条目，得用户手动选。
                m["prefer1m"] = json!(true);
            }
            models.push(m);
        }
        if !models.is_empty() {
            root["inferenceModels"] = Value::Array(models);
        }
        // 静态 inferenceModels 覆盖 picker 主列表；modelDiscoveryEnabled=true 仍保留 capability 通道（Effort 档位依赖 discovery /v1/models 响应）。
        root["modelDiscoveryEnabled"] = json!(true);
        // 全局默认 effort 档位；各模型的可用档位上限仍由 behavesAs 指向的 Claude 模型目录决定。
        if let Some(level) = ordered
            .iter()
            .filter_map(|b| ctx.find_spec(&b.sub_id, &b.model_id))
            .filter_map(|s| s.reasoning_levels.last())
            .filter_map(|l| normalize_effort_level(l))
            .max_by_key(|l| effort_rank(l))
        {
            root["defaultModelEffort"] = json!(level);
        }
        if root.get("coworkEgressAllowedHosts").is_none() {
            root["coworkEgressAllowedHosts"] = json!(["*"]);
        }
        root["disableDeploymentModeChooser"] = json!(true);
        json_pretty(&root)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let plan = ctx.plan;
        let tag = "claude-desktop";
        for (key, path) in [
            (
                format!("{}_main", tag),
                claude_desktop_dir(false).join("claude_desktop_config.json"),
            ),
            (
                format!("{}_main3p", tag),
                claude_desktop_dir(true).join("claude_desktop_config.json"),
            ),
        ] {
            write_deployment_mode(&key, &path, "3p")?;
        }
        let mp = meta_path();
        let mut meta = read_jsonc_strict(&mp)?;
        let mut entries = meta
            .get("entries")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut listed = false;
        for e in entries.iter_mut() {
            if e.get("id").and_then(|v| v.as_str()) == Some(profile_id()) {
                e["name"] = json!("ProviderDock");
                listed = true;
                break;
            }
        }
        if !listed {
            entries.push(json!({"id": profile_id(), "name": "ProviderDock"}));
        }
        meta["entries"] = Value::Array(entries);
        meta["appliedId"] = json!(profile_id());
        if let Some(parent) = mp.parent() {
            let _ = fs::create_dir_all(parent);
        }
        ensure_backup(&format!("{}_meta", plan.agent_id), &mp);
        write_atomic(&mp, json_pretty(&meta).as_bytes())
            .map_err(|e| format!("原子写入失败：{} ({})", mp.display(), e))?;

        let profile = profile_path();
        let _ = read_jsonc_strict(&profile)?;
        if let Some(parent) = profile.parent() {
            let _ = fs::create_dir_all(parent);
        }
        ensure_backup(&plan.agent_id, &profile);
        write_atomic(&profile, self.preview_config(ctx).as_bytes())
            .map_err(|e| format!("原子写入失败：{} ({})", profile.display(), e))?;
        Ok(format!("已写入 {}", profile.display()))
    }

    fn restore(&self) -> Result<(), String> {
        let p_main = claude_desktop_dir(false).join("claude_desktop_config.json");
        let p_3p = claude_desktop_dir(true).join("claude_desktop_config.json");
        for (key, path) in [
            ("claude-desktop_main", p_main),
            ("claude-desktop_main3p", p_3p),
        ] {
            if backup_file_path(key, &path).exists() {
                let bytes = fs::read(backup_file_path(key, &path)).map_err(|e| e.to_string())?;
                let _ = write_atomic(&path, &bytes);
            } else if path.exists() {
                let mut root = read_jsonc(&path);
                if root.is_object() {
                    root["deploymentMode"] = json!("1p");
                    let _ = atomic_replace(&path, &json_pretty(&root));
                }
            }
        }
        let mp = meta_path();
        if backup_file_path("claude-desktop_meta", &mp).exists() {
            let bytes = fs::read(backup_file_path("claude-desktop_meta", &mp))
                .map_err(|e| e.to_string())?;
            let _ = write_atomic(&mp, &bytes);
        } else if mp.exists() {
            let mut meta = read_jsonc(&mp);
            if let Some(entries) = meta.get("entries").and_then(|v| v.as_array()).cloned() {
                let remaining: Vec<Value> = entries
                    .iter()
                    .filter(|e| e.get("id").and_then(|v| v.as_str()) != Some(profile_id()))
                    .cloned()
                    .collect();
                if remaining.len() != entries.len() {
                    meta["entries"] = Value::Array(remaining.clone());
                    if meta.get("appliedId").and_then(|v| v.as_str()) == Some(profile_id()) {
                        if remaining.is_empty() {
                            if let Some(obj) = meta.as_object_mut() {
                                obj.remove("appliedId");
                            }
                        } else {
                            meta["appliedId"] =
                                remaining[0].get("id").cloned().unwrap_or(json!(null));
                        }
                    }
                    let _ = atomic_replace(&mp, &json_pretty(&meta));
                }
            }
        }
        restore_backup("claude-desktop", &profile_path().to_string_lossy())
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        let target = claude_desktop_mcp_config_path();
        let has_remote = servers
            .iter()
            .any(|m| is_remote_mcp_transport(&str_field(m, "transport")));
        let bridge_exe = if has_remote {
            let exe = std::env::current_exe()
                .map_err(|e| format!("无法获取 ProviderDock 可执行文件路径: {}", e))?;
            if !exe.is_absolute() {
                return Err("ProviderDock 可执行文件路径不是绝对路径".into());
            }
            Some(exe)
        } else {
            None
        };
        merge_json_mcp_and_write_preserving(
            "claude-desktop",
            &target.to_string_lossy(),
            "mcpServers",
            servers,
            JsonMcpFormat::ClaudeDesktopStdio,
            bridge_exe.as_deref(),
        )
    }

    fn scan_mcp(&self) -> Vec<Value> {
        let target = claude_desktop_mcp_config_path();
        read_json_mcp(&target.to_string_lossy(), "mcpServers")
    }

    fn read_current_config(&self) -> Result<CurrentConfigView, String> {
        let target = if is_third_party_mode() && profile_path().is_file() {
            profile_path()
        } else {
            claude_desktop_dir(false).join("claude_desktop_config.json")
        };
        let path_str = target.display().to_string();
        if !target.is_file() {
            return Ok(CurrentConfigView {
                path: path_str,
                exists: false,
                content: String::new(),
            });
        }
        let content = fs::read_to_string(&target)
            .map_err(|e| format!("无法读取配置文件 {}：{}", target.display(), e))?;
        Ok(CurrentConfigView {
            path: path_str,
            exists: true,
            content,
        })
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        reset_claude_desktop_in(
            &claude_desktop_dir(false),
            &claude_desktop_dir(true),
            &backups_dir(),
        )
    }
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn windows_third_party_dir_lives_in_local_appdata() {
        use super::{claude_desktop_dir, env_path};
        if let Some(local) = env_path("LOCALAPPDATA") {
            assert_eq!(claude_desktop_dir(true), local.join("Claude-3p"));
        }
        if let Some(roaming) = env_path("APPDATA") {
            assert_eq!(claude_desktop_dir(false), roaming.join("Claude"));
        }
    }
}
