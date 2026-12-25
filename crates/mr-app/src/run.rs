use std::io::{self, BufRead, IsTerminal, stdin, stdout};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use mr_config::{APP_NAME, Profile, ProfileOptions, SettingsStore, Utf8PathBuf};
use mr_core::{AddOptions, Addition, Core, CoreConfig, CoreHandle, Identity, Log, LogKind, WatchedFolders};
use mr_i18n::{renamed, tr};
use mr_net::{Downloader, Services, Sites};
use mr_plugins::Plugins;
use mr_rss::Rss;
use mr_search::{SearchJobs, SearchPlugins, TabStore};
use mr_webapi::Preferences;
use nix::sys::resource::{Resource, getrlimit, setrlimit};
use tokio::net::UnixListener;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

use crate::file_log::LogFile;
use crate::import::{check_finished, import};
use crate::instance::{self, Acquired, Instance};
use crate::options::{AddRequest, Options, usage};
use crate::upgrade::upgrade;
use crate::{UPSTREAM_VERSION, VERSION, events, programs, web};

/// The environment variable with a server that stands in for all that the network services ask.
const TEST_SITE: &str = "MILLRACE_TEST_SITE";
const SAVE_SETTINGS_EVERY: Duration = Duration::from_secs(5);

/// What a graphical interface gets of the running program.
pub struct Running {
    pub core: CoreHandle,
    pub settings: Arc<SettingsStore>,
    pub services: Arc<Services>,
    pub search_plugins: Arc<SearchPlugins>,
    /// The searches of the window.
    pub search_tabs: Arc<TabStore>,
    pub log: Arc<Log>,
    pub rss: Rss,
    pub preferences: Preferences,
    /// Those in Lua.
    pub plugins: Plugins,
    /// The cache folder of the profile.
    pub cache: Utf8PathBuf,
    /// Torrents from the command line and from other instances.
    pub additions: mpsc::UnboundedReceiver<Addition>,
    /// For work that the main thread cannot do itself.
    pub runtime: tokio::runtime::Handle,
    pub shows_splash: bool,
    /// Ends the program in an orderly way.
    pub quit: mpsc::UnboundedSender<()>,
}

/// A graphical interface. Its functions run on the main thread, which GTK needs.
pub trait Interface {
    /// Connects to the display. Called once, before the others.
    fn open(&self) -> Result<()>;
    /// Shows a text and returns once the user has closed it.
    fn show_notice(&self, title: &str, text: &str);
    /// Shows the report of a crash and returns once the user has closed it.
    fn show_crash(&self, signal: &str, trace: &str);
    /// Returns once the session has ended. The channel closes early if the session cannot start.
    fn run(&self, running: Receiver<Running>);
    /// Called last, once everything is on disk.
    fn finish(&self, runtime: &tokio::runtime::Runtime);
}

/// Runs the program, without a graphical interface if there is none.
pub fn run(program: &str, interface: Option<&dyn Interface>) -> ExitCode {
    let arguments = std::env::args_os().skip(1).map(|argument| argument.to_string_lossy().into_owned());
    #[cfg(feature = "stacktrace")]
    let arguments = {
        let arguments: Vec<_> = arguments.collect();
        if let Some(code) = crate::crash::finish_report(&arguments, interface) {
            return code;
        }
        crate::crash::watch();
        arguments.into_iter()
    };
    let options = match Options::parse(arguments, |name| std::env::var(name).ok(), interface.is_some()) {
        Ok(options) => options,
        Err(error) => {
            eprintln!(
                "Bad command line: \n{}\nRun application with -h option to read about command line parameters.",
                error.0
            );
            return ExitCode::FAILURE;
        }
    };
    if options.help {
        println!("{}", usage(program, interface.is_some()));
        return ExitCode::SUCCESS;
    }
    if options.version {
        println!("{program} v{VERSION} (qBittorrent v{UPSTREAM_VERSION})");
        return ExitCode::SUCCESS;
    }
    match start(program, &options, interface) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{program} has encountered an unrecoverable error.\n{error:#}");
            ExitCode::FAILURE
        }
    }
}

