use std::collections::HashSet;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::{fs, io, sync};

use arc_swap::ArcSwap;
use mr_config::{Profile, SettingsStore, Utf8Path, Utf8PathBuf};
use mr_engine::{EngineError, LibtorrentEngine};
use mr_net::Downloader;
use nix::sys::statvfs::statvfs;
use nix::time::{ClockId, clock_gettime};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::{JoinHandle, spawn_blocking};
use tokio::time::{Instant, Interval, MissedTickBehavior, interval_at, sleep_until};

use crate::embedded_tracker::EmbeddedTracker;
use crate::resume::{ResumeError, ResumeStore};
use crate::session::{Job, JobResult, Session, fetch_tracker_list};
use crate::view::{Event, SessionView};
use crate::{Log, LogKind, SessionSettings, TorrentId, TorrentParams, filter_file};

/// What the program calls itself to peers and trackers.
#[derive(Clone, Debug)]
pub struct Identity {
    /// The start of the peer ID, such as `-MR0100-`.
    pub fingerprint: String,
    pub user_agent: String,
}

pub struct CoreConfig {
    pub profile: Arc<Profile>,
    pub settings: Arc<SettingsStore>,
    pub log: Arc<Log>,
    pub identity: Identity,
    pub downloader: Downloader,
    pub torrenting_port: Option<u16>,
}

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("cannot open the saved torrents: {0}")]
    Resume(#[from] ResumeError),
    #[error("cannot start the BitTorrent session: {0}")]
    Engine(#[from] EngineError),
}

/// A command answers after the view that shows its effect is published. It returns that answer as a
/// second step for this reason.
type Command = Box<dyn FnOnce(&mut Session) -> Box<dyn FnOnce() + Send> + Send>;

/// Access to the session from any task. Cheap to clone.
#[derive(Clone)]
pub struct CoreHandle {
    commands: mpsc::UnboundedSender<Command>,
    subscriptions: mpsc::UnboundedSender<mpsc::UnboundedSender<Event>>,
    view: Arc<ArcSwap<SessionView>>,
    view_changes: watch::Receiver<()>,
    pub(crate) settings: SessionSettings,
    pub(crate) log: Arc<Log>,
    pub(crate) downloader: Downloader,
    /// URLs that a download is under way for.
    pub(crate) downloading: Arc<Mutex<HashSet<String>>>,
}

impl CoreHandle {
    /// The latest state. It shows the effect of every command that has answered.
    pub fn view(&self) -> Arc<SessionView> {
        self.view.load_full()
    }

    pub fn log(&self) -> &Log {
        &self.log
    }

    pub fn downloader(&self) -> &Downloader {
        &self.downloader
    }

    pub fn settings(&self) -> &SessionSettings {
        &self.settings
    }

    /// Reports each new view. It closes when the session has ended.
    pub fn view_changes(&self) -> watch::Receiver<()> {
        self.view_changes.clone()
    }

    /// Runs `command` on the session. Returns `None` once the session has shut down.
    pub async fn call<T: Send + 'static>(&self, command: impl FnOnce(&mut Session) -> T + Send + 'static) -> Option<T> {
        let (sender, receiver) = oneshot::channel();
        let command: Command = Box::new(move |session| {
            let answer = command(session);
            // The caller may have stopped waiting.
            Box::new(move || drop(sender.send(answer)))
        });
        self.commands.send(command).ok()?;
        receiver.await.ok()
    }

    /// Every event from now on. None is dropped, so the receiver has to keep reading.
    pub fn subscribe(&self) -> mpsc::UnboundedReceiver<Event> {
        let (sender, receiver) = mpsc::unbounded_channel();
        // Without a session the receiver sees the end at once.
        let _ = self.subscriptions.send(sender);
        receiver
    }

    /// Returns once every saved torrent is back, or false if the session ended first.
    pub async fn restored(&self) -> bool {
        let mut events = self.subscribe();
        // The answer shows that the subscription is in place, so the event cannot slip by.
        self.call(|_| ()).await;
        while !self.view().is_restored {
            if events.recv().await.is_none() {
                return false;
            }
        }
        true
    }

    /// Turns the filter on and reads its file again. Returns the number of rules, or `None` without a session.
    pub async fn reload_ip_filter(&self, file: Utf8PathBuf) -> Option<usize> {
        let mut events = self.subscribe();
        self.call(move |session| session.reload_ip_filter(&file)).await?;
        loop {
            if let Event::IpFilterParsed(rules) = events.recv().await? {
                return Some(rules);
            }
        }
    }

    /// Returns once the session has ended.
    pub async fn closed(&self) {
        self.commands.closed().await;
    }
}

