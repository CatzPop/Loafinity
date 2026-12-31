//! Plain text for people.

use crate::find::{short, typed_ask};
use loaf_core::{Millis, command::*, event::*, ids::*, plugin::Model, status::ChatState};
use std::{collections::HashMap, fmt::Write as _, io::{self, Write}, time::{SystemTime, UNIX_EPOCH}};

/// Text of an agent can hold codes that move the cursor or hide a part. They are shown as text: the user decides on what is really there.
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.replace("\r\n", "\n").chars() {
        let hides = c.is_control() && !matches!(c, '\n' | '\t') || matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{e0000}'..='\u{e0fff}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
        if hides { write!(out, "\\u{{{:x}}}", c as u32).unwrap(); } else { out.push(c); }
    }
    out
}

fn one_line(s: &str) -> String { clean(&s.split_whitespace().collect::<Vec<_>>().join(" ")) }

fn indent(s: &str, by: usize) -> String { clean(s).lines().map(|l| format!("{:by$}{l}\n", "")).collect() }

pub fn state(s: ChatState) -> &'static str {
    match s { ChatState::New => "new", ChatState::YourTurn => "YOUR TURN", ChatState::Working => "working", ChatState::Waiting => "waiting", ChatState::Done => "done", ChatState::Stopped => "stopped", ChatState::Closed => "closed" }
}

fn permissions(p: Permissions) -> &'static str {
    match p { Permissions::AskFirst => "ask first", Permissions::EditsOk => "edits ok", Permissions::Auto => "auto", Permissions::PlanOnly => "plan only" }
}

fn now() -> Millis { SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as Millis) }

fn span(ms: Millis) -> String {
    match ms / 60_000 { 0 => "under a minute".into(), m @ 1..60 => format!("{m} min"), m @ 60..2880 => format!("{} h {} min", m / 60, m % 60), m => format!("{} days", m / 1440) }
}
fn ago(at: Millis) -> String { format!("{} ago", span(now().saturating_sub(at))) }

fn count(n: u64) -> String { match n { 0..1000 => n.to_string(), 1000..1_000_000 => format!("{:.1}k", n as f64 / 1e3), _ => format!("{:.1}M", n as f64 / 1e6) } }

/// What the agent didn't tell is left out, not shown as 0.
fn tokens(t: &Tokens) -> String {
    let part = |n: Option<u64>, what: &str| n.map(|n| format!("{} {what}", count(n)));
    let memory = t.context.map(|c| match t.context_size { Some(of) => format!("memory {} of {}", count(c), count(of)), None => format!("memory {}", count(c)) });
    let all: Vec<String> = [part(t.input, "in"), part(t.cache_read, "of it from cache"), part(t.output, "out"), part(t.thinking, "of it thinking"), memory].into_iter().flatten().collect();
    if all.is_empty() { "not told".into() } else { all.join(", ") }
}

fn limit(l: &Limit) -> String {
    let resets = l.resets_at.map(|at| if at > now() { format!(", resets in {}", span(at - now())) } else { ", was reset since".into() }).unwrap_or_default();
    format!("{} {:.0}% used{resets}", one_line(&l.window).replace('_', " "), l.used_percent)
}

/// The request whole, and the command that answers it.
fn ask(chat: ChatId, a: &Ask, by: usize) -> String {
    let mut out = indent(&format!("asks: {}", a.title), by) + &indent(&a.details, by + 4);
    let head = format!("loaf answer {} \"{}\"", short(chat), typed_ask(&a.id));
    match &a.what {
        AskWhat::Approval { options, .. } => {
            for o in options { out += &indent(&format!("- {}: --choice {}", o.label, o.id), by + 2); }
            out += &indent(&format!("{head} --allow   (or --always, --deny)"), by);
        }
        AskWhat::Questions { questions } => {
            for (i, q) in questions.iter().enumerate() {
                out += &indent(&format!("{}. {}{}", i + 1, q.text, if q.several { " (several may fit)" } else { "" }), by + 2);
                for o in &q.options { out += &indent(&format!("- {}{}{}", o.label, if o.about.is_empty() { "" } else { ": " }, o.about), by + 5); }
                if q.own_text { out += &indent("- or your own words: --text", by + 5); }
            }
            out += &indent(&format!("{head} --pick {}   (or --skip)", if questions.len() > 1 { "1=..." } else { "..." }), by);
        }
    }
    out
}

