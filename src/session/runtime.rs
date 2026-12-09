//! Carries out the [`Effect`]s an [`App`] returns that need no screen:
//! agent calls, re-runs, saving, posting, the clipboard. What each finds
//! comes back to the app as an [`AppEvent`] on the runtime's channel. The
//! effects that take over the screen (the editor, the agent CLI, git's
//! commit, the setup screen) are the front end's.

use std::sync::Arc;

use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::app::{App, AppEvent, Effect};
use super::link::Ask;
use crate::agent::AgentAdapter;
use crate::config::Config;
use crate::review::dive::DiveEvent;
use crate::review::model::DiveKind;
use crate::review::{BuildOptions, prepare, store};

/// Carries out effects. Public so tests can drive it with a mock agent.
/// The front end owns it and hands it every effect it doesn't carry out
/// itself.
pub struct Runtime {
    pub adapter: Option<Arc<dyn AgentAdapter>>,
    pub tx: UnboundedSender<AppEvent>,
    pub build: BuildOptions,
    /// The external programs (gh, browser opener, editor).
    pub tools: crate::approve::Tools,
}

impl Runtime {
    /// Setup saved `saved` (`<space>s`): the app takes it (see
    /// [`settings_saved`]), and `gf` and the texts written in the editor
    /// open the editor it names from now on. The status line to show.
    pub fn settings_saved(&mut self, app: &mut App, saved: Config) -> String {
        let mut status = settings_saved(app, saved);
        match app.cfg.editor() {
            Ok(editor) => self.tools.editor = editor,
            Err(e) => status.push_str(&format!(
                " The editor stays {}: {e:#}",
                self.tools.editor.name()
            )),
        }
        status
    }

    /// The agent CLI the notes were handed to ([`Effect::OpenAgent`], run
    /// by the front end) is done, `ran` being how: its exit is the signal
    /// that the changes are in, so the review re-runs now
    /// ([`App::agent_returned`]); one that couldn't start says why. The
    /// front end calls this once the CLI has exited. Returns true to quit.
    pub fn agent_exited(
        &self,
        app: &mut App,
        cli: crate::config::Provider,
        ran: std::io::Result<std::process::ExitStatus>,
    ) -> bool {
        match ran {
            Ok(_) => {
                let mut quit = false;
                for follow in app.agent_returned(cli) {
                    quit |= self.exec(app, follow);
                }
                quit
            }
            Err(e) => {
                app.status = agent_failed(&self.tools, cli, &e);
                false
            }
        }
    }

    /// While the app waits for the changes to sent notes, look at the
    /// working tree when a look is due ([`App::watch_due`]), off the UI
    /// thread; what it saw comes back as [`AppEvent::Tree`].
    pub fn watch(&self, app: &mut App, now: std::time::Instant) {
        let Some(repo) = app.watch_due(now) else {
            return;
        };
        let tx = self.tx.clone();
        tokio::task::spawn_blocking(move || {
            let seen = crate::watch::snapshot(&repo).map_err(|e| format!("{e:#}"));
            let at = std::time::Instant::now();
            let _ = tx.send(AppEvent::Tree { seen, at });
        });
    }

    fn agent(
        &self,
        app: &App,
    ) -> Option<(Arc<dyn AgentAdapter>, crate::review::model::SessionRef)> {
        Some((self.adapter.clone()?, app.review.agent_session.clone()?))
    }