/// The running session.
pub struct Core {
    pub handle: CoreHandle,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Core {
    /// Starts the session and begins to restore saved torrents.
    pub async fn start(config: CoreConfig) -> Result<Self, CoreError> {
        let CoreConfig { profile, settings, log, identity, downloader, torrenting_port } = config;
        let settings = SessionSettings::new(settings, profile.directories.downloads.clone());
        if let Some(port) = torrenting_port {
            settings.set_torrenting_port(port);
        }
        let wake = Arc::new(Notify::new());
        let (session, store) = {
            let (settings, log, wake) = (settings.clone(), Arc::clone(&log), Arc::clone(&wake));
            let start = move || -> Result<_, CoreError> {
                let (use_database, limits) = (settings.uses_database(), settings.load_limits());
                let store = ResumeStore::open(Arc::clone(&profile), use_database, limits, Arc::clone(&log))?;
                let store = Arc::new(store);
                let pack = settings.startup_settings(&identity.fingerprint, &identity.user_agent, &log);
                let engine = LibtorrentEngine::new(&pack, settings.session_options())?;
                log.add(LogKind::Info, format!("Peer ID: \"{}\"", identity.fingerprint));
                log.add(LogKind::Info, format!("HTTP User-Agent: \"{}\"", identity.user_agent));
                for (name, state) in settings.switches().describe() {
                    log.add(LogKind::Info, format!("{name}: {state}"));
                }
                let engine: Box<dyn mr_engine::Engine> = Box::new(engine);
                engine.configure_peer_classes(settings.ignores_limits_on_lan(), settings.limits_utp())?;
                engine.set_alert_waker(Box::new(move || wake.notify_one()));
                Ok((Session::new(engine, settings, profile, Arc::clone(&store), log), store))
            };
            spawn_blocking(start).await.map_err(io::Error::from)??
        };

        let (commands, command_receiver) = mpsc::unbounded_channel();
        let (subscriptions, subscription_receiver) = mpsc::unbounded_channel();
        let view = Arc::new(ArcSwap::from_pointee(SessionView::default()));
        let (view_changed, view_changes) = watch::channel(());
        let (stop, stopped) = oneshot::channel();
        let (results, job_results) = mpsc::unbounded_channel();
        let handle = CoreHandle {
            commands,
            subscriptions,
            view: Arc::clone(&view),
            view_changes,
            settings: settings.clone(),
            log: Arc::clone(&log),
            downloader,
            downloading: Arc::default(),
        };
        let questions = Questions::start(results.clone());
        let actor = Actor {
            tracker: EmbeddedTracker::new(Arc::clone(&log)),
            session,
            settings,
            log,
            downloader: handle.downloader.clone(),
            wake,
            commands: command_receiver,
            subscriptions: subscription_receiver,
            subscribers: Vec::new(),
            view,
            view_changed,
            results,
            job_results,
            questions,
            restoring: Some(load_saved(store)),
        };
        let task = tokio::spawn(actor.run(stopped));
        Ok(Self { handle, stop, task })
    }

    /// Saves every torrent, then ends the session. Returns once both are done.
    pub async fn shut_down(self) {
        // The actor may have ended by itself after a panic.
        let _ = self.stop.send(());
        let _ = self.task.await;
    }
}

type Loaded = (TorrentId, Result<TorrentParams, ResumeError>);

/// Reads saved torrents ahead of the session, but not all of them into memory at once.
fn load_saved(store: Arc<ResumeStore>) -> mpsc::Receiver<Loaded> {
    let (sender, receiver) = mpsc::channel(50);
    spawn_blocking(move || {
        for &id in store.torrents() {
            if sender.blocking_send((id, store.load(id))).is_err() {
                break;
            }
        }
    });
    receiver
}

type Question = Box<dyn FnOnce() -> Option<JobResult> + Send>;

/// Asks the engine one question at a time, as upstream does. A question that waits while the engine
/// ends would wait forever, so the worker has to stop before.
struct Questions {
    sender: sync::mpsc::Sender<Question>,
    is_closing: Arc<AtomicBool>,
    worker: JoinHandle<()>,
}

impl Questions {
    fn start(results: mpsc::UnboundedSender<JobResult>) -> Self {
        let (sender, questions) = sync::mpsc::channel::<Question>();
        let is_closing = Arc::new(AtomicBool::new(false));
        let closing = Arc::clone(&is_closing);
        let worker = spawn_blocking(move || {
            for question in questions {
                if closing.load(Ordering::Relaxed) {
                    break;
                }
                // The actor may have ended.
                if let Some(result) = question() {
                    let _ = results.send(result);
                }
            }
        });
        Self { sender, is_closing, worker }
    }