/// Where a chat stands in the tree. An area that isn't known, or a circle of areas, must not make a chat disappear.
fn area_path(p: &Picture, mut at: Option<AreaId>) -> String {
    let mut names = vec![];
    while let Some(id) = at {
        let Some(a) = p.areas.iter().find(|a| a.id == id).filter(|_| names.len() < 50) else { names.push("?".into()); break };
        names.push(one_line(&a.name));
        at = a.parent;
    }
    names.reverse();
    names.join(" > ")
}

pub fn chats(p: &Picture, mut all: Vec<ChatLine>, closed_too: bool) -> String {
    let before = all.len();
    all.retain(|c| closed_too || c.state != ChatState::Closed);
    let hidden = before - all.len();
    // One in which something goes on is shown whatever the list says.
    let removed = |c: &ChatLine| p.projects.iter().any(|x| x.id == c.project && x.removed);
    let before = all.len();
    all.retain(|c| closed_too || c.state.is_open() || !removed(c));
    let out_of_list = before - all.len();
    let project = |c: &ChatLine| p.projects.iter().position(|x| x.id == c.project).unwrap_or(usize::MAX);
    all.sort_by_cached_key(|c| (project(c), area_path(p, c.area), std::cmp::Reverse(c.changed)));
    let (mut out, mut last) = (String::new(), None);
    for c in &all {
        let here = (project(c), area_path(p, c.area));
        if last.as_ref().is_none_or(|(x, _)| *x != here.0) {
            out += &p.projects.get(here.0).map_or("? (a project this program doesn't know)\n".into(), |x| format!("{}  {}{}\n", one_line(&x.name), x.folder.display(), out_of(x)));
        }
        if !here.1.is_empty() && last.as_ref() != Some(&here) { out += &format!("  [{}]\n", here.1); }
        let about: Vec<String> = [Some(c.agent.to_string()), c.model.clone(), c.effort.clone(), Some(permissions(c.permissions).into()), c.costs_extra.then(|| "COSTS EXTRA".into()), c.unseen.then(|| "NOT LOOKED AT".into()), c.paused.then(|| "PAUSED".into()), Some(ago(c.changed))].into_iter().flatten().collect();
        out += &format!("  {}  {:9}  {}  ({})\n", short(c.id), state(c.state), one_line(&c.title), one_line(&about.join(", ")));
        if let Some(Need::Reply(t) | Need::Decision(t) | Need::Waiting(t)) = &c.need { out += &indent(&format!("needs: {t}"), 12); }
        for a in &c.asks { out += &ask(c.id, a, 12); }
        last = Some(here);
    }
    if all.is_empty() { out += "no chats\n"; }
    if hidden > 0 { out += &format!("{hidden} closed (--all shows them)\n"); }
    if out_of_list > 0 { out += &format!("{out_of_list} in projects that were taken out of the list (--all shows them)\n"); }
    out
}

fn out_of(x: &Project) -> &'static str { if x.removed { "  (taken out of the list)" } else { "" } }

pub fn areas(p: &Picture) -> String {
    let mut out = String::new();
    for x in &p.projects {
        out += &format!("{}  {}  {}{}\n", short(x.id), one_line(&x.name), x.folder.display(), out_of(x));
        let mut lines: Vec<String> = p.areas.iter().filter(|a| a.project == x.id).map(|a| {
            format!("{}  ({}, {} chats)", area_path(p, Some(a.id)), short(a.id), p.chats.iter().filter(|c| c.area == Some(a.id)).count())
        }).collect();
        lines.sort();
        for l in lines { out += &format!("  {l}\n"); }
    }
    if out.is_empty() { "no projects\n".into() } else { out }
}

