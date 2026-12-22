use crate::model::ModelSpec;
use crate::paths::models_dev_cache_path;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

const MODELS_DEV_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MODELS_DEV_RETRY_BACKOFF: Duration = Duration::from_secs(15 * 60);
const MAX_MODELS_DEV_BYTES: usize = 10 * 1024 * 1024;

fn shared_models_dev_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsDevCandidate {
    pub provider: String,
    pub model_id: String,
    pub context_limit_k: i32,
    pub max_output_tokens_k: i32,
    pub input_modalities: Vec<String>,
    pub reasoning_levels: Vec<String>,
}

pub struct ModelsDev {
    index: Mutex<HashMap<String, (String, ModelSpec)>>,
    by_provider: Mutex<HashMap<String, HashMap<String, ModelSpec>>>,
    last_updated: Mutex<Option<SystemTime>>,
    last_failed: Mutex<Option<SystemTime>>,
    refresh_lock: tokio::sync::Mutex<()>,
}

impl ModelsDev {
    pub fn new() -> Self {
        let s = Self {
            index: Mutex::new(HashMap::new()),
            by_provider: Mutex::new(HashMap::new()),
            last_updated: Mutex::new(None),
            last_failed: Mutex::new(None),
            refresh_lock: tokio::sync::Mutex::new(()),
        };
        s.load_cache();
        s
    }

    pub fn cached_count(&self) -> usize {
        self.index.lock().map(|i| i.len()).unwrap_or(0)
    }

    pub fn is_stale(&self) -> bool {
        if self.cached_count() == 0 {
            return true;
        }
        let updated = self.last_updated.lock().ok().and_then(|g| *g);
        match updated {
            Some(ts) => SystemTime::now()
                .duration_since(ts)
                .map(|age| age >= MODELS_DEV_TTL)
                .unwrap_or(true),
            None => true,
        }
    }

    pub fn load_cache(&self) {
        let path = models_dev_cache_path();
        if let Ok(data) = std::fs::read_to_string(&path) {
            if self.parse(&data) {
                let mtime = std::fs::metadata(&path)
                    .and_then(|m| m.modified())
                    .ok()
                    .or_else(|| Some(SystemTime::now()));
                if let Ok(mut guard) = self.last_updated.lock() {
                    *guard = mtime;
                }
            }
        }
    }

    fn in_failure_backoff(&self) -> bool {
        let failed = self.last_failed.lock().ok().and_then(|g| *g);
        match failed {
            Some(ts) => SystemTime::now()
                .duration_since(ts)
                .map(|age| age < MODELS_DEV_RETRY_BACKOFF)
                .unwrap_or(false),
            None => false,
        }
    }

    pub async fn ensure_fresh(&self) -> Result<(), String> {
        if !self.is_stale() || self.in_failure_backoff() {
            return Ok(());
        }
        // Skip immediately when another refresh is already in flight to avoid thundering herds.
        let Ok(_guard) = self.refresh_lock.try_lock() else {
            return Ok(());
        };
        if !self.is_stale() || self.in_failure_backoff() {
            return Ok(());
        }
        self.refresh_from_remote_inner().await.map(|_| ())
    }

    pub async fn refresh_from_remote(&self) -> Result<usize, String> {
        let _guard = self.refresh_lock.lock().await;
        self.refresh_from_remote_inner().await
    }

