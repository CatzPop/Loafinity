//! loaf: the test program for the command line. It only speaks the engine's language: no files of the app, no agents, no database.
//!
//! Plain text for people; with `--json` one JSON line per answer, in the words of `loaf_core::command`: a `Reply`, or
//! `{"kind":"problem","problem":{..}}` from the engine, or `{"kind":"error","text":".."}`. `watch` prints a line per event and live piece.
//!
//! Ends with 0 = done, 1 = the engine said no, 2 = a mistake in the command, 3 = no engine.

mod check;
mod find;
mod show;
mod watch;

use anyhow::{Result, bail, ensure};
use clap::{Args, Parser, Subcommand, ValueEnum};
use loaf_core::{command::*, event::*, ids::*};
use loaf_view::{Client, NoEngine, default_pipe};
use serde_json::json;
use std::{io::{self, Read, Write}, path::PathBuf, process::ExitCode, time::Duration};

#[derive(Parser)]
#[command(name = "loaf", version, about = "Talk to the Loafinity engine from the command line", after_help = "A chat, project or area can be named by the end of its id, as the lists show it. Projects and areas also by name.")]
struct Cli {
    /// JSON lines instead of text
    #[arg(long, global = true)]
    json: bool,
    /// The engine's pipe, if it isn't the usual one (also: the variable LOAF_PIPE)
    #[arg(long, global = true, value_name = "NAME")]
    pipe: Option<String>,
    /// Seconds to wait for the engine (usual: 5, and 60 when it goes away in the middle)
    #[arg(long, global = true, value_name = "SECONDS")]
    wait: Option<u32>,
    #[command(subcommand)]
    what: What,
}