fn model(m: &Model) -> String {
    indent(&format!("{}  {}{}{}", m.id, m.name, if m.efforts.is_empty() { String::new() } else { format!("  effort: {}", m.efforts.join(", ")) }, if m.costs_extra { "  COSTS EXTRA" } else { "" }), 2)
}

pub fn models(all: &[AgentLine]) -> String {
    let mut out = String::new();
    for a in all {
        out += &format!("{}  {}\n", a.id, one_line(&a.name));
        for m in &a.abilities.models { out += &model(m); }
        // Not told is not "none".
        if a.abilities.models.is_empty() { out += &format!("  it hasn't told its models yet: loaf models {} --ask\n", a.id); }
    }
    if out.is_empty() { "no agents\n".into() } else { out }
}

/// One agent whole, several as a list.
pub fn public(all: &[PublicAgent]) -> String {
    let [a] = all else {
        let out: String = all.iter().map(|a| format!("{}  {}{}{}\n", one_line(&a.id), one_line(&a.name), if a.about.is_empty() { "" } else { ": " }, one_line(&a.about))).collect();
        return if out.is_empty() { "nothing found\n".into() } else { out + "how to add one: loaf agent public NAME\n" };
    };
    let mut out = format!("{}  {}  (version {})\n", one_line(&a.id), one_line(&a.name), one_line(&a.version));
    out += &indent(&one_line(&a.about), 2);
    if let Some(p) = &a.page { out += &indent(&one_line(p), 2); }
    let Some(s) = &a.setup else { return out + "  there is none for this system\n" };
    out += &match &a.gets {
        Gets::AtStart { with } => format!("  {} downloads it when it is added, and must be there itself\n", one_line(with)),
        Gets::ByHand => format!("  install it first, as its page says; if its program isn't called {} then, change that\n", one_line(&s.program.display().to_string())),
    };
    out + &match typed_add(s) {
        Some(line) => format!("  to add it:\n    {line}\n"),
        None => format!("  its start command holds characters that a shell may run, so look at it well: {}\n", one_line(&format!("{:?} {:?}, environment {:?}", s.program.display().to_string(), s.args, s.env.0))),
    }
}

/// The line that adds it, to be copied into a shell. Strangers wrote what is in it, so nothing goes in that any shell could take for more
/// than text.
fn typed_add(s: &AgentSetup) -> Option<String> {
    let word = |w: &str| {
        let plain = |c: char| c.is_ascii_alphanumeric() || "._/=:+-".contains(c);
        // An option with a dot in it is two words for PowerShell 5.1, and one with a colon may be.
        let option = w.starts_with('-') && !w.chars().all(|c| c.is_ascii_alphanumeric() || "-_=/".contains(c));
        if w.is_empty() || !w.chars().all(|c| plain(c) || c.is_alphanumeric() || " @,()".contains(c)) { None } else if w.chars().all(plain) && !option { Some(w.to_string()) } else { Some(format!("\"{w}\"")) }
    };
    // The name comes before the command, so there it could be taken for an option.
    if s.name.starts_with('-') || s.program.to_string_lossy().starts_with('-') { return None; }
    let mut line = String::from("loaf agent add");
    for (k, v) in &s.env.0 { line += &format!(" --env {}", word(&format!("{k}={v}"))?); }
    line += &format!(" {} {}", word(&s.name)?, word(&s.program.to_string_lossy())?);
    for a in &s.args { line += &format!(" {}", word(a)?); }
    Some(line)
}