    /// Carry out one effect. Returns true to quit.
    pub fn exec(&self, app: &mut App, effect: Effect) -> bool {
        match effect {
            Effect::Quit => return true,
            Effect::Save => {
                if let Err(e) = save(app) {
                    app.status = format!("Couldn't save the review: {e:#}");
                }
            }
            Effect::SaveCursor => {
                // The review's file is the server's while there is one.
                let saved = match app.link {
                    Some(_) => super::own::save_cursor(&app.review),
                    None => store::save_cursor(&app.review),
                };
                if let Err(e) = saved {
                    app.status = format!("Couldn't save the review: {e:#}");
                }
            }
            Effect::Prepare(ids) => {
                let Some((adapter, session)) = self.agent(app) else {
                    return false;
                };
                let units = app.review.to_prepare(Some(&ids));
                let tx = self.tx.clone();
                let concurrency = app.cfg.concurrency;
                let brief = Arc::new(app.review.brief());
                forward(tx, AppEvent::Prep, |ptx| {
                    prepare::prepare(adapter, session, units, concurrency, brief, ptx)
                });
            }
            Effect::Rerun => {
                app.rerun_begins();
                let tx = self.tx.clone();
                let repo = app.review.repo_root.clone();
                let opts = self.build.clone();
                let pr = app.review.pr.clone();
                tokio::task::spawn_blocking(move || {
                    let r = match pr {
                        // A pull request is fetched again: a pushed fix
                        // shows up (Q14).
                        Some(pr) if pr.repo_dir.is_some() => crate::pr::refresh(&repo, &pr, &opts),
                        pr => crate::review::build_review(&repo, &opts).map(|mut r| {
                            r.pr = pr;
                            r
                        }),
                    };
                    let r = r.map_err(|e| format!("{e:#}"));
                    let _ = tx.send(AppEvent::Rerun(r.map(Box::new)));
                });
            }
            Effect::ListSessions { text, what } => {
                let tx = self.tx.clone();
                let repo = app.review.repo_root.clone();
                tokio::task::spawn_blocking(move || {
                    let dirs = crate::send::Dirs::from_env();
                    let targets = crate::send::list(&dirs, &repo);
                    let pi = crate::send::pi::state(&dirs);
                    let _ = tx.send(AppEvent::Sessions {
                        targets,
                        pi,
                        text,
                        what,
                    });
                });
            }
            Effect::InstallPiExtension => {
                let tx = self.tx.clone();
                tokio::task::spawn_blocking(move || {
                    let result = crate::send::pi::install(&crate::send::Dirs::from_env());
                    let _ = tx.send(AppEvent::PiExtension(result));
                });
            }
            Effect::SendToSession { target, text } => {
                let tx = self.tx.clone();
                tokio::task::spawn_blocking(move || {
                    let result =
                        crate::send::deliver(&crate::send::Dirs::from_env(), &target, &text);
                    let _ = tx.send(AppEvent::Sent {
                        target,
                        text,
                        result,
                    });
                });
            }
            Effect::ApplyHunks { unit_id, hunks } => {
                let tx = self.tx.clone();
                let refuse = |unit_id: String, hunks: Vec<usize>, why: &str| {
                    let _ = tx.send(AppEvent::FixApplied {
                        unit_id,
                        hunks,
                        result: Err(why.into()),
                    });
                };
                // A pull request's hunks become suggestions in the review.
                if app.review.pr.is_some() {
                    refuse(unit_id, hunks, "a pull request's code isn't changed here");
                    return false;
                }
                let Some(proposal) = app
                    .review
                    .unit(&unit_id)
                    .and_then(|u| u.dive.results.get(&DiveKind::Fix))
                    .and_then(|r| r.proposal.clone())
                else {
                    refuse(unit_id, hunks, "there is no proposed change");
                    return false;
                };
                // The server writes the hunks, and says so to every client.
                if app.link.is_some() {
                    let mut files: Vec<_> = (hunks.iter())
                        .filter_map(|&i| proposal.hunks.get(i).map(|h| h.file.clone()))
                        .collect();
                    files.sort();
                    files.dedup();
                    app.ask_server(Ask::Apply {
                        unit: unit_id,
                        hunks,
                        files,
                    });
                    return false;
                }
                let root = app.review.repo_root.clone();
                tokio::task::spawn_blocking(move || {
                    let result = crate::fix::apply::apply(&root, &proposal, &hunks);
                    let _ = tx.send(AppEvent::FixApplied {
                        unit_id,
                        hunks,
                        result,
                    });
                });
            }
            Effect::Dive { unit_id, kind, web } => {
                let tx = self.tx.clone();
                let fail = |u: &crate::review::model::Unit, error: &str| {
                    let _ = tx.send(AppEvent::Dive(DiveEvent::Failed {
                        id: u.id.clone(),
                        fingerprint: u.fingerprint.clone(),
                        kind,
                        error: error.into(),
                    }));
                };
                let Some(unit) = app.review.unit(&unit_id).cloned() else {
                    return false;
                };
                let Some((adapter, session)) = self.agent(app) else {
                    fail(&unit, "no agent available");
                    return false;
                };
                let Some(file) = app
                    .review
                    .files
                    .iter()
                    .find(|f| f.path == unit.file)
                    .cloned()
                else {
                    fail(&unit, "changed file not found");
                    return false;
                };
                // The server's agent proposes: every client gets the change.
                if kind == DiveKind::Fix && app.link.is_some() {
                    app.ask_server(Ask::Propose {
                        unit: unit.id,
                        fingerprint: unit.fingerprint,
                    });
                    return false;
                }
                if kind == DiveKind::Fix {
                    // Hunks are looked up where the agent reads the code.
                    let job =
                        crate::fix::propose::Job::new(&app.review, unit, file, session.cwd.clone());
                    forward(tx, AppEvent::Dive, |dtx| {
                        crate::fix::propose::run(adapter, session, job, dtx)
                    });
                    return false;
                }
                forward(tx, AppEvent::Dive, |dtx| {
                    crate::review::dive::run_dive(adapter, session, unit, file, kind, web, dtx)
                });
            }
            Effect::Ask { index } => {
                let tx = self.tx.clone();
                let Some((adapter, session)) = self.agent(app) else {
                    let _ = tx.send(AppEvent::Answer {
                        index,
                        result: Err("no agent available".into()),
                    });
                    return false;
                };
                // The code is read where the agent reads it: the repository,
                // or the PR's checkout.
                let job = crate::review::ask::Job::new(&app.review, index, session.cwd.clone())
                    .with_web(app.web_allowed());
                let ptx = tx.clone();
                let progress = move |progress| {
                    let _ = ptx.send(AppEvent::Asking { index, progress });
                };
                tokio::spawn(async move {
                    let result = crate::review::ask::answer(adapter, session, job, progress).await;
                    let _ = tx.send(AppEvent::Answer { index, result });
                });
            }
            Effect::PostReview {
                pr,
                verdict,
                body,
                inline,
                flat_body,
            } => {
                let tx = self.tx.clone();
                let tools = self.tools.clone();
                tokio::spawn(async move {
                    let result =
                        crate::approve::post(&tools, &pr, verdict, body, inline, flat_body).await;
                    let _ = tx.send(AppEvent::PrReviewed { verdict, result });
                });
            }
            Effect::Copy { text, what } => {
                let via = crate::clipboard::copy(&text);
                app.status = if app.waiting.is_some() {
                    // Not sent, so copied to be fixed elsewhere. Short: the line
                    // that teer waits, and how to stop, stays in view.
                    let copied = match via {
                        crate::clipboard::Via::Program(_) => "Copied to the clipboard.",
                        crate::clipboard::Via::Terminal => "Sent to the terminal's clipboard.",
                    };
                    format!("{copied} {}", app.waiting_line())
                } else {
                    match via {
                        crate::clipboard::Via::Program(_) => {
                            format!("Copied {what} to the clipboard.")
                        }
                        crate::clipboard::Via::Terminal => {
                            format!("Sent {what} to the terminal's clipboard (OSC 52).")
                        }
                    }
                };
            }
            Effect::DraftCommitMessage(input) => {
                let tx = self.tx.clone();
                let Some((adapter, session)) = self.agent(app) else {
                    let _ = tx.send(AppEvent::CommitDrafted(Err("no agent available".into())));
                    return false;
                };
                tokio::spawn(async move {
                    let r = crate::commit::draft_message(
                        adapter,
                        session,
                        *input,
                        crate::commit::DRAFT_TIMEOUT,
                    )
                    .await;
                    let _ = tx.send(AppEvent::CommitDrafted(r));
                });
            }
            Effect::Summarize => {
                let Some((adapter, session)) = self.agent(app) else {
                    return false;
                };
                let prompt = crate::review::prompts::summary_prompt(&app.review);
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let schema = crate::review::prompts::summary_schema();
                    let r = match adapter.ask_prepare(&session, &prompt, &schema).await {
                        Ok(v) => crate::review::intent::clean_summary(&v)
                            .ok_or_else(|| "the agent wrote no summary".to_string()),
                        Err(e) => Err(format!("{e:#}")),
                    };
                    let _ = tx.send(AppEvent::Summary(r));
                });
            }
            // They need the front end's screen (the terminal, an editor, a
            // window): it carries them out itself.
            Effect::Edit { .. }
            | Effect::EditComment { .. }
            | Effect::Commit { .. }
            | Effect::OpenAgent { .. }
            | Effect::Settings => {}
        }
        false
    }
}

