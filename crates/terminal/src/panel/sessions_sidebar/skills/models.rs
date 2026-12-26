//! What the agent editor offers as models: each family once, with the effort levels it has, so a
//! level is picked beside the model and never read out of its id. Antigravity lists its own
//! (`agy models`), asked in the background once a run; the rest are the presets'.

use gitviber_ui::settings::{AGENT_PRESETS, AgentPreset, split_level};
use gpui::{App, AppContext as _, Task};

/// Past this an `agy models` listing is something else.
const MAX_FAMILIES: usize = 100;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Family {
    /// The id without a level: what a skill saves and `--model` takes.
    pub id: String,
    pub label: String,
    /// The levels `--effort` takes for it, weakest first; empty when it takes none.
    pub levels: Vec<String>,
}

fn family(id: &str, label: &str, levels: &[&str]) -> Family {
    Family {
        id: id.into(),
        label: label.into(),
        levels: levels.iter().map(|l| (*l).into()).collect(),
    }
}

/// "gemini-4-neon" as "Gemini 4 Neon", "claude-opus-5-5" as "Claude Opus 5.5".
fn title(id: &str) -> String {
    let mut out = String::new();
    let mut number = false;
    for part in id.split('-') {
        let digits = !part.is_empty() && part.chars().all(|c| c.is_ascii_digit());
        if !out.is_empty() {
            out.push(if digits && number { '.' } else { ' ' });
        }
        let mut chars = part.chars();
        out.extend(chars.next().map(|c| c.to_ascii_uppercase()));
        out.push_str(chars.as_str());
        number = digits;
    }
    out
}

fn rank(level: &str) -> usize {
    ["none", "minimal", "low", "medium", "high", "xhigh", "max"]
        .iter()
        .position(|l| *l == level)
        .unwrap_or(usize::MAX)
}

/// `agy models`' lines, `id<TAB>name`, as families.
pub(super) fn families(listing: &str) -> Vec<Family> {
    let mut out: Vec<Family> = Vec::new();
    for line in listing.lines() {
        let Some((id, name)) = line.split_once('\t') else {
            continue;
        };
        let (id, name) = (id.trim(), name.trim());
        if id.is_empty() || !super::safe_id(id) {
            continue;
        }
        let (id, label, level) = match split_level(id) {
            Some((id, level)) => (id, title(id), Some(level)),
            None => (id, name.to_string(), None),
        };
        let at = match out.iter().position(|f| f.id == id) {
            Some(at) => at,
            None if out.len() < MAX_FAMILIES => {
                out.push(family(id, &label, &[]));
                out.len() - 1
            }
            None => continue,
        };
        if let Some(level) = level {
            out[at].levels.push(level.into());
            out[at].levels.sort_by_key(|l| rank(l));
            out[at].levels.dedup();
        }
    }
    out
}

/// What agy 1.6.4 lists, until it has answered for itself or when it can't.
fn agy_fallback() -> Vec<Family> {
    const FULL: &[&str] = &["low", "medium", "high", "xhigh"];
    const THREE: &[&str] = &["low", "medium", "high"];
    vec![
        family("gemini-4-neon", "Gemini 4 Neon", FULL),
        family("gemini-4-carbon", "Gemini 4 Carbon", THREE),
        family("gemini-helium", "Gemini Helium", FULL),
        family("gemini-4-hydrogen", "Gemini 4 Hydrogen", FULL),
        family("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", &[]),
        family("gemini-pro-orchestrator", "Orchestrator (Carbon)", &[]),
        family("claude-opus-5-5", "Claude Opus 5.5", THREE),
        family("claude-sonnet-5-5", "Claude Sonnet 5.5", THREE),
    ]
}

/// The provider whose model `id` is, when it's one we know.
pub(super) fn provider_of(id: &str) -> Option<&'static str> {
    let family = split_level(id).map_or(id, |(family, _)| family);
    super::MODEL_IDS
        .iter()
        .find(|m| m.0 == id)
        .map(|m| m.1)
        .or_else(|| {
            agy_fallback()
                .iter()
                .any(|f| f.id == family)
                .then_some("agy")
        })
}

#[derive(Default)]
struct Agy {
    listed: Vec<Family>,
    asking: Option<Task<()>>,
}

impl gpui::Global for Agy {}

/// Asks `agy models` in the background, once a run; views observe nothing: the window is redrawn
/// when the list arrives.
pub(super) fn ask_agy(cx: &mut App) {
    // Tests run on a simulated clock, and must not run the user's CLI.
    if cfg!(test) {
        return;
    }
    let agy = cx.default_global::<Agy>();
    if agy.asking.is_some() || !agy.listed.is_empty() {
        return;
    }
    let task = cx.spawn(async move |cx| {
        let listed = cx
            .background_spawn(async move {
                gitviber_core::suggest::agy_models()
                    .map(|out| families(&out))
                    .unwrap_or_default()
            })
            .await;
        cx.update(|cx| {
            let agy = cx.global_mut::<Agy>();
            // An empty answer is asked again the next time the editor opens.
            agy.asking = None;
            agy.listed = listed;
            cx.refresh_windows();
        });
    });
    cx.global_mut::<Agy>().asking = Some(task);
}

