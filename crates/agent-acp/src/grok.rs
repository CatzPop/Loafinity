//! What only Grok Build does (seen live with 2.0.25, see `docs/agents.md`). If a piece of it changes, only that extra goes missing.

use crate::words::{pretty, text};
use loaf_core::{event::*, plugin::Abilities};
use serde_json::{Value, json};

pub const LIMITS: &str = "_x.ai/account/usage";
/// These three only from its public source (commit 2bdd1d6), the words of the answers too; never seen live.
pub const QUESTION: &str = "_x.ai/ask_user_question";
pub const PLAN: &str = "_x.ai/exit_plan_mode";
/// A form of an MCP server: ACP's own form with other words around it.
pub const MCP_FORM: &str = "_x.ai/mcp/elicit";

/// From the answer to `initialize`.
pub fn is_grok(init: &Value) -> bool {
    init["agentCapabilities"]["_meta"].as_object().is_some_and(|m| m.keys().any(|k| k.starts_with("x.ai/")))
}

/// A sign-in it already has. `None`: the user must do it in Grok's own program; any other way opens a browser.
pub fn saved_login(init: &Value) -> Option<&str> { init["_meta"]["defaultAuthMethodId"].as_str() }

/// xAI bills other companies' models on top of the plan. Composer and "Auto" are listed as its own.
const IN_PLAN: [&str; 3] = ["default", "grok", "composer"];

/// Its list says more than the standard one: a description, and the effort levels of every model.
pub fn enrich(a: &mut Abilities, list: &Value) {
    a.in_plan = IN_PLAN.map(Into::into).into();
    for m in &mut a.models {
        m.costs_extra = !IN_PLAN.iter().any(|p| m.id.starts_with(p));
        let Some(more) = list["availableModels"].as_array().and_then(|l| l.iter().find(|x| x["modelId"] == m.id.as_str())) else { continue };
        m.about = text(&more["description"]);
        m.efforts = more["_meta"]["reasoningEfforts"].as_array().into_iter().flatten().filter_map(|e| e["value"].as_str().map(Into::into)).collect();
    }
}

pub fn context_size(list: &Value, model: Option<&str>) -> Option<u64> {
    list["availableModels"].as_array()?.iter().find(|x| x["modelId"].as_str() == model)?["_meta"]["totalContextTokens"].as_u64()
}

/// The answer to [`LIMITS`].
pub fn limits(answer: &Value) -> Option<Vec<Limit>> {
    let window = match answer["period"].as_str()? { "weekly" => "week", "monthly" => "month", other => other };
    Some(vec![Limit { window: window.into(), used_percent: answer["usedPercent"].as_f64()?, resets_at: answer["resetsAtMs"].as_u64() }])
}

/// The notices of its own that say nothing for us.
pub fn is_noise(method: &str, update: &str) -> bool {
    let Some(m) = method.strip_prefix("_x.ai/") else { return false };
    match m {
        "session_notification" | "session/update" => matches!(update, "model_changed" | "response_started" | "reasoning_completed" | "response_completed" | "session_summary_generated" | "interaction_resolved" | "turn_completed" | "turn_usage" | "background_tasks" | "last_turn_summary" | "subagent_spawned" | "subagent_finished"),
        _ => m.starts_with("mcp/") || matches!(m, "settings/update" | "announcements/update" | "models/update" | "mcp_initialized" | "queue/changed" | "sessions/changed" | "session/prompt_complete" | "task_backgrounded" | "task_completed"),
    }
}

/// Work that goes on by itself: its id, and what it is and whether a helper does it, or `None` when it is over. A helper Grok waits for is told in the
/// same way; it is over before the turn is.
pub fn background(u: &Value) -> Option<(String, Option<(String, bool)>)> {
    let called = |keys: &[&str]| keys.iter().find_map(|k| u[*k].as_str().filter(|s| !s.trim().is_empty())).unwrap_or("work in the background").to_string();
    Some(match u["sessionUpdate"].as_str()? {
        "task_backgrounded" => (u["task_id"].as_str()?.into(), Some((called(&["description", "command"]), false))),
        "task_completed" => (u["task_snapshot"]["task_id"].as_str()?.into(), None),
        "subagent_spawned" => (u["subagent_id"].as_str()?.into(), Some((called(&["description"]), true))),
        "subagent_finished" => (u["subagent_id"].as_str()?.into(), None),
        _ => return None,
    })
}

/// Its own question or finished plan, as something to ask the user.
pub fn ask(method: &str, p: &Value) -> Option<(String, String, AskWhat)> {
    match method {
        QUESTION => {
            let questions: Vec<_> = p["questions"].as_array()?.iter().map(|q| {
                let options = q["options"].as_array().into_iter().flatten().map(|o| QuestionOption { id: text(&o["label"]), label: text(&o["label"]), about: text(&o["description"]) }).collect();
                // The answers are matched by the question's text.
                Question { id: text(&q["question"]), text: text(&q["question"]), options, several: q["multiSelect"] == true, own_text: true }
            }).collect();
            if questions.is_empty() || questions.iter().any(|q| q.id.is_empty()) { return None; }
            Some((questions[0].text.clone(), String::new(), AskWhat::Questions { questions }))
        }
        PLAN => {
            let choice = |id: &str, what, label: &str| Choice { id: id.into(), what, label: label.into() };
            let options = vec![choice("approved", ChoiceKind::AllowOnce, "Yes, start"), choice("cancelled", ChoiceKind::DenyOnce, "No, keep planning")];
            Some(("Start with this plan?".into(), p["planContent"].as_str().map_or_else(|| pretty(p), Into::into), AskWhat::Approval { options, deny_with_reason: true }))
        }
        _ => None,
    }
}

pub fn answer(answer: &Answer) -> Value {
    match answer {
        Answer::Choice { id, reason: Some(r) } => json!({ "outcome": id, "feedback": r }),
        Answer::Choice { id, reason: None } => json!({ "outcome": id }),
        Answer::Questions { answers } => {
            let all: serde_json::Map<_, _> = answers.iter().map(|a| (a.question.clone(), json!(a.options.iter().chain(&a.text).collect::<Vec<_>>()))).collect();
            json!({ "outcome": "accepted", "answers": all })
        }
        Answer::Skipped => json!({ "outcome": "cancelled" }),
    }
}