/// Save the review: its file, or with a teer server (which owns that file)
/// the screen's own copy beside it ([`super::own`]).
pub fn save(app: &App) -> anyhow::Result<()> {
    match app.link {
        Some(_) => super::own::save(&app.review),
        None => store::save(&app.review).map(|_| ()),
    }
}

/// Run a job on a task of its own and pass each event it sends on to the
/// app, as `wrap` makes it.
fn forward<E, F>(
    tx: UnboundedSender<AppEvent>,
    wrap: fn(E) -> AppEvent,
    job: impl FnOnce(UnboundedSender<E>) -> F,
) where
    E: Send + 'static,
    F: std::future::Future<Output = ()> + Send + 'static,
{
    let (etx, mut erx) = unbounded_channel();
    let job = tokio::spawn(job(etx));
    tokio::spawn(async move {
        while let Some(ev) = erx.recv().await {
            if tx.send(wrap(ev)).is_err() {
                break;
            }
        }
        let _ = job.await;
    });
}

/// The program that runs agent CLI `cli`.
pub fn agent_program(
    tools: &crate::approve::Tools,
    cli: crate::config::Provider,
) -> &std::ffi::OsStr {
    match cli {
        crate::config::Provider::Codex => &tools.codex,
        _ => &tools.claude,
    }
}

