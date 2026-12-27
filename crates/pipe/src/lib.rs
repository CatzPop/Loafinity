//! Connections on this computer that only this user can open, carrying JSON lines: a named pipe on Windows, a Unix socket on Mac and Linux.
//!
//! Engine and keeper listen on one, screens and the engine connect. No port, so nothing is open to the network.
//!
//! Both halves of a connection can be used at the same time from different tasks. [`Reader::next`] may be dropped halfway,
//! as in `tokio::select!`: what was read so far is kept for the next call.

#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;
#[cfg(windows)]
mod user_only;

pub use system::{Listener, connect};

use serde::{Serialize, de::DeserializeOwned};
use std::io;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, ReadHalf, WriteHalf};

/// A longer line is refused. Pictures travel inside a line, so it is roomy.
pub const MAX_LINE: usize = 64 << 20;

/// A name may hold letters, digits, `-`, `_` and `.`.
fn check(name: &str) -> io::Result<()> {
    if name.is_empty() || name.len() > 200 || !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("not a pipe name: {name:?}")));
    }
    Ok(())
}

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

fn halves(s: impl Stream + 'static) -> (Reader, Writer) {
    let (r, w) = tokio::io::split(Box::new(s) as Box<dyn Stream>);
    (Reader { from: BufReader::with_capacity(64 << 10, r), line: Vec::new(), max: MAX_LINE }, Writer { to: w })
}

#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error(transparent)]
    Io(#[from] io::Error),
    /// The connection is still good; go on with the next line.
    #[error("not understood: {why}")]
    NotUnderstood { why: String, line: String },
    #[error("a line is too long")]
    TooLong,
}

pub struct Reader { from: BufReader<ReadHalf<Box<dyn Stream>>>, line: Vec<u8>, max: usize }

impl Reader {
    /// The next message, or `None` when the other side is gone. A half line at the end is dropped: its sender died writing it.
    pub async fn next<T: DeserializeOwned>(&mut self) -> Result<Option<T>, ReadError> {
        loop {
            let got = match self.from.fill_buf().await {
                Ok(b) => b,
                // How Windows says that the other side is gone, and Linux when it left something unread.
                Err(e) if matches!(e.kind(), io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::UnexpectedEof) => return Ok(None),
                Err(e) => return Err(e.into()),
            };
            if got.is_empty() { return Ok(None); }
            let end = got.iter().position(|&b| b == b'\n');
            let used = end.map_or(got.len(), |i| i + 1);
            if self.line.len() + used > self.max { return Err(ReadError::TooLong); }
            self.line.extend_from_slice(&got[..used]);
            self.from.consume(used);
            if end.is_none() { continue; }
            let line = std::mem::take(&mut self.line);
            if line.trim_ascii().is_empty() { continue; }
            return serde_json::from_slice(&line).map(Some).map_err(|e| ReadError::NotUnderstood { why: e.to_string(), line: String::from_utf8_lossy(line.trim_ascii()).into_owned() });
        }
    }
}

pub struct Writer { to: WriteHalf<Box<dyn Stream>> }

impl Writer {
    /// Must run to its end: half a line spoils the next one. Give a writer its own task and a queue.
    ///
    /// A message the other side would refuse as too long fails here, before anything of it is sent.
    pub async fn send<T: Serialize>(&mut self, message: &T) -> io::Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        if line.len() > MAX_LINE { return Err(io::Error::new(io::ErrorKind::InvalidInput, "the message is too long")); }
        self.to.write_all(&line).await?;
        self.to.flush().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::time::{Duration, Instant};

    const SOON: Duration = Duration::from_secs(5);
    fn name() -> String { format!("loaf-test-{}", uuid::Uuid::new_v4()) }

    async fn pair() -> ((Reader, Writer), (Reader, Writer)) {
        let n = name();
        let mut l = Listener::bind(&n).unwrap();
        let (a, b) = tokio::join!(l.accept(), connect(&n, SOON));
        (a.unwrap(), b.unwrap())
    }

    async fn read_20(r: &mut Reader) { for i in 0..20 { assert_eq!(r.next::<Value>().await.unwrap().unwrap()["i"], i); } }

    #[tokio::test]
    async fn both_ways_at_once() {
        let ((mut ar, mut aw), (mut br, mut bw)) = pair().await;
        // More than a pipe holds, so a side that can't read while it writes would hang here.
        let big = "x".repeat(300_000);
        let send = |w: Writer, big: String| async move { let mut w = w; for i in 0..20 { w.send(&json!({ "i": i, "big": big })).await.unwrap(); } w };
        let all = async { tokio::join!(send(aw, big.clone()), send(bw, big.clone()), read_20(&mut ar), read_20(&mut br)) };
        (aw, bw, _, _) = tokio::time::timeout(SOON, all).await.expect("it hangs");
        aw.send(&1).await.unwrap();
        bw.send(&2).await.unwrap();
        assert_eq!((ar.next::<i32>().await.unwrap(), br.next::<i32>().await.unwrap()), (Some(2), Some(1)));
    }

    #[tokio::test]
    async fn only_one_can_listen() {
        let n = name();
        let l = Listener::bind(&n).unwrap();
        assert!(Listener::bind(&n).is_err());
        drop(l);
        assert!(Listener::bind(&n).is_ok());
    }

    /// Not a test by itself: the program that the next one ends.
    #[tokio::test]
    async fn listens_until_it_is_killed() {
        let Ok(n) = std::env::var("LOAF_TEST_LISTEN") else { return };
        let mut l = Listener::bind(&n).unwrap();
        let _c = l.accept().await.unwrap();
        tokio::time::sleep(Duration::from_secs(60)).await;
    }

