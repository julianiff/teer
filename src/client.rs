//! A client of the teer server: connect (starting the server when none
//! runs), say hello, send actions and events, and keep a copy of the
//! state current from what the server sends.
//!
//! [`Client`] is the async one, for a screen that also waits on keys.
//! [`Blocking`] does the same on the calling thread, for the command line
//! and for the servers over stdio (`teer lsp`).

use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

use crate::proto::{Action, BUILD, ClientKind, Event, Message, PROTOCOL_VERSION, Request, State};
use crate::server::store::{self, Paths};

/// How long a server may take to come up, or to leave.
const PATIENCE: Duration = Duration::from_secs(15);

/// Where the server is, and the program that starts it.
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub paths: Paths,
    /// The teer binary: run as `teer server --detach` when no server runs.
    pub program: PathBuf,
}

impl Endpoint {
    /// The user's server, started with this very program.
    pub fn user() -> Result<Endpoint> {
        Ok(Endpoint {
            paths: Paths::user(),
            program: std::env::current_exe().context("can't tell where teer is installed")?,
        })
    }

    /// Start the server in the background, detached from this terminal:
    /// a process group of its own, no stdio. It outlives this process.
    fn start_server(&self) -> Result<()> {
        let mut child = std::process::Command::new(&self.program)
            .args(["server", "--detach"])
            .env("TEER_DATA_DIR", &self.paths.dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .process_group(0)
            .spawn()
            .with_context(|| format!("can't start {}", self.program.display()))?;
        // Should it end before this process does, it leaves no zombie.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }

    fn late(&self, what: &str) -> anyhow::Error {
        anyhow!(
            "the teer server {what} (see {})",
            self.paths.log().display()
        )
    }
}

/// What a server said to the hello.
enum Greeting {
    State(Box<State>),
    /// It is of another build, or on its way out: it leaves.
    Leaves,
}

fn line(request: &Request) -> Result<Vec<u8>> {
    let mut line = serde_json::to_vec(request)?;
    line.push(b'\n');
    Ok(line)
}

fn hello(kind: ClientKind) -> Request {
    Request::Hello {
        version: PROTOCOL_VERSION,
        build: BUILD.to_string(),
        client: kind,
    }
}

fn greet(stream: &UnixStream, kind: ClientKind) -> Result<Greeting> {
    // Fails on macOS when the server closed its end already: its answer
    // is still there to read.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    (&*stream).write_all(&line(&hello(kind))?)?;
    // Byte by byte: nothing past the line is taken from the stream.
    let (mut answer, mut byte) = (Vec::new(), [0u8; 1]);
    loop {
        match std::io::Read::read(&mut &*stream, &mut byte) {
            Ok(0) => return Ok(Greeting::Leaves),
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => answer.push(byte[0]),
            Err(e) => return Err(e).context("the teer server did not answer"),
        }
    }
    let _ = stream.set_read_timeout(None);
    match serde_json::from_slice(&answer).context("the teer server sent a line teer can't read")? {
        Message::State(state) => Ok(Greeting::State(Box::new(state))),
        Message::Bye { .. } => Ok(Greeting::Leaves),
        Message::Error { message, .. } => bail!("the teer server refused the client: {message}"),
        Message::Update { .. } | Message::Done { .. } => bail!("the teer server sent no state"),
    }
}

/// Connect and say hello. With `start`, a server is started when none
/// runs, and again when the one there leaves because its build is not
/// this one; without, `None` says there is no server to talk to.
fn connect(ep: &Endpoint, kind: ClientKind, start: bool) -> Result<Option<(UnixStream, State)>> {
    let socket = ep.paths.socket();
    let begun = Instant::now();
    let mut started = false;
    loop {
        // Never a socket in a folder somebody else could have made.
        let reached = match ep.paths.socket_reachable()? {
            true => UnixStream::connect(&socket),
            false => Err(std::io::ErrorKind::NotFound.into()),
        };
        match reached {
            Ok(stream) => match greet(&stream, kind)? {
                Greeting::State(state) => return Ok(Some((stream, *state))),
                Greeting::Leaves if !start => return Ok(None),
                Greeting::Leaves => {
                    wait_gone(ep, begun)?;
                    started = false;
                }
            },
            Err(_) if !start => return Ok(None),
            Err(_) => {
                if !started {
                    ep.start_server()?;
                    started = true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        if begun.elapsed() > PATIENCE {
            return Err(ep.late("did not start"));
        }
    }
}

/// Wait until the server that leaves took its socket away.
fn wait_gone(ep: &Endpoint, begun: Instant) -> Result<()> {
    while ep.paths.socket().exists() {
        if begun.elapsed() > PATIENCE {
            return Err(ep.late("did not stop"));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

/// Whether the process `pid` is a teer (by the name of its program).
fn is_teer(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "comm=", "-p", &pid.to_string()])
        .output();
    out.is_ok_and(|o| {
        let name = String::from_utf8_lossy(&o.stdout);
        let name = name.trim();
        std::path::Path::new(name)
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with("teer"))
    })
}

/// Stop the server (`teer kill-server`) and wait until it is gone.
/// Whether one ran.
pub fn kill_server(ep: &Endpoint) -> Result<bool> {
    let begun = Instant::now();
    let ran = match Blocking::attach(ep, ClientKind::Cli)? {
        Some(mut client) => {
            client.act(Action::Shutdown)?;
            true
        }
        // None that answers: one of another build that leaves by itself,
        // or one that hangs.
        None => match store::read_pid(&ep.paths.pid()) {
            Some(pid) if store::process_alive(pid) => {
                // A pid file left by a dead server may name a process of
                // another program by now: signal only a teer.
                if ep.paths.socket().exists()
                    && UnixStream::connect(ep.paths.socket()).is_err()
                    && is_teer(pid)
                {
                    store::terminate(pid);
                }
                true
            }
            _ => false,
        },
    };
    if ran {
        wait_gone(ep, begun)?;
        while ep.paths.pid().exists() && begun.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(ran)
}

/// What both clients keep: the copy of the state, the messages not read
/// yet, and the id of the next request.
struct Session {
    state: State,
    queue: VecDeque<Message>,
    next: u64,
    /// What the server said with its last answer.
    said: Option<String>,
}

impl Session {
    fn new(state: State) -> Session {
        Session {
            state,
            queue: VecDeque::new(),
            next: 1,
            said: None,
        }
    }

    fn request(&mut self, make: impl FnOnce(u64) -> Request) -> Result<(u64, Vec<u8>)> {
        let id = self.next;
        self.next += 1;
        self.said = None;
        Ok((id, line(&make(id))?))
    }

    /// Take in a line of the server while request `id` waits: its answer
    /// ends the wait, anything else is kept for [`Blocking::recv`].
    fn answer(&mut self, id: u64, text: &str) -> Result<Option<Option<String>>> {
        let message: Message =
            serde_json::from_str(text).context("the teer server sent a line teer can't read")?;
        self.state.take(&message);
        match message {
            Message::Done {
                r#for,
                item,
                message,
                ..
            } if r#for == id => {
                self.said = message;
                Ok(Some(item))
            }
            Message::Error {
                r#for: Some(f),
                message,
            } if f == id => bail!("{message}"),
            Message::Bye { message, .. } => bail!("{message}"),
            other => {
                self.queue.push_back(other);
                Ok(None)
            }
        }
    }

    fn read(&mut self, text: &str) -> Result<Message> {
        let message: Message =
            serde_json::from_str(text).context("the teer server sent a line teer can't read")?;
        self.state.take(&message);
        Ok(message)
    }
}

const CLOSED: &str = "the teer server closed the connection";

/// A client on the calling thread.
pub struct Blocking {
    reader: std::io::BufReader<UnixStream>,
    writer: UnixStream,
    session: Session,
}

impl Blocking {
    /// Connect to the server, starting it when none runs.
    pub fn connect(ep: &Endpoint, kind: ClientKind) -> Result<Blocking> {
        let (stream, state) = connect(ep, kind, true)?.context("no teer server")?;
        Blocking::over(stream, state)
    }

    /// Connect to the server only when one runs.
    pub fn attach(ep: &Endpoint, kind: ClientKind) -> Result<Option<Blocking>> {
        match connect(ep, kind, false)? {
            Some((stream, state)) => Blocking::over(stream, state).map(Some),
            None => Ok(None),
        }
    }

    fn over(stream: UnixStream, state: State) -> Result<Blocking> {
        Ok(Blocking {
            reader: std::io::BufReader::new(stream.try_clone()?),
            writer: stream,
            session: Session::new(state),
        })
    }

    /// The state as of the last message read.
    pub fn state(&self) -> &State {
        &self.session.state
    }

    /// What the server said with the answer to the last action or event,
    /// for the user: where what was sent went. `None` when it said
    /// nothing.
    pub fn said(&self) -> Option<&str> {
        self.session.said.as_deref()
    }

    fn line(&mut self) -> Result<String> {
        let mut text = String::new();
        if self.reader.read_line(&mut text)? == 0 {
            bail!(CLOSED);
        }
        Ok(text)
    }

    fn request(&mut self, make: impl FnOnce(u64) -> Request) -> Result<Option<String>> {
        let (id, line) = self.session.request(make)?;
        self.writer.write_all(&line)?;
        loop {
            let text = self.line()?;
            if let Some(item) = self.session.answer(id, &text)? {
                return Ok(item);
            }
        }
    }

    /// Send an action and wait for its answer: the item it made or
    /// changed. The state has what the action changed by then.
    pub fn act(&mut self, action: Action) -> Result<Option<String>> {
        self.request(|id| Request::Action { id, action })
    }

    /// Send an adapter's event and wait for its answer.
    pub fn emit(&mut self, event: Event) -> Result<Option<String>> {
        self.request(|id| Request::Event { id, event })
    }

    /// The next message of the server, waiting for one; the state has it
    /// taken in. [`Message::Bye`] is the last.
    pub fn recv(&mut self) -> Result<Message> {
        if let Some(m) = self.session.queue.pop_front() {
            return Ok(m);
        }
        let text = self.line()?;
        self.session.read(&text)
    }
}

/// A client for async code.
pub struct Client {
    reader: tokio::io::Lines<tokio::io::BufReader<tokio::net::unix::OwnedReadHalf>>,
    writer: tokio::net::unix::OwnedWriteHalf,
    session: Session,
}

impl Client {
    /// Connect to the server, starting it when none runs.
    pub async fn connect(ep: &Endpoint, kind: ClientKind) -> Result<Client> {
        let ep = ep.clone();
        let (stream, state) = tokio::task::spawn_blocking(move || connect(&ep, kind, true))
            .await??
            .context("no teer server")?;
        stream.set_nonblocking(true)?;
        let (r, writer) = tokio::net::UnixStream::from_std(stream)?.into_split();
        Ok(Client {
            reader: tokio::io::BufReader::new(r).lines(),
            writer,
            session: Session::new(state),
        })
    }

    /// The state as of the last message read.
    pub fn state(&self) -> &State {
        &self.session.state
    }

    /// What the server said with the answer to the last action or event,
    /// for the user: where what was sent went. `None` when it said
    /// nothing.
    pub fn said(&self) -> Option<&str> {
        self.session.said.as_deref()
    }

    async fn request(&mut self, make: impl FnOnce(u64) -> Request) -> Result<Option<String>> {
        let (id, line) = self.session.request(make)?;
        self.writer.write_all(&line).await?;
        loop {
            let text = self.reader.next_line().await?.context(CLOSED)?;
            if let Some(item) = self.session.answer(id, &text)? {
                return Ok(item);
            }
        }
    }

    /// Send an action and wait for its answer: the item it made or
    /// changed. The state has what the action changed by then.
    pub async fn act(&mut self, action: Action) -> Result<Option<String>> {
        self.request(|id| Request::Action { id, action }).await
    }

    /// Send an adapter's event and wait for its answer.
    pub async fn emit(&mut self, event: Event) -> Result<Option<String>> {
        self.request(|id| Request::Event { id, event }).await
    }

    /// The next message of the server, waiting for one; the state has it
    /// taken in. Safe to drop while it waits (in a `select!`).
    /// [`Message::Bye`] is the last.
    pub async fn recv(&mut self) -> Result<Message> {
        if let Some(m) = self.session.queue.pop_front() {
            return Ok(m);
        }
        let text = self.reader.next_line().await?.context(CLOSED)?;
        self.session.read(&text)
    }
}
