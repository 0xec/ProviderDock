//! MCP configuration rendering, syncing, and scanning for DSH (`@deepseek-ai/dsh-mcp-client`).

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use yaml_edit::{Mapping, Sequence};

use super::patch::{
    ensure_backup_named, parse_patch_yaml_lenient, serialize_insert_block, upsert_managed_block,
    write_patch_text, BACKUP_KEY_PATCH, MCP_END, MCP_START,
};
use crate::agents::config_io::{
    extract_http_url, is_remote_mcp_transport, m_env, m_headers, parse_shell_args, str_field,
};

fn sanitize_mcp_server_name(raw: &str, used: &mut HashSet<String>) -> String {
    let mut base = String::new();
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            base.push(ch);
        } else if !base.ends_with('_') {
            base.push('_');
        }
    }
    let base = base.trim_matches('_');
    let mut base = if base.is_empty() {
        "mcp".to_string()
    } else {
        base.to_string()
    };
    if base.len() > 32 {
        base.truncate(32);
    }
    if used.insert(base.clone()) {
        return base;
    }
    let mut idx = 2usize;
    loop {
        let suffix = format!("_{}", idx);
        let max_prefix = 32usize.saturating_sub(suffix.len());
        let prefix = &base[..base.len().min(max_prefix)];
        let candidate = format!("{}{}", prefix, suffix);
        if used.insert(candidate.clone()) {
            return candidate;
        }
        idx += 1;
    }
}

pub(crate) fn build_mcp_block_yaml(servers: &[Value]) -> String {
    let mut rows = Vec::new();
    let mut used_names = HashSet::new();

    for m in servers {
        let raw_name = str_field(m, "name");
        let transport = str_field(m, "transport").trim().to_string();
        if raw_name.trim().is_empty() || transport.is_empty() {
            continue;
        }
        let server_name = sanitize_mcp_server_name(&raw_name, &mut used_names);
        let cfg = Mapping::new();
        cfg.set("serverName", server_name.as_str());

        if is_remote_mcp_transport(&transport) {
            let url = extract_http_url(&transport);
            if url.is_empty() {
                continue;
            }
            cfg.set("transport", "streamable-http");
            cfg.set("url", url.as_str());
            let headers = m_headers(m);
            if let Some(obj) = headers.as_object() {
                if !obj.is_empty() {
                    let hdr_map = Mapping::new();
                    for (k, v) in obj {
                        if let Some(s) = v.as_str() {
                            hdr_map.set(k.as_str(), s);
                        }
                    }
                    if !hdr_map.is_empty() {
                        cfg.set("headers", hdr_map);
                    }
                }
            }
        } else {
            let parts = parse_shell_args(&transport);
            if parts.is_empty() {
                continue;
            }
            cfg.set("transport", "stdio");
            cfg.set("command", parts[0].as_str());
            if parts.len() > 1 {
                let args_seq = Sequence::new();
                for a in &parts[1..] {
                    args_seq.push(a.as_str());
                }
                cfg.set("args", args_seq);
            }
            let env_val = m_env(m);
            if let Some(obj) = env_val.as_object() {
                if !obj.is_empty() {
                    let env_map = Mapping::new();
                    for (k, v) in obj {
                        if let Some(s) = v.as_str() {
                            env_map.set(k.as_str(), s);
                        }
                    }
                    if !env_map.is_empty() {
                        cfg.set("env", env_map);
                    }
                }
            }
        }

        let row = Mapping::new();
        row.set("id", format!("providerdock-mcp-{}", server_name));
        row.set("name", "@deepseek-ai/dsh-mcp-client");
        row.set("config", cfg);
        rows.push(row);
    }

    serialize_insert_block(rows)
}

pub(crate) fn sync_mcp_at(
    servers: &[Value],
    home: &Path,
    backup_root: &Path,
) -> Result<(), String> {
    let patch_path = home.join("cordis.patch.yml");
    let mcp_block = build_mcp_block_yaml(servers);

    if mcp_block.is_empty() && !patch_path.is_file() {
        return Ok(());
    }

    let existing = if patch_path.is_file() {
        fs::read_to_string(&patch_path)
            .map_err(|e| format!("无法读取 {}：{}", patch_path.display(), e))?
    } else {
        String::new()
    };

    if mcp_block.is_empty() && !existing.contains(MCP_START) {
        return Ok(());
    }

    ensure_backup_named(backup_root, BACKUP_KEY_PATCH, "cordis.patch.yml", &patch_path);
    let updated = upsert_managed_block(&existing, MCP_START, MCP_END, &mcp_block);
    write_patch_text(&patch_path, &updated)
}

fn mapping_str(map: &Mapping, key: &str) -> Option<String> {
    map.get(key)
        .and_then(|v| v.as_scalar().map(|s| s.as_string()))
}