    /// Drops the questions that still wait.
    async fn stop(self) {
        self.is_closing.store(true, Ordering::Relaxed);
        drop(self.sender);
        // A panic in a question has ended the worker already.
        let _ = self.worker.await;
    }
}

const SPACE_INTERVAL: Duration = Duration::from_secs(30);
const TRACKER_LIST_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const SHARE_LIMITS_INTERVAL: Duration = Duration::from_secs(10);
/// Short, because somebody may set the clock.
const SCHEDULE_INTERVAL: Duration = Duration::from_secs(30);
const WAKE_CHECK_INTERVAL: Duration = Duration::from_secs(30);

/// A turn goes through every torrent, so one for each that is restored would take far too long with thousands.
const RESTORE_TURN_INTERVAL: Duration = Duration::from_millis(50);

/// The first tick comes after one period.
fn every(period: Duration) -> Interval {
    let mut interval = interval_at(Instant::now() + period, period);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    interval
}

struct Actor {
    session: Session,
    tracker: EmbeddedTracker,
    settings: SessionSettings,
    log: Arc<Log>,
    downloader: Downloader,
    wake: Arc<Notify>,
    commands: mpsc::UnboundedReceiver<Command>,
    subscriptions: mpsc::UnboundedReceiver<mpsc::UnboundedSender<Event>>,
    subscribers: Vec<mpsc::UnboundedSender<Event>>,
    view: Arc<ArcSwap<SessionView>>,
    view_changed: watch::Sender<()>,
    results: mpsc::UnboundedSender<JobResult>,
    job_results: mpsc::UnboundedReceiver<JobResult>,
    questions: Questions,
    /// `None` once every saved torrent was read.
    restoring: Option<mpsc::Receiver<Loaded>>,
}

impl Actor {
    async fn run(mut self, mut stop: oneshot::Receiver<()>) {
        let minutes = |minutes: Option<u64>| Duration::from_secs(60 * minutes.unwrap_or(60));
        let mut refresh_ms = self.settings.refresh_interval_ms();
        let mut refresh = every(Duration::from_millis(refresh_ms));
        let mut save_minutes = self.settings.save_interval_minutes();
        let mut save = every(minutes(save_minutes));
        let mut measure = every(SPACE_INTERVAL);
        self.session.measure_space();
        self.run_tracker().await;
        let mut tracker_list = every(TRACKER_LIST_INTERVAL);
        let mut has_tracker_list = self.session.has_tracker_list();
        let mut share_limits = every(SHARE_LIMITS_INTERVAL);
        let mut schedule = every(SCHEDULE_INTERVAL);
        let mut wake_check = every(WAKE_CHECK_INTERVAL);
        let mut last_wake_check = time_since_boot();
        let mut last_turn = Instant::now();
        loop {
            tokio::select! {
                // In this order, so that a stop is not kept waiting and events keep theirs.
                biased;
                _ = &mut stop => break,
                Some(subscriber) = self.subscriptions.recv() => {
                    self.subscribers.push(subscriber);
                    continue;
                }
                () = self.wake.notified() => {
                    self.session.drain_alerts();
                }
                Some(result) = self.job_results.recv() => self.session.job_done(result),
                Some(command) = self.commands.recv() => {
                    let answer = command(&mut self.session);
                    self.end_turn();
                    self.run_tracker().await;
                    answer();
                    // The day counts from when the list was switched on.
                    if std::mem::replace(&mut has_tracker_list, self.session.has_tracker_list()) != has_tracker_list {
                        tracker_list.reset();
                    }
                    let period = self.settings.refresh_interval_ms();
                    if period != refresh_ms {
                        refresh_ms = period;
                        refresh = every(Duration::from_millis(period));
                    }
                    let period = self.settings.save_interval_minutes();
                    if period != save_minutes {
                        save_minutes = period;
                        save = every(minutes(period));
                    }
                    continue;
                }
                loaded = next_loaded(&mut self.restoring) => match loaded {
                    Some((id, params)) => self.session.restore(id, params),
                    None => self.restoring = None,
                },
                _ = refresh.tick() => self.session.refresh(),
                _ = save.tick(), if save_minutes.is_some() => self.session.save_changed(),
                _ = measure.tick() => self.session.measure_space(),
                _ = tracker_list.tick() => self.session.update_tracker_list(),
                _ = share_limits.tick() => self.session.check_share_limits(),
                _ = schedule.tick() => self.session.follow_schedule(),
                _ = wake_check.tick() => {
                    let now = time_since_boot();
                    self.session.check_wake(now.saturating_sub(std::mem::replace(&mut last_wake_check, now)));
                }
            }
            if self.restoring.is_none() && !self.view.load().is_restored && !self.session.has_pending_adds() {
                self.session.finish_restoring();
            } else if !self.session.is_restored()
                && self.session.restore_progress() == self.view.load().restore_progress
                && last_turn.elapsed() < RESTORE_TURN_INTERVAL
            {
                // The next percent, the last torrent or the next refresh ends the turn.
                continue;
            }
            self.end_turn();
            last_turn = Instant::now();
        }
        // A stop may come while torrents are restored.
        self.end_turn();
        self.shut_down().await;
    }