    #[tokio::test]
    async fn a_killed_listener_leaves_its_name_free() {
        let n = name();
        let mut program = std::process::Command::new(std::env::current_exe().unwrap());
        program.args(["--exact", "tests::listens_until_it_is_killed"]).env("LOAF_TEST_LISTEN", &n).stdout(std::process::Stdio::null());
        // CREATE_NO_WINDOW
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut program, 0x0800_0000);
        let mut listener = program.spawn().unwrap();
        let (mut r, w) = connect(&n, 4 * SOON).await.unwrap();
        let taken = Listener::bind(&n).is_err();
        listener.kill().unwrap();
        listener.wait().unwrap();
        assert!(taken);
        assert_eq!(r.next::<Value>().await.unwrap(), None);
        drop((r, w));
        assert_eq!(connect(&n, Duration::ZERO).await.err().unwrap().kind(), io::ErrorKind::NotFound);
        let mut l = Listener::bind(&n).unwrap();
        let (a, b) = tokio::join!(l.accept(), connect(&n, SOON));
        a.unwrap().1.send(&1).await.unwrap();
        assert_eq!(b.unwrap().0.next::<i32>().await.unwrap(), Some(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn of_two_at_once_one_can_listen() {
        for _ in 0..50 {
            let n = name();
            let (start, here) = (std::sync::Barrier::new(4), tokio::runtime::Handle::current());
            let bind = || { let _in = here.enter(); start.wait(); Listener::bind(&n) };
            let all: Vec<_> = std::thread::scope(|s| { let all: Vec<_> = (0..4).map(|_| s.spawn(bind)).collect(); all.into_iter().map(|t| t.join().unwrap()).collect() });
            assert_eq!(all.iter().filter(|l| l.is_ok()).count(), 1);
        }
    }

    #[tokio::test]
    async fn several_can_connect_one_after_the_other() {
        let n = name();
        let mut l = Listener::bind(&n).unwrap();
        let server = tokio::spawn(async move { for _ in 0..20 { let (mut r, mut w) = l.accept().await.unwrap(); let v: i32 = r.next().await.unwrap().unwrap(); w.send(&(v + 1)).await.unwrap(); r.next::<i32>().await.ok(); } });
        for i in 0..20 {
            let (mut r, mut w) = connect(&n, SOON).await.unwrap();
            w.send(&i).await.unwrap();
            assert_eq!(r.next::<i32>().await.unwrap(), Some(i + 1));
        }
        server.await.unwrap();
    }

    /// A program that connects and is ended at once must not block the door for the next.
    #[tokio::test]
    async fn one_that_goes_before_it_is_let_in_blocks_nobody() {
        let n = name();
        let mut l = Listener::bind(&n).unwrap();
        for _ in 0..3 { drop(connect(&n, SOON).await.unwrap()); tokio::time::timeout(SOON, l.accept()).await.expect("it hangs").ok(); }
        let ((mut r, _w), (_r, mut w)) = { let (a, b) = tokio::join!(l.accept(), connect(&n, SOON)); (a.unwrap(), b.unwrap()) };
        w.send(&5).await.unwrap();
        assert_eq!(r.next::<i32>().await.unwrap(), Some(5));
    }

    #[tokio::test]
    async fn the_other_side_gone_is_an_end_not_an_error() {
        let (a, (mut br, _bw)) = pair().await;
        drop(a);
        assert_eq!(br.next::<Value>().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_bad_line_does_not_spoil_the_next() {
        let ((mut ar, _aw), (_br, mut bw)) = pair().await;
        bw.to.write_all(b"\n{nonsense\n7\nhalf").await.unwrap();
        assert!(matches!(ar.next::<i32>().await, Err(ReadError::NotUnderstood { line, .. }) if line == "{nonsense"));
        assert_eq!(ar.next::<i32>().await.unwrap(), Some(7));
        drop((_br, bw));
        assert_eq!(ar.next::<i32>().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_read_dropped_halfway_loses_nothing() {
        let ((mut ar, _aw), (_br, mut bw)) = pair().await;
        bw.to.write_all(b"[1,").await.unwrap();
        assert!(tokio::time::timeout(Duration::from_millis(100), ar.next::<Vec<i32>>()).await.is_err());
        bw.to.write_all(b"2]\n").await.unwrap();
        assert_eq!(ar.next::<Vec<i32>>().await.unwrap(), Some(vec![1, 2]));
    }

    #[tokio::test]
    async fn a_line_without_end_is_refused() {
        let ((mut ar, _aw), (_br, mut bw)) = pair().await;
        ar.max = 1000;
        tokio::spawn(async move { bw.to.write_all(&[b'x'; 5000]).await.ok(); bw });
        assert!(matches!(ar.next::<i32>().await, Err(ReadError::TooLong)));
    }

    #[tokio::test]
    async fn a_message_too_long_is_refused_before_it_is_sent() {
        let ((mut ar, _aw), (_br, mut bw)) = pair().await;
        assert!(bw.send(&"x".repeat(MAX_LINE)).await.is_err());
        bw.send(&1).await.unwrap();
        assert_eq!(ar.next::<i32>().await.unwrap(), Some(1));
    }

    #[tokio::test]
    async fn nobody_there_gives_up_in_time() {
        let t = Instant::now();
        assert_eq!(connect(&name(), Duration::from_millis(100)).await.err().unwrap().kind(), io::ErrorKind::NotFound);
        assert!(t.elapsed() < Duration::from_secs(2));
        assert!(connect(r"..\other", SOON).await.is_err());
    }
}