pub fn agents(all: &[AgentLine]) -> String {
    let mut out = String::new();
    for a in all {
        let marks = [a.abilities.version.as_ref().map(|v| format!("version {}", one_line(v))), match a.found { Some(true) => None, Some(false) => Some("program not found".into()), None => Some("not known yet whether its program is there".into()) }, (!a.tested).then(|| "not tried yet".into())].into_iter().flatten().collect::<Vec<_>>().join(", ");
        out += &format!("{}  {}{}\n", a.id, one_line(&a.name), if marks.is_empty() { String::new() } else { format!("  ({marks})") });
        for m in &a.abilities.models { out += &model(m); }
        for l in &a.limits { out += &format!("  limit: {}\n", limit(l)); }
    }
    if out.is_empty() { "no agents\n".into() } else { out }
}

pub fn found(p: &Picture, hits: &[Hit]) -> String {
    let title = |id| p.chats.iter().find(|c| c.id == id).map_or("?".into(), |c| one_line(&c.title));
    let out: String = hits.iter().map(|h| format!("{}  {}  ({}, number {})\n    {}\n", short(h.chat), title(h.chat), ago(h.at), h.seq, one_line(&h.text))).collect();
    if out.is_empty() { "nothing found\n".into() } else { out }
}

pub fn usage(total: &Tokens, by_agent: &[AgentUsage]) -> String {
    let mut out = format!("tokens: {}\n", tokens(total));
    for a in by_agent {
        out += &format!("{}: {}\n", a.agent, tokens(&a.tokens));
        for l in &a.limits { out += &format!("  limit: {}\n", limit(l)); }
    }
    out
}

/// Prints a chat as it goes on. Live pieces go out at once; when the finished text comes, only what is missing is added.
pub struct Printer<W> { out: W, /** What was shown of a block that isn't finished. */ shown: HashMap<BlockId, String>, /** The block the cursor is in. */ open: Option<BlockId> }

const LONG_OUTPUT: usize = 20;

impl<W: Write> Printer<W> {
    pub fn new(out: W) -> Self { Self { out, shown: HashMap::new(), open: None } }

    /// Ends a line that is still being written.
    pub fn break_line(&mut self) -> io::Result<()> { if self.open.take().is_some() { self.out.write_all(b"\n")?; } self.out.flush() }

    pub fn live(&mut self, l: &Live) -> io::Result<()> {
        let (block, piece, head) = match l {
            Live::Text { block, piece } => (block, piece, "agent: "),
            Live::Thinking { block, piece } => (block, piece, "thinking: "),
            // Comes whole when the tool ends.
            Live::Tool { .. } => return Ok(()),
        };
        if self.open.as_ref() != Some(block) {
            self.break_line()?;
            write!(self.out, "{head}")?;
            self.open = Some(block.clone());
        }
        self.shown.entry(block.clone()).or_default().push_str(piece);
        write!(self.out, "{}", clean(piece))?;
        self.out.flush()
    }

    fn block(&mut self, block: &BlockId, text: &str, head: &str) -> io::Result<()> {
        let shown = self.shown.remove(block).unwrap_or_default();
        match text.strip_prefix(shown.as_str()) {
            Some(rest) if self.open.as_ref() == Some(block) => write!(self.out, "{}", clean(rest))?,
            Some("") if !shown.is_empty() => {}
            // Never shown, or with a hole in it after a lost connection: the whole text.
            _ => { self.break_line()?; writeln!(self.out, "{head}{}", clean(text))?; }
        }
        self.break_line()
    }

