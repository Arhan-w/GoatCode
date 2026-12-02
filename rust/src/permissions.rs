//! Claude Code-compatible permission rules (`deny > allow > ask`).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PermissionRules {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
    Ask,
}

#[derive(Debug, Clone)]
struct Rule {
    tool: String,
    arg: Option<String>,
}

fn parse_rule(raw: &str) -> Option<Rule> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(open) = trimmed.find('(') {
        if !trimmed.ends_with(')') {
            return None;
        }
        let tool = trimmed[..open].trim().to_lowercase();
        let arg = trimmed[open + 1..trimmed.len() - 1].to_string();
        if tool.is_empty() {
            return None;
        }
        Some(Rule {
            tool,
            arg: Some(arg),
        })
    } else {
        Some(Rule {
            tool: trimmed.to_lowercase(),
            arg: None,
        })
    }
}

/// Glob matching supporting `*` (single segment) and `**` (across `/`).
pub fn glob_match(rel: &str, pattern: &str) -> bool {
    let p = pattern.replace('\\', "/");
    let s = rel.replace('\\', "/");
    let p_chars: Vec<char> = p.chars().collect();
    let mut rx = String::from("^");
    let mut i = 0;
    while i < p_chars.len() {
        match p_chars[i] {
            '*' => {
                if i + 1 < p_chars.len() && p_chars[i + 1] == '*' {
                    rx.push_str(".*");
                    i += 1;
                    if i + 1 < p_chars.len() && p_chars[i + 1] == '/' {
                        i += 1;
                    }
                } else {
                    rx.push_str("[^/]*");
                }
            }
            c if "\\^$.|+()[]{}?".contains(c) => {
                rx.push('\\');
                rx.push(c);
            }
            c => rx.push(c),
        }
        i += 1;
    }
    rx.push('$');
    regex::Regex::new(&rx)
        .map(|re| re.is_match(&s))
        .unwrap_or(false)
}

fn has_compound_shell(cmd: &str) -> bool {
    cmd.contains(';') || cmd.contains('&') || cmd.contains('|') || cmd.contains("$(") || cmd.contains('`')
}

fn rule_matches(rule: &Rule, tool: &str, args: &Value) -> bool {
    let t = tool.to_lowercase();
    let tool_ok = rule.tool == t
        || (rule.tool == "edit" && (t == "edit" || t == "write" || t == "multiedit"))
        || (rule.tool == "write" && t == "write");
    if !tool_ok {
        return false;
    }
    let Some(pat) = &rule.arg else {
        return true;
    };

    match t.as_str() {
        "bash" => {
            let cmd = args.get("command").and_then(|v| v.as_str()).unwrap_or("").trim();
            let compound = has_compound_shell(cmd);
            if let Some(prefix) = pat.strip_suffix(":*") {
                let prefix = prefix.trim();
                !compound && (cmd == prefix || cmd.starts_with(&format!("{prefix} ")))
            } else if pat.contains('*') {
                !compound && glob_match(cmd, pat)
            } else {
                cmd == pat
            }
        }
        "edit" | "write" | "multiedit" | "read" => {
            let mut forms = vec![args
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()];
            if let Some(arr) = args.get("_rulePaths").and_then(|v| v.as_array()) {
                for v in arr {
                    if let Some(s) = v.as_str() {
                        forms.push(s.to_string());
                    }
                }
            }
            let expanded = if let Some(rest) = pat.strip_prefix("~/") {
                let home = dirs::home_dir()
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                format!("{home}/{rest}")
            } else {
                pat.clone()
            };
            for raw in forms {
                let p = raw.replace('\\', "/");
                if expanded == *pat {
                    if glob_match(&p, pat) {
                        return true;
                    }
                } else if p == expanded || p.starts_with(expanded.split("/**").next().unwrap_or(&expanded)) {
                    return true;
                }
            }
            false
        }
        "webfetch" => {
            let url_str = args.get("url").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(dom) = pat.strip_prefix("domain:") {
                let dom = dom.trim_start_matches('.');
                if let Ok(parsed) = Url::parse(url_str) {
                    if let Some(host) = parsed.host_str() {
                        return host == dom || host.ends_with(&format!(".{dom}"));
                    }
                }
                false
            } else {
                url_str.starts_with(pat)
            }
        }
        "computer" => {
            let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
            if pat == "click" {
                matches!(action, "click" | "double_click" | "right_click")
            } else {
                action == pat
            }
        }
        _ => false,
    }
}

pub fn decide(rules: Option<&PermissionRules>, tool: &str, args: &Value) -> Decision {
    let Some(rules) = rules else {
        return Decision::Ask;
    };
    for raw in &rules.deny {
        if let Some(r) = parse_rule(raw) {
            if rule_matches(&r, tool, args) {
                return Decision::Deny;
            }
        }
    }
    for raw in &rules.allow {
        if let Some(r) = parse_rule(raw) {
            if rule_matches(&r, tool, args) {
                return Decision::Allow;
            }
        }
    }
    Decision::Ask
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn deny_beats_allow_and_anti_bypass() {
        let rules = PermissionRules {
            allow: vec!["Bash(git status:*)".into(), "Edit(src/**)".into()],
            deny: vec!["Edit(src/secrets.rs)".into()],
        };
        assert_eq!(
            decide(Some(&rules), "bash", &json!({"command": "git status -s"})),
            Decision::Allow
        );
        // Compound command must not bypass prefix rule
        assert_eq!(
            decide(Some(&rules), "bash", &json!({"command": "git status && rm -rf /"})),
            Decision::Ask
        );
        assert_eq!(
            decide(Some(&rules), "edit", &json!({"path": "src/secrets.rs"})),
            Decision::Deny
        );
    }
}
