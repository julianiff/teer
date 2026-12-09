//! Command line entry: argument parsing, working out what to review, and
//! the headless `--json` path.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use crate::client::{Blocking, Endpoint};
use crate::config::{Config, Provider};
use crate::git::{self, Target};
use crate::keymap::{Action, Keymap};
use crate::proto::{ClientKind, Item, ItemKey, Prepared, Turn};
use crate::review::model::{BranchNames, Review, SessionRef};
use crate::review::{BuildOptions, build_review, store};
use crate::start::{
    discover_agent, nothing_to_review, pr_base_ref, pr_url, prepare_all, session_by_id,
    writer_session,
};
use crate::tui::setup::{Ended, Opened};
use crate::util::sanitize;

pub const TAGLINE: &str = "teer: the essence of every revision.";

#[derive(Debug, Parser)]
#[command(
    name = "teer",
    about = TAGLINE,
    long_about = "teer: the essence of every revision.\n\n\
Review code changes by what they mean instead of by their lines. An agent prepares the review \
underneath (Claude Code or Codex; teer asks which on the first start, \
`teer setup` changes it); you read it in the terminal.\n\n\
Plain `teer` works out what to review: your uncommitted changes (staged, unstaged or untracked); \
with none, this branch since its base; on the default branch with none, there is nothing to review.",
    after_help = "Examples:\n  teer                 review your changes, or this branch since its base\n  teer --base main     review this branch since main\n  teer <url>           review a GitHub pull request of this repository (fetched with git)\n  teer 482             review pull request #482 of this repository\n  teer --no-agent      review without an agent: no change statements, no questions\n  teer --json          print the prepared review as JSON and exit\n  teer notes           print your notes from the last review as Markdown, for an agent\n  teer ls              print the inbox: the changes that wait for you\n  teer status          the inbox in one line, for a status line\n\nConfig: ~/.config/teer/config.toml   Data: ~/.local/share/teer/",
    override_usage = "teer [--base <REF>] [--no-agent] [--json]\n       teer <URL>\n       teer notes",
    disable_version_flag = true,
    disable_help_subcommand = true
)]
pub struct Args {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// A pull request to review: its URL, or its number in this repository.
    #[arg(value_name = "URL")]
    pub target: Option<String>,

    /// Review this branch since its merge base with REF, instead of the base
    /// teer finds (the pull request's, else origin/HEAD, else main or master).
    #[arg(long, value_name = "REF")]
    pub base: Option<String>,

    /// The Claude Code session to ask (a throwaway fork of it) and hand the
    /// notes to, instead of the one teer finds: the newest session in this
    /// repository that edited the changed files in the last 24 hours.
    #[arg(global = true, long, value_name = "ID", hide = true)]
    pub session: Option<String>,

    /// Print the prepared review as JSON and exit (no TUI).
    #[arg(global = true, long)]
    pub json: bool,

    /// Review without an agent: no change statements, no questions.
    #[arg(global = true, long)]
    pub no_agent: bool,

    /// Run as if started in this directory. Hidden: the help lists only
    /// the three flags a review takes.
    #[arg(global = true, short = 'C', value_name = "DIR", hide = true)]
    pub dir: Option<PathBuf>,

    /// Print version. Hidden, as `-C` is.
    #[arg(short = 'V', long, hide = true)]
    pub version: bool,
}

/// What `teer mcp` does in place of serving.
#[derive(Debug, Clone, Subcommand)]
pub enum McpCommand {
    /// Print the entry for an MCP client's config file: this teer, run as `teer mcp`.
    Config,
}