pub fn open_profile(options: &Options) -> io::Result<Profile> {
    let options = ProfileOptions {
        root: options.profile.clone(),
        configuration: options.configuration.clone(),
        relative_paths: options.relative_fastresume,
    };
    Profile::open(APP_NAME, &options)
}

fn start(program: &str, options: &Options, interface: Option<&dyn Interface>) -> Result<()> {
    let profile = open_profile(options).context("cannot open the profile")?;
    let mut instance = match Instance::acquire(&profile.directories.config).context("cannot lock the profile")? {
        Acquired::First(instance) => instance,
        Acquired::AnotherRuns => {
            anyhow::ensure!(
                options.import_profile.is_none(),
                "cannot import into a profile while {program} runs on it"
            );
            anyhow::ensure!(!options.daemon, "You cannot use -d (or --daemon): {program} is already running.");
            if interface.is_none() && std::env::args_os().len() == 1 {
                println!("Another {program} instance is already running.");
            }
            return instance::send(&profile.directories.config, &options.add)
                .context("cannot reach the running instance");
        }
    };

    if let Some(source) = &options.import_profile {
        let torrents = import(source, &profile).context("cannot import the profile")?;
        println!("Imported {torrents} torrents into {}", profile.directories.config);
        return Ok(());
    }
    check_finished(&profile)?;
    if let Some(interface) = interface {
        interface.open().context("cannot open the graphical interface")?;
    }

    let settings = Arc::new(SettingsStore::open(profile.settings_path()).context("cannot read the settings")?);
    let notes = upgrade(&settings, &profile.directories.config);
    if let Some(port) = options.webui_port {
        settings.set("WebUI/Port", &port);
    }
    mr_i18n::init(&settings.get(mr_i18n::LOCALE, String::new()));
    legal_notice(options, &settings, interface);
    settings.save().context("cannot save the settings")?;

    if options.daemon {
        // Before the first thread starts, because only the calling thread survives this.
        nix::unistd::daemon(true, false).context("cannot run in the background")?;
    }
    raise_file_limit();
    let runtime =
        tokio::runtime::Builder::new_multi_thread().enable_all().build().context("cannot start the runtime")?;
    let (ready, running) = std::sync::mpsc::channel();
    let ready = interface.is_some().then_some(ready);
    let session = || {
        runtime.block_on(async {
            let listener = instance.listen();
            serve(options, profile, settings, notes, listener, ready).await
        })
    };
    let outcome = match interface {
        None => session(),
        Some(interface) => std::thread::scope(|scope| {
            let session = scope.spawn(session);
            interface.run(running);
            session.join().unwrap_or_else(|_| Err(anyhow::anyhow!("the session ended unexpectedly")))
        }),
    };
    if let Some(interface) = interface {
        interface.finish(&runtime);
    }
    // The lock goes last, after everything is on disk.
    drop(runtime);
    drop(instance);
    outcome
}

fn legal_notice(options: &Options, settings: &SettingsStore, interface: Option<&dyn Interface>) {
    const KEY: &str = "LegalNotice/Accepted";
    if options.confirm_legal_notice {
        settings.set(KEY, &true);
    }
    if settings.get(KEY, false) {
        return;
    }
    let title = tr("LegalNotice", "Legal Notice");
    let notice = renamed(tr(
        "LegalNotice",
        "qBittorrent is a file sharing program. When you run a torrent, its data will be made available to others by means of upload. Any content you share is your sole responsibility.",
    ));
    let end = tr("LegalNotice", "No further notices will be issued.");
    if let Some(interface) = interface {
        interface.show_notice(&title, &format!("{notice}\n\n{end}"));
        settings.set(KEY, &true);
        return;
    }
    // In the background nobody can answer, so the notice comes again on the next start.
    if !options.daemon && stdin().is_terminal() && stdout().is_terminal() {
        let wait = tr("LegalNotice", "Press 'Enter' key to continue...");
        println!("\n*** {title} ***\n{notice}\n\n{end}\n\n{wait}");
        let _ = stdin().lock().read_line(&mut String::new());
        settings.set(KEY, &true);
    } else {
        let hint = tr(
            "LegalNotice",
            "If you have read the legal notice, you can use command line option `--confirm-legal-notice` to suppress this message.",
        );
        println!("\n*** {title} ***\n{notice}\n\n{hint}");
    }
}