#[derive(Args)]
struct Attach {
    /// A picture to send along
    #[arg(long, value_name = "FILE")]
    image: Vec<PathBuf>,
    /// A file or folder the agent should look at
    #[arg(long, value_name = "PATH")]
    path: Vec<PathBuf>,
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode { AskFirst, EditsOk, Auto, PlanOnly }
impl From<Mode> for Permissions {
    fn from(m: Mode) -> Self { match m { Mode::AskFirst => Self::AskFirst, Mode::EditsOk => Self::EditsOk, Mode::Auto => Self::Auto, Mode::PlanOnly => Self::PlanOnly } }
}

#[derive(Subcommand)]
enum What {
    /// Start a chat
    Start {
        /// `claude`, `grok`, ...: see `loaf agents`
        agent: String,
        /// The first message; `-` reads it from the input
        text: Option<String>,
        /// The project folder (usual: this one)
        #[arg(long, default_value = ".", hide_default_value = true)]
        folder: PathBuf,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        #[arg(long, default_value = "ask-first")]
        permissions: Mode,
        /// Another folder the agent may use
        #[arg(long, value_name = "FOLDER")]
        add_folder: Vec<PathBuf>,
        #[command(flatten)]
        attach: Attach,
    },
    /// Show a chat and follow it
    Watch {
        chat: String,
        /// Only what comes after this number
        #[arg(long, value_name = "NUMBER", default_value_t = 0, hide_default_value = true)]
        after: u64,
        /// Only what happens from now on
        #[arg(long, conflicts_with = "after")]
        new: bool,
        /// End when nothing more comes by itself: the turn is over, or the agent asks something
        #[arg(long)]
        until_rest: bool,
    },
    /// Send a message
    Send {
        chat: String,
        /// `-` reads it from the input
        text: Option<String>,
        /// Not before the end of the turn
        #[arg(long, conflicts_with = "now")]
        after_turn: bool,
        /// Break into the turn
        #[arg(long)]
        now: bool,
        #[command(flatten)]
        attach: Attach,
    },
    /// Take back a message that still waits
    TakeBack { chat: String, message: MessageId },
    /// Decide on a message of which nobody knows whether it arrived
    #[command(group = clap::ArgGroup::new("how").required(true))]
    Settle {
        chat: String,
        message: MessageId,
        #[arg(long, group = "how")]
        send_again: bool,
        /// Leave it as it is
        #[arg(long, group = "how")]
        leave: bool,
    },
    /// Answer an approval or a question
    Answer {
        chat: String,
        /// The whole id of the question, so an answer never lands on a newer one
        ask: String,
        #[arg(long, group = "say")]
        allow: bool,
        #[arg(long, group = "say")]
        always: bool,
        #[arg(long, group = "say")]
        deny: bool,
        /// One of the agent's own choices, by id
        #[arg(long, group = "say", value_name = "ID")]
        choice: Option<String>,
        /// Close the question without an answer
        #[arg(long, group = "say")]
        skip: bool,
        /// An answer from the list; with several questions `2=answer`
        #[arg(long, value_name = "ANSWER", required_unless_present_any = ["allow", "always", "deny", "choice", "skip", "text"], conflicts_with = "say")]
        pick: Vec<String>,
        /// An answer in your own words; with several questions `2=words`
        #[arg(long, value_name = "WORDS", conflicts_with = "say")]
        text: Vec<String>,
        /// Leave the other questions open
        #[arg(long, conflicts_with = "say")]
        partly: bool,
        /// Why not
        #[arg(long)]
        reason: Option<String>,
    },
    /// Stop the turn; the chat stays
    Stop { chat: String },
    /// Start the agent of a chat again
    Resume { chat: String },
    /// End the agent and put the chat away
    Close { chat: String },
    /// Close a chat and remove its history from the app
    Delete { chat: String },
    /// Give a chat a name
    Rename { chat: String, title: String },
    /// Change model, effort, permissions or extra folders of a chat
    #[command(group = clap::ArgGroup::new("setting").required(true).multiple(true))]
    Set {
        chat: String,
        #[arg(long, group = "setting")]
        model: Option<String>,
        #[arg(long, group = "setting")]
        effort: Option<String>,
        #[arg(long, group = "setting")]
        permissions: Option<Mode>,
        #[arg(long, group = "setting", value_name = "FOLDER")]
        add_folder: Vec<PathBuf>,
        #[arg(long, group = "setting", value_name = "FOLDER")]
        remove_folder: Vec<PathBuf>,
    },
    /// Stop the turn of every chat, and hold the messages that wait
    Pause,
    /// Let every paused chat go on
    GoOn,
    /// The user has seen what is new in a chat
    Looked {
        chat: String,
        /// Only up to this number
        #[arg(long, value_name = "NUMBER")]
        up_to: Option<u64>,
    },
    /// What a kind of screen keeps for itself, like its text size. With a value: keep it
    Settings {
        /// `window` or `phone`
        screen: String,
        #[arg(requires = "change")]
        name: Option<String>,
        /// As JSON; what isn't JSON is a text
        #[arg(group = "change", allow_hyphen_values = true)]
        value: Option<String>,
        #[arg(long, group = "change", requires = "name")]
        forget: bool,
    },
    /// All chats, with what they need
    List {
        /// Closed ones too, and those of projects that were taken out of the list (always so with --json)
        #[arg(long)]
        all: bool,
    },
    /// What happened in a chat, without following it
    History {
        chat: String,
        /// Only what came before this number
        #[arg(long, value_name = "NUMBER")]
        before: Option<u64>,
        #[arg(long, default_value_t = 50)]
        limit: u32,
    },
    /// Search the text of all chats
    Search {
        text: String,
        #[arg(long)]
        chat: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Tokens and limits
    Usage {
        /// Of one chat only
        chat: Option<String>,
    },
    /// The agents, their models and limits
    Agents,
    /// The models an agent has, with their effort levels, and which cost extra money
    Models {
        /// Of one agent only
        agent: Option<String>,
        /// Start the agent once and ask it now. Costs no tokens
        #[arg(long, requires = "agent")]
        ask: bool,
    },
    /// Try an agent with a small real chat: does it still work as this app expects? Takes about a minute and costs a few tokens
    Check {
        agent: String,
        /// Usual: a cheap one for Claude and Grok, and the agent's own choice for others
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        effort: Option<String>,
        /// Where it works. Agents run things that a folder sets up, so not somebody else's (usual: an empty one of this app)
        #[arg(long)]
        folder: Option<PathBuf>,
    },
    /// Add or remove an agent, or look for one in the public list
    #[command(subcommand)]
    Agent(AgentWhat),
    /// Let agents work in a folder. Asked once per project, because agents run things that a project sets up
    Trust { folder: PathBuf },
    /// The projects and their areas
    Areas,
    /// Make, rename or remove an area
    #[command(subcommand)]
    Area(AreaWhat),
    /// Add, rename, order or take out a project of the list
    #[command(subcommand)]
    Project(ProjectWhat),
    /// Put a chat in an area
    #[command(group = clap::ArgGroup::new("to").required(true))]
    File {
        chat: String,
        #[arg(group = "to")]
        area: Option<String>,
        /// Take it out of its area
        #[arg(long, group = "to")]
        none: bool,
    },
    /// End the engine; running chats go on
    Quit {
        /// End all chats too
        #[arg(long)]
        stop_chats: bool,
    },
}

#[derive(Subcommand)]
enum AgentWhat {
    /// Add one with a name and its start command. It is started once and asked what it can do, which costs no tokens
    Add {
        /// How it is shown. Its short name, for `loaf start`, is made of this: "Open Code" becomes open-code
        name: String,
        /// How it is controlled
        #[arg(long, default_value = "acp")]
        talk: How,
        /// Something for its environment
        #[arg(long, value_name = "NAME=VALUE")]
        env: Vec<String>,
        /// Change the one that is there: its whole start command and environment
        #[arg(long)]
        change: bool,
        /// Something of its environment that keeps the value it has. What is in neither --env nor --keep is taken away
        #[arg(long, value_name = "NAME", requires = "change")]
        keep: Vec<String>,
        /// The start command, last: a program and its arguments
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true, value_name = "COMMAND")]
        command: Vec<String>,
    },
    /// The public list of agents, and how to add one of them. Shows it only: nothing is installed or added
    Public {
        /// Only those with this in their name; all there is to know when it fits one
        which: Option<String>,
    },
    /// Its chats stay
    Remove { agent: String },
}