#[derive(Debug, Clone, Subcommand)]
pub enum Command {
    /// Print the notes of this repository's last review as Markdown.
    ///
    /// Each note comes with the file, the lines, and the change it is about as a diff,
    /// so an agent can work through them: run `! teer notes` in Claude Code, or let
    /// the agent run it. Prints nothing when the review has no notes.
    #[command(
        after_help = "Examples:\n  teer notes\n  teer notes | pbcopy\n  teer notes https://github.com/owner/repo/pull/123"
    )]
    Notes {
        /// The pull request whose review's notes to print, instead of the repository's.
        #[arg(value_name = "URL")]
        url: Option<String>,
    },
    /// Pick what prepares reviews and its models; teer asks this on the first start.
    ///
    /// Claude Code (`claude -p`) or Codex (`codex exec`) headless. Then the fast model, which
    /// describes every change. The choice goes to the config.
    #[command(hide = true)]
    Setup,
    /// Print the inbox: the changes that wait for you.
    ///
    /// One row for each item: whose turn it is, the kind, the place, the title, and
    /// what waits. Your turn comes first. `--json` prints the items for a script.
    /// Starts the teer server when none runs.
    Ls,
    /// Print the inbox in one line, for a status line.
    ///
    /// `3 · 1 close · 1 fixed`: the items that wait for you, how many of them need a
    /// close look, and how many are a fix that came back. Prints nothing when none
    /// waits. Starts no server: without one it reads the saved inbox.
    Status,
    /// Stop the teer server.
    ///
    /// Its state is saved. The next client starts it again.
    KillServer,
    /// Run the teer server in this terminal.
    ///
    /// The server holds the inbox and the reviews, and clients attach to it. You do
    /// not need this command: the first client starts the server in the background.
    Server {
        /// Run in the background's way: log to the file only, and stay up when the
        /// terminal closes. What a client starts it with.
        #[arg(long)]
        detach: bool,
        /// Print the path of the socket the server listens on, and start nothing:
        /// for an editor plugin or a script that talks to the server itself. With
        /// `--json`: the socket, the build and the protocol version a client must say.
        #[arg(long, conflicts_with = "detach")]
        print_socket: bool,
    },
    /// Run the language server, for an editor.
    ///
    /// Your editor starts it, over stdio, with the repository as the workspace folder.
    /// It shows the review of that repository: findings as diagnostics, decisions as
    /// code actions.
    Lsp,
    /// Run the MCP server, for an agent.
    ///
    /// Your agent starts it, over stdio: `claude mcp add teer -- teer mcp`. The agent
    /// reads the inbox, a review and what you flagged, and says what it did.
    /// `teer mcp config` prints the block for an MCP client's config file.
    Mcp {
        #[command(subcommand)]
        command: Option<McpCommand>,
    },
    /// Tell the teer server that an agent stopped. Hidden: the agent's hook runs it
    /// (`teer setup` installs the hooks).
    #[command(hide = true)]
    Notify {
        /// The agent that stopped.
        #[arg(long, value_parser = crate::notify::AGENTS)]
        agent: String,
        /// Where it worked, instead of the current directory.
        #[arg(long, value_name = "DIR")]
        cwd: Option<PathBuf>,
        /// Its session id, to send a fix back to.
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Wait this long for a finding to give back to the agent.
        #[arg(long, value_name = "SECONDS")]
        wait: Option<u64>,
        /// What the agent hands its notify program: one JSON argument (Codex).
        #[arg(value_name = "JSON")]
        payload: Option<String>,
    },
    /// Print the help, or a command's (`teer help pr`). Hidden: `--help`
    /// says it.
    #[command(hide = true)]
    Help {
        #[arg(value_name = "COMMAND")]
        command: Option<String>,
    },
    /// Print which kinds of finding you marked useful or not useful.
    ///
    /// A table by the finding's source and risk: marked, useful, not useful, percent
    /// useful. `+` and `-` in a review set the marks. `--json` prints the numbers.
    Useful,
}

/// `teer help [COMMAND]`: the help `--help` prints, of teer or of one of
/// its commands, hidden ones included.
fn print_help(command: Option<&str>) -> Result<()> {
    use clap::CommandFactory;
    let mut cmd = Args::command();
    cmd.build();
    match command {
        None => cmd.print_long_help()?,
        Some(name) => match cmd.find_subcommand_mut(name) {
            Some(sub) => sub.print_long_help()?,
            None => bail!("no command '{}': see teer --help", sanitize(name)),
        },
    }
    Ok(())
}

pub fn version_text() -> String {
    format!("{TAGLINE} (v{})", env!("CARGO_PKG_VERSION"))
}