/// Each peer and each open file takes a descriptor. A lower limit still works.
fn raise_file_limit() {
    if let Ok((_, most)) = getrlimit(Resource::RLIMIT_NOFILE) {
        let _ = setrlimit(Resource::RLIMIT_NOFILE, most, most);
    }
}

async fn serve(
    options: &Options,
    profile: Profile,
    settings: Arc<SettingsStore>,
    notes: Vec<(LogKind, String)>,
    listener: io::Result<UnixListener>,
    ready: Option<Sender<Running>>,
) -> Result<()> {
    let launch_time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs());
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let profile = Arc::new(profile);
    let log_file = Arc::new(LogFile::new(Arc::clone(&settings), &profile));
    let listener_file = Arc::clone(&log_file);
    let log = Arc::new(Log::with_listener(move |message| listener_file.write(message)));
    log_file.apply_settings(&log);
    log.add(LogKind::Normal, format!("Millrace v{VERSION} started. Process ID: {}", std::process::id()));
    log.add(LogKind::Info, format!("Using config directory: {}", profile.directories.config));
    for (kind, text) in notes {
        log.add(kind, text);
    }

    let downloader = Downloader::new(Arc::clone(&settings));
    let core = Core::start(CoreConfig {
        profile: Arc::clone(&profile),
        settings: Arc::clone(&settings),
        log: Arc::clone(&log),
        downloader: downloader.clone(),
        identity: identity(),
        torrenting_port: options.torrenting_port,
    })
    .await?;
    let (sender, mut requests) = mpsc::unbounded_channel();
    // Without torrents, a request asks to show the window. Only another instance does that.
    if !options.add.sources.is_empty() {
        // The receiver is still here.
        let _ = sender.send(options.add.clone());
    }
    match listener {
        Ok(listener) => drop(tokio::spawn(receive_requests(listener, sender, Arc::clone(&log)))),
        // Some network and container file systems have no sockets. Everything else works there.
        Err(error) => {
            let text = format!("Cannot listen for other instances, so they cannot add torrents: {error}");
            log.add(LogKind::Warning, text);
        }
    }
    let sites = std::env::var(TEST_SITE).map_or_else(|_| Sites::default(), |server| Sites::at(&server));
    let services = Arc::new(Services::new(
        Arc::clone(&settings),
        downloader.clone(),
        log.reporter(),
        sites,
        profile.directories.data.clone(),
    ));
    let (torrents, own_settings) = (core.handle.clone(), Arc::clone(&settings));
    let (quit, mut quit_requested) = mpsc::unbounded_channel();
    let own_quit = ready.is_none().then(|| quit.clone());
    tokio::spawn(events::follow(torrents, own_settings, Arc::clone(&services), Arc::clone(&log), own_quit));
    let plugin_services = mr_plugins::Services {
        core: core.handle.clone(),
        log: Arc::clone(&log),
        mailer: services.mailer.clone(),
        execute: programs::execute,
    };
    let plugins = Plugins::start(plugin_services, Arc::clone(&profile)).context("cannot start the plugins")?;
    let handle = core.handle.clone();
    let (forward, additions) = mpsc::unbounded_channel();
    let is_graphical = ready.is_some();
    tokio::spawn(async move {
        // Torrents that arrive earlier wait in the channel.
        if handle.restored().await {
            while let Some(request) = requests.recv().await {
                let addition = Addition::from(request);
                if is_graphical {
                    // The interface may be gone already.
                    let _ = forward.send(addition);
                    continue;
                }
                for source in &addition.sources {
                    handle.add_source(source, &addition.options).await;
                }
            }
        }
    });

    let watched_folders = WatchedFolders::load(&profile, &settings, Arc::clone(&log));
    tokio::spawn(watched_folders.clone().watch(core.handle.clone()));

    let rss =
        Rss::start(core.handle.clone(), &profile, Arc::clone(&settings), downloader.clone(), Arc::clone(&log)).await?;
    let data = &profile.directories.data;
    let search_plugins = SearchPlugins::new(Arc::clone(&settings), Arc::clone(&log), downloader.clone(), data);
    let search = SearchJobs::load(Arc::clone(&search_plugins), Arc::clone(&settings), Arc::clone(&log), data);

    let parts = web::Parts {
        core: core.handle.clone(),
        settings: Arc::clone(&settings),
        profile: Arc::clone(&profile),
        log: Arc::clone(&log),
        watched_folders,
        downloader,
        services: Arc::clone(&services),
        rss: rss.clone(),
        log_file,
        search,
        launch_time,
        quit: quit.clone(),
        is_graphical,
    };
    let prepared = web::prepare(parts);
    let web = prepared.web.clone();
    if let Some(ready) = ready {
        let running = Running {
            core: core.handle.clone(),
            settings: Arc::clone(&settings),
            services: Arc::clone(&services),
            search_plugins: Arc::clone(&search_plugins),
            search_tabs: Arc::new(TabStore::new(data, Arc::clone(&log))),
            log: Arc::clone(&log),
            rss: rss.clone(),
            preferences: prepared.web.preferences(),
            plugins: plugins.clone(),
            cache: profile.directories.cache.clone(),
            additions,
            runtime: tokio::runtime::Handle::current(),
            // Upstream has it off by default.
            shows_splash: !options.no_splash && !settings.get("Preferences/General/NoSplashScreen", true),
            quit,
        };
        // The interface may be gone already.
        let _ = ready.send(running);
    }
    let web_start = tokio::spawn(web::start(prepared));

    let mut save_settings = tokio::time::interval(SAVE_SETTINGS_EVERY);
    let outcome = loop {
        tokio::select! {
            _ = terminate.recv() => break Ok(()),
            _ = interrupt.recv() => break Ok(()),
            Some(()) = quit_requested.recv() => break Ok(()),
            () = core.handle.closed() => break Err(anyhow::anyhow!("the BitTorrent session ended unexpectedly")),
            _ = save_settings.tick() => save(&settings, &log).await,
        }
    };
    log.add(LogKind::Normal, "Millrace termination initiated");
    // This has no effect once the WebUI has started.
    web_start.abort();
    // Only that it has ended matters.
    let _ = web_start.await;
    web.stop().await;
    rss.stop().await;
    search_plugins.stop().await;
    plugins.stop().await;
    services.stop();
    core.shut_down().await;
    save(&settings, &log).await;
    log.add(LogKind::Normal, "Millrace is now ready to exit");
    outcome
}

