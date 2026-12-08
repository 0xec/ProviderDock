use serde_json::{json, Value};

fn parse_num(s: &str) -> f64 {
    let cleaned: String = s.chars().filter(|c| *c != '$' && *c != '%' && *c != ',').collect();
    cleaned.trim().parse::<f64>().unwrap_or(0.0)
}

fn parse_tokens(s: &str) -> i64 {
    let mut txt = s.trim().to_uppercase().replace(',', "");
    let mut mult = 1.0;
    if txt.ends_with('K') {
        mult = 1e3;
        txt.pop();
    } else if txt.ends_with('M') {
        mult = 1e6;
        txt.pop();
    } else if txt.ends_with('B') {
        mult = 1e9;
        txt.pop();
    }
    (txt.trim().parse::<f64>().unwrap_or(0.0) * mult).round() as i64
}

fn format_tokens(t: i64) -> String {
    if t >= 1_000_000_000 {
        format!("{:.2}B", t as f64 / 1e9)
    } else if t >= 1_000_000 {
        format!("{:.2}M", t as f64 / 1e6)
    } else if t >= 1000 {
        format!("{:.1}K", t as f64 / 1e3)
    } else {
        t.to_string()
    }
}

#[derive(Default, Clone)]
struct Agg {
    reqs: i64,
    input: i64,
    output: i64,
    cost: f64,
    cache_sum: f64,
}

#[derive(Default)]
struct MapAgg(std::collections::BTreeMap<String, Agg>);

impl MapAgg {
    fn entry(&mut self, k: String) -> &mut Agg {
        self.0.entry(k).or_default()
    }
}

pub fn compute_analytics(logs: &[Value], agent_filter: &str, metric_idx: i32) -> Value {
    let mut total_cost = 0.0;
    let mut total_reqs = 0i64;
    let mut total_tokens = 0i64;
    let mut sum_cache = 0.0;

    let mut by_sub = MapAgg::default();
    let mut by_model = MapAgg::default();
    let mut by_date = MapAgg::default();

    let today = chrono::Local::now();
    let today_str = today.format("%Y-%m-%d").to_string();

    for row in logs {
        let ag = row.get("agent").and_then(|v| v.as_str()).unwrap_or("");
        if !agent_filter.is_empty()
            && agent_filter != "all"
            && agent_filter != "全部"
            && !ag.to_lowercase().contains(&agent_filter.to_lowercase())
        {
            continue;
        }
        let cost = parse_num(row.get("cost").and_then(|v| v.as_str()).unwrap_or(""));
        let in_t = parse_tokens(row.get("input").and_then(|v| v.as_str()).unwrap_or(""));
        let out_t = parse_tokens(row.get("output").and_then(|v| v.as_str()).unwrap_or(""));
        let cpct = parse_num(row.get("cachePct").and_then(|v| v.as_str()).unwrap_or(""));

        total_reqs += 1;
        total_cost += cost;
        total_tokens += in_t + out_t;
        sum_cache += cpct;

        let sub_name = {
            let n = row.get("sub").and_then(|v| v.as_str()).unwrap_or("");
            if n.is_empty() { "未知订阅".to_string() } else { n.to_string() }
        };
        {
            let e = by_sub.entry(sub_name);
            e.reqs += 1;
            e.input += in_t;
            e.output += out_t;
            e.cost += cost;
            e.cache_sum += cpct;
        }
        let model_name = {
            let n = row.get("model").and_then(|v| v.as_str()).unwrap_or("");
            if n.is_empty() { "未知模型".to_string() } else { n.to_string() }
        };
        {
            let e = by_model.entry(model_name);
            e.reqs += 1;
            e.input += in_t;
            e.output += out_t;
            e.cost += cost;
            e.cache_sum += cpct;
        }
        let date = {
            let d = row.get("date").and_then(|v| v.as_str()).unwrap_or("");
            if d.is_empty() { today_str.clone() } else { d.to_string() }
        };
        {
            let e = by_date.entry(date);
            e.reqs += 1;
            e.input += in_t;
            e.output += out_t;
            e.cost += cost;
            e.cache_sum += cpct;
        }
    }

    let to_entry = |name: &str, a: &Agg| -> Value {
        json!({
            "name": name,
            "requests": a.reqs,
            "tokens": format_tokens(a.input + a.output),
            "cachePct": format!("{:.1}%", if a.reqs > 0 { a.cache_sum / a.reqs as f64 } else { 0.0 }),
            "cost": format!("${:.4}", a.cost),
        })
    };

    let by_sub_list: Vec<Value> = by_sub.0.iter().map(|(k, v)| to_entry(k, v)).collect();
    let by_model_list: Vec<Value> = by_model.0.iter().map(|(k, v)| to_entry(k, v)).collect();

    let mut bars = vec![];
    let bar_count = 7;
    let mut raw = vec![0.0f64; bar_count];
    let mut labels = vec![];
    let mut formatted = vec![];
    let mut max_val = 0.0f64;
    for i in 0..bar_count {
        let d = today - chrono::Duration::days((bar_count - 1 - i) as i64);
        let iso = d.format("%Y-%m-%d").to_string();
        labels.push(d.format("%m/%d").to_string());
        let a = by_date.0.get(&iso).cloned().unwrap_or_default();
        let (v, fv) = match metric_idx {
            0 => (a.cost, format!("${:.2}", a.cost)),
            1 => (a.reqs as f64, a.reqs.to_string()),
            2 => {
                let t = a.input + a.output;
                (t as f64, format_tokens(t))
            }
            _ => {
                let p = if a.reqs > 0 { a.cache_sum / a.reqs as f64 } else { 0.0 };
                (p, format!("{:.1}%", p))
            }
        };
        raw[i] = v;
        formatted.push(fv);
        if v > max_val {
            max_val = v;
        }
    }
    for i in 0..bar_count {
        let has_data = raw[i] > 0.0;
        let ratio = if has_data && max_val > 0.0 {
            (raw[i] / max_val).clamp(0.08, 1.0)
        } else {
            0.0
        };
        bars.push(json!({
            "label": labels[i],
            "ratio": ratio,
            "value": formatted[i],
            "hasData": has_data,
        }));
    }

    json!({
        "totalCost": format!("${:.2}", total_cost),
        "totalRequests": total_reqs.to_string(),
        "totalTokens": format_tokens(total_tokens),
        "avgCachePct": format!("{:.1}%", if total_reqs > 0 { sum_cache / total_reqs as f64 } else { 0.0 }),
        "bySub": by_sub_list,
        "byModel": by_model_list,
        "bars": bars,
    })
}
