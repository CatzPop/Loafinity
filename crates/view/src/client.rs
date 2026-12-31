//! The connection to the engine for a program that asks one thing after the other, as `loaf` does: say hello, ask, and come back after a loss.
//! A screen that stays uses [`crate::View`]; both say hello with `greet`.

use anyhow::{Result, anyhow};
use loaf_core::{command::*, ids::*};
use loaf_pipe::{ReadError, Reader, Writer};
use std::{collections::VecDeque, fmt, io, pin::pin, time::Duration};
use tokio::time::{Instant, sleep, timeout};

/// How long to look for an engine when starting, and after it went away in the middle (it may be starting again).
const FIRST: Duration = Duration::from_secs(5);
const AFTER_LOSS: Duration = Duration::from_secs(60);
/// The least time an engine that is there gets to say hello, also with `--wait 0`.
const HELLO: Duration = Duration::from_secs(2);
/// Between two tries, so an engine that drops everybody isn't hammered.
const PAUSE: Duration = Duration::from_millis(100);

/// No engine to talk to, or it went away and didn't come back.
#[derive(Debug)]
pub struct NoEngine(pub String);
impl fmt::Display for NoEngine { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for NoEngine {}

/// The engine's pipe when nobody names another. On Windows pipe names count for the whole PC, so the user is in it.
/// The engine must listen under the same name.
pub fn default_pipe() -> String {
    // Elsewhere each user has a folder of its own for these names, and what the environment calls the user can differ between a terminal and a service.
    if !cfg!(windows) { return "loafinity-engine".into(); }
    let user = std::env::var("USERNAME").unwrap_or_default().to_lowercase();
    let user: String = user.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_string() } else { format!("_{:x}", c as u32) }).collect();
    format!("loafinity-engine-{user}")
}

pub(crate) struct Link { pub from: Reader, pub to: Writer, /** Came in while waiting for an answer. */ pub early: VecDeque<FromEngine>, /** Why it hung up, if it said so. */ bye: Option<String>, /** For the user. */ say: fn(&str) }

/// What came of a hello.
pub(crate) enum Greeted {
    Here { link: Box<Link>, engine: String, picture: Box<Picture> },
    /// Without a hello, and maybe with a reason.
    HungUp(Option<String>),
    /// `NotFound`: nobody listens.
    CannotReach(io::Error),
    Failed(anyhow::Error),
}

/// Connects, looking until then for somebody who listens, and says hello. `least`: so long an engine that is there gets for its own.
pub(crate) async fn greet(pipe: &str, hello: ToEngine, until: Instant, least: Duration, say: fn(&str)) -> Greeted {
    let left = || until.saturating_duration_since(Instant::now());
    let (from, to) = match loaf_pipe::connect(pipe, left()).await { Ok(c) => c, Err(e) => return Greeted::CannotReach(e) };
    let mut link = Link { from, to, early: VecDeque::new(), bye: None, say };
    let greeted = timeout(left().max(least), link.talk(&hello, |m| match m {
        FromEngine::Hello { protocol, engine, picture } => Ok((protocol, engine, picture)),
        other => Err(Box::new(other)),
    }, None)).await;
    match greeted {
        Err(_) => Greeted::Failed(NoEngine("the engine is there but doesn't say hello".into()).into()),
        Ok(Err(e)) => Greeted::Failed(e),
        Ok(Ok(None)) => Greeted::HungUp(link.bye),
        Ok(Ok(Some((PROTOCOL, engine, picture)))) => Greeted::Here { link: Box::new(link), engine, picture },
        Ok(Ok(Some((other, engine, _)))) => Greeted::Failed(NoEngine(format!("the engine ({engine}) speaks language {other}, this program speaks {PROTOCOL}")).into()),
    }
}

pub struct Client {
    pipe: String,
    wait: Option<Duration>,
    /// How it calls itself, and how it tells the user what goes on.
    screen: String,
    say: fn(&str),
    link: Option<Box<Link>>,
    /// How things were at the last hello.
    pub picture: Picture,
    /// Said at the next hello: all events up to here are known, of these chats.
    pub have_pos: Option<u64>,
    pub watching: Vec<ChatId>,
}

impl Client {
    pub async fn connect(pipe: String, wait: Option<Duration>, screen: &str, say: fn(&str)) -> Result<Self> {
        let mut c = Self { pipe, wait, screen: screen.into(), say, link: None, picture: Picture::default(), have_pos: None, watching: vec![] };
        c.open(Instant::now() + c.wait.unwrap_or(FIRST)).await?;
        Ok(c)
    }

    /// Connects again after a loss, if needed.
    pub async fn again(&mut self) -> Result<()> { self.open(self.after_loss()).await }

    fn after_loss(&self) -> Instant { Instant::now() + self.wait.unwrap_or(AFTER_LOSS) }