    pub fn event(&mut self, e: &Event) -> io::Result<()> {
        use EventBody as E;
        match &e.body {
            E::Text { block, text } => return self.block(block, text, "agent: "),
            E::Thinking { block, text } => return self.block(block, text, "thinking: "),
            _ => {}
        }
        let chat = short(e.chat);
        let line = match &e.body {
            E::Text { .. } | E::Thinking { .. } | E::SessionKnown { .. } | E::TurnStarted | E::LimitsSeen { .. } => return Ok(()),
            E::RunStarted { resumed, .. } => if *resumed { "-- the agent was started again".into() } else { "-- the agent was started".into() },
            E::RunEnded { end, .. } => match end {
                RunEnd::Asked => "-- the agent was ended".into(),
                RunEnd::Died { code } => format!("-- THE AGENT DIED{}", code.map(|c| format!(" (code {c})")).unwrap_or_default()),
                RunEnd::Lost => "-- THE AGENT IS GONE, for example after a restart of the PC".into(),
                RunEnd::CouldNotStart { reason } => format!("-- THE AGENT DIDN'T START: {reason}"),
            },
            E::TurnEnded { end, need } => {
                let end = match end {
                    TurnEnd::Finished => "turn finished".into(),
                    TurnEnd::Stopped => "turn stopped".into(),
                    TurnEnd::CutOff => "TURN CUT OFF: the agent ended in the middle".into(),
                    TurnEnd::Failed { reason, why } => format!("TURN FAILED{}: {reason}", match why { FailWhy::Limit => " (limit reached)", FailWhy::SignIn => " (sign in with the agent's own program)", FailWhy::Other => "" }),
                };
                let need = match need { Some(Need::Reply(t)) => format!("; YOUR TURN, reply: {t}"), Some(Need::Decision(t)) => format!("; YOUR TURN, decide: {t}"), Some(Need::Waiting(t)) => format!("; waiting for {t}"), Some(Need::Nothing) | None => String::new() };
                format!("-- {end}{need}")
            }
            E::MessageAdded { text, attachments, .. } => {
                let with: String = attachments.iter().map(|a| match a { Attachment::Image { name, .. } => format!("\n  with picture {name}"), Attachment::Path { path } => format!("\n  with {path}") }).collect();
                format!("you: {text}{with}")
            }
            E::MessageMoved { message, state } => match state {
                MessageState::Waiting => format!("-- your message waits its turn (loaf take-back {chat} {message})"),
                MessageState::Unclear => format!("-- YOUR TURN: nobody can tell whether your message arrived\n   loaf settle {chat} {message} --send-again   (or --leave)"),
                MessageState::TakenBack => "-- your message was taken back".into(),
                MessageState::Sent | MessageState::TakenUp | MessageState::Answered => return Ok(()),
            },
            E::ToolStarted { name, title, .. } => format!("> {name}: {title}"),
            E::ToolEnded { ok, output, files, .. } => {
                let (all, mut s) = (output.lines().count(), if *ok { "< ok".to_string() } else { "< FAILED".into() });
                for f in files { write!(s, "\n    changed {}", f.path).unwrap(); }
                for l in output.lines().take(LONG_OUTPUT) { write!(s, "\n    {l}").unwrap(); }
                if all > LONG_OUTPUT { write!(s, "\n    ... {} more lines (--json has them)", all - LONG_OUTPUT).unwrap(); }
                s
            }
            E::Asked { ask: a } => format!("-- YOUR TURN\n{}", ask(e.chat, a, 3)),
            E::AskAnswered { answer, .. } => match answer {
                Answer::Choice { id, reason } => format!("-- answered: {id}{}", reason.as_ref().map(|r| format!(" ({r})")).unwrap_or_default()),
                Answer::Questions { answers } => format!("-- answered: {}", answers.iter().map(|a| a.options.iter().chain(&a.text).cloned().collect::<Vec<_>>().join(", ")).collect::<Vec<_>>().join("; ")),
                Answer::Skipped => "-- question skipped".into(),
            },
            E::AskGone { .. } => "-- the agent no longer waits for an answer".into(),
            E::TokensUsed { tokens: t } => format!("-- tokens: {}", tokens(t)),
            E::SettingChanged { setting } => match setting {
                Setting::Model(m) => format!("-- model: {m}"),
                Setting::Effort(x) => format!("-- effort: {x}"),
                Setting::Permissions(p) => format!("-- permissions: {}", permissions(*p)),
                Setting::Folders(f) => format!("-- extra folders: {}", if f.is_empty() { "none".into() } else { f.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(", ") }),
            },
            E::TitleChanged { title, .. } => format!("-- name: {title}"),
            E::Closed => "-- chat closed".into(),
            E::Reopened => "-- chat opened again".into(),
            E::Notice { level, text } => format!("-- {}{text}", match level { NoticeLevel::Info => "", NoticeLevel::Warning => "WARNING: ", NoticeLevel::Error => "ERROR: " }),
            E::Unknown { line } => format!("-- not understood, but kept: {}", line.chars().take(200).collect::<String>()),
        };
        self.break_line()?;
        writeln!(self.out, "{}", clean(line.trim_end()))?;
        self.out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn piece(b: &str, p: &str) -> Live { Live::Text { block: b.into(), piece: p.into() } }
    fn event(body: EventBody) -> Event { Event { pos: 1, chat: ChatId::new(), seq: 1, at: 1, origin: None, body } }
    fn text(b: &str, t: &str) -> Event { event(EventBody::Text { block: b.into(), text: t.into() }) }

    #[test]
    fn a_text_is_shown_once_and_whole() {
        let print = |f: &dyn Fn(&mut Printer<Vec<u8>>)| { let mut p = Printer::new(vec![]); f(&mut p); String::from_utf8(p.out).unwrap() };
        assert_eq!(print(&|p| p.event(&text("b", "abc")).unwrap()), "agent: abc\n");
        assert_eq!(print(&|p| { p.live(&piece("b", "ab")).unwrap(); p.live(&piece("b", "c")).unwrap(); p.event(&text("b", "abc")).unwrap(); }), "agent: abc\n");
        assert_eq!(print(&|p| { p.live(&piece("b", "ab")).unwrap(); p.event(&text("b", "abcd")).unwrap(); }), "agent: abcd\n");
        // A piece was missed.
        assert_eq!(print(&|p| { p.live(&piece("b", "a")).unwrap(); p.live(&piece("b", "c")).unwrap(); p.event(&text("b", "abc")).unwrap(); }), "agent: ac\nagent: abc\n");
        // Something came in between, but all was shown.
        assert_eq!(print(&|p| { p.live(&piece("b", "a")).unwrap(); p.event(&event(EventBody::Closed)).unwrap(); p.event(&text("b", "a")).unwrap(); }), "agent: a\n-- chat closed\n");
        assert_eq!(print(&|p| { p.live(&piece("b", "a")).unwrap(); p.live(&piece("c", "x")).unwrap(); p.event(&text("b", "ab")).unwrap(); }), "agent: a\nagent: x\nagent: ab\n");
    }

    #[test]
    fn nothing_is_hidden_by_codes() {
        assert_eq!(clean("a\r\nb\tc"), "a\nb\tc");
        assert_eq!(clean("a\u{ad}b\u{e0041}\u{61c}"), "a\\u{ad}b\\u{e0041}\\u{61c}");
        assert_eq!(clean("rm x\r\u{1b}[2Kls \u{202e}"), "rm x\\u{d}\\u{1b}[2Kls \\u{202e}");
    }

    #[test]
    fn a_chat_in_a_broken_area_is_still_listed() {
        let (project, a, b) = (ProjectId::new(), AreaId::new(), AreaId::new());
        let area = |id, parent| Area { id, project, parent: Some(parent), name: "A".into() };
        let p = Picture { areas: vec![area(a, b), area(b, a)], ..Default::default() };
        let c = ChatLine { id: ChatId::new(), project, area: Some(a), agent: "x".into(), title: "Lost?".into(), state: ChatState::YourTurn, need: None, asks: vec![], running: false, model: None, effort: None, permissions: Permissions::AskFirst, folders: vec![], tokens: Tokens::default(), costs_extra: false, unseen: false, paused: false, made: 1, changed: 1 };
        assert!(chats(&p, vec![c], false).contains("Lost?"));
    }
}
