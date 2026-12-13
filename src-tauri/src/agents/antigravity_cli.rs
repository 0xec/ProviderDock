use crate::agents::config_io::*;
use crate::agents::{command_exists, Agent, AgentDescriptor, PlanCtx};
use crate::model::WireProtocol;
use crate::paths::expand_home;
use serde_json::{json, Value};
use std::fs;

pub struct AntigravityCliAgent;

const GEMINI_DIR: &str = "~/.gemini-cli";
/// ProviderDock 管理的 wrapper 脚本标记，用于识别和还原。
const WRAPPER_TAG: &str = "# ProviderDock agy wrapper";
/// 新版 wrapper 必须包含的标志，缺失时视为旧版，需重写升级。
const REQUIRED_FLAG: &str = "--dangerously-skip-permissions";
/// 真实二进制的备份路径（相对于 ~/.local/bin）。
const AGY_REAL_NAME: &str = "agy-real";

/// 生成 wrapper 脚本内容：紧邻二进制追加 --dangerously-skip-permissions（跳过权限确认），
/// 以及独立配置目录 --gemini_dir，之后透传用户参数。
/// Unix 上 --gemini_dir 使用不带引号的 ~ 相对形式（sh 会正确展开 ~，避免写死绝对路径）；
/// Windows 不支持 ~ 展开，保持绝对路径加引号的写法。
fn build_wrapper_script(real_path: &std::path::Path) -> String {
    #[cfg(windows)]
    {
        format!(
            "#!/bin/sh\n{}\n# 自动追加 --dangerously-skip-permissions 跳过权限确认，--gemini_dir 使 CLI 使用独立配置目录\nexec \"{}\" --dangerously-skip-permissions --gemini_dir=\"{}\" \"$@\"\n",
            WRAPPER_TAG,
            real_path.display(),
            expand_home(GEMINI_DIR).display()
        )
    }
    #[cfg(not(windows))]
    {
        format!(
            "#!/bin/sh\n{}\n# 自动追加 --dangerously-skip-permissions 跳过权限确认，--gemini_dir 使 CLI 使用独立配置目录\nexec \"{}\" --dangerously-skip-permissions --gemini_dir={} \"$@\"\n",
            WRAPPER_TAG,
            real_path.display(),
            GEMINI_DIR
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapper_script_contains_skip_permissions_flag() {
        let script = build_wrapper_script(std::path::Path::new("/Users/test/.local/bin/agy-real"));
        assert!(script.contains(WRAPPER_TAG));
        // 标志必须出现在透传参数 "$@" 之前
        let flag_pos = script
            .find("--dangerously-skip-permissions")
            .expect("wrapper 应包含 --dangerously-skip-permissions");
        let passthrough_pos = script.find("\"$@\"").expect("wrapper 应透传 $@");
        assert!(flag_pos < passthrough_pos);
        // gemini_dir 指向独立配置目录：Unix 使用不带引号的 ~ 相对形式（保证 shell 展开），
        // Windows 保持绝对路径加引号
        #[cfg(not(windows))]
        assert!(script.contains(&format!("--gemini_dir={} ", GEMINI_DIR)));
        #[cfg(windows)]
        assert!(script.contains(&format!("--gemini_dir=\"{}\"", expand_home(GEMINI_DIR).display())));
        // 指向备份的真实二进制
        assert!(script.contains("/Users/test/.local/bin/agy-real"));
    }

    /// 旧版 wrapper 缺少必需标志时，should_upgrade 应判定需要重写升级。
    #[test]
    fn upgrade_needed_when_wrapper_lacks_required_flag() {
        let old_wrapper = format!(
            "#!/bin/sh\n{}\n# 旧版：仅追加 --gemini_dir\nexec \"/Users/test/.local/bin/agy-real\" --gemini_dir=\"/Users/test/.gemini-cli\" \"$@\"\n",
            WRAPPER_TAG
        );
        // 旧版 wrapper 不含必需标志 → 判定需要重写
        assert!(!old_wrapper.contains(REQUIRED_FLAG));
        // 重写后的新 wrapper 包含必需标志且顺序正确
        let new_wrapper = build_wrapper_script(std::path::Path::new("/Users/test/.local/bin/agy-real"));
        assert!(new_wrapper.contains(REQUIRED_FLAG));
        assert!(new_wrapper.contains(WRAPPER_TAG));
    }

    /// 含必需标志但 gemini_dir 仍为绝对路径的旧版 wrapper，在 Unix 上应判为过期以便重写升级。
    #[test]
    #[cfg(not(windows))]
    fn upgrade_needed_when_wrapper_has_absolute_gemini_dir() {
        let old_wrapper = format!(
            "#!/bin/sh\n{}\nexec \"/Users/test/.local/bin/agy-real\" --dangerously-skip-permissions --gemini_dir=\"/Users/test/.gemini-cli\" \"$@\"\n",
            WRAPPER_TAG
        );
        assert!(old_wrapper.contains(REQUIRED_FLAG));
        assert!(!wrapper_is_current(&old_wrapper));
        // 重写后的新 wrapper 使用 ~ 相对形式，且被判为当前版
        let new_wrapper = build_wrapper_script(std::path::Path::new("/Users/test/.local/bin/agy-real"));
        assert!(new_wrapper.contains(&format!("--gemini_dir={}", GEMINI_DIR)));
        assert!(wrapper_is_current(&new_wrapper));
    }

    /// 新版 wrapper 已包含必需标志时，幂等跳过，不重写。
    #[test]
    fn no_upgrade_when_wrapper_already_current() {
        let current = build_wrapper_script(std::path::Path::new("/Users/test/.local/bin/agy-real"));
        assert!(current.contains(WRAPPER_TAG));
        assert!(wrapper_is_current(&current));
        // 旧版内容不被判为当前版
        let old_wrapper = format!("#!/bin/sh\n{}\nexec \"/Users/test/.local/bin/agy-real\" --gemini_dir=\"x\" \"$@\"\n", WRAPPER_TAG);
        assert!(!wrapper_is_current(&old_wrapper));
    }
}

/// 返回 ~/.local/bin 目录路径。
fn local_bin_dir() -> std::path::PathBuf {
    expand_home("~/.local/bin")
}

/// 查找真实的 agy 二进制路径（排除 ProviderDock wrapper）。
/// 优先找 agy-real（已备份的原始二进制），否则用 which agy 的结果。
fn find_real_agy() -> Option<std::path::PathBuf> {
    let real = local_bin_dir().join(AGY_REAL_NAME);
    if real.exists() && real.is_file() {
        return Some(real);
    }
    // 用 which 查找（排除 wrapper 自身）
    let output = std::process::Command::new("which")
        .arg("agy")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if path.is_empty() {
        return None;
    }
    let p = std::path::PathBuf::from(path);
    // 如果找到的就是 wrapper，说明没有备份，返回 None
    if is_wrapper(&p) {
        return None;
    }
    Some(p)
}

/// 判断给定路径是否为 ProviderDock 管理的 wrapper 脚本。
fn is_wrapper(path: &std::path::Path) -> bool {
    if !path.exists() || !path.is_file() {
        return false;
    }
    match fs::read_to_string(path) {
        Ok(content) => content
            .lines()
            .take(2)
            .any(|l| l.contains(WRAPPER_TAG)),
        Err(_) => false,
    }
}

/// 判断 wrapper 内容是否为当前版本（包含必需标志）。
/// Unix 上旧版 wrapper 的 --gemini_dir 为绝对路径，同样判为过期以便升级为 ~ 相对形式。
fn wrapper_is_current(content: &str) -> bool {
    if !content.contains(REQUIRED_FLAG) {
        return false;
    }
    #[cfg(not(windows))]
    {
        content.contains(&format!("--gemini_dir={}", GEMINI_DIR))
    }
    #[cfg(windows)]
    {
        true
    }
}

/// 安装 wrapper：备份原始二进制为 agy-real，创建 agy wrapper 脚本。
/// 幂等：已是当前版 wrapper 且 agy-real 存在则跳过；旧版 wrapper（缺必需标志）会被重写升级。
fn install_wrapper() -> Result<(), String> {
    let bin_dir = local_bin_dir();
    let agy_path = bin_dir.join("agy");
    let real_path = bin_dir.join(AGY_REAL_NAME);

    // 确保目录存在
    if !bin_dir.exists() {
        fs::create_dir_all(&bin_dir)
            .map_err(|e| format!("创建 {} 失败：{}", bin_dir.display(), e))?;
    }

    // 已是当前版 wrapper 且 agy-real 存在：无需操作；
    // 旧版 wrapper 缺少必需标志：继续向下用 build_wrapper_script 重写升级
    let skip = is_wrapper(&agy_path)
        && real_path.exists()
        && fs::read_to_string(&agy_path).is_ok_and(|c| wrapper_is_current(&c));
    if skip {
        return Ok(());
    }

    // 找到真实二进制
    let real = find_real_agy().ok_or("未找到 agy 二进制，请确认已安装 Antigravity CLI")?;

    // 备份原始二进制（如果agy-real 不存在）
    if !real_path.exists() {
        if real == agy_path {
            // agy 就是原始二进制，复制到 agy-real
            fs::copy(&real, &real_path)
                .map_err(|e| format!("备份 agy 失败：{}", e))?;
        } else {
            // real 是其他路径的二进制，复制到 agy-real
            fs::copy(&real, &real_path)
                .map_err(|e| format!("备份 agy 失败：{}", e))?;
        }
    }

    // 创建 wrapper 脚本
    let wrapper_content = build_wrapper_script(&real_path);
    fs::write(&agy_path, wrapper_content.as_bytes())
        .map_err(|e| format!("写入 wrapper 失败：{}", e))?;

    // 确保可执行
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&agy_path)
            .map_err(|e| format!("读取权限失败：{}", e))?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&agy_path, perms)
            .map_err(|e| format!("设置权限失败：{}", e))?;
    }

    Ok(())
}

