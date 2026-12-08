use crate::model::ModelSpec;
use crate::paths::models_dev_cache_path;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Mutex;

pub struct ModelsDev {
    index: Mutex<HashMap<String, ModelSpec>>,
}

impl ModelsDev {
    pub fn new() -> Self {
        let s = Self {
            index: Mutex::new(HashMap::new()),
        };
        s.load_cache();
        s
    }

    pub fn cached_count(&self) -> usize {
        self.index.lock().map(|i| i.len()).unwrap_or(0)
    }

    pub fn load_cache(&self) {
        if let Ok(data) = std::fs::read_to_string(models_dev_cache_path()) {
            self.parse(&data);
        }
    }

    pub async fn refresh_from_remote(&self) -> Result<usize, String> {
        let client = reqwest::Client::new();
        let resp = client
            .get("https://models.dev/api.json")
            .header("Accept", "application/json")
            .header("User-Agent", "providerdock/1.0")
            .timeout(std::time::Duration::from_secs(30))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status()));
        }
        let text = resp.text().await.map_err(|e| e.to_string())?;
        if self.parse(&text) {
            let _ = std::fs::create_dir_all(
                models_dev_cache_path()
                    .parent()
                    .unwrap_or(std::path::Path::new(".")),
            );
            let _ = std::fs::write(models_dev_cache_path(), &text);
            Ok(self.cached_count())
        } else {
            Err("models.dev JSON 解析失败".into())
        }
    }

    fn parse(&self, json: &str) -> bool {
        let root: Value = match serde_json::from_str(json) {
            Ok(v) => v,
            Err(_) => return false,
        };
        let mut next: HashMap<String, ModelSpec> = HashMap::new();
        let providers = match root.as_object() {
            Some(p) => p,
            None => return false,
        };
        for (prov_key, prov_obj) in providers {
            let models = match prov_obj.get("models").and_then(|m| m.as_object()) {
                Some(m) => m,
                None => continue,
            };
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
                spec.context_limit_k = (if ctx_raw >= 1024 {
                    ctx_raw / 1000
                } else {
                    ctx_raw
                })
                .max(1) as i32;
                spec.max_output_tokens_k = (if out_raw >= 1024 {
                    out_raw / 1000
                } else {
                    out_raw
                })
                .max(1) as i32;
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
                if spec.input_modalities.is_empty() {
                    spec.input_modalities.push("text".into());
                }
                let has_reasoning = m_obj
                    .get("reasoning")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if let Some(opts) = m_obj.get("reasoning_options").and_then(|v| v.as_array()) {
                    for opt in opts {
                        if opt.get("type").and_then(|v| v.as_str()) == Some("effort") {
                            if let Some(vals) = opt.get("values").and_then(|v| v.as_array()) {
                                for val in vals {
                                    if let Some(lvl) = val.as_str() {
                                        if lvl != "none"
                                            && !lvl.is_empty()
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
                let prov_lower = prov_key.to_lowercase();
                let should_replace = |cand: &ModelSpec, existing: &ModelSpec| -> bool {
                    const CANONICAL: &[&str] = &[
                        "anthropic",
                        "openai",
                        "deepseek",
                        "google",
                        "zai",
                        "zhipuai",
                        "opencode-go",
                        "opencode",
                        "stepfun",
                        "minimax",
                        "xai",
                        "qwen",
                        "openrouter",
                    ];
                    let cand_paid = cand.has_pricing
                        && (cand.input_cost_per_m > 0.0 || cand.output_cost_per_m > 0.0);
                    let exist_paid = existing.has_pricing
                        && (existing.input_cost_per_m > 0.0 || existing.output_cost_per_m > 0.0);
                    if cand_paid != exist_paid {
                        return cand_paid;
                    }
                    let cand_canon = CANONICAL.contains(&prov_lower.as_str());
                    cand_canon && cand_paid
                };
                let key_lower = spec.id.to_lowercase();
                let insert_if =
                    |next: &mut HashMap<String, ModelSpec>, key: &str, spec: &ModelSpec| match next
                        .get(key)
                    {
                        Some(existing) => {
                            if should_replace(spec, existing) {
                                next.insert(key.to_string(), spec.clone());
                            }
                        }
                        None => {
                            next.insert(key.to_string(), spec.clone());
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
        true
    }

    pub fn lookup(&self, model_id: &str) -> Option<ModelSpec> {
        let index = self.index.lock().ok()?;
        let key = model_id.trim().to_lowercase();
        if key.is_empty() || index.is_empty() {
            return None;
        }
        if let Some(m) = index.get(&key) {
            return Some(m.clone());
        }
        let short = match key.rfind('/') {
            Some(i) => key[i + 1..].to_string(),
            None => key.clone(),
        };
        if let Some(m) = index.get(&short) {
            return Some(m.clone());
        }
        let norm_target = normalize(&short);
        if let Some(m) = index.get(&norm_target) {
            return Some(m.clone());
        }
        let target_tokens: Vec<&str> = norm_target
            .split(['-', '_', '.', '/', ':'])
            .filter(|s| !s.is_empty())
            .collect();
        if target_tokens.is_empty() {
            return None;
        }
        let mut best: Option<(String, f64)> = None;
        for (cand, spec) in index.iter() {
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
                return index.get(&best_key).cloned();
            }
        }
        None
    }

    pub fn enrich(&self, spec: &mut ModelSpec) -> bool {
        match self.lookup(&spec.id) {
            Some(found) => {
                *spec = found;
                true
            }
            None => false,
        }
    }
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
