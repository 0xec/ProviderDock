use serde_json::{json, Value};

fn parse_num(s: &str) -> f64 {
    let cleaned: String = s
        .chars()
        .filter(|c| *c != '$' && *c != '%' && *c != ',')
        .collect();
    cleaned
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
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
    let val = txt
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or(0.0)
        * mult;
    if !val.is_finite() || val <= 0.0 {
        0
    } else if val >= i64::MAX as f64 {
        i64::MAX
    } else {
        val.round() as i64
    }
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
    cache_reqs: i64,
}

#[derive(Default)]
struct MapAgg(std::collections::BTreeMap<String, Agg>);

impl MapAgg {
    fn entry(&mut self, k: String) -> &mut Agg {
        self.0.entry(k).or_default()
    }
}

fn agent_matches(ag: &str, filter: &str) -> bool {
    if filter.is_empty() || filter == "all" || filter == "全部" {
        return true;
    }
    let ag_low = ag.to_lowercase();
    let f_low = filter.to_lowercase();
    if ag_low == f_low {
        return true;
    }
    if let Some(desc) = crate::agents::agent_by_id(&f_low) {
        return ag_low == desc.id.to_lowercase() || ag_low == desc.display_name.to_lowercase();
    }
    if let Some(desc) = crate::agents::builtin_agents()
        .into_iter()
        .find(|a| a.display_name.eq_ignore_ascii_case(filter))
    {
        return ag_low == desc.id.to_lowercase() || ag_low == desc.display_name.to_lowercase();
    }
    false
}

#[allow(dead_code)]
pub fn compute_analytics(
    logs: &[Value],
    agent_filter: &str,
    metric_idx: i32,
    range: &str,
) -> Value {
    let today_date = chrono::Local::now().date_naive();
    compute_analytics_at(logs, agent_filter, metric_idx, range, today_date)
}