    async fn run_tracker(&mut self) {
        if let Some(port) = self.session.take_tracker_request() {
            self.tracker.listen(port).await;
        }
    }

    /// Carries out what the last change to the session left behind.
    fn end_turn(&mut self) {
        self.session.flush();
        if let Some(view) = self.session.take_view() {
            self.view.store(Arc::new(view));
            self.view_changed.send_replace(());
        }
        for event in self.session.events.drain(..) {
            self.subscribers.retain(|subscriber| subscriber.send(event.clone()).is_ok());
        }
        // The start sends events for every torrent at once.
        self.session.events.shrink_to(1024);
        for job in self.session.jobs.drain(..) {
            let results = self.results.clone();
            // The actor may stop before a result arrives.
            match job {
                Job::FindFiles { token, search } => {
                    spawn_blocking(move || drop(results.send(JobResult::FilesFound { token, found: search.run() })));
                }
                Job::DeleteContent { name, location, files } => {
                    let log = Arc::clone(&self.log);
                    let remove = if self.settings.trashes_content() { move_to_trash } else { remove_file };
                    spawn_blocking(move || delete_content(&name, &location, &files, remove, &log));
                }
                Job::MeasureSpace(path) => {
                    spawn_blocking(move || {
                        let bytes = free_space(&path);
                        drop(results.send(JobResult::Space { path, bytes }));
                    });
                }
                Job::Engine(question) => drop(self.questions.sender.send(question)),
                Job::FetchTrackerList { url, file } => {
                    let downloader = self.downloader.clone();
                    tokio::spawn(async move {
                        let answer = fetch_tracker_list(&downloader, &url, file).await;
                        drop(results.send(JobResult::TrackerList(answer)));
                    });
                }
                Job::ReadFilter(path) => {
                    let log = Arc::clone(&self.log);
                    spawn_blocking(move || {
                        let filter = filter_file::read(&path, &log);
                        drop(results.send(JobResult::Filter { path, filter }));
                    });
                }
                Job::DeleteTrackerList(file) => {
                    // As upstream, a file that stays does no harm: nobody reads it while the list is off.
                    spawn_blocking(move || drop(fs::remove_file(file)));
                }
            }
        }
    }