fn scan_mcp_entry_mapping(fallback_name: &str, cfg: &Mapping, out: &mut Vec<Value>) {
    let server_name = mapping_str(cfg, "serverName")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let name = server_name.unwrap_or_else(|| fallback_name.to_string());
    if name.is_empty() {
        return;
    }
    let enabled = cfg
        .get("enabled")
        .and_then(|v| v.to_bool())
        .unwrap_or(true);

    let url = mapping_str(cfg, "url")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let explicit_transport = mapping_str(cfg, "transport")
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let is_remote = !url.is_empty() || explicit_transport == "streamable-http";

    let transport = if is_remote {
        if url.is_empty() {
            return;
        }
        url
    } else {
        let cmd = mapping_str(cfg, "command")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if cmd.is_empty() {
            return;
        }
        let mut parts = vec![cmd];
        if let Some(args) = cfg.get_sequence("args") {
            for a in args.values() {
                if let Some(s) = a.as_scalar().map(|sc| sc.as_string()) {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        parts.push(trimmed.to_string());
                    }
                }
            }
        }
        crate::agents::config_io::join_shell_args(&parts)
    };

    let mut env_obj = Map::new();
    if !is_remote {
        if let Some(env_map) = cfg.get_mapping("env") {
            for (k, v) in env_map.iter() {
                if let (Some(ks), Some(vs)) = (k.as_scalar(), v.as_scalar()) {
                    env_obj.insert(ks.as_string(), json!(vs.as_string()));
                }
            }
        }
    }

    let mut headers_obj = Map::new();
    if is_remote {
        if let Some(hdr_map) = cfg.get_mapping("headers") {
            for (k, v) in hdr_map.iter() {
                if let (Some(ks), Some(vs)) = (k.as_scalar(), v.as_scalar()) {
                    headers_obj.insert(ks.as_string(), json!(vs.as_string()));
                }
            }
        }
    }

    out.push(json!({
        "name": name,
        "transport": transport,
        "enabled": enabled,
        "env": Value::Object(env_obj),
        "headers": Value::Object(headers_obj),
    }));
}

fn scan_mcp_from_patch_file(path: &Path, seen: &mut HashSet<String>, out: &mut Vec<Value>) {
    let Ok(raw) = fs::read_to_string(path) else {
        return;
    };
    let Some(doc) = parse_patch_yaml_lenient(&raw) else {
        return;
    };
    let Some(seq) = doc.as_sequence() else {
        return;
    };

    let mut collected = Vec::new();
    for item in seq.values() {
        let Some(map) = item.as_mapping() else {
            continue;
        };

        // 1. `- insert:` 块中的 dsh-mcp-client / dsh-mcp-manager/server 行
        if let Some(rows) = map.get_sequence("insert") {
            for row in rows.values() {
                let Some(row_map) = row.as_mapping() else {
                    continue;
                };
                if row_map.get("disabled").and_then(|v| v.to_bool()) == Some(true) {
                    continue;
                }
                let plugin_name = mapping_str(row_map, "name").unwrap_or_default();
                if plugin_name == "@deepseek-ai/dsh-mcp-client"
                    || plugin_name == "@deepseek-ai/dsh-mcp-manager/server"
                {
                    let row_id = mapping_str(row_map, "id").unwrap_or_default();
                    if let Some(cfg) = row_map.get_mapping("config") {
                        scan_mcp_entry_mapping(&row_id, &cfg, &mut collected);
                    }
                }
            }
        }

        // 2. `id: mcp-manager` 或 `id: mcp` 覆盖块下的 `config.servers`
        let row_id = mapping_str(map, "id").unwrap_or_default();
        if row_id == "mcp-manager" || row_id == "mcp" {
            if let Some(servers) = map
                .get_mapping("config")
                .and_then(|c| c.get_mapping("servers"))
            {
                for (srv_key, srv_val) in servers.iter() {
                    if let (Some(ks), Some(cfg)) = (srv_key.as_scalar(), srv_val.as_mapping()) {
                        scan_mcp_entry_mapping(&ks.as_string(), cfg, &mut collected);
                    }
                }
            }
        }
    }

    for entry in collected {
        if let Some(name) = entry.get("name").and_then(|v| v.as_str()) {
            if seen.insert(name.to_string()) {
                out.push(entry);
            }
        }
    }
}

pub(crate) fn scan_mcp_in(home: &Path) -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    scan_mcp_from_patch_file(&home.join("cordis.patch.yml"), &mut seen, &mut out);

    let profiles_dir = home.join("profiles");
    if profiles_dir.is_dir() {
        if let Ok(rd) = fs::read_dir(&profiles_dir) {
            let mut dirs: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for dir in dirs {
                scan_mcp_from_patch_file(&dir.join("cordis.patch.yml"), &mut seen, &mut out);
            }
        }
    }
    out
}
