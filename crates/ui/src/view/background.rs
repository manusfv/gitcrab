//! Work a tab does on its own: fetching the repository on screen and testing
//! that its file watcher still reports changes. One timer drives both.
use super::*;
use gitcrab_core::git::FailureKind;
use gitcrab_core::service::{Failure, Reply};
use std::time::{Duration, Instant};

/// How often a tab checks whether a fetch or a watcher probe is due.
const TICK: Duration = Duration::from_secs(15);

/// Automatic fetch state for one tab.
#[derive(Default)]
pub(super) struct AutoFetch {
    /// When the latest Fetch, Pull or Push started, automatic or not.
    pub(super) last: Option<Instant>,
    /// An automatic fetch failed. Cleared when a fetch or pull the user
    /// starts succeeds, so a broken credential does not prompt every minute.
    pub(super) paused: bool,
    running: bool,
}

impl GitCrab {
    /// Starts the timer for this tab. It ends when the tab closes.
    pub(super) fn start_background_timer(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |view, cx| loop {
            cx.background_executor().timer(TICK).await;
            if view
                .update_in(cx, |v, w, cx| v.background_tick(w, cx))
                .is_err()
            {
                break;
            }
        })
        .detach();
    }

    fn background_tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        self.check_watch_probe(cx);
        self.auto_fetch(window, cx);
    }

    /// Stops a watcher whose probe went unreported, so the focus and
    /// visibility refreshes take over, or sends the next probe when due.
    fn check_watch_probe(&mut self, cx: &mut Context<Self>) {
        let Some(probe) = self.watch_probe.clone().filter(|_| self.watcher.is_some()) else {
            return;
        };
        if probe.timed_out() {
            self.watcher = None;
            self.watch_probe = None;
            self.watch_warning = Some(
                "Live refresh stopped: file changes are not being reported. GitCrab refreshes when its window is shown or gets focus, or press F5. It restarts with the next refresh."
                    .into(),
            );
            cx.notify();
        } else if probe.due() {
            cx.background_executor()
                .spawn(async move { probe.send() })
                .detach();
        }
    }

    fn auto_fetch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let minutes = crate::preferences::current(cx).auto_fetch_minutes;
        let interval = Duration::from_secs(60 * u64::from(minutes));
        let due = minutes > 0
            && !self.auto_fetch.paused
            && !self.auto_fetch.running
            && self
                .auto_fetch
                .last
                .is_none_or(|last| last.elapsed() >= interval);
        let has_remotes = self
            .state
            .snapshot
            .as_ref()
            .is_some_and(|s| !s.remote.remotes.is_empty());
        if !due
            || !has_remotes
            || self.state.busy
            || self.state.loading()
            || self.pending_run.is_some()
        {
            return;
        }
        let epoch = self.state.epoch;
        let prune = crate::preferences::current(cx).auto_prune;
        let Ok(rx) = self.service.fetch_in_background(epoch, 0, prune) else {
            return;
        };
        self.auto_fetch.running = true;
        self.auto_fetch.last = Some(Instant::now());
        cx.spawn_in(window, async move |view, cx| {
            let response = rx.await;
            let _ = view.update_in(cx, |v, w, cx| {
                v.auto_fetch.running = false;
                if let Ok(response) = response {
                    if v.state.epoch == epoch {
                        v.auto_fetched(response.result, w, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Shows what an automatic fetch changed. Nothing is reported unless
    /// references moved or Git failed; a fetch the user's own write cancelled
    /// is not a failure.
    fn auto_fetched(
        &mut self,
        result: Result<Reply, Failure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(Reply::Done { message, .. }) if !message.ends_with("already up to date") => {
                // The watcher normally reports the new references too. This
                // refresh covers a watcher that missed them.
                if self.active && !self.state.busy && window.is_visible() {
                    let plan = self.state.watcher_refresh(true);
                    self.apply_refresh(plan, window, cx);
                } else {
                    self.external_dirty = true;
                }
            }
            Err(failure) if failure.kind == FailureKind::GitFailure => {
                self.auto_fetch.paused = true;
                self.activity.push_front(OperationRecord {
                    at: Instant::now(),
                    action: "Automatic fetch".into(),
                    target: Some("all remotes".into()),
                    failure: Some(failure.kind),
                    details: format!("Paused until you fetch or pull. {}", failure.message),
                });
                self.activity.truncate(ACTIVITY_LIMIT);
                // The status bar shows the newest Activity entry when no
                // other notice is up.
                if !self.state.busy {
                    self.state.dismiss_notice();
                }
                cx.notify();
            }
            _ => {}
        }
    }
}