/// The screens teer opens on the terminal: setup and the review. [`Terminal`]
/// draws them; tests stand in for the user.
#[async_trait::async_trait(?Send)]
pub trait Screens {
    /// The setup screen, opened from `opened`, until it is left; `None` when
    /// there is no terminal to show it on.
    async fn setup(
        &self,
        cfg: Config,
        path: &Path,
        opened: Opened,
        keys: Keymap,
    ) -> Result<Option<Ended>>;

    /// The review, until the user leaves it.
    async fn review(&self, launch: crate::start::Launch) -> Result<()>;
}

/// The screens on the terminal teer runs in.
pub struct Terminal;

#[async_trait::async_trait(?Send)]
impl Screens for Terminal {
    async fn setup(
        &self,
        cfg: Config,
        path: &Path,
        opened: Opened,
        keys: Keymap,
    ) -> Result<Option<Ended>> {
        if !crate::tui::setup::can_run() {
            return Ok(None);
        }
        crate::tui::setup::run(cfg, path, opened, keys)
            .await
            .map(Some)
    }

    async fn review(&self, launch: crate::start::Launch) -> Result<()> {
        crate::tui::run(launch).await
    }
}

/// What a start reviews, worked out before anything is asked or built.
enum Start {
    /// The repository: its changes, or its branch ([`git::detect`]).
    Repo(Target),
    /// The pull request at this URL.
    Pr(String),
}

pub async fn run(args: Args) -> Result<()> {
    run_on(args, &store::config_path(), &Terminal).await
}

/// One row of `teer ls`: whose turn, the kind, where, the title, and
/// what waits (or why there is no review), then how far the item is
/// prepared when the model part is not done, and the fix rounds: the
/// reviewer's own, then the ones teer started with no human
/// ([`Item::auto_fix`]).
fn ls_row(item: &Item) -> String {
    let turn = match item.turn {
        Turn::Yours => "yours",
        Turn::Theirs => "theirs",
    };
    let place = match &item.key {
        ItemKey::Change { worktree, .. } => (worktree.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| worktree.display().to_string()),
        ItemKey::Pr {
            owner,
            repo,
            number,
            ..
        } => format!("{owner}/{repo}#{number}"),
    };
    let c = &item.counts;
    let waits: Vec<String> = [(c.close, "close"), (c.look, "look"), (c.routine, "routine")]
        .iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, word)| format!("{n} {word}"))
        .collect();
    let mut what = match (&item.problem, waits.is_empty()) {
        (Some(problem), _) => problem.clone(),
        (None, false) => waits.join(" · "),
        (None, true) if c.flagged > 0 => format!("{} flagged", c.flagged),
        (None, true) => "all decided".into(),
    };
    let prepared = match item.prepared {
        _ if item.problem.is_some() => None,
        Prepared::Levels => Some("levels only".to_string()),
        Prepared::Running => Some(format!(
            "described {} of {}",
            c.described,
            c.units.saturating_sub(c.skipped)
        )),
        Prepared::Failed => Some("not described".to_string()),
        Prepared::Ready => None,
    };
    if let Some(prepared) = prepared {
        what.push_str(&format!(" · {prepared}"));
    }
    let by_teer = item.auto_fix.as_ref().map_or(0, |a| a.rounds);
    let own = item.fix_rounds.saturating_sub(by_teer);
    if own > 0 {
        what.push_str(&format!(" · fixed by the agent: {own}"));
    }
    if by_teer > 0 {
        what.push_str(&format!(" · teer's own fix rounds: {by_teer}"));
    }
    format!(
        "{turn:<6}  {:<16}  {}  {}  {}",
        item.kind.words(),
        sanitize(&place),
        sanitize(&item.title),
        sanitize(&what)
    )
}

/// `teer ls`: the inbox of the server at `ep`, as rows or as JSON.
pub fn print_inbox(ep: &Endpoint, json: bool) -> Result<()> {
    let client = Blocking::connect(ep, ClientKind::Cli)?;
    let items = &client.state().items;
    if json {
        println!("{}", serde_json::to_string_pretty(items)?);
    } else if items.is_empty() {
        println!("The inbox is empty.");
    } else {
        for item in items {
            println!("{}", ls_row(item));
        }
    }
    Ok(())
}