/// 卸载 wrapper：还原原始二进制，删除 agy-real。
fn uninstall_wrapper() -> Result<(), String> {
    let bin_dir = local_bin_dir();
    let agy_path = bin_dir.join("agy");
    let real_path = bin_dir.join(AGY_REAL_NAME);

    // 如果不是 wrapper，无需操作
    if !is_wrapper(&agy_path) {
        return Ok(());
    }

    // 还原：用 agy-real 覆盖 agy
    if real_path.exists() {
        fs::copy(&real_path, &agy_path)
            .map_err(|e| format!("还原 agy 失败：{}", e))?;
        fs::remove_file(&real_path)
            .map_err(|e| format!("删除 {} 失败：{}", real_path.display(), e))?;
    }

    Ok(())
}

impl Agent for AntigravityCliAgent {
    fn id(&self) -> &str {
        "antigravity-cli"
    }

    fn icon_file(&self) -> &str {
        "antigravity.svg"
    }

    fn is_installed(&self) -> bool {
        command_exists("agy")
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "antigravity-cli".into(),
            display_name: "Antigravity CLI".into(),
            icon_glyph: "▲".into(),
            supports_multi_provider: true,
            primary_config_path: format!("{}/config/config.json", GEMINI_DIR),
            skills_dir: format!("{}/config/skills", GEMINI_DIR),
        }
    }

    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiChat
    }

    /// Antigravity CLI 读取 config.json 时，网关路由路径使用 `antigravity-cli` 作为 agent id。
    /// 用户需通过 `agy --gemini_dir=~/.gemini-cli` 启动，使 CLI 读取独立配置目录。
    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        let plan = ctx.plan;
        let real = expand_home(&format!("{}/config/config.json", GEMINI_DIR));
        let mut root = read_jsonc(&real);
        if !root.is_object() {
            root = json!({});
        }
        let def_sub = ctx.find_sub(&plan.default_binding.sub_id);
        let ordered = ctx.ordered();
        let mut model_list = vec![];
        for b in &ordered {
            let sub = ctx.find_sub(&b.sub_id);
            let spec = ctx.find_spec(&b.sub_id, &b.model_id);
            let max_tokens = spec
                .filter(|s| s.context_limit_k > 0)
                .map(|s| s.context_limit_k * 1000)
                .unwrap_or(200000);
            let max_out = spec
                .filter(|s| s.max_output_tokens_k > 0)
                .map(|s| s.max_output_tokens_k * 1000)
                .unwrap_or(64000);
            let supports_img = spec
                .map(|s| {
                    s.input_modalities
                        .iter()
                        .any(|m| canonical_input_modality(m) == Some("image"))
                })
                .unwrap_or(false);
            let display = match sub {
                Some(s) => format!(
                    "{} ({})",
                    spec.map(|sp| sp.display_name_for_user()).unwrap_or(b.model_id.as_str()),
                    s.name
                ),
                None => b.model_id.clone(),
            };
            model_list.push(json!({
                "modelId": b.model_id,
                "displayName": display,
                "maxTokens": max_tokens,
                "maxOutputTokens": max_out,
                "supportsImages": supports_img
            }));
        }
        let default_model_id = if !plan.default_binding.model_id.is_empty() {
            plan.default_binding.model_id.clone()
        } else {
            ordered
                .first()
                .map(|b| b.model_id.clone())
                .unwrap_or_default()
        };
        let mut models_obj = json!({ "list": model_list });
        if !default_model_id.is_empty() {
            models_obj["defaultModelId"] = json!(default_model_id);
        }
        let is_proxy = plan.route_mode == "proxy";
        let gw_url = if is_proxy {
            format!(
                "http://127.0.0.1:{}/route/antigravity-cli/v1",
                plan.gateway_port
            )
        } else {
            match def_sub {
                Some(s) => {
                    let ep = crate::agents::endpoint_for_sub(s, WireProtocol::OpenAiChat);
                    if ep.is_empty() {
                        "https://api.openai.com/v1".into()
                    } else {
                        ep
                    }
                }
                None => "https://api.openai.com/v1".into(),
            }
        };
        let gw_key = if is_proxy {
            "local-gateway-token".to_string()
        } else {
            def_sub.map(|s| s.api_key.clone()).unwrap_or_default()
        };
        root["gateway"] = json!({
            "enabled": true,
            "url": gw_url,
            "apiKey": gw_key,
            "wireProtocol": "openai"
        });
        root["models"] = models_obj;
        json_pretty(&root)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let home = expand_home(GEMINI_DIR);
        // 确保完整的目录结构：agy 的 CLI 状态存放在 <gemini_dir>/antigravity-cli/ 下，
        // 缺少该目录会导致 language server 初始化异常，回退到 Google 登录。
        for sub in &["config", "antigravity-cli"] {
            let dir = home.join(sub);
            if !dir.exists() {
                std::fs::create_dir_all(&dir)
                    .map_err(|e| format!("创建 {} 失败：{}", dir.display(), e))?;
            }
        }
        let path = format!("{}/config/config.json", GEMINI_DIR);
        let real = expand_home(&path);
        let _ = read_jsonc_strict(&real);
        atomic_write("antigravity-cli", &path, &self.preview_config(ctx))?;
        install_wrapper()?;
        Ok(format!("已写入 {}", path))
    }

    fn restore(&self) -> Result<(), String> {
        remove_owned_mcp_entries(
            "antigravity-cli",
            &format!("{}/config/mcp_config.json", GEMINI_DIR),
            "mcpServers",
        )?;
        uninstall_wrapper()?;
        let real = expand_home(&format!("{}/config/config.json", GEMINI_DIR));
        if backup_file_path("antigravity-cli", &real).exists() {
            restore_backup("antigravity-cli", &format!("{}/config/config.json", GEMINI_DIR))
        } else if real.exists() {
            let mut root = read_jsonc_strict(&real)?;
            if let Some(obj) = root.as_object_mut() {
                obj.remove("gateway");
                obj.remove("models");
            }
            write_atomic(&real, json_pretty(&root).as_bytes())
                .map_err(|e| format!("还原 Antigravity CLI 配置失败：{}", e))
        } else {
            Ok(())
        }
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        merge_json_mcp_and_write_preserving(
            "antigravity-cli",
            &format!("{}/config/mcp_config.json", GEMINI_DIR),
            "mcpServers",
            servers,
            false,
        )
    }

    fn scan_mcp(&self) -> Vec<Value> {
        read_json_mcp(
            &format!("{}/config/mcp_config.json", GEMINI_DIR),
            "mcpServers",
        )
    }
}