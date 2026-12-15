use std::collections::HashMap;
use std::sync::Mutex;

static ICONS: Mutex<Option<HashMap<&'static str, &'static str>>> = Mutex::new(None);

fn table() -> HashMap<&'static str, &'static str> {
    let mut m = HashMap::new();
    m.insert("opencode.svg", include_str!("../icons_svg/opencode.svg"));
    m.insert(
        "deepseek-color.svg",
        include_str!("../icons_svg/deepseek-color.svg"),
    );
    m.insert(
        "zhipu-color.svg",
        include_str!("../icons_svg/zhipu-color.svg"),
    );
    m.insert("grok.svg", include_str!("../icons_svg/grok.svg"));
    m.insert(
        "minimax-color.svg",
        include_str!("../icons_svg/minimax-color.svg"),
    );
    m.insert("mimo.svg", include_str!("../icons_svg/mimo.svg"));
    m.insert(
        "stepfun-color.svg",
        include_str!("../icons_svg/stepfun-color.svg"),
    );
    m.insert("openai.svg", include_str!("../icons_svg/openai.svg"));
    m.insert("custom.svg", include_str!("../icons_svg/custom.svg"));
    m.insert(
        "claude-color.svg",
        include_str!("../icons_svg/claude-color.svg"),
    );
    m.insert("omp.svg", include_str!("../icons_svg/omp.svg"));
    m.insert("pi.svg", include_str!("../icons_svg/pi.svg"));
    m.insert(
        "antigravity.svg",
        include_str!("../icons_svg/antigravity.svg"),
    );
    m.insert("qwen.svg", include_str!("../icons_svg/qwen.svg"));
    m.insert("codebuddy.svg", include_str!("../icons_svg/codebuddy.svg"));
    m.insert("kimi.svg", include_str!("../icons_svg/kimi.svg"));
    m.insert("zcode.svg", include_str!("../icons_svg/zcode.svg"));
    m
}

pub fn load_icon(file: &str) -> Option<String> {
    let mut guard = ICONS.lock().ok()?;
    let map = guard.get_or_insert_with(table);
    map.get(file).map(|s| s.to_string())
}