/// `teer status`: [`crate::server::alert::status_line`] of the inbox at
/// `ep`, from the server when one runs, else from what it saved.
pub fn print_status(ep: &Endpoint) -> Result<()> {
    let items = match Blocking::attach(ep, ClientKind::Cli)? {
        Some(client) => client.state().items.clone(),
        None => (crate::server::store::load(&ep.paths.inbox()).into_iter())
            .map(|e| e.item)
            .collect(),
    };
    if let Some(line) = crate::server::alert::status_line(&items) {
        println!("{line}");
    }
    Ok(())
}

/// `teer server`: run the server with the config at `path` until it is
/// asked to stop (`teer kill-server`, SIGTERM, ctrl+c). With `detach` it
/// stays up when its terminal closes.
async fn serve(path: &Path, detach: bool) -> Result<()> {
    let mut opts = crate::server::Options::user(Config::load(path)?);
    opts.echo = !detach;
    let log = opts.paths.log();
    // A server started in the background has no terminal to say why it
    // did not start.
    let running = (crate::server::start(opts).await)
        .inspect_err(|e| crate::server::store::log(&log, &format!("did not start: {e:#}")))?;
    running.handle.set_config_file(path.to_path_buf());
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let handle = running.handle.clone();
        let (mut term, mut int, mut hup) = (
            signal(SignalKind::terminate())?,
            signal(SignalKind::interrupt())?,
            signal(SignalKind::hangup())?,
        );
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = term.recv() => break,
                    _ = int.recv() => break,
                    _ = hup.recv() => if !detach { break },
                }
            }
            handle.shutdown();
        });
    }
    running.wait().await;
    Ok(())
}

