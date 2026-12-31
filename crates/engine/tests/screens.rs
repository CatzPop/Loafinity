//! The real engine and somebody who talks to it. No window, no agent.

use loaf_core::{command::*, ids::*};
use std::{path::Path, process::{Child, Command as Program, Stdio}, time::Duration};

/// Only a failure waits this long: a busy PC can be slow.
const SOON: Duration = Duration::from_secs(120);

struct Engine(Child);
impl Drop for Engine { fn drop(&mut self) { self.0.kill().ok(); self.0.wait().ok(); } }
fn engine(data: &Path, pipe: &str) -> Engine {
    let mut p = Program::new(env!("CARGO_BIN_EXE_loaf-engine"));
    p.env("LOAF_DATA", data).env("LOAF_PIPE", pipe).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut p, 0x0800_0000); // no window
    Engine(p.spawn().unwrap())
}
/// It ends by itself, and without an error.
async fn ends(mut e: Engine) {
    let by = std::time::Instant::now() + SOON;
    loop {
        if let Some(how) = e.0.try_wait().unwrap() { return assert!(how.success(), "{how}"); }
        assert!(std::time::Instant::now() < by, "the engine never ends");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}
async fn hello(pipe: &str) -> (loaf_pipe::Reader, loaf_pipe::Writer) {
    let (mut r, mut w) = loaf_pipe::connect(pipe, SOON).await.unwrap();
    w.send(&ToEngine::Hello { protocol: PROTOCOL, screen: "test".into(), have_pos: None, watch: vec![] }).await.unwrap();
    assert!(matches!(next(&mut r).await, FromEngine::Hello { protocol: PROTOCOL, .. }));
    (r, w)
}
async fn next(r: &mut loaf_pipe::Reader) -> FromEngine { tokio::time::timeout(SOON, r.next()).await.expect("the engine says nothing").unwrap().expect("the engine hung up") }

#[tokio::test(flavor = "multi_thread")]
async fn greets_answers_and_quits() {
    let dir = tempfile::tempdir().unwrap();
    let pipe = format!("loaf-test-{}", CommandId::new());
    let mut first = engine(dir.path(), &pipe);
    let (mut r, mut w) = hello(&pipe).await;
    // One engine at a time: the second ends by itself, and the first goes on. That is no error.
    ends(engine(dir.path(), &pipe)).await;
    let mut ask = async |command| { let id = CommandId::new(); w.send(&ToEngine::Do { id, command }).await.unwrap(); loop { match next(&mut r).await { FromEngine::Answer { id: of, result } if of == id => return result, FromEngine::Agent { .. } => {} m => panic!("{m:?}") } } };
    assert_eq!(ask(Command::List).await, Ok(Reply::Chats { chats: vec![] }));
    assert!(matches!(ask(Command::Stop { chat: ChatId::new() }).await, Err(Problem::NotThere { .. })));
    // Ended by force while somebody is connected: the next one still gets the name.
    first.0.kill().unwrap();
    first.0.wait().unwrap();
    first = engine(dir.path(), &pipe);
    let (mut r, mut w) = hello(&pipe).await;
    w.send(&ToEngine::Do { id: CommandId::new(), command: Command::Quit { stop_chats: false } }).await.unwrap();
    // Whether Claude and Grok are on this PC may be told first.
    let answer = loop { match next(&mut r).await { FromEngine::Agent { .. } => {} m => break m } };
    assert!(matches!(answer, FromEngine::Answer { result: Ok(Reply::Ok), .. }));
    ends(first).await;
}