/// `-MR` and four digits, as libtorrent formats a version.
fn identity() -> Identity {
    let mut parts = VERSION.split('.').map(|part| part.parse().unwrap_or(0_u32));
    let mut digit = || parts.next().and_then(|part| char::from_digit(part, 36)).unwrap_or('0').to_ascii_uppercase();
    let (major, minor, patch) = (digit(), digit(), digit());
    Identity { fingerprint: format!("-MR{major}{minor}{patch}0-"), user_agent: format!("Millrace/{VERSION}") }
}

async fn save(settings: &Arc<SettingsStore>, log: &Log) {
    let store = Arc::clone(settings);
    match tokio::task::spawn_blocking(move || store.save()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            let text = format!("An access error occurred while trying to write the configuration file. {error}");
            log.add(LogKind::Critical, text);
        }
        Err(error) => log.add(LogKind::Critical, error.to_string()),
    }
}

async fn receive_requests(listener: UnixListener, requests: mpsc::UnboundedSender<AddRequest>, log: Arc<Log>) {
    loop {
        match instance::receive(&listener).await {
            Ok(request) => {
                if requests.send(request).is_err() {
                    return;
                }
            }
            Err(error) => {
                log.add(LogKind::Warning, format!("Cannot read a request from another instance: {error}"));
                // Some errors, such as too many open files, come back at once.
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

impl From<AddRequest> for Addition {
    fn from(request: AddRequest) -> Self {
        let options = AddOptions {
            save_path: Utf8PathBuf::from(request.save_path),
            stopped: request.stopped,
            seed_mode: request.seed_mode,
            category: request.category,
            sequential: request.sequential,
            first_last_piece_priority: request.first_and_last,
            ..AddOptions::default()
        };
        Self { sources: request.sources, options, skips_dialog: request.skip_dialog }
    }
}