/// [`run`] with the config at `path`, opening `screens`.
pub async fn run_on(args: Args, path: &Path, screens: &dyn Screens) -> Result<()> {
    if args.version {
        println!("{}", version_text());
        return Ok(());
    }
    if let Some(Command::Help { command }) = &args.command {
        return print_help(command.as_deref());
    }
    // The server and its clients: no review starts here, and no keys load.
    let review = matches!(
        args.command,
        None | Some(Command::Notes { .. } | Command::Setup | Command::Help { .. })
    );
    if let (false, Some(extra)) = (review, &args.target) {
        // `teer pr ls`: a word before the command is no pull request here.
        use clap::CommandFactory;
        let unexpected = format!("unexpected argument '{}'", sanitize(extra));
        let e = Args::command().error(clap::error::ErrorKind::UnknownArgument, unexpected);
        bail!("{}", e.render());
    }
    match &args.command {
        Some(Command::Server {
            print_socket: true, ..
        }) => {
            let socket = Endpoint::user()?.paths.socket();
            if args.json {
                let about = serde_json::json!({
                    "socket": socket,
                    "build": crate::proto::BUILD,
                    "protocol": crate::proto::PROTOCOL_VERSION,
                });
                println!("{about}");
            } else {
                println!("{}", socket.display());
            }
            return Ok(());
        }
        Some(Command::Server { detach, .. }) => return serve(path, *detach).await,
        Some(Command::KillServer) => {
            if !crate::client::kill_server(&Endpoint::user()?)? {
                println!("teer: no server runs");
            }
            return Ok(());
        }
        Some(Command::Ls) => return print_inbox(&Endpoint::user()?, args.json),
        Some(Command::Status) => return print_status(&Endpoint::user()?),
        Some(Command::Lsp) => return crate::lsp::run(),
        Some(Command::Mcp { command: None }) => return crate::mcp::run(),
        Some(Command::Mcp {
            command: Some(McpCommand::Config),
        }) => {
            println!("{}", crate::mcp::config()?);
            return Ok(());
        }
        Some(Command::Notify {
            agent,
            cwd,
            session,
            wait,
            payload,
        }) => {
            let notify = crate::notify::Notify {
                agent: agent.clone(),
                cwd: cwd.clone().or_else(|| args.dir.clone()),
                session: session.clone(),
                wait: *wait,
                payload: payload.clone(),
            };
            return crate::notify::run(&Endpoint::user()?, notify);
        }
        Some(Command::Useful) => {
            print!("{}", crate::useful::report(args.json));
            return Ok(());
        }
        Some(Command::Notes { .. } | Command::Setup | Command::Help { .. }) | None => {}
    }
    let cwd = match &args.dir {
        Some(d) => d.clone(),
        None => std::env::current_dir().context("no current directory")?,
    };
    let no_color = std::env::var_os("NO_COLOR");
    let mut cfg = Config::load(path)?.with_no_color(no_color.as_deref());
    let keys = cfg
        .keymap()
        .with_context(|| format!("invalid [keys] in {}", path.display()));
    let warn = |warnings: &[String]| {
        for w in warnings {
            eprintln!("teer: {w} (in {})", path.display());
        }
    };
    if matches!(args.command, Some(Command::Setup)) {
        // Keys that don't load don't keep setup from running.
        let keymap = match keys {
            Ok((keymap, warnings)) => {
                warn(&warnings);
                keymap
            }
            Err(e) => {
                eprintln!("teer: {e:#}; setup uses the default keys");
                Keymap::default()
            }
        };
        match screens.setup(cfg, path, Opened::Command, keymap).await? {
            None => bail!("teer setup needs a terminal"),
            Some(Ended::Saved(_)) => println!("teer: saved to {}", path.display()),
            Some(Ended::Left | Ended::Quit) => {}
        }
        return Ok(());
    }
    let (keymap, key_warnings) = keys?;
    warn(&key_warnings);
    let start = match (args.command.clone(), args.target.clone()) {
        (Some(_), Some(t)) => bail!(
            "give either a pull request ('{}') or a command, not both",
            sanitize(&t)
        ),
        (Some(Command::Notes { url }), None) => {
            return print_notes(&cwd, url.as_deref(), &keymap);
        }
        (Some(_), None) => unreachable!("handled above"),
        (None, Some(u)) => Start::Pr(pr_url(&cwd, &u)?),
        (None, None) => {
            let repo = git::repo_root(&cwd)?;
            Start::Repo(git::detect(&repo, args.base.as_deref(), || {
                pr_base_ref(&repo)
            })?)
        }
    };
    match &start {
        Start::Repo(Target::Nothing { on }) => {
            println!("{}", nothing_to_review(on));
            return Ok(());
        }
        Start::Pr(_) if args.base.is_some() => {
            bail!("--base can't be combined with a pull request: the pull request decides the base")
        }
        _ => {}
    }
    let needs_agent = !args.no_agent;
    if needs_agent && !args.json && !path.exists() {
        // The first start: setup, then on into the review. Without a
        // terminal (scripts) the agent CLI that is there is used
        // (`discover_agent`), and teer asks next time.
        match screens
            .setup(cfg.clone(), path, Opened::First, keymap.clone())
            .await?
        {
            Some(Ended::Saved(saved)) => cfg = saved.with_no_color(no_color.as_deref()),
            Some(Ended::Quit) => return Ok(()),
            Some(Ended::Left) | None => {}
        }
    }
    if args.session.is_some() && cfg.provider() != Provider::Claude {
        bail!(
            "--session works with Claude Code only (the provider is {})",
            cfg.provider().name()
        );
    }
    cfg.editor()?;
    // Bad model settings fail at start, not when the agent is first asked.
    if needs_agent {
        cfg.prepare_model()?;
    }
    match start {
        Start::Repo(target) => {
            let opts = BuildOptions {
                base: target.base().map(String::from),
                languages: cfg.languages.clone(),
            };
            let mut review = build_review(&cwd, &opts)?;
            if let Target::Branch { head, base } = &target {
                review.branch = Some(BranchNames {
                    head: head.clone(),
                    base: base.clone(),
                });
            }
            store::restore(&mut review);
            run_review(args, review, cfg, keymap, screens).await
        }
        Start::Pr(url) => review_pr(args, cwd, url, cfg, keymap, screens).await,
    }
}

