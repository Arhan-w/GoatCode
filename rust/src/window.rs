//! Context window lookup and utilization percentage.

const WINDOWS: &[(&str, u64)] = &[
    ("claude-", 200_000),
    ("gpt-5", 400_000),
    ("gpt-4.1", 1_000_000),
    ("gpt-4o", 128_000),
    ("o3", 200_000),
    ("o4", 200_000),
    ("gemini-2.5", 1_000_000),
    ("gemini-2.0", 1_000_000),
    ("deepseek-", 128_000),
    ("grok-", 131_072),
    ("goated-", 1_000_000),
];

pub fn context_window(model_id: &str, override_win: Option<u64>) -> Option<u64> {
    if let Some(w) = override_win {
        if w > 0 {
            return Some(w);
        }
    }
    let bare = model_id.rsplit('/').next().unwrap_or(model_id).to_lowercase();
    WINDOWS
        .iter()
        .find(|(prefix, _)| bare.starts_with(prefix))
        .map(|(_, win)| *win)
}

pub fn context_pct(model_id: &str, used_tokens: u64, override_win: Option<u64>) -> Option<f64> {
    let win = context_window(model_id, override_win)?;
    if win == 0 {
        return None;
    }
    Some((used_tokens as f64) / (win as f64))
}
