//! Sources that are not Claude stand in for three Claude models ("slots"), each with a
//! model of theirs behind it that the user can change.

use serde_json::{json, Map, Value};

pub type Config = Map<String, Value>;

pub struct Slot {
    pub id: &'static str,
    pub name: &'static str,
    pub tier: &'static str,
    pub default: &'static str,
    pub model: String,
}

const IDS: [(&str, &str, &str); 3] = [
    ("claude-opus-5-5", "Opus 5.5", "opus"),
    ("claude-sonnet-5", "Sonnet 5", "sonnet"),
    ("claude-haiku-4-5-20251001", "Haiku 4.5", "haiku"),
];

fn defaults(provider: &str) -> Option<(&'static str, [&'static str; 3])> {
    Some(match provider {
        "openai" => ("openAIModelMap", ["gpt-6.2-sol", "gpt-6.1-terra", "gpt-5.4-mini"]),
        "deepseek" => ("deepseekModelMap", ["deepseek-v4-pro", "deepseek-flash", "deepseek-flash"]),
        "codex" => ("codexModelMap", ["gpt-6.3-astra", "gpt-6.1-terra", "gpt-5.6-luna"]),
        _ => return None,
    })
}

fn text<'a>(cfg: &'a Config, key: &str) -> Option<&'a str> {
    cfg.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
}

/// The slot of OpenAI's older single-model setting.
fn older_alias(cfg: &Config) -> &'static str {
    let set = text(cfg, "openAIModelAlias");
    IDS.iter().map(|(id, ..)| *id).find(|id| Some(*id) == set).unwrap_or(IDS[1].0)
}

pub fn slots(cfg: &Config, provider: &str) -> Vec<Slot> {
    let Some((setting, models)) = defaults(provider) else { return vec![] };
    IDS.iter()
        .zip(models)
        .map(|(&(id, name, tier), default)| {
            let mapped = cfg.get(setting).and_then(|m| m[id].as_str()).filter(|s| !s.is_empty());
            let older = text(cfg, "openAIModel").filter(|_| provider == "openai" && id == older_alias(cfg));
            Slot { id, name, tier, default, model: mapped.or(older).unwrap_or(default).into() }
        })
        .collect()
}

/// Puts a model behind one slot; an empty one restores the default. False: no such slot.
pub fn map_slot(cfg: &mut Config, provider: &str, id: &str, model: &str) -> bool {
    let Some((setting, _)) = defaults(provider) else { return false };
    let Some(slot) = slots(cfg, provider).into_iter().find(|s| s.id == id) else { return false };
    let mut map = cfg.get(setting).and_then(Value::as_object).cloned().unwrap_or_default();
    if provider == "openai" {
        // The older setting becomes an entry of the map on the way.
        if let Some(m) = text(cfg, "openAIModel").map(Value::from) {
            map.entry(older_alias(cfg)).or_insert(m);
        }
        cfg.shift_remove("openAIModel");
        cfg.shift_remove("openAIModelAlias");
    }
    if model.is_empty() || model == slot.default {
        map.shift_remove(id);
    } else {
        map.insert(id.into(), model.into());
    }
    if map.is_empty() {
        cfg.shift_remove(setting);
    } else {
        cfg.insert(setting.into(), map.into());
    }
    true
}

/// The slot for a requested model. Chats can carry older or dated ids of the same tier.
pub fn slot_for(cfg: &Config, provider: &str, requested: &str) -> Option<Slot> {
    let base = super::models::split_1m(requested).0;
    slots(cfg, provider).into_iter().find(|s| base == s.id || base == s.tier || base.starts_with(&format!("claude-{}-", s.tier)))
}

/// What /v1/models lists for such a source; None for the others.
pub fn api_models(cfg: &Config, provider: &str) -> Option<Vec<Value>> {
    let label = match provider {
        "openai" => "OpenAI",
        "deepseek" => "DeepSeek",
        "codex" => "Codex",
        _ => return None,
    };
    let known = |m: &str| match m {
        "deepseek-v4-pro" => "V4 Pro".to_string(),
        "deepseek-flash" => "V4.1 Flash".to_string(),
        m => m.to_string(),
    };
    Some(
        slots(cfg, provider)
            .iter()
            .map(|s| {
                json!({ "type": "model", "created_at": "2026-01-01T00:00:00Z", "id": s.id, "display_name": format!("{} · {label} {}", s.name, known(&s.model)),
                    "anthropic_family_tier": s.tier, "is_family_default": true, "supports_1m": false, "max_input_tokens": 200_000 })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(v: Value) -> Config {
        v.as_object().unwrap().clone()
    }
    fn models(c: &Config, p: &str) -> Vec<String> {
        slots(c, p).into_iter().map(|s| s.model).collect()
    }

    #[test]
    fn maps_slots_one_by_one() {
        let mut c = cfg(json!({ "keep": 1 }));
        assert!(map_slot(&mut c, "deepseek", "claude-opus-5-5", "deepseek-flash"));
        assert_eq!(c["deepseekModelMap"], json!({ "claude-opus-5-5": "deepseek-flash" }));
        assert!(map_slot(&mut c, "deepseek", "claude-opus-5-5", ""));
        assert_eq!(c, cfg(json!({ "keep": 1 })));
        assert!(!map_slot(&mut c, "deepseek", "claude-opus-4", "x"));
        assert!(!map_slot(&mut c, "anthropic", "claude-opus-5-5", "x"));
    }

    #[test]
    fn keeps_the_older_openai_setting() {
        let mut c = cfg(json!({ "openAIModel": "gpt-smoke", "openAIModelAlias": "claude-opus-5-5" }));
        assert_eq!(models(&c, "openai"), ["gpt-smoke", "gpt-6.1-terra", "gpt-5.4-mini"]);
        map_slot(&mut c, "openai", "claude-sonnet-5", "gpt-map");
        assert_eq!(c, cfg(json!({ "openAIModelMap": { "claude-opus-5-5": "gpt-smoke", "claude-sonnet-5": "gpt-map" } })));
        assert_eq!(models(&c, "openai"), ["gpt-smoke", "gpt-map", "gpt-5.4-mini"]);
    }

    #[test]
    fn finds_the_slot_of_any_id() {
        let c = Config::new();
        let tier = |m: &str| slot_for(&c, "codex", m).map(|s| s.tier);
        assert_eq!(tier("claude-opus-5-6[1m]"), Some("opus"));
        assert_eq!(tier("claude-haiku-3"), Some("haiku"));
        assert_eq!(tier("sonnet"), Some("sonnet"));
        assert_eq!(tier("claude-fable-5-2"), None);
        assert_eq!(api_models(&c, "deepseek").unwrap()[0]["display_name"], "Opus 5.5 · DeepSeek V4 Pro");
        assert!(api_models(&c, "claude").is_none());
    }
}