    async fn refresh_from_remote_inner(&self) -> Result<usize, String> {
        let client = shared_models_dev_client();
        let mut resp = match client
            .get("https://models.dev/api.json")
            .header("Accept", "application/json")
            .header("User-Agent", "providerdock/1.0")
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                if let Ok(mut g) = self.last_failed.lock() {
                    *g = Some(SystemTime::now());
                }
                return Err(e.without_url().to_string());
            }
        };
        if !resp.status().is_success() {
            if let Ok(mut g) = self.last_failed.lock() {
                *g = Some(SystemTime::now());
            }
            return Err(format!("HTTP {}", resp.status()));
        }
        if let Some(len) = resp.content_length() {
            if len > MAX_MODELS_DEV_BYTES as u64 {
                return Err("models.dev response exceeds size limit".into());
            }
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|e| e.without_url().to_string())? {
            if bytes.len().saturating_add(chunk.len()) > MAX_MODELS_DEV_BYTES {
                return Err("models.dev response exceeds size limit".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        let text = String::from_utf8(bytes)
            .map_err(|_| "models.dev response invalid UTF-8".to_string())?;
        if self.parse(&text) {
            let path = models_dev_cache_path();
            let raw_bytes = text.into_bytes();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = crate::util::write_atomic(&path, &raw_bytes);
            })
            .await;
            if let Ok(mut guard) = self.last_updated.lock() {
                *guard = Some(SystemTime::now());
            }
            if let Ok(mut g) = self.last_failed.lock() {
                *g = None;
            }
            Ok(self.cached_count())
        } else {
            if let Ok(mut g) = self.last_failed.lock() {
                *g = Some(SystemTime::now());
            }
            Err("models.dev JSON 解析失败".into())
        }
    }

    fn parse(&self, json: &str) -> bool {
        let root: Value = match serde_json::from_str(json) {
            Ok(v) => v,
            Err(_) => return false,
        };
        let mut next: HashMap<String, (String, ModelSpec)> = HashMap::new();
        let mut next_by_provider: HashMap<String, HashMap<String, ModelSpec>> = HashMap::new();
        let providers = match root.as_object() {
            Some(p) => p,
            None => return false,
        };
        for (prov_key, prov_obj) in providers {
            let models = match prov_obj.get("models").and_then(|m| m.as_object()) {
                Some(m) => m,
                None => continue,
            };
            let prov_lower = prov_key.to_lowercase();
            let prov_map = next_by_provider.entry(prov_lower.clone()).or_default();
            for (m_key, m_obj) in models {
                let mut spec = ModelSpec::new(
                    m_obj.get("id").and_then(|v| v.as_str()).unwrap_or(m_key),
                    200,
                    16,
                    &[],
                    &[],
                );
                let limit = m_obj.get("limit").cloned().unwrap_or(Value::Null);
                let ctx_raw = limit
                    .get("context")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(200000);
                let out_raw = limit
                    .get("output")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(16384);
                spec.context_limit_k = (ctx_raw / 1000).clamp(1, i32::MAX as i64) as i32;
                spec.max_output_tokens_k = (out_raw / 1000).clamp(1, i32::MAX as i64) as i32;
                if let Some(mods) = m_obj
                    .get("modalities")
                    .and_then(|m| m.get("input"))
                    .and_then(|v| v.as_array())
                {
                    for m in mods {
                        if let Some(s) = m.as_str() {
                            if !s.is_empty() && !spec.input_modalities.iter().any(|x| x == s) {
                                spec.input_modalities.push(s.to_string());
                            }
                        }
                    }
                }
                spec.input_modalities =
                    crate::agents::config_io::normalize_input_modalities(&spec.input_modalities);
                let has_reasoning = m_obj
                    .get("reasoning")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if let Some(opts) = m_obj.get("reasoning_options").and_then(|v| v.as_array()) {
                    for opt in opts {
                        let kind = opt.get("type").and_then(|v| v.as_str());
                        if kind == Some("toggle")
                            && !spec.reasoning_levels.iter().any(|x| x.eq_ignore_ascii_case("none"))
                        {
                            spec.reasoning_levels.push("none".to_string());
                        } else if kind == Some("effort") {
                            if let Some(vals) = opt.get("values").and_then(|v| v.as_array()) {
                                for val in vals {
                                    if let Some(lvl) = val.as_str() {
                                        if !lvl.is_empty()
                                            && !spec.reasoning_levels.iter().any(|x| x == lvl)
                                        {
                                            spec.reasoning_levels.push(lvl.to_string());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if has_reasoning && spec.reasoning_levels.is_empty() {
                    spec.reasoning_levels = vec!["low".into(), "medium".into(), "high".into()];
                }
                spec.reasoning_levels =
                    crate::agents::config_io::normalize_reasoning_levels(&spec.reasoning_levels);
                if let Some(cost) = m_obj.get("cost").filter(|c| c.is_object()) {
                    if cost.get("input").is_some() || cost.get("output").is_some() {
                        spec.has_pricing = true;
                        spec.input_cost_per_m =
                            cost.get("input").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        spec.output_cost_per_m =
                            cost.get("output").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        spec.cache_read_cost_per_m = cost
                            .get("cache_read")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(spec.input_cost_per_m * 0.1);
                        spec.cache_write_cost_per_m = cost
                            .get("cache_write")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(spec.input_cost_per_m);
                    }
                }
                let provider_rank = |p: &str| -> u8 {
                    const FIRST_PARTY: &[&str] = &[
                        "anthropic",
                        "openai",
                        "deepseek",
                        "google",
                        "zai",
                        "zhipuai",
                        "stepfun",
                        "minimax",
                        "xai",
                        "qwen",
                        "xiaomi",
                    ];
                    const AGGREGATORS: &[&str] = &["opencode-go", "opencode", "openrouter"];
                    let pl = p.to_lowercase();
                    if FIRST_PARTY.contains(&pl.as_str()) {
                        2
                    } else if AGGREGATORS.contains(&pl.as_str()) {
                        1
                    } else {
                        0
                    }
                };
                let should_replace =
                    |cand: &ModelSpec, exist_prov: &str, existing: &ModelSpec| -> bool {
                        let cand_paid = cand.has_pricing
                            && (cand.input_cost_per_m > 0.0 || cand.output_cost_per_m > 0.0);
                        let exist_paid = existing.has_pricing
                            && (existing.input_cost_per_m > 0.0
                                || existing.output_cost_per_m > 0.0);
                        if cand_paid != exist_paid {
                            return cand_paid;
                        }
                        provider_rank(&prov_lower) > provider_rank(exist_prov)
                    };
                let key_lower = spec.id.to_lowercase();
                prov_map.entry(key_lower.clone()).or_insert_with(|| spec.clone());
                if let Some(slash) = key_lower.rfind('/') {
                    let short = &key_lower[slash + 1..];
                    prov_map.entry(short.to_string()).or_insert_with(|| spec.clone());
                }
                let insert_if = |next: &mut HashMap<String, (String, ModelSpec)>, key: &str, spec: &ModelSpec| {
                    match next.get(key) {
                        Some((exist_prov, existing)) => {
                            if should_replace(spec, exist_prov, existing) {
                                next.insert(key.to_string(), (prov_key.clone(), spec.clone()));
                            }
                        }
                        None => {
                            next.insert(key.to_string(), (prov_key.clone(), spec.clone()));
                        }
                    }
                };
                insert_if(&mut next, &key_lower, &spec);
                if let Some(slash) = key_lower.rfind('/') {
                    let short = &key_lower[slash + 1..];
                    insert_if(&mut next, short, &spec);
                }
            }
        }
        if next.is_empty() {
            return false;
        }
        if let Ok(mut idx) = self.index.lock() {
            *idx = next;
        }
        if let Ok(mut by_p) = self.by_provider.lock() {
            *by_p = next_by_provider;
        }
        true
    }

    pub fn lookup(&self, model_id: &str) -> Option<ModelSpec> {
        let index = self.index.lock().ok()?;
        lookup_in_map(&index, model_id, |(_, v)| v)
    }

    pub fn lookup_for_provider(&self, provider_id: &str, model_id: &str) -> Option<(String, ModelSpec)> {
        let candidates = models_dev_provider_keys(provider_id);
        if !candidates.is_empty() {
            if let Ok(by_p) = self.by_provider.lock() {
                for pk in candidates {
                    if let Some(map) = by_p.get(pk) {
                        if let Some(found) = lookup_in_map(map, model_id, |v| v) {
                            return Some((pk.to_string(), found));
                        }
                    }
                }
            }
        }
        let index = self.index.lock().ok()?;
        let found = lookup_in_map(&index, model_id, |(_, v)| v)?;
        let prov = index
            .get(&found.id.to_lowercase())
            .map(|(p, _)| p.clone())
            .unwrap_or_default();
        Some((prov, found))
    }

    pub fn enrich_for_provider(&self, provider_id: &str, spec: &mut ModelSpec) -> Option<(String, String)> {
        match self.lookup_for_provider(provider_id, &spec.id) {
            Some((prov, mut found)) => {
                let matched_id = std::mem::replace(&mut found.id, std::mem::take(&mut spec.id));
                found.display_name = std::mem::take(&mut spec.display_name);
                *spec = found;
                Some((prov, matched_id))
            }
            None => None,
        }
    }

    pub fn lookup_exact(&self, matched_provider: &str, matched_model_id: &str) -> Option<ModelSpec> {
        let prov_key = matched_provider.trim().to_lowercase();
        let model_key = matched_model_id.trim().to_lowercase();
        if model_key.is_empty() {
            return None;
        }
        if !prov_key.is_empty() {
            if let Ok(by_p) = self.by_provider.lock() {
                if let Some(map) = by_p.get(&prov_key) {
                    if let Some(spec) = map.get(&model_key) {
                        return Some(spec.clone());
                    }
                    if let Some(slash) = model_key.rfind('/') {
                        if let Some(spec) = map.get(&model_key[slash + 1..]) {
                            return Some(spec.clone());
                        }
                    }
                }
            }
        }
        let index = self.index.lock().ok()?;
        index.get(&model_key).map(|(_, s)| s.clone())
    }

    pub fn search_candidates(
        &self,
        provider_id: &str,
        model_id: &str,
        limit: usize,
    ) -> Vec<ModelsDevCandidate> {
        let key = model_id.trim().to_lowercase();
        if key.is_empty() || limit == 0 {
            return vec![];
        }
        let short = match key.rfind('/') {
            Some(i) => key[i + 1..].to_string(),
            None => key.clone(),
        };
        let norm_target = normalize(&short);
        let target_tokens: Vec<&str> = norm_target
            .split(['-', '_', '.', '/', ':'])
            .filter(|s| !s.is_empty())
            .collect();
        if target_tokens.is_empty() {
            return vec![];
        }

        let preferred = models_dev_provider_keys(provider_id);
        let Ok(by_p) = self.by_provider.lock() else {
            return vec![];
        };

        let mut seen = std::collections::HashSet::<(String, String)>::new();
        let mut ranked: Vec<(bool, f64, ModelsDevCandidate)> = Vec::new();

        for (prov, map) in by_p.iter() {
            let is_pref = preferred.contains(&prov.as_str());
            for spec in map.values() {
                let dedup_key = (prov.clone(), spec.id.clone());
                if !seen.insert(dedup_key) {
                    continue;
                }
                let Some(score) =
                    candidate_match_score(&key, &short, &norm_target, &target_tokens, &spec.id)
                else {
                    continue;
                };
                ranked.push((
                    is_pref,
                    score,
                    ModelsDevCandidate {
                        provider: prov.clone(),
                        model_id: spec.id.clone(),
                        context_limit_k: spec.context_limit_k,
                        max_output_tokens_k: spec.max_output_tokens_k,
                        input_modalities: spec.input_modalities.clone(),
                        reasoning_levels: spec.reasoning_levels.clone(),
                    },
                ));
            }
        }

        ranked.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.0.cmp(&a.0))
                .then_with(|| a.2.provider.cmp(&b.2.provider))
                .then_with(|| a.2.model_id.cmp(&b.2.model_id))
        });

        ranked.into_iter().take(limit).map(|(_, _, c)| c).collect()
    }
}

fn candidate_match_score(
    key: &str,
    short: &str,
    norm_target: &str,
    target_tokens: &[&str],
    cand_id: &str,
) -> Option<f64> {
    let cand = cand_id.trim().to_lowercase();
    if cand == key {
        return Some(3.0);
    }
    let c_short = match cand.rfind('/') {
        Some(i) => &cand[i + 1..],
        None => cand.as_str(),
    };
    if c_short == short {
        return Some(2.5);
    }
    let c_norm = normalize(c_short);
    if c_norm == norm_target {
        return Some(2.0);
    }
    let cand_tokens: Vec<&str> = c_norm
        .split(['-', '_', '.', '/', ':'])
        .filter(|s| !s.is_empty())
        .collect();
    if cand_tokens.is_empty() {
        return None;
    }
    let t0 = target_tokens[0];
    let c0 = cand_tokens[0];
    let head_match = t0 == c0 || t0.starts_with(c0) || c0.starts_with(t0);
    if !head_match {
        return None;
    }
    let mut shared = 0;
    for tt in target_tokens {
        for ct in &cand_tokens {
            if tt == ct
                || (tt.len() >= 3 && ct.starts_with(tt))
                || (ct.len() >= 3 && tt.starts_with(ct))
            {
                shared += 1;
                break;
            }
        }
    }
    let union = (target_tokens.len() + cand_tokens.len())
        .saturating_sub(shared)
        .max(1);
    let mut score = shared as f64 / union as f64;
    if c_norm.contains(norm_target) || norm_target.contains(&c_norm) {
        score += 0.25;
    }
    score -= 0.01 * (c_norm.len() as i64 - norm_target.len() as i64).abs() as f64;
    if score >= 0.30 {
        Some(score)
    } else {
        None
    }
}

fn models_dev_provider_keys(provider_id: &str) -> Vec<&'static str> {
    match provider_id.trim().to_lowercase().as_str() {
        "command" | "commandcode" => vec!["commandcode"],
        "opencode" => vec!["opencode", "opencode-go"],
        "deepseek" => vec!["deepseek"],
        "stepfun" => vec!["stepfun", "stepfun-step-plan", "stepfun-ai", "stepfun-ai-step-plan"],
        "glm" => vec!["zai-coding-plan", "zai", "zhipuai-coding-plan", "zhipuai"],
        "minimax" => vec!["minimax-coding-plan", "minimax", "minimax-cn-coding-plan", "minimax-cn"],
        "grok" | "xai" => vec!["xai"],
        "mimo" => vec!["xiaomi", "xiaomi-token-plan-cn", "xiaomi-token-plan-sgp", "xiaomi-token-plan-ams"],
        _ => vec![],
    }
}

fn lookup_in_map<V>(
    index: &HashMap<String, V>,
    model_id: &str,
    extract: impl Fn(&V) -> &ModelSpec,
) -> Option<ModelSpec> {
    let key = model_id.trim().to_lowercase();
    if key.is_empty() || index.is_empty() {
        return None;
    }
    if let Some(m) = index.get(&key) {
        return Some(extract(m).clone());
    }
    let short = match key.rfind('/') {
        Some(i) => key[i + 1..].to_string(),
        None => key.clone(),
    };
    if let Some(m) = index.get(&short) {
        return Some(extract(m).clone());
    }
    let norm_target = normalize(&short);
    if let Some(m) = index.get(&norm_target) {
        return Some(extract(m).clone());
    }
    let target_tokens: Vec<&str> = norm_target
        .split(['-', '_', '.', '/', ':'])
        .filter(|s| !s.is_empty())
        .collect();
    if target_tokens.is_empty() {
        return None;
    }
    let mut best: Option<(String, f64)> = None;
    for (cand, val) in index.iter() {
        let spec = extract(val);
        let c_short = match cand.rfind('/') {
            Some(i) => &cand[i + 1..],
            None => cand.as_str(),
        };
        let c_norm = normalize(c_short);
        if c_norm == norm_target {
            return Some(spec.clone());
        }
        let cand_tokens: Vec<&str> = c_norm
            .split(['-', '_', '.', '/', ':'])
            .filter(|s| !s.is_empty())
            .collect();
        if cand_tokens.is_empty() {
            continue;
        }
        let t0 = target_tokens[0];
        let c0 = cand_tokens[0];
        let head_match = t0 == c0 || t0.starts_with(c0) || c0.starts_with(t0);
        if !head_match {
            continue;
        }
        let mut shared = 0;
        for tt in &target_tokens {
            for ct in &cand_tokens {
                if tt == ct || (tt.len() >= 3 && ct.starts_with(tt)) || (ct.len() >= 3 && tt.starts_with(ct)) {
                    shared += 1;
                    break;
                }
            }
        }
        let union = (target_tokens.len() + cand_tokens.len()).saturating_sub(shared).max(1);
        let mut score = shared as f64 / union as f64;
        if c_norm.contains(&norm_target) || norm_target.contains(&c_norm) {
            score += 0.25;
        }
        score -= 0.01 * (c_norm.len() as i64 - norm_target.len() as i64).abs() as f64;
        if best.as_ref().map(|(_, s)| score > *s).unwrap_or(true) {
            best = Some((cand.clone(), score));
        }
    }
    if let Some((best_key, score)) = best {
        if score >= 0.30 {
            return index.get(&best_key).map(extract).cloned();
        }
    }
    None
}

fn normalize(s: &str) -> String {
    let mut out = s.to_string();
    for suffix in [
        ":free",
        ":preview",
        ":latest",
        "-free",
        "-preview",
        "-latest",
        "-instruct",
    ] {
        if out.ends_with(suffix) {
            out.truncate(out.len() - suffix.len());
        }
    }
    // strip trailing -dates/-numbers of length 6-8
    if let Some(pos) = out.rfind('-') {
        let tail = &out[pos + 1..];
        if tail.len() >= 6 && tail.len() <= 8 && tail.chars().all(|c| c.is_ascii_digit()) {
            out.truncate(pos);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enrich_preserves_original_model_id() {
        let md = ModelsDev {
            index: Mutex::new(HashMap::new()),
            by_provider: Mutex::new(HashMap::new()),
            last_updated: Mutex::new(None),
            last_failed: Mutex::new(None),
            refresh_lock: tokio::sync::Mutex::new(()),
        };
        assert!(md.is_stale());
        let payload = r#"{
            "openrouter": {
                "models": {
                    "openai/gpt-6-luna": {
                        "id": "openai/gpt-6-luna",
                        "limit": { "context": 400000, "output": 32768 },
                        "modalities": { "input": ["text", "image"] },
                        "reasoning": true,
                        "cost": { "input": 2.5, "output": 10.0 }
                    }
                }
            }
        }"#;
        assert!(md.parse(payload));
        if let Ok(mut guard) = md.last_updated.lock() {
            *guard = Some(SystemTime::now());
        }
        assert!(!md.is_stale());

        if let Ok(mut guard) = md.last_updated.lock() {
            *guard = Some(SystemTime::now() - Duration::from_secs(24 * 60 * 60 + 1));
        }
        assert!(md.is_stale());

        let mut spec = ModelSpec::new("gpt-6-luna", 200, 16, &["text"], &[]);
        spec.display_name = "GPT 6 Luna Custom".into();
        assert_eq!(
            md.enrich_for_provider("", &mut spec),
            Some(("openrouter".to_string(), "openai/gpt-6-luna".to_string()))
        );
        assert_eq!(spec.id, "gpt-6-luna");
        assert_eq!(spec.display_name, "GPT 6 Luna Custom");
        assert_eq!(spec.context_limit_k, 400);
        assert_eq!(spec.max_output_tokens_k, 32);
        assert!(spec.has_pricing);
        assert_eq!(spec.reasoning_levels, vec!["low", "medium", "high"]);
    }

    #[test]
    fn enrich_for_provider_prefers_subscription_provider() {
        let md = ModelsDev {
            index: Mutex::new(HashMap::new()),
            by_provider: Mutex::new(HashMap::new()),
            last_updated: Mutex::new(None),
            last_failed: Mutex::new(None),
            refresh_lock: tokio::sync::Mutex::new(()),
        };
        let payload = r#"{
            "commandcode": {
                "models": {
                    "Qwen/Qwen3.8-27B": {
                        "id": "Qwen/Qwen3.8-27B",
                        "limit": { "context": 262144, "output": 131072 },
                        "cost": { "input": 0.4, "output": 3.0 }
                    }
                }
            },
            "openrouter": {
                "models": {
                    "qwen/qwen3.8-27b": {
                        "id": "qwen/qwen3.8-27b",
                        "limit": { "context": 1024000, "output": 131072 },
                        "cost": { "input": 0.06, "output": 1.96 }
                    }
                }
            }
        }"#;
        assert!(md.parse(payload));

        let mut spec = ModelSpec::new("Qwen/Qwen3.8-27B", 200, 16, &["text"], &[]);
        let matched = md.enrich_for_provider("command", &mut spec);
        assert_eq!(
            matched,
            Some(("commandcode".to_string(), "Qwen/Qwen3.8-27B".to_string()))
        );
        assert_eq!(spec.id, "Qwen/Qwen3.8-27B");
        assert_eq!(spec.context_limit_k, 262);
    }
}