/// `teer notes`: the notes of the repository's last review, or of the pull
/// request at `url`, as Markdown on stdout. `keys` name the key that
/// writes a note.
fn print_notes(cwd: &Path, url: Option<&str>, keys: &Keymap) -> Result<()> {
    let pr = url.map(crate::pr::parse_url).transpose()?;
    let repo = match &pr {
        // A pull request's reviews are kept by the pull request.
        Some(_) => cwd.to_path_buf(),
        None => crate::git::repo_root(cwd)?,
    };
    let Some(review) = store::load_latest(&repo, pr.as_ref()) else {
        match pr {
            Some(p) => anyhow::bail!("no saved review of PR #{0}; run teer {0} first", p.number),
            None => anyhow::bail!("no saved review of this repository; run teer first"),
        }
    };
    let notes = crate::notes::markdown(&review);
    if notes.is_empty() {
        eprintln!(
            "teer: the last review has no notes ({} writes one on the unit on show)",
            keys.label(Action::NoteEdit)
        );
    } else {
        print!("{notes}");
    }
    Ok(())
}

/// Fetch the pull request at `url` into teer's worktree and review it.
async fn review_pr(
    args: Args,
    cwd: PathBuf,
    url: String,
    cfg: Config,
    keymap: Keymap,
    screens: &dyn Screens,
) -> Result<()> {
    // Fetching and checking out block; no TUI is up yet.
    let opts = BuildOptions {
        languages: cfg.languages.clone(),
        ..Default::default()
    };
    let session = {
        let opts = opts.clone();
        tokio::task::spawn_blocking(move || crate::pr::prepare_with(&cwd, &url, &opts)).await??
    };
    // The kept checkout stays for the next run; a throwaway one must go.
    watch_signals(
        session.worktree.repo().to_path_buf(),
        (!session.worktree.is_kept()).then(|| session.worktree.path().to_path_buf()),
    );
    let crate::pr::PrSession {
        review,
        mut worktree,
    } = session;
    let result = run_review(args, review, cfg, keymap, screens).await;
    // The terminal is restored by now; the worktree is released on every path.
    worktree.release();
    exit_if_signalled();
    result
}

/// The signal that asked teer to stop (0: none yet).
static SIGNAL: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// Wakes the TUI loop so it can save the review and leave the terminal cleanly.
pub static SHUTDOWN: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Exit status of a process ended by signal `sig`, by shell convention.
pub fn exit_code_for_signal(sig: i32) -> i32 {
    128 + sig
}

/// A signal (ctrl+c outside the TUI, SIGTERM, SIGHUP) must not leave a
/// throwaway PR worktree (`dir`) behind or the terminal in raw mode. While the
/// TUI is up it is asked to quit through [`SHUTDOWN`], which saves the review
/// and restores the terminal; if that does not happen soon, the terminal is
/// restored here. Either way `dir` is removed and the exit status is 128 +
/// signal. The kept checkout's lock goes with the process.
fn watch_signals(repo: PathBuf, dir: Option<PathBuf>) {
    #[cfg(unix)]
    use tokio::signal::unix::{SignalKind, signal};
    // Registered before this returns, so no signal finds the default action.
    #[cfg(unix)]
    let (Ok(mut term), Ok(mut hup), Ok(mut int)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::hangup()),
        signal(SignalKind::interrupt()),
    ) else {
        return;
    };
    tokio::spawn(async move {
        #[cfg(unix)]
        let sig = tokio::select! {
            _ = int.recv() => 2,
            _ = term.recv() => 15,
            _ = hup.recv() => 1,
        };
        #[cfg(not(unix))]
        let sig = {
            let _ = tokio::signal::ctrl_c().await;
            2
        };
        SIGNAL.store(sig, std::sync::atomic::Ordering::SeqCst);
        if crate::tui::is_active() {
            SHUTDOWN.notify_one();
            // The TUI saves and returns; the main task then exits with our code.
            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
            crate::tui::restore_terminal();
        }
        if let Some(dir) = dir {
            crate::pr::remove_worktree(&repo, &dir);
        }
        std::process::exit(exit_code_for_signal(sig));
    });
}

/// After the review ended: if a signal caused it, exit with its status.
fn exit_if_signalled() {
    let sig = SIGNAL.load(std::sync::atomic::Ordering::SeqCst);
    if sig != 0 {
        std::process::exit(exit_code_for_signal(sig));
    }
}

