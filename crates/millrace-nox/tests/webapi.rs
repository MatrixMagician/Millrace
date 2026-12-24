//! Replays the scenarios of `tests/parity/scenarios/api` and compares the answers with those that
//! `cargo xtask record-api` got from upstream.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, ensure};
use mr_engine::{AddParams, DiskIo, TorrentEvent, TorrentKey};
use mr_parity::{Place, Ports, Scenario, Seeder, Site, World, differences, replay};
use mr_swarm::{LIMITS, Peer, fixtures, free_port};
use serde_json::Value;
use tempfile::TempDir;

fn parity() -> Result<PathBuf> {
    // Without the dots, because the program puts the path into its answers.
    Ok(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/parity").canonicalize()?)
}

struct Rig {
    root: TempDir,
    ports: Ports,
    program: Option<Child>,
    seeder: Option<Peer>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        if let Some(program) = &mut self.program {
            let _ = program.kill();
            let _ = program.wait();
        }
    }
}

impl Rig {
    fn start_program(&mut self) -> Result<()> {
        let program = Command::new(env!("CARGO_BIN_EXE_millrace-nox"))
            .arg(format!("--profile={}", self.root.path().display()))
            .arg(format!("--webui-port={}", self.ports.web))
            .arg("--confirm-legal-notice")
            // Some scenarios switch on services that would ask servers on the internet. Nobody listens here.
            .env("MILLRACE_TEST_SITE", "http://127.0.0.1:1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn()?;
        self.program = Some(program);
        Ok(())
    }

    fn log(&self) -> String {
        fs::read_to_string(self.root.path().join("millrace/data/logs/millrace.log")).unwrap_or_default()
    }
}

impl Place for Rig {
    fn restart(&mut self) -> Result<()> {
        let program = self.program.as_mut().context("no program runs")?;
        let deadline = Instant::now() + Duration::from_secs(30);
        while program.try_wait()?.is_none() {
            ensure!(Instant::now() < deadline, "the program does not end");
            sleep(Duration::from_millis(20));
        }
        self.start_program()
    }