    /// Ported from `SessionImpl::saveResumeData` and the destructor.
    async fn shut_down(mut self) {
        const PATIENCE: Duration = Duration::from_secs(30);
        self.commands.close();
        self.session.begin_shutdown();
        let mut deadline = Instant::now() + PATIENCE;
        while !self.session.is_settled() {
            tokio::select! {
                () = self.wake.notified() => {
                    if self.session.drain_alerts() > 0 {
                        deadline = Instant::now() + PATIENCE;
                    }
                    // A change during shutdown is saved too, before the count is checked again.
                    self.end_turn();
                }
                () = sleep_until(deadline) => {
                    if self.session.is_moving() {
                        // Files on their way are never abandoned.
                        deadline = Instant::now() + PATIENCE;
                        continue;
                    }
                    let count = self.session.outstanding_saves();
                    let text = format!("Aborted saving resume data. Number of outstanding torrents: {count}");
                    self.log.add(LogKind::Critical, text);
                    break;
                }
            }
        }
        self.session.save_statistics();
        self.questions.stop().await;
        let timeout = self.settings.shutdown_timeout_seconds().map(Duration::from_secs);
        let log = Arc::clone(&self.log);
        let engine = self.session.into_engine();
        let end = spawn_blocking(move || {
            // Dropping the proxy waits until trackers know that the torrents stopped.
            drop(engine.abort());
        });
        let finished = match timeout {
            Some(timeout) => tokio::time::timeout(timeout, end).await.is_ok(),
            None => end.await.is_ok(),
        };
        let text = if finished { "BitTorrent session successfully finished." } else { "Session shutdown timed out." };
        log.add(LogKind::Normal, text);
    }
}

/// Never ready once everything was read.
async fn next_loaded(restoring: &mut Option<mpsc::Receiver<Loaded>>) -> Option<Loaded> {
    match restoring {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

/// Ported from `Utils::Fs::freeDiskSpaceOnPath`. -1 if no folder above the path tells.
pub fn free_space(path: &Utf8Path) -> i64 {
    // The folder itself may not exist yet.
    let space = path.ancestors().find_map(|folder| statvfs(folder.as_std_path()).ok());
    let bytes = space.map(|space| u128::from(space.blocks_available()) * u128::from(space.fragment_size()));
    bytes.and_then(|bytes| i64::try_from(bytes).ok()).unwrap_or(-1)
}

fn remove_file(path: &Utf8Path) -> Result<(), String> {
    fs::remove_file(path).map_err(|error| error.to_string())
}

/// The file stays where it is if this fails.
fn move_to_trash(path: &Utf8Path) -> Result<(), String> {
    // A move to another file system has to read the file. Upstream changes the permissions after a
    // failure, but `trash` leaves an empty file in the trash when it cannot read.
    if let Ok(metadata) = path.symlink_metadata()
        && metadata.is_file()
        && metadata.permissions().mode() & 0o400 == 0
    {
        // If this fails, the move says why.
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(metadata.permissions().mode() | 0o600));
    }
    trash::delete(path).map_err(|error| match error {
        trash::Error::FileSystem { source, .. } => source.to_string(),
        error => error.to_string(),
    })
}

/// Removes a torrent's files and the folders this leaves empty.
fn delete_content(
    name: &str,
    location: &Utf8Path,
    files: &[Utf8PathBuf],
    remove: fn(&Utf8Path) -> Result<(), String>,
    log: &Log,
) {
    let mut failure = None;
    for file in files {
        let path = location.join(file);
        if let Err(error) = remove(&path)
            && path.symlink_metadata().is_ok()
        {
            failure.get_or_insert(error);
        }
        let mut folder = file.parent();
        while let Some(path) = folder.filter(|path| !path.as_str().is_empty()) {
            if fs::remove_dir(location.join(path)).is_err() {
                break;
            }
            folder = path.parent();
        }
    }
    match failure {
        None => log.add(LogKind::Normal, format!("Torrent content removed. Torrent: \"{name}\"")),
        Some(error) => {
            let text = format!("Failed to remove torrent content. Torrent: \"{name}\". Error: \"{error}\"");
            log.add(LogKind::Warning, text);
        }
    }
}

/// Goes on while the computer sleeps, unlike `Instant`.
fn time_since_boot() -> Duration {
    clock_gettime(ClockId::CLOCK_BOOTTIME).map_or(Duration::ZERO, Duration::from)
}