#[derive(Clone, Copy, ValueEnum)]
enum How { Acp, Claude }

#[derive(Subcommand)]
enum ProjectWhat {
    /// It isn't trusted with that: see `loaf trust`
    Add { folder: PathBuf },
    Rename { project: String, name: String },
    /// These first, in this order; the others behind them
    Order { #[arg(required = true)] projects: Vec<String> },
    /// Out of the list only: its chats and its folder stay
    Remove { project: String },
}

#[derive(Subcommand)]
enum AreaWhat {
    Add {
        name: String,
        /// Folder, name or id (usual: the project of this folder)
        #[arg(long)]
        project: Option<String>,
        /// The area it goes in
        #[arg(long)]
        parent: Option<String>,
    },
    Rename { area: String, name: String },
    /// Its chats and the areas in it move up one level
    Remove { area: String },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let as_json = cli.json;
    let result = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(Into::into).and_then(|r| r.block_on(run(cli)));
    let Err(e) = result else { return ExitCode::SUCCESS };
    // Whoever read along has seen enough, as in `loaf list | head`.
    if e.downcast_ref::<io::Error>().is_some_and(|e| e.kind() == io::ErrorKind::BrokenPipe) { return ExitCode::SUCCESS; }
    let problem = e.downcast_ref::<Problem>();
    if as_json {
        let line = match problem { Some(p) => json!({ "kind": "problem", "problem": p }), None => json!({ "kind": "error", "text": format!("{e:#}") }) };
        writeln!(io::stdout(), "{line}").ok();
    } else {
        eprintln!("loaf: {}", show::clean(&format!("{e:#}")));
        if let Some(Problem::NotTrusted { folder }) = problem { eprintln!("Agents run things that a project sets up. If you trust it: loaf trust \"{}\"", folder.display()); }
    }
    ExitCode::from(if problem.is_some() { 1 } else if e.is::<NoEngine>() { 3 } else { 2 })
}

async fn run(cli: Cli) -> Result<()> {
    let as_json = cli.json;
    let mut c = Client::connect(cli.pipe.or_else(|| std::env::var("LOAF_PIPE").ok()).unwrap_or_else(default_pipe), cli.wait.map(|s| Duration::from_secs(s.into())), concat!("loaf ", env!("CARGO_PKG_VERSION")), |what| eprintln!("loaf: {what}")).await?;
    let command = match cli.what {
        What::Watch { chat, after, new, until_rest } => {
            let chat = find::chat(&c.picture, &chat)?;
            return watch::run(&mut c, chat, watch::Options { after, only_new: new, until_rest, json: as_json }).await;
        }
        What::Check { agent, model, effort, folder } => return check::run(&mut c, check::Options { agent: agent.into(), folder, model, effort, json: as_json }).await,
        What::Areas => {
            let p = &c.picture;
            return print(&if as_json { json!({ "kind": "areas", "projects": p.projects, "areas": p.areas }).to_string() + "\n" } else { show::areas(p) });
        }
        What::Set { chat, model, effort, permissions, add_folder, remove_folder } => {
            let chat = find::chat(&c.picture, &chat)?;
            let mut settings: Vec<Setting> = [model.map(Setting::Model), effort.map(Setting::Effort), permissions.map(|p| Setting::Permissions(p.into()))].into_iter().flatten().collect();
            if !(add_folder.is_empty() && remove_folder.is_empty()) {
                let mut folders = find::chat_line(&c.picture, chat)?.folders.clone();
                for f in &remove_folder {
                    let (f, before) = (find::absolute(f)?, folders.len());
                    folders.retain(|x| !find::same_path(x, &f));
                    ensure!(folders.len() < before, "{} is not one of its extra folders", f.display());
                }
                for f in &add_folder { let f = find::absolute(f)?; if !folders.iter().any(|x| find::same_path(x, &f)) { folders.push(f); } }
                settings.push(Setting::Folders(folders));
            }
            if let Some(l) = c.picture.chats.iter().find(|x| x.id == chat) { for s in &settings { if let Setting::Model(m) = s { warn_of_cost(&c.picture, &l.agent, m); } } }
            let several = settings.len() > 1;
            for setting in settings {
                let what = match &setting { Setting::Model(_) => "model", Setting::Effort(_) => "effort", Setting::Permissions(_) => "permissions", Setting::Folders(_) => "folders" };
                if let Err(e) = c.ask(Command::Set { chat, setting }).await {
                    if several { eprintln!("loaf: stopped at the {what}; what comes before it is changed (order: model, effort, permissions, folders)"); }
                    return Err(e);
                }
            }
            return reply(&c.picture, Reply::Ok, as_json, false);
        }
        What::Quit { stop_chats } => {
            // Not asked again after a loss: the engine is gone, which is what was wanted.
            let answer = c.ask_once(CommandId::new(), &Command::Quit { stop_chats }).await?;
            if answer.is_none() && stop_chats { return Err(NoEngine("the engine ended before it answered, so some chats may still run".into()).into()); }
            return reply(&c.picture, answer.unwrap_or(Ok(Reply::Ok))?, as_json, false);
        }
        What::Start { agent, text, folder, model, effort, permissions, add_folder, attach } => {
            let folders = add_folder.iter().map(|f| find::absolute(f)).collect::<Result<_>>()?;
            let (folder, text) = (find::absolute(&folder)?, message_text(text)?);
            let agent: AgentId = agent.into();
            if c.picture.agents.iter().any(|a| a.id == agent && a.abilities.by_key == Some(true)) { eprintln!("loaf: {} was paid with an API key the last time, which costs extra money", show::clean(&agent.to_string())); }
            else if let Some(m) = &model { warn_of_cost(&c.picture, &agent, m); }
            let attachments = attachments(&mut c, attach).await?;
            // Without a first message nothing would carry them.
            let text = text.or_else(|| (!attachments.is_empty()).then(String::new));
            Command::Start { agent, folder, text, attachments, model, effort, permissions: permissions.into(), folders }
        }
        What::Send { chat, text, after_turn, now, attach } => {
            let (chat, text) = (find::chat(&c.picture, &chat)?, message_text(text)?);
            let attachments = attachments(&mut c, attach).await?;
            ensure!(text.is_some() || !attachments.is_empty(), "nothing to send");
            Command::Send { chat, text: text.unwrap_or_default(), attachments, when: if now { When::Now } else if after_turn { When::After } else { When::Soon } }
        }
        What::Answer { chat, ask, allow, always, deny, choice, skip, pick, text, partly, reason } => {
            let chat = find::chat(&c.picture, &chat)?;
            let say = if allow { find::Say::Kind(ChoiceKind::AllowOnce) } else if always { find::Say::Kind(ChoiceKind::AllowAlways) } else if deny { find::Say::Kind(ChoiceKind::DenyOnce) }
                else if let Some(id) = &choice { find::Say::Choice(id.clone()) } else { find::Say::Questions { picks: pick, texts: text, partly } };
            let open = find::ask(&find::chat_line(&c.picture, chat)?.asks, &ask);
            let ask = open.map_or(AskId(ask), |a| a.id.clone());
            let answer = match (open, choice) {
                _ if skip => { ensure!(reason.is_none(), "a skipped question takes no reason"); Answer::Skipped }
                (Some(open), _) => find::answer(open, say, reason)?,
                // The engine knows whether it was answered already or is gone.
                (None, Some(id)) => Answer::Choice { id, reason },
                (None, None) => bail!("no open question {ask} in this chat; it may be answered already"),
            };
            Command::Answer { chat, ask, answer }
        }
        What::TakeBack { chat, message } => Command::TakeBack { chat: find::chat(&c.picture, &chat)?, message },
        What::Settle { chat, message, send_again, .. } => Command::Settle { chat: find::chat(&c.picture, &chat)?, message, send_again },
        What::Stop { chat } => Command::Stop { chat: find::chat(&c.picture, &chat)? },
        What::Resume { chat } => Command::Resume { chat: find::chat(&c.picture, &chat)? },
        What::Close { chat } => Command::Close { chat: find::chat(&c.picture, &chat)? },
        What::Delete { chat } => Command::Delete { chat: find::chat(&c.picture, &chat)? },
        What::Rename { chat, title } => Command::Rename { chat: find::chat(&c.picture, &chat)?, title },
        What::List { all } => { let r = c.ask(Command::List).await?; return reply(&c.picture, r, as_json, all); }
        What::History { chat, before, limit } => Command::History { chat: find::chat(&c.picture, &chat)?, before_seq: before, limit },
        What::Search { text, chat, limit } => Command::Search { text, chat: chat.map(|x| find::chat(&c.picture, &x)).transpose()?, limit },
        What::Usage { chat } => Command::Usage { chat: chat.map(|x| find::chat(&c.picture, &x)).transpose()? },
        What::Agents => Command::Agents,
        What::Agent(AgentWhat::Add { name, talk, env, change, keep, command }) => {
            let agent = find::new_agent(name, match talk { How::Acp => Talk::Acp, How::Claude => Talk::Claude }, &env, command)?;
            ensure!(change || !c.picture.agents.iter().any(|a| a.id == agent.id), "there is an agent {} already; --change gives it this start command", agent.id);
            if agent.may_download() { eprintln!("loaf: {} may have to download it first, which can take some minutes", show::clean(&agent.program.display().to_string())); }
            Command::AddAgent { agent, change, keep }
        }
        What::Models { agent, ask } => {
            let agent = agent.map(AgentId::from);
            if let Some(agent) = agent.clone().filter(|_| ask) { c.ask(Command::AskAgent { agent }).await?; }
            let Reply::Agents { mut agents } = c.ask(Command::Agents).await? else { bail!("the engine gave a strange answer") };
            agents.retain(|a| agent.as_ref().is_none_or(|id| a.id == *id));
            if agents.is_empty() && agent.is_some() { return Err(Problem::NotThere { what: "agent".into() }.into()); }
            return if as_json { reply(&c.picture, Reply::Agents { agents }, true, false) } else { print(&show::models(&agents)) };
        }
        What::Agent(AgentWhat::Public { which }) => {
            let Reply::PublicAgents { agents } = c.ask(Command::PublicAgents).await? else { bail!("the engine gave a strange answer") };
            let agents = match &which { Some(w) => find::public(agents, w), None => agents };
            return if as_json { reply(&c.picture, Reply::PublicAgents { agents }, true, false) } else { print(&show::public(&agents)) };
        }
        What::Agent(AgentWhat::Remove { agent }) => Command::RemoveAgent { agent: agent.into() },
        What::Trust { folder } => Command::TrustFolder { folder: find::absolute(&folder)? },
        What::File { chat, area, .. } => {
            let chat = find::chat(&c.picture, &chat)?;
            let project = c.picture.chats.iter().find(|x| x.id == chat).map(|x| x.project);
            Command::File { chat, area: area.map(|a| find::area(&c.picture, project, &a)).transpose()? }
        }
        What::Project(ProjectWhat::Add { folder }) => Command::AddProject { folder: find::absolute(&folder)? },
        What::Project(ProjectWhat::Rename { project, name }) => Command::RenameProject { project: find::project(&c.picture, Some(&project))?, name },
        What::Project(ProjectWhat::Order { projects }) => Command::OrderProjects { projects: projects.iter().map(|p| find::project(&c.picture, Some(p))).collect::<Result<_>>()? },
        What::Project(ProjectWhat::Remove { project }) => Command::RemoveProject { project: find::project(&c.picture, Some(&project))? },
        What::Pause => Command::PauseAll,
        What::GoOn => Command::GoOn,
        What::Looked { chat, up_to } => Command::Looked { chat: find::chat(&c.picture, &chat)?, seq: up_to },
        What::Settings { screen, name: None, .. } => Command::ScreenSettings { screen },
        What::Settings { screen, name: Some(name), value, .. } => Command::KeepSetting { screen, name, value: value.map(|v| serde_json::from_str(&v).unwrap_or_else(|_| v.into())) },
        What::Area(AreaWhat::Add { name, project, parent }) => {
            let project = find::project(&c.picture, project.as_deref())?;
            Command::AddArea { project, name, parent: parent.map(|a| find::area(&c.picture, Some(project), &a)).transpose()? }
        }
        What::Area(AreaWhat::Rename { area, name }) => Command::RenameArea { area: find::area(&c.picture, None, &area)?, name },
        What::Area(AreaWhat::Remove { area }) => Command::RemoveArea { area: find::area(&c.picture, None, &area)? },
    };
    let r = c.ask(command).await?;
    reply(&c.picture, r, as_json, false)
}

/// Before it is used: the mark in the lists comes only after that.
fn warn_of_cost(p: &Picture, agent: &AgentId, model: &str) {
    let costs = p.agents.iter().filter(|a| a.id == *agent).any(|a| a.abilities.costs_extra(model) == Some(true));
    if costs { eprintln!("loaf: {} costs extra money, on top of the plan", show::clean(model)); }
}

fn message_text(typed: Option<String>) -> Result<Option<String>> {
    let text = match typed.as_deref() {
        Some("-") => { let mut s = String::new(); io::stdin().read_to_string(&mut s)?; s.trim_end_matches(['\r', '\n']).to_string() }
        Some(t) => t.to_string(),
        None => return Ok(None),
    };
    ensure!(!text.trim().is_empty(), "the message is empty");
    Ok(Some(text))
}

/// Hands the pictures over first; the message then carries their names.
async fn attachments(c: &mut Client, a: Attach) -> Result<Vec<Attachment>> {
    // Read them all before sending one: a wrong name should do nothing.
    let images = a.image.iter().map(|p| find::picture(p)).collect::<Result<Vec<_>>>()?;
    let paths = a.path.iter().map(|p| Ok(Attachment::Path { path: find::absolute(p)?.display().to_string() })).collect::<Result<Vec<_>>>()?;
    let mut all = vec![];
    for image in images {
        let mime = image.mime.clone();
        match c.ask(Command::AddImage { image }).await? {
            Reply::Image { name } => all.push(Attachment::Image { name, mime }),
            other => bail!("the engine gave a strange answer: {other:?}"),
        }
    }
    all.extend(paths);
    Ok(all)
}

fn reply(p: &Picture, r: Reply, as_json: bool, all: bool) -> Result<()> {
    if as_json { return print(&(serde_json::to_string(&r)? + "\n")); }
    print(&match r {
        Reply::Ok => "ok\n".into(),
        Reply::Started { chat, .. } => format!("started chat {}\n", find::short(chat)),
        Reply::Accepted { message } => format!("accepted: message {message}\n"),
        Reply::Image { name } => format!("picture {name}\n"),
        Reply::AreaAdded { area } => format!("made area {}\n", find::short(area)),
        Reply::AgentAdded { agent, note } => format!("added agent {agent}\n{}", note.map_or(String::new(), |n| format!("{}\n", show::clean(&n)))),
        Reply::Chats { chats } => show::chats(p, chats, all),
        Reply::Events { events, more } => {
            if let Some(first) = events.first().filter(|_| more) { print(&format!("(older ones: --before {})\n", first.seq))?; }
            let mut printer = show::Printer::new(io::stdout());
            for e in &events { printer.event(e)?; }
            return Ok(());
        }
        Reply::Found { hits } => show::found(p, &hits),
        Reply::Usage { total, by_agent } => show::usage(&total, &by_agent),
        Reply::Agents { agents } => show::agents(&agents),
        Reply::PublicAgents { agents } => show::public(&agents),
        Reply::ProjectAdded { project } => format!("project {}\n", find::short(project)),
        Reply::Did { chats, left } => [("done", chats), ("left as it is", left)].into_iter().map(|(what, all)| format!("{what}: {}\n", if all.is_empty() { "none".into() } else { all.iter().map(find::short).collect::<Vec<_>>().join(", ") })).collect(),
        Reply::ScreenSettings { settings } => settings.iter().map(|(k, v)| format!("{} = {}\n", show::clean(k), show::clean(&v.to_string()))).collect(),
    })
}

fn print(s: &str) -> Result<()> {
    let mut out = io::stdout().lock();
    out.write_all(s.as_bytes())?;
    Ok(out.flush()?)
}