    fn start_seeder(&mut self, seeder: &Seeder) -> Result<()> {
        let torrent = fs::read(parity()?.join("fixtures/torrents").join(&seeder.torrent).with_extension("torrent"))?;
        let mut peer = Peer::start_on(DiskIo::Default, self.ports.seeder)?;
        let key = TorrentKey::new(1).context("keys start at 1")?;
        let content = self.root.path().join("content");
        let handle = peer.add(AddParams::from_torrent(&torrent, LIMITS)?, key, &content)?;
        handle.map_err(|failure| anyhow!("{failure:?}"))?.set_upload_limit(seeder.rate)?;
        peer.wait_for_event("complete content", key, |event| matches!(event, TorrentEvent::Finished).then_some(()))?;
        // The torrent stays stopped until the peer has handled the end of its check.
        peer.run_for(Duration::from_millis(500))?;
        self.seeder = Some(peer);
        Ok(())
    }
}

/// Takes out what `known-differences.json` explains. An entry that no longer applies is a difference too.
fn unexpected(name: &str, differences: Vec<String>) -> Result<Vec<String>> {
    let known: Value = serde_json::from_str(&fs::read_to_string(parity()?.join("known-differences.json"))?)?;
    let version = mr_engine::versions().libtorrent;
    let applies = known[name]["libtorrent"].as_str().is_none_or(|only| version.starts_with(only));
    let places = known[name]["where"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let places: Vec<&str> = places.filter(|_| applies).collect();
    let is_at =
        |difference: &str, place: &str| difference.strip_prefix(place).is_some_and(|rest| rest.starts_with(' '));
    let stale = places.iter().filter(|place| !differences.iter().any(|difference| is_at(difference, place)));
    let stale: Vec<String> = stale.map(|place| format!("{place} is known to differ, but it does not")).collect();
    let is_known = |difference: &String| places.iter().any(|place| is_at(difference, place));
    Ok(differences.into_iter().filter(|difference| !is_known(difference)).chain(stale).collect())
}

/// Upstream's defaults follow the version of libtorrent, and the recordings were made with 2.0.
fn use_newer_defaults(recorded: &mut Value) {
    match recorded {
        Value::Object(object) => {
            for (key, old, new) in [("disk_queue_size", 1_048_576, 104_857_600), ("request_queue_size", 500, 1500)] {
                if let Some(value) = object.get_mut(key).filter(|value| **value == old) {
                    *value = new.into();
                }
            }
            object.values_mut().for_each(use_newer_defaults);
        }
        Value::Array(values) => values.iter_mut().for_each(use_newer_defaults),
        _ => {}
    }
}

fn check(name: &str) -> Result<()> {
    let mut run = replay_once(name)?;
    if run.scenario.seeder.is_some() && is_plaintext_fallback(&run.differences) {
        run = replay_once(name)?;
    }
    let Run { scenario, differences, log } = run;
    ensure!(
        differences.is_empty(),
        "{}\n{} differences from upstream:\n  {}\n\nThe log of the program:\n{log}",
        scenario.about,
        differences.len(),
        differences.join("\n  "),
    );
    Ok(())
}

/// In libtorrent 2.0.11 about one encrypted handshake in 256 fails, and the peer comes back without
/// encryption. `compute_secret` in its `pe_crypto.cpp` does not pad a secret that starts with a zero.
fn is_plaintext_fallback(differences: &[String]) -> bool {
    let is_flag = |difference: &String| difference.contains("/flags is ") || difference.contains("/flags_desc is ");
    !differences.is_empty() && differences.iter().all(is_flag)
}

struct Run {
    scenario: Scenario,
    differences: Vec<String>,
    log: String,
}

fn replay_once(name: &str) -> Result<Run> {
    let scenario = Scenario::load(&parity()?.join("scenarios/api").join(name).with_extension("json"))?;
    let recorded = parity()?.join("recorded/api").join(name).with_extension("json");
    let mut recorded: Value = serde_json::from_str(&fs::read_to_string(recorded)?)?;
    if !mr_engine::versions().libtorrent.starts_with("2.0.") {
        use_newer_defaults(&mut recorded);
    }

    let world = World::bind(0, &parity()?.join("fixtures"))?;
    let ports = Ports {
        web: free_port()?,
        torrents: free_port()?,
        ssl_torrents: free_port()?,
        seeder: free_port()?,
        world: world.port()?,
    };
    world.serve();
    let root = tempfile::tempdir()?;
    let profile = root.path().canonicalize()?;
    for fixture in fixtures() {
        fixture.create(&profile.join("content"), "http://127.0.0.1:9/announce", None)?;
    }
    let site = Site { application: "millrace", profile: profile.clone(), fixtures: parity()?.join("fixtures"), ports };
    fs::create_dir_all(profile.join("millrace/config"))?;
    fs::write(profile.join("millrace/config/millrace.conf"), mr_parity::settings(&scenario, &site)?)?;
    for (suffix, fixture) in &scenario.named_settings {
        fs::copy(site.fixtures.join(fixture), profile.join(format!("millrace/config/millrace{suffix}.conf")))?;
    }

    let mut rig = Rig { root, ports, program: None, seeder: None };
    rig.start_program()?;
    let transcript = replay(&scenario, &site, &mut rig).to_json();
    let differences = unexpected(name, differences(&recorded, &transcript))?;
    Ok(Run { scenario, differences, log: rig.log() })
}

/// One test for every scenario.
macro_rules! scenarios {
    ($($test:ident: $name:literal,)*) => {
        $(
            #[test]
            fn $test() -> Result<()> {
                check($name)
            }
        )*

        const TESTED: &[&str] = &[$($name),*];
    };
}

scenarios! {
    app_cookies: "app-cookies",
    app_directory: "app-directory",
    app_free_space: "app-free-space",
    app_info: "app-info",
    app_network: "app-network",
    app_shutdown: "app-shutdown",
    auth_api_key: "auth-api-key",
    auth_api_key_settings: "auth-api-key-settings",
    auth_ban: "auth-ban",
    auth_ban_count: "auth-ban-count",
    auth_basic: "auth-basic",
    auth_bypass_local: "auth-bypass-local",
    auth_bypass_other_subnet: "auth-bypass-other-subnet",
    auth_bypass_subnet: "auth-bypass-subnet",
    auth_cookie_attributes: "auth-cookie-attributes",
    auth_cookie_header: "auth-cookie-header",
    auth_cookie_refresh: "auth-cookie-refresh",
    auth_login: "auth-login",
    auth_no_ban: "auth-no-ban",
    auth_session_limit: "auth-session-limit",
    auth_session_timeout: "auth-session-timeout",
    auth_session_timeout_off: "auth-session-timeout-off",
    auth_session_unlimited: "auth-session-unlimited",
    clientdata: "clientdata",
    log_main: "log-main",
    log_peers: "log-peers",
    peers_add: "peers-add",
    peers_complete: "peers-complete",
    peers_download: "peers-download",
    peers_gone: "peers-gone",
    peers_magnet: "peers-magnet",
    prefs_advanced: "prefs-advanced",
    prefs_behaviour: "prefs-behaviour",
    prefs_bittorrent: "prefs-bittorrent",
    prefs_connection: "prefs-connection",
    prefs_credentials: "prefs-credentials",
    prefs_downloads: "prefs-downloads",
    prefs_libtorrent: "prefs-libtorrent",
    prefs_mail_programs: "prefs-mail-programs",
    prefs_ports: "prefs-ports",
    prefs_proxy: "prefs-proxy",
    prefs_requests: "prefs-requests",
    prefs_restart: "prefs-restart",
    prefs_rss: "prefs-rss",
    prefs_share_limits: "prefs-share-limits",
    prefs_speed: "prefs-speed",
    prefs_tracker_list: "prefs-tracker-list",
    prefs_watched_folders: "prefs-watched-folders",
    prefs_web: "prefs-web",
    prefs_web_switches: "prefs-web-switches",
    proxy_bypass_local: "proxy-bypass-local",
    proxy_client_address: "proxy-client-address",
    proxy_headers: "proxy-headers",
    proxy_headers_ignored: "proxy-headers-ignored",
    proxy_headers_unprotected: "proxy-headers-unprotected",
    proxy_untrusted: "proxy-untrusted",
    rss_auto_download: "rss-auto-download",
    rss_damaged: "rss-damaged",
    rss_dates: "rss-dates",
    rss_episodes: "rss-episodes",
    rss_feeds: "rss-feeds",
    rss_items: "rss-items",
    rss_matching: "rss-matching",
    rss_names: "rss-names",
    rss_old_feeds: "rss-old-feeds",
    rss_old_rules: "rss-old-rules",
    rss_rules: "rss-rules",
    rss_settings: "rss-settings",
    search_download: "search-download",
    search_downloader: "search-downloader",
    search_errors: "search-errors",
    search_install_url: "search-install-url",
    search_jobs: "search-jobs",
    search_plugins: "search-plugins",
    search_proxy: "search-proxy",
    search_proxy_defaults: "search-proxy-defaults",
    search_python: "search-python",
    search_requests: "search-requests",
    search_results: "search-results",
    search_stop: "search-stop",
    search_store: "search-store",
    search_update: "search-update",
    search_update_failed: "search-update-failed",
    sync_categories_tags: "sync-categories-tags",
    sync_sessions: "sync-sessions",
    sync_states: "sync-states",
    sync_torrents: "sync-torrents",
    torrents_add_addresses: "torrents-add-addresses",
    torrentcreator: "torrentcreator",
    torrentcreator_limits: "torrentcreator-limits",
    torrentcreator_off: "torrentcreator-off",
    torrents_add_conditions: "torrents-add-conditions",
    torrents_add_duplicate: "torrents-add-duplicate",
    torrents_add_files: "torrents-add-files",
    torrents_add_layout: "torrents-add-layout",
    torrents_add_links: "torrents-add-links",
    torrents_add_options: "torrents-add-options",
    torrents_add_priorities: "torrents-add-priorities",
    torrents_categories: "torrents-categories",
    torrents_category_paths: "torrents-category-paths",
    torrents_delete: "torrents-delete",
    torrents_details_hybrid_multi_padded: "torrents-details-hybrid-multi-padded",
    torrents_details_magnet: "torrents-details-magnet",
    torrents_details_private: "torrents-details-private",
    torrents_details_v1: "torrents-details-v1",
    torrents_details_v2: "torrents-details-v2",
    torrents_details_web_seed_multi: "torrents-details-web-seed-multi",
    torrents_download_file: "torrents-download-file",
    torrents_export_restart: "torrents-export-restart",
    torrents_file_priority: "torrents-file-priority",
    torrents_file_priority_mixed: "torrents-file-priority-mixed",
    torrents_info_filter: "torrents-info-filter",
    torrents_info_sort: "torrents-info-sort",
    torrents_limits: "torrents-limits",
    torrents_metadata: "torrents-metadata",
    torrents_metadata_address: "torrents-metadata-address",
    torrents_metadata_peer: "torrents-metadata-peer",
    torrents_missing_parameters: "torrents-missing-parameters",
    torrents_paths: "torrents-paths",
    torrents_queue: "torrents-queue",
    torrents_queue_off: "torrents-queue-off",
    torrents_rename: "torrents-rename",
    torrents_share_limits: "torrents-share-limits",
    torrents_ssl: "torrents-ssl",
    torrents_start_stop: "torrents-start-stop",
    torrents_switches: "torrents-switches",
    torrents_tags: "torrents-tags",
    torrents_unknown: "torrents-unknown",
    torrents_web_seeds: "torrents-web-seeds",
    torrents_wrong_method: "torrents-wrong-method",
    tracker_embedded: "tracker-embedded",
    trackers_answers: "trackers-answers",
    trackers_edit: "trackers-edit",
    trackers_missing: "trackers-missing",
    trackers_refuses: "trackers-refuses",
    trackers_unreachable: "trackers-unreachable",
    trackers_warns: "trackers-warns",
    transfer_ban: "transfer-ban",
    transfer_limits: "transfer-limits",
    transfer_pause: "transfer-pause",
    web_clickjacking: "web-clickjacking",
    web_cross_site: "web-cross-site",
    web_cross_site_allowed: "web-cross-site-allowed",
    web_custom_headers: "web-custom-headers",
    web_gzip: "web-gzip",
    web_host: "web-host",
    web_host_list: "web-host-list",
    web_host_unchecked: "web-host-unchecked",
    web_https_failed: "web-https-failed",
    web_language: "web-language",
    web_own_pages: "web-own-pages",
    web_pages_private: "web-pages-private",
    web_pages_public: "web-pages-public",
    web_parameters: "web-parameters",
    web_path_traversal: "web-path-traversal",
    web_requests: "web-requests",
}

#[test]
fn every_scenario_has_a_test_and_a_recording() -> Result<()> {
    let names = |kind: &str| -> Result<BTreeSet<String>> {
        let entries = fs::read_dir(parity()?.join(kind).join("api"))?;
        entries.map(|entry| Ok(entry?.file_name().to_string_lossy().trim_end_matches(".json").to_owned())).collect()
    };
    let tested: BTreeSet<_> = TESTED.iter().map(|name| (*name).to_owned()).collect();
    assert_eq!(names("scenarios")?, tested);
    assert_eq!(names("recorded")?, tested);
    Ok(())
}