/// The status line when the agent CLI couldn't start.
fn agent_failed(
    tools: &crate::approve::Tools,
    cli: crate::config::Provider,
    e: &std::io::Error,
) -> String {
    format!(
        "Couldn't start {} ({}): {e}",
        cli.title(),
        agent_program(tools, cli).to_string_lossy()
    )
}

/// The settings that made the running agent: changing them takes a new
/// start.
fn agent_settings(c: &Config) -> impl PartialEq + use<> {
    (
        c.provider,
        c.prepare_model.clone(),
        c.prepare_effort.clone(),
    )
}

/// Take the config setup saved: the app reads it, and its keys, from now
/// on. The agent keeps what it was started with until teer starts again,
/// and so do the names the screens give its models. The status line to
/// show.
pub fn settings_saved(app: &mut App, saved: Config) -> String {
    let mut cfg = saved.with_no_color(std::env::var_os("NO_COLOR").as_deref());
    let mut status = "Settings saved.".to_string();
    if agent_settings(&cfg) != agent_settings(&app.cfg) {
        let old = &app.cfg;
        cfg.provider = old.provider;
        cfg.prepare_model = old.prepare_model.clone();
        cfg.prepare_effort = old.prepare_effort.clone();
        status.push_str(" The new agent and models take over when teer starts again.");
    }
    match cfg.keymap() {
        Ok((keys, _)) => app.keys = keys,
        Err(e) => status.push_str(&format!(" The keys stay as they were: {e:#}")),
    }
    app.cfg = cfg;
    status
}

#[cfg(test)]
mod tests {
    fn app(cfg: crate::config::Config) -> super::App {
        let review = crate::review::model::Review {
            id: "t".into(),
            repo_root: Default::default(),
            base: String::new(),
            head: String::new(),
            head_commit: String::new(),
            agent_session: None,
            pr: None,
            intent: Default::default(),
            created_at: chrono::Utc::now(),
            files: Vec::new(),
            units: Vec::new(),
            skipped: Vec::new(),
            graph: Default::default(),
            questions: Vec::new(),
            version: 0,
            history: Default::default(),
            branch: None,
            cursor: None,
            severity: None,
            flow: Default::default(),
        };
        super::App::new(review, cfg, Default::default())
    }

    /// `<space>s` saved: the keys apply at once, the agent's models only
    /// from the next start, and the screens keep naming the ones running.
    #[test]
    fn saved_settings_bring_their_keys_and_keep_the_running_agent() {
        use crate::config::{Config, Provider};
        use crate::keymap::{Action, KeySpec};
        let cfg = Config {
            provider: Some(Provider::Claude),
            prepare_model: Some("haiku".into()),
            ..Config::default()
        };
        let mut app = app(cfg.clone());
        let mut saved = cfg.clone();
        saved
            .keys
            .insert("decide.accept".into(), KeySpec::One("y".into()));
        assert_eq!(
            super::settings_saved(&mut app, saved.clone()),
            "Settings saved."
        );
        assert_eq!(app.keys.label(Action::DecideAccept), "y");

        saved.prepare_model = Some("sonnet".into());
        saved.concurrency = 7;
        let status = super::settings_saved(&mut app, saved.clone());
        assert!(status.contains("when teer starts again"), "{status}");
        assert_eq!(app.cfg.prepare_model.as_deref(), Some("haiku"));
        // What doesn't make the agent applies now.
        assert_eq!(app.cfg.concurrency, 7);

        // Keys that don't load leave the ones there are.
        saved.prepare_model = Some("haiku".into());
        saved
            .keys
            .insert("move.down".into(), KeySpec::One("y".into()));
        let status = super::settings_saved(&mut app, saved);
        assert!(status.contains("The keys stay as they were"), "{status}");
        assert_eq!(app.keys.label(Action::DecideAccept), "y");
    }
}