pub fn compute_analytics_at(
    logs: &[Value],
    agent_filter: &str,
    metric_idx: i32,
    range: &str,
    today_date: chrono::NaiveDate,
) -> Value {
    let mut total_cost = 0.0;
    let mut total_reqs = 0i64;
    let mut total_tokens = 0i64;
    let mut sum_cache = 0.0;
    let mut total_cache_reqs = 0i64;

    let mut by_sub = MapAgg::default();
    let mut by_model = MapAgg::default();
    let mut by_date = MapAgg::default();
    let mut by_hour: Vec<Agg> = vec![Agg::default(); 24];

    let today_str = today_date.format("%Y-%m-%d").to_string();
    let days: Option<u64> = match range {
        "today" => Some(1),
        "all" => None,
        other => Some(other.parse::<u64>().unwrap_or(30).clamp(1, 3650)),
    };
    let cutoff_str = days.map(|d| {
        today_date
            .checked_sub_days(chrono::Days::new(d.saturating_sub(1)))
            .unwrap_or(today_date)
            .format("%Y-%m-%d")
            .to_string()
    });

    for row in logs {
        let ag = row.get("agent").and_then(|v| v.as_str()).unwrap_or("");
        if !agent_matches(ag, agent_filter) {
            continue;
        }
        let date = {
            let d = row.get("date").and_then(|v| v.as_str()).unwrap_or("");
            if d.is_empty() {
                today_str.clone()
            } else {
                d.to_string()
            }
        };
        if let Some(ref cutoff) = cutoff_str {
            if date < *cutoff || date > today_str {
                continue;
            }
        }
        let cost = parse_num(row.get("cost").and_then(|v| v.as_str()).unwrap_or(""));
        let in_t = parse_tokens(row.get("input").and_then(|v| v.as_str()).unwrap_or(""));
        let out_t = parse_tokens(row.get("output").and_then(|v| v.as_str()).unwrap_or(""));
        let cpct = parse_num(row.get("cachePct").and_then(|v| v.as_str()).unwrap_or(""));
        let status_code = row
            .get("httpStatus")
            .or_else(|| row.get("status"))
            .and_then(|v| v.as_i64())
            .unwrap_or(200);
        let is_status_err = status_code >= 400;
        let is_err = row.get("isError").and_then(|v| v.as_bool()).unwrap_or(false) || is_status_err;
        let counts_for_cache = !is_err && in_t > 0;

        total_reqs = total_reqs.saturating_add(1);
        total_cost += cost;
        total_tokens = total_tokens.saturating_add(in_t.saturating_add(out_t));
        if counts_for_cache {
            sum_cache += cpct;
            total_cache_reqs = total_cache_reqs.saturating_add(1);
        }

        let sub_name = {
            let n = row.get("sub").and_then(|v| v.as_str()).unwrap_or("");
            if n.is_empty() {
                "未知订阅".to_string()
            } else {
                n.to_string()
            }
        };
        {
            let e = by_sub.entry(sub_name);
            e.reqs = e.reqs.saturating_add(1);
            e.input = e.input.saturating_add(in_t);
            e.output = e.output.saturating_add(out_t);
            e.cost += cost;
            if counts_for_cache {
                e.cache_sum += cpct;
                e.cache_reqs = e.cache_reqs.saturating_add(1);
            }
        }
        let model_name = {
            let n = row.get("model").and_then(|v| v.as_str()).unwrap_or("");
            if n.is_empty() {
                "未知模型".to_string()
            } else {
                n.to_string()
            }
        };
        {
            let e = by_model.entry(model_name);
            e.reqs = e.reqs.saturating_add(1);
            e.input = e.input.saturating_add(in_t);
            e.output = e.output.saturating_add(out_t);
            e.cost += cost;
            if counts_for_cache {
                e.cache_sum += cpct;
                e.cache_reqs = e.cache_reqs.saturating_add(1);
            }
        }
        if date == today_str {
            let time_str = row.get("time").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(hr) = time_str.get(0..2).and_then(|h| h.parse::<usize>().ok()) {
                if hr < 24 {
                    let e = &mut by_hour[hr];
                    e.reqs = e.reqs.saturating_add(1);
                    e.input = e.input.saturating_add(in_t);
                    e.output = e.output.saturating_add(out_t);
                    e.cost += cost;
                    if counts_for_cache {
                        e.cache_sum += cpct;
                        e.cache_reqs = e.cache_reqs.saturating_add(1);
                    }
                }
            }
        }
        {
            let e = by_date.entry(date);
            e.reqs = e.reqs.saturating_add(1);
            e.input = e.input.saturating_add(in_t);
            e.output = e.output.saturating_add(out_t);
            e.cost += cost;
            if counts_for_cache {
                e.cache_sum += cpct;
                e.cache_reqs = e.cache_reqs.saturating_add(1);
            }
        }
    }

    let to_entry = |name: &str, a: &Agg| -> Value {
        json!({
            "name": name,
            "requests": a.reqs,
            "tokens": format_tokens(a.input.saturating_add(a.output)),
            "cachePct": format!("{:.1}%", if a.cache_reqs > 0 { a.cache_sum / a.cache_reqs as f64 } else { 0.0 }),
            "cost": format!("${:.4}", a.cost),
        })
    };

    let by_sub_list: Vec<Value> = by_sub.0.iter().map(|(k, v)| to_entry(k, v)).collect();
    let by_model_list: Vec<Value> = by_model.0.iter().map(|(k, v)| to_entry(k, v)).collect();

    let mut bars = vec![];
    let is_hourly = range == "today";
    let bar_count = if is_hourly {
        24
    } else if let Some(d) = days {
        d as usize
    } else {
        by_date
            .0
            .keys()
            .filter_map(|d| chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
            .min()
            .map(|earliest| {
                let diff = today_date.signed_duration_since(earliest).num_days();
                (diff.max(0) as usize).saturating_add(1).clamp(1, 3650)
            })
            .unwrap_or(30)
    };
    let mut raw = vec![0.0f64; bar_count];
    let mut labels = vec![];
    let mut formatted = vec![];
    let mut max_val = 0.0f64;
    for (i, raw_slot) in raw.iter_mut().enumerate() {
        let a = if is_hourly {
            labels.push(format!("{:02}:00", i));
            by_hour.get(i).cloned().unwrap_or_default()
        } else {
            let d = today_date
                .checked_sub_days(chrono::Days::new((bar_count - 1 - i) as u64))
                .unwrap_or(today_date);
            let iso = d.format("%Y-%m-%d").to_string();
            labels.push(d.format("%m/%d").to_string());
            by_date.0.get(&iso).cloned().unwrap_or_default()
        };
        let (v, fv) = match metric_idx {
            0 => (a.cost, format!("${:.2}", a.cost)),
            1 => (a.reqs as f64, a.reqs.to_string()),
            2 => {
                let t = a.input.saturating_add(a.output);
                (t as f64, format_tokens(t))
            }
            _ => {
                let p = if a.cache_reqs > 0 {
                    a.cache_sum / a.cache_reqs as f64
                } else {
                    0.0
                };
                (p, format!("{:.1}%", p))
            }
        };
        *raw_slot = v;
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
        "avgCachePct": format!("{:.1}%", if total_cache_reqs > 0 { sum_cache / total_cache_reqs as f64 } else { 0.0 }),
        "bySub": by_sub_list,
        "byModel": by_model_list,
        "bars": bars,
    })
}
