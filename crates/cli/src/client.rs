//! The connection to the engine: say hello, ask, and come back after a loss.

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

struct Link { from: Reader, to: Writer, /** Came in while waiting for an answer. */ early: VecDeque<FromEngine>, /** Why it hung up, if it said so. */ bye: Option<String> }

pub struct Client {
    pipe: String,
    wait: Option<Duration>,
    link: Option<Link>,
    /// How things were at the last hello.
    pub picture: Picture,
    /// Said at the next hello: all events up to here are known, of these chats.
    pub have_pos: Option<u64>,
    pub watching: Vec<ChatId>,
}

impl Client {
    pub async fn connect(pipe: String, wait: Option<Duration>) -> Result<Self> {
        let mut c = Self { pipe, wait, link: None, picture: Picture::default(), have_pos: None, watching: vec![] };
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
            let (from, to) = loaf_pipe::connect(&self.pipe, until.saturating_duration_since(Instant::now())).await.map_err(|e| NoEngine(match e.kind() {
                io::ErrorKind::NotFound => format!("the engine isn't running (nobody listens on {}){}", self.pipe, because(&bye)),
                _ => format!("can't reach the engine on {}: {e}", self.pipe),
            }))?;
            let mut link = Link { from, to, early: VecDeque::new(), bye: None };
            let hello = ToEngine::Hello { protocol: PROTOCOL, screen: concat!("loaf ", env!("CARGO_PKG_VERSION")).into(), have_pos: self.have_pos, watch: self.watching.clone() };
            let greeted = timeout(until.saturating_duration_since(Instant::now()).max(HELLO), link.talk(&hello, |m| match m {
                FromEngine::Hello { protocol, engine, picture } => Ok((protocol, engine, picture)),
                other => Err(Box::new(other)),
            }, None)).await.map_err(|_| NoEngine("the engine is there but doesn't say hello".into()))??;
            match greeted {
                Some((PROTOCOL, _, picture)) => (self.picture, self.link) = (*picture, Some(link)),
                Some((other, engine, _)) => return Err(NoEngine(format!("the engine ({engine}) speaks language {other}, this program speaks {PROTOCOL}")).into()),
                None => {
                    // Told once, for whoever waits meanwhile.
                    if link.bye.is_some() && link.bye != bye { bye = link.bye; say_bye(&bye); }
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
        if answer.is_none() { say_bye(&link.bye); self.link = None; }
        Ok(answer)
    }

    /// Asks, and asks again after a loss. With the same id, so the engine does it once.
    pub async fn ask(&mut self, command: Command) -> Result<Reply> {
        let id = CommandId::new();
        let mut until = None;
        loop {
            if let Some(answer) = self.ask_once(id, &command).await? { return Ok(answer?); }
            let until = *until.get_or_insert(self.after_loss());
            eprintln!("loaf: lost the engine, asking again");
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
        if m.is_none() { say_bye(&link.bye); self.link = None; }
        Ok(m)
    }
}

impl Link {
    /// Sends, and reads until `pick` takes a message; the others are kept for later. Reads while it sends: both sides may have a lot to say.
    async fn talk<T>(&mut self, message: &ToEngine, pick: impl Fn(FromEngine) -> Result<T, Box<FromEngine>>, id: Option<CommandId>) -> Result<Option<T>> {
        let Self { from, to, early, bye } = self;
        let mut sending = pin!(to.send(message));
        let mut sent = false;
        loop {
            tokio::select! {
                r = &mut sending, if !sent => match r {
                    Ok(()) => sent = true,
                    Err(e) if e.kind() == io::ErrorKind::InvalidInput => return Err(e.into()),
                    Err(_) => return Ok(None),
                },
                m = read(from, bye, id) => match m?.map(&pick) {
                    None => return Ok(None),
                    Some(Ok(t)) => return Ok(Some(t)),
                    Some(Err(other)) => early.push_back(*other),
                },
            }
        }
    }

    async fn read(&mut self) -> Result<Option<FromEngine>> { read(&mut self.from, &mut self.bye, None).await }
}

fn say_bye(reason: &Option<String>) { if let Some(r) = reason { eprintln!("loaf: the engine says goodbye: {r}"); } }

/// The next message, or `None` when the engine is gone or says goodbye. `id`: the command whose answer is waited for.
async fn read(from: &mut Reader, bye: &mut Option<String>, id: Option<CommandId>) -> Result<Option<FromEngine>> {
    loop {
        match from.next().await {
            Ok(Some(FromEngine::Bye { reason })) => { *bye = Some(reason); return Ok(None); }
            Ok(m) => return Ok(m),
            Err(ReadError::NotUnderstood { why, line }) => {
                if id.is_some_and(|id| line.contains(&id.to_string())) { return Err(anyhow!("can't read the engine's answer: {why}")); }
                eprintln!("loaf: skipped a line of the engine that this program doesn't know: {why}");
            }
            Err(ReadError::Io(_)) => return Ok(None),
            Err(e @ ReadError::TooLong) => return Err(e.into()),
        }
    }
}