    async fn open(&mut self, until: Instant) -> Result<()> {
        // What an engine said that hung up instead of a hello, for example why it can't run. It may be gone at the next try, or another one there.
        let mut bye: Option<String> = None;
        let because = |bye: &Option<String>| bye.as_ref().map_or(String::new(), |b| format!(": {b}"));
        while self.link.is_none() {
            let hello = ToEngine::Hello { protocol: PROTOCOL, screen: self.screen.clone(), have_pos: self.have_pos, watch: self.watching.clone() };
            match greet(&self.pipe, hello, until, HELLO, self.say).await {
                Greeted::Here { link, picture, .. } => (self.picture, self.link) = (*picture, Some(link)),
                Greeted::CannotReach(e) if e.kind() == io::ErrorKind::NotFound => return Err(NoEngine(format!("the engine isn't running (nobody listens on {}){}", self.pipe, because(&bye))).into()),
                Greeted::CannotReach(e) => return Err(NoEngine(format!("can't reach the engine on {}: {e}", self.pipe)).into()),
                Greeted::Failed(e) => return Err(e),
                Greeted::HungUp(why) => {
                    // Told once, for whoever waits meanwhile.
                    if why.is_some() && why != bye { bye = why; if let Some(r) = &bye { (self.say)(&format!("the engine says goodbye: {r}")); } }
                    if Instant::now() >= until { return Err(NoEngine(format!("the engine hangs up at once{}", because(&bye))).into()); }
                    sleep(PAUSE).await;
                }
            }
        }
        Ok(())
    }

    /// Asks once. `None`: the connection was lost before the answer.
    pub async fn ask_once(&mut self, id: CommandId, command: &Command) -> Result<Option<Result<Reply, Problem>>> {
        let Some(link) = &mut self.link else { return Ok(None) };
        let message = ToEngine::Do { id, command: command.clone() };
        let answer = timeout(command.answer_within(&self.picture.agents), link.talk(&message, |m| match m {
            FromEngine::Answer { id: of, result } if of == id => Ok(result),
            other => Err(Box::new(other)),
        }, Some(id))).await.map_err(|_| NoEngine("the engine doesn't answer; it may still do it".into()))??;
        if answer.is_none() { link.say_bye(); self.link = None; }
        Ok(answer)
    }

    /// Asks, and asks again after a loss. With the same id, so the engine does it once.
    pub async fn ask(&mut self, command: Command) -> Result<Reply> {
        let id = CommandId::new();
        let mut until = None;
        loop {
            if let Some(answer) = self.ask_once(id, &command).await? { return Ok(answer?); }
            let until = *until.get_or_insert(self.after_loss());
            (self.say)("lost the engine, asking again");
            sleep(PAUSE).await;
            let gone = |why: &dyn fmt::Display| NoEngine(format!("lost the engine before it answered, so it may or may not have been done: {why}"));
            if Instant::now() >= until { return Err(gone(&"it keeps hanging up").into()); }
            self.open(until).await.map_err(|e| gone(&e))?;
        }
    }

    /// What the engine says next. `None`: the connection is lost.
    pub async fn next(&mut self) -> Result<Option<FromEngine>> {
        let Some(link) = &mut self.link else { return Ok(None) };
        let m = match link.early.pop_front() { Some(m) => Some(m), None => link.read().await? };
        if m.is_none() { link.say_bye(); self.link = None; }
        Ok(m)
    }
}

impl Link {
    /// Sends, and reads until `pick` takes a message; the others are kept for later. Reads while it sends: both sides may have a lot to say.
    async fn talk<T>(&mut self, message: &ToEngine, pick: impl Fn(FromEngine) -> Result<T, Box<FromEngine>>, id: Option<CommandId>) -> Result<Option<T>> {
        let Self { from, to, early, bye, say } = self;
        let mut sending = pin!(to.send(message));
        let mut sent = false;
        loop {
            tokio::select! {
                r = &mut sending, if !sent => match r {
                    Ok(()) => sent = true,
                    Err(e) if e.kind() == io::ErrorKind::InvalidInput => return Err(e.into()),
                    Err(_) => return Ok(None),
                },
                m = read(from, bye, *say, id) => match m?.map(&pick) {
                    None => return Ok(None),
                    Some(Ok(t)) => return Ok(Some(t)),
                    Some(Err(other)) => early.push_back(*other),
                },
            }
        }
    }

    async fn read(&mut self) -> Result<Option<FromEngine>> { read(&mut self.from, &mut self.bye, self.say, None).await }
    fn say_bye(&self) { if let Some(r) = &self.bye { (self.say)(&format!("the engine says goodbye: {r}")); } }
}

/// The next message, or `None` when the engine is gone or says goodbye. `id`: the command whose answer is waited for.
async fn read(from: &mut Reader, bye: &mut Option<String>, say: fn(&str), id: Option<CommandId>) -> Result<Option<FromEngine>> {
    loop {
        match from.next().await {
            Ok(Some(FromEngine::Bye { reason })) => { *bye = Some(reason); return Ok(None); }
            Ok(m) => return Ok(m),
            Err(ReadError::NotUnderstood { why, line }) => {
                if id.is_some_and(|id| line.contains(&id.to_string())) { return Err(anyhow!("can't read the engine's answer: {why}")); }
                say(&format!("skipped a line of the engine that this program doesn't know: {why}"));
            }
            Err(ReadError::Io(_)) => return Ok(None),
            Err(e @ ReadError::TooLong) => return Err(e.into()),
        }
    }
}
