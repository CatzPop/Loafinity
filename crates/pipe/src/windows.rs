//! Windows: a named pipe. `user_only.rs` sees to it that nobody but this user gets near it.

use crate::{Reader, Writer, check, halves, user_only};
use std::{io, time::Duration};
use tokio::{
    net::windows::named_pipe::{ClientOptions, NamedPipeServer, PipeMode, ServerOptions},
    time::{Instant, sleep},
};

const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_PIPE_BUSY: i32 = 231;

/// The full name Windows wants.
fn full(name: &str) -> io::Result<String> { check(name).map(|()| format!(r"\\.\pipe\{name}")) }

pub struct Listener { name: String, next: NamedPipeServer }

impl Listener {
    /// Fails when someone already listens under this name, so there can't be two engines, or a stranger in between.
    pub fn bind(name: &str) -> io::Result<Self> {
        let name = full(name)?;
        let next = make(&name, true)?;
        Ok(Self { name, next })
    }

    /// The next one who connects. May be dropped halfway without losing anyone.
    pub async fn accept(&mut self) -> io::Result<(Reader, Writer)> {
        self.next.connect().await?;
        // Make the next one first: between two there would be a moment in which nobody listens.
        let taken = std::mem::replace(&mut self.next, make(&self.name, false)?);
        Ok(halves(taken))
    }
}

fn make(name: &str, first: bool) -> io::Result<NamedPipeServer> {
    let mut o = ServerOptions::new();
    o.pipe_mode(PipeMode::Byte).reject_remote_clients(true).first_pipe_instance(first);
    user_only::create(&o, name)
}

/// Connects, and waits up to `patience` for someone to listen. `NotFound` means that nobody does; every other error leaves that open.
pub async fn connect(name: &str, patience: Duration) -> io::Result<(Reader, Writer)> {
    let name = full(name)?;
    let end = Instant::now() + patience;
    loop {
        match ClientOptions::new().open(&name) {
            Ok(c) if user_only::is_ours(&c)? => return Ok(halves(c)),
            Ok(_) => return Err(io::Error::new(io::ErrorKind::PermissionDenied, "another user of this PC listens under this name")),
            Err(e) if matches!(e.raw_os_error(), Some(ERROR_FILE_NOT_FOUND | ERROR_PIPE_BUSY)) && Instant::now() < end => sleep(Duration::from_millis(15)).await,
            Err(e) => return Err(e),
        }
    }
}