/// The models to offer for a provider, `now` (the one in use) among them.
pub(super) fn choices(p: &AgentPreset, now: &str, cx: &App) -> Vec<Family> {
    let levels = p.effort.map_or(&[][..], |e| e.1);
    let mut out = match p.key {
        "agy" => cx
            .try_global::<Agy>()
            .map(|a| a.listed.clone())
            .filter(|l| !l.is_empty())
            .unwrap_or_else(agy_fallback),
        "claude" => vec![
            family("opus", "Opus", levels),
            family("sonnet", "Sonnet", levels),
            // Haiku has no max.
            family("haiku", "Haiku", &["low", "medium", "high", "xhigh"]),
        ],
        _ => vec![family(p.model, p.model, levels)],
    };
    let now = base_of(p.key, now);
    if !now.is_empty() && !out.iter().any(|f| f.id == now) {
        out.push(Family {
            id: now.into(),
            label: now.into(),
            levels: levels_of(p, now, cx),
        });
    }
    out
}

/// The model as picked in the list: agy's without the level its id may name.
pub(super) fn base_of<'a>(provider: &str, model: &'a str) -> &'a str {
    match split_level(model) {
        Some((family, _)) if provider == "agy" => family,
        _ => model,
    }
}

/// The effort levels `model` has: a listed one's own, none for agy's models that take none, and
/// the provider's for an id we don't know.
pub(super) fn levels_of(p: &AgentPreset, model: &str, cx: &App) -> Vec<String> {
    let model = base_of(p.key, model);
    if p.key == "agy" {
        let listed = cx.try_global::<Agy>().map(|a| a.listed.clone());
        let listed = listed.filter(|l| !l.is_empty());
        let known = listed.unwrap_or_else(agy_fallback);
        if let Some(f) = known.iter().find(|f| f.id == model) {
            return f.levels.clone();
        }
        if p.model_effort(model, Some("low")).1.is_empty() {
            return Vec::new();
        }
    }
    let levels = p.effort.map_or(&[][..], |e| e.1);
    levels
        .iter()
        .filter(|l| !(p.key == "claude" && model == "haiku" && **l == "max"))
        .map(|l| (*l).into())
        .collect()
}

pub(super) fn preset(key: &str) -> Option<&'static AgentPreset> {
    AGENT_PRESETS.iter().find(|p| p.key == key)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LISTING: &str = "Fetching available models...\n\
        gemini-4-neon-high\tGemini Neon (High)\n\
        gemini-4-neon-low\tGemini Neon (Low)\n\
        gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n\
        claude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\n\
        gemini-4-neon-medium\tGemini Neon (Medium)\n\
        bad id-low\tNope (Low)\n";

    #[test]
    fn a_listing_shows_each_family_once_with_its_levels() {
        assert_eq!(
            families(LISTING),
            [
                family("gemini-4-neon", "Gemini 4 Neon", &["low", "medium", "high"]),
                family("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", &[]),
                family("claude-opus-5-5", "Claude Opus 5.5", &["medium"]),
            ]
        );
        assert!(families("Error: not signed in").is_empty());
        for f in agy_fallback() {
            assert_eq!(split_level(&f.id), None, "{}", f.id);
        }
    }

    #[gpui::test]
    fn old_ids_show_split_and_efforts_follow_the_model(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            let agy = preset("agy").unwrap();
            let offered = choices(agy, "gemini-4-neon-medium", cx);
            assert_eq!(
                offered.iter().filter(|f| f.id == "gemini-4-neon").count(),
                1
            );
            assert!(offered.iter().all(|f| split_level(&f.id).is_none()));
            assert_eq!(
                levels_of(agy, "gemini-4-carbon-low", cx),
                ["low", "medium", "high"]
            );
            assert!(levels_of(agy, "gemini-pro-orchestrator", cx).is_empty());
            assert!(levels_of(agy, "pro", cx).is_empty());
            // One we don't know takes what the provider takes, and is offered as typed.
            assert!(levels_of(agy, "my-tuned", cx).contains(&"high".to_string()));
            assert_eq!(choices(agy, "my-tuned", cx).last().unwrap().id, "my-tuned");
            let claude = preset("claude").unwrap();
            assert!(!levels_of(claude, "haiku", cx).contains(&"max".to_string()));
            assert!(levels_of(claude, "sonnet", cx).contains(&"max".to_string()));
        });
        assert_eq!(provider_of("gemini-4-neon-xhigh"), Some("agy"));
        assert_eq!(provider_of("sonnet"), Some("claude"));
        assert_eq!(provider_of("private/model"), None);
    }
}
