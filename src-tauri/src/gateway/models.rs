//! The Claude models offered to Desktop. Every Claude Code process names the ones the
//! account can use when it starts, so a new release shows up without a new panel.

use serde_json::{json, Value};

const FAMILIES: [&str; 4] = ["opus", "sonnet", "haiku", "fable"];

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub id: String,
    pub name: String,
    /// The version its family name stands for now, rather than an older one.
    pub current: bool,
}

/// Used until the CLI has answered, and when it cannot.
pub fn fallback() -> Vec<Model> {
    [
        ("claude-opus-5-6", "Opus 5.6", true),
        ("claude-sonnet-5-6", "Sonnet 5.6", true),
        ("claude-haiku-5-5", "Haiku 5.5", true),
        ("claude-fable-5-2", "Fable 5.2", true),
        ("claude-opus-5-5", "Opus 5.5", false),
    ]
    .map(|(id, name, current)| Model { id: id.into(), name: name.into(), current })
    .into()
}

fn family_of(id: &str) -> Option<&'static str> {
    let rest = id.strip_prefix("claude-")?;
    FAMILIES.into_iter().find(|f| rest.strip_prefix(f).is_some_and(|r| r.starts_with('-')))
}

pub fn can_1m(id: &str) -> bool {
    family_of(id).is_some() && !id.starts_with("claude-haiku-4")
}

/// The name without the "[1m]" that marks the 1M-context variant, and whether it had it.
pub fn split_1m(id: &str) -> (&str, bool) {
    let cut = id.len().saturating_sub(4);
    match id.get(cut..) {
        Some(end) if end.eq_ignore_ascii_case("[1m]") => (&id[..cut], true),
        _ => (id, false),
    }
}

/// The CLI's list, both groups in its own order: current versions and older ones ("overflow").
pub fn parse(infos: &Value) -> Vec<Model> {
    let mut all: Vec<Model> = Vec::new();
    for m in infos.as_array().into_iter().flatten() {
        let text = |k: &str| m[k].as_str().filter(|s| !s.is_empty());
        let (id, _) = split_1m(text("resolvedModel").or(text("value")).unwrap_or(""));
        if text("value") == Some("default") || family_of(id).is_none() || all.iter().any(|x| x.id == id) {
            continue;
        }
        let name = text("displayName").unwrap_or(id);
        all.push(Model { id: id.into(), name: name.strip_prefix("Claude ").unwrap_or(name).into(), current: m["overflow"] != true });
    }
    all
}

/// The current version of every family, then the one before it.
pub fn offered(all: &[Model]) -> Vec<Model> {
    [true, false]
        .iter()
        .flat_map(|current| FAMILIES.iter().filter_map(move |f| all.iter().find(|m| m.current == *current && family_of(&m.id) == Some(f))))
        .cloned()
        .collect()
}

pub fn to_api(m: &Model, expose_1m: bool) -> Value {
    let family = family_of(&m.id).unwrap_or("");
    let big = expose_1m && can_1m(&m.id);
    let mut v = json!({
        "type": "model", "created_at": "2026-01-01T00:00:00Z",
        "id": if big { format!("{}[1m]", m.id) } else { m.id.clone() },
        "display_name": format!("Claude {}", m.name),
    });
    if family != "fable" {
        v["anthropic_family_tier"] = family.into();
        if m.current {
            v["is_family_default"] = true.into();
        }
    }
    v["supports_1m"] = false.into();
    v["max_input_tokens"] = if big { 1_000_000 } else { 200_000 }.into();
    v
}

/// The id to run a request on. The CLI switches the 1M beta on for ids ending in
/// "[1m]"; Desktop's agent drops that ending and sends the beta header instead.
pub fn cli_model(requested: &str, beta: &str, expose_1m: bool) -> String {
    let (base, marked) = split_1m(requested);
    // can_1m: conversations started before the [1m] ids carry the plain one
    let big = !base.is_empty() && expose_1m && (marked || beta.to_lowercase().contains("context-1m") || can_1m(base));
    if big { format!("{base}[1m]") } else { base.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_current_models_first_then_the_previous_version() {
        let all = parse(&json!([
            { "value": "default", "resolvedModel": "claude-opus-9-1" },
            { "value": "opus", "resolvedModel": "claude-opus-9-1[1m]", "displayName": "Claude Opus 9.1" },
            { "value": "haiku", "resolvedModel": "claude-haiku-9", "displayName": "Haiku 9" },
            { "value": "claude-opus-9", "displayName": "Opus 9", "overflow": true },
            { "value": "claude-opus-8", "displayName": "Opus 8", "overflow": true },
            { "value": "claude-opusculum-1" }, { "value": "gpt" }
        ]));
        assert_eq!(all.len(), 4);
        let ids: Vec<String> = offered(&all).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["claude-opus-9-1", "claude-haiku-9", "claude-opus-9"]);
        assert_eq!(all[0].name, "Opus 9.1");
        let api = to_api(&all[0], true);
        assert_eq!((api["id"].as_str(), api["max_input_tokens"].as_u64()), (Some("claude-opus-9-1[1m]"), Some(1_000_000)));
        assert_eq!(to_api(&all[2], false).get("is_family_default"), None);
    }

    #[test]
    fn picks_the_1m_variant_only_when_exposed() {
        assert_eq!(cli_model("claude-opus-5-6[1M]", "", false), "claude-opus-5-6");
        assert_eq!(cli_model("claude-opus-5-6", "", true), "claude-opus-5-6[1m]");
        assert_eq!(cli_model("claude-haiku-4-5-20251001", "", true), "claude-haiku-4-5-20251001");
        assert_eq!(cli_model("claude-haiku-4-5-20251001", "a,context-1m-2025", true), "claude-haiku-4-5-20251001[1m]");
        assert_eq!(cli_model("", "context-1m", true), "");
        assert_eq!(split_1m("ế"), ("ế", false));
    }
}