/// Prepare and show a built review: `--json`, or the TUI.
async fn run_review(
    args: Args,
    mut review: Review,
    mut cfg: Config,
    keymap: Keymap,
    screens: &dyn Screens,
) -> Result<()> {
    let repo = review.repo_root.clone();
    let is_pr = review.pr.is_some();

    let agent = if args.no_agent {
        Err(crate::session::app::NO_AGENT.to_string())
    } else {
        discover_agent(&repo, is_pr, &cfg)
    };
    if let Ok(a) = &agent {
        // Labels and session names follow the agent found.
        cfg.provider = Some(a.provider);
    }

    if args.json {
        match &agent {
            Ok(a) => {
                let s = match &args.session {
                    Some(id) => {
                        let mut s = session_by_id(id, &a.sessions, &repo);
                        if is_pr {
                            // Read the PR's code, not the checkout the session was made in.
                            s.cwd = repo.clone();
                        }
                        s
                    }
                    None => SessionRef::fresh(cfg.provider().name(), repo.clone()),
                };
                review.set_session(Some(s.clone()));
                prepare_all(&mut review, a.adapter.clone(), s, cfg.concurrency).await;
            }
            Err(why) if !args.no_agent => eprintln!("teer: {why}"),
            Err(_) => {}
        }
        // Levels, reasons and what is accepted for you, as the queue would have them.
        review.settle(cfg.auto_accept);
        if let Err(e) = store::save(&review) {
            eprintln!("teer: couldn't save review: {e:#}");
        }
        println!("{}", serde_json::to_string_pretty(&review)?);
        return Ok(());
    }

    if review.files.is_empty() && review.skipped.is_empty() {
        println!("{}", crate::start::nothing_to_show(&review));
        return Ok(());
    }

    // The session asked and handed the notes: --session, else the Claude
    // Code session that wrote these changes, else a fresh agent.
    let mut agent = agent;
    let session_arg = match (&args.session, &mut agent) {
        (Some(id), _) => Some(id.clone()),
        (None, Ok(a)) if a.provider == Provider::Claude && !is_pr => {
            writer_session(&review).map(|found| {
                let id = found.id.clone();
                if !a.sessions.iter().any(|s| s.id == id) {
                    a.sessions.push(found);
                }
                id
            })
        }
        _ => None,
    };
    screens
        .review(crate::start::Launch {
            review,
            agent,
            session_arg,
            cfg,
            keymap,
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, Parser};

    fn parse(args: &[&str]) -> Args {
        Args::try_parse_from(std::iter::once("teer").chain(args.iter().copied())).unwrap()
    }

    #[test]
    fn commands_stay_commands_and_anything_else_is_a_pull_request() {
        assert!(matches!(
            parse(&["notes"]).command,
            Some(Command::Notes { url: None })
        ));
        assert!(matches!(parse(&["setup"]).command, Some(Command::Setup)));
        assert!(matches!(
            parse(&["server", "--detach"]).command,
            Some(Command::Server {
                detach: true,
                print_socket: false
            })
        ));
        assert!(matches!(
            parse(&["server", "--print-socket"]).command,
            Some(Command::Server {
                print_socket: true,
                ..
            })
        ));
        assert!(matches!(
            parse(&["kill-server"]).command,
            Some(Command::KillServer)
        ));
        assert!(parse(&["ls", "--json"]).json);
        assert!(matches!(
            parse(&["notify", "--agent", "claude", "--session", "s1", "--wait", "5"]).command,
            Some(Command::Notify { ref agent, wait: Some(5), .. }) if agent == "claude"
        ));
        assert!(Args::try_parse_from(["teer", "notify", "--agent", "gemini"]).is_err());
        // `pr` is no command: a word that names no pull request.
        assert!(parse(&["pr"]).command.is_none());
        assert!(Args::try_parse_from(["teer", "pr", "list"]).is_err());
        assert!(matches!(
            parse(&["-C", "/x", "notes"]).command,
            Some(Command::Notes { .. })
        ));
        for (input, target) in [
            (vec!["482"], "482"),
            (
                vec!["https://github.com/a/b/pull/7"],
                "https://github.com/a/b/pull/7",
            ),
            (vec!["--no-agent", "482", "--json"], "482"),
        ] {
            let a = parse(&input);
            assert!(a.command.is_none(), "{input:?}");
            assert_eq!(a.target.as_deref(), Some(target), "{input:?}");
        }
        assert!(parse(&["482", "--json"]).json);
        let plain = parse(&[]);
        assert!(plain.target.is_none() && plain.command.is_none());
        // Still there, only hidden.
        assert_eq!(parse(&["--session", "abc"]).session.as_deref(), Some("abc"));
        // Gone with the v1 screens.
        assert!(Args::try_parse_from(["teer", "--swipe"]).is_err());
        assert_eq!(parse(&["--base", "main"]).base.as_deref(), Some("main"));
    }

    #[test]
    fn help_shows_the_v2_flags_and_hides_the_rest() {
        let help = Args::command().render_long_help().to_string();
        for shown in [
            "--base",
            "--no-agent",
            "--json",
            "[URL]",
            "  notes ",
            "  ls ",
            "  status ",
            "  kill-server ",
            "  server ",
            "  lsp ",
            "  mcp ",
            "  useful ",
        ] {
            assert!(help.contains(shown), "{shown} missing:\n{help}");
        }
        for hidden in [
            "--session",
            "  setup ",
            "  help ",
            "  notify ",
            "-C",
            "--version",
            "  pr ",
        ] {
            assert!(!help.contains(hidden), "{hidden} shown:\n{help}");
        }
    }

    #[test]
    fn an_inbox_row_says_what_waits_how_far_it_is_prepared_and_the_fix_rounds() {
        let mut item: Item = serde_json::from_value(serde_json::json!({
            "id": "i", "kind": "agent_work",
            "key": {"by": "change", "repo": "/work/shop", "worktree": "/work/shop", "branch": "feat"},
            "title": "your changes", "repo": "/work/shop", "turn": "yours",
            "counts": {"units": 7, "close": 1, "look": 2, "routine": 0, "accepted": 4,
                "flagged": 0, "described": 3, "skipped": 2},
            "prepared": "levels", "fix_rounds": 0, "updated_at": "2026-12-04T14:58:06Z"
        }))
        .unwrap();
        let row = |item: &Item| ls_row(item);
        let head = "yours   agent work        shop  your changes  ";
        assert_eq!(row(&item), format!("{head}1 close · 2 look · levels only"));
        item.prepared = Prepared::Running;
        assert_eq!(
            row(&item),
            format!("{head}1 close · 2 look · described 3 of 5")
        );
        item.prepared = Prepared::Ready;
        item.fix_rounds = 2;
        assert_eq!(
            row(&item),
            format!("{head}1 close · 2 look · fixed by the agent: 2")
        );
        // Rounds of the loop without a human are counted apart.
        item.fix_rounds = 3;
        item.auto_fix = Some(crate::proto::AutoFix {
            rounds: 1,
            round: 1,
            via: crate::proto::Via::Session,
            text: "1 critical finding".into(),
        });
        assert_eq!(
            row(&item),
            format!("{head}1 close · 2 look · fixed by the agent: 2 · teer's own fix rounds: 1")
        );
        item.fix_rounds = 1;
        assert_eq!(
            row(&item),
            format!("{head}1 close · 2 look · teer's own fix rounds: 1")
        );
        item.turn = Turn::Theirs;
        item.fix_rounds = 0;
        item.auto_fix = None;
        item.problem = Some("teer knows no clone of acme/shop".into());
        item.prepared = Prepared::Levels;
        assert_eq!(
            row(&item),
            "theirs  agent work        shop  your changes  teer knows no clone of acme/shop"
        );
    }

    #[test]
    fn help_takes_a_command() {
        assert!(matches!(
            parse(&["help", "notes"]).command,
            Some(Command::Help { command: Some(ref c) }) if c == "notes"
        ));
    }

    #[test]
    fn the_nothing_message_is_exact() {
        assert_eq!(
            nothing_to_review("main"),
            "Nothing to review: no changes, and you're on main."
        );
    }
}
