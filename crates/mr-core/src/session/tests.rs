//! What the session tells the engine, and what it makes of events that a real engine sends rarely.

use std::time::Duration;

use mr_config::{Value, Variant};
use mr_engine::{
    AddFailure, AddParams, AlertBody, BlockReason, Endpoint, ErrorInfo, SessionEvent, TorrentEvent, TorrentKey,
    TorrentStatus, TrackerEvent, TrackerSpec,
};
use tokio::sync::oneshot::error::TryRecvError;

use super::{Job, JobResult};
use crate::testing::{Rig, magnet_params, take};
use crate::view::Event;
use crate::{AddOptions, CategoryOptions, ContentLayout, LogKind, StopCondition, Tag, TrackerState};

const A: &str = "magnet:?xt=urn:btih:000000000000000000000000000000000000000a&tr=http://a/";
const B: &str = "magnet:?xt=urn:btih:000000000000000000000000000000000000000b&tr=http://a/";

#[test]
fn only_changed_settings_reach_torrents_and_the_filter() {
    let mut rig = Rig::new();
    rig.add(A);
    rig.add(B);
    take(&rig.calls);
    rig.session.apply_settings();
    assert_eq!(take(&rig.calls), ["apply_settings listen=false", "configure_peer_classes false true"]);

    rig.settings.set("BitTorrent/Session/MaxUploadsPerTorrent", &0);
    rig.settings.set("BitTorrent/Session/Port", &1234);
    rig.settings.set("BitTorrent/Session/ReannounceWhenAddressChanged", &true);
    rig.settings.set("State/BannedIPs", &"10.0.0.1".to_owned());
    rig.session.apply_settings();
    let calls = take(&rig.calls);
    let count = |text: &str| calls.iter().filter(|call| call.contains(text)).count();
    assert_eq!(count("set_max_uploads -1"), 2, "{calls:?}");
    assert_eq!(count("set_max_connections"), 0);
    assert_eq!(count("set_ip_filter [10.0.0.1..=10.0.0.1] []"), 1);
    assert_eq!((count("listen=true"), count("force_reannounce None")), (1, 2));
}

#[test]
fn trackers_hear_from_us_after_a_sleep() {
    let mut rig = Rig::new();
    rig.add(A);
    rig.add(B);
    take(&rig.calls);
    let mut announces = |seconds| {
        rig.session.check_wake(Duration::from_secs(seconds));
        take(&rig.calls).iter().filter(|call| call.contains("force_reannounce None")).count()
    };
    assert_eq!((announces(30), announces(100), announces(101)), (0, 0, 2));
}

/// libtorrent crashes when it gets a new size while a proxy takes the peers.
#[test]
fn buffer_sizes_wait_until_no_proxy_takes_the_peers() {
    let mut rig = Rig::new();
    let mut apply = |settings: &[(&str, &str)]| {
        for (key, value) in settings {
            rig.settings.set(key, &(*value).to_owned());
        }
        rig.session.apply_settings();
        let mut calls = take(&rig.calls);
        calls.retain(|call| call.starts_with("apply_settings"));
        calls
    };
    let proxied = [
        ("Network/Proxy/Type", "SOCKS5"),
        ("Network/Proxy/Profiles/BitTorrent", "true"),
        ("BitTorrent/Session/ProxyPeerConnections", "true"),
    ];
    assert_eq!(apply(&proxied), ["apply_settings listen=false without buffer sizes"]);
    let size = ("BitTorrent/Session/SocketReceiveBufferSize", "4096");
    assert_eq!(apply(&[size]), ["apply_settings listen=false without buffer sizes"]);
    let sizes = r#"apply_settings {"recv_socket_buffer_size": Int(4096), "send_socket_buffer_size": Int(0)}"#;
    assert_eq!(apply(&[("Network/Proxy/Type", "None")]), ["apply_settings listen=false without buffer sizes", sizes]);
    assert_eq!(apply(&[]), ["apply_settings listen=false"]);
}

#[test]
fn the_number_of_peers_comes_with_the_state_of_the_tracker() {
    let mut rig = Rig::new();
    let key = rig.add(A);
    let url = "http://a/".to_owned();
    let event = TrackerEvent { url, local: Endpoint::default(), protocol_version: 1, num_peers: 9 };
    rig.event(key, TorrentEvent::TrackerWarning(event.clone()));
    // The engine has not answered the question about the warning yet.
    rig.event(key, TorrentEvent::TrackerReply(event));
    assert_eq!(rig.answer_questions(), 1);
    let status = rig.view().torrents.values().next().unwrap().trackers[0].status.clone();
    assert_eq!((status.state, status.num_peers), (TrackerState::Working, 9));
}

#[test]
fn a_pause_forgets_what_trackers_said() {
    let mut rig = Rig::new();
    let key = rig.add(A);
    let url = "http://a/".to_owned();
    let event = TrackerEvent { url, local: Endpoint::default(), protocol_version: 1, num_peers: 9 };
    rig.event(key, TorrentEvent::TrackerReply(event.clone()));
    // These come before the engine answers, so one more question covers them.
    rig.event(key, TorrentEvent::TrackerAnnounce(event.clone()));
    rig.event(key, TorrentEvent::TrackerWarning(event));
    assert_eq!((rig.answer_questions(), rig.answer_questions(), rig.answer_questions()), (1, 1, 0));
    let tracker = |rig: &mut Rig| rig.view().torrents.values().next().unwrap().trackers[0].status.clone();
    let status = tracker(&mut rig);
    assert_eq!((status.state, status.num_peers), (TrackerState::Working, 9));

    take(&rig.calls);
    rig.session.pause();
    rig.session.pause();
    assert_eq!(tracker(&mut rig).state, TrackerState::NotContacted);
    rig.session.resume();
    assert_eq!(take(&rig.calls), ["pause", "resume"]);
}

#[test]
fn a_new_address_is_shown_and_announced() {
    let mut rig = Rig::new();
    rig.add(A);
    rig.settings.set("BitTorrent/Session/ReannounceWhenAddressChanged", &true);
    take(&rig.calls);
    for (address, announces) in [("1.2.3.4", 0), ("2001:db8::1", 0), ("1.2.3.4", 0), ("1.2.3.5", 1)] {
        rig.alert(AlertBody::Session(SessionEvent::ExternalIp(address.to_owned())));
        assert_eq!(take(&rig.calls).len(), announces, "{address}");
    }
    let status = rig.view().status;
    assert_eq!((status.external_ipv4.as_str(), status.external_ipv6.as_str()), ("1.2.3.5", "2001:db8::1"));
}

#[test]
fn changes_to_trackers_say_which() {
    let mut rig = Rig::new();
    let key = rig.add(A);
    let id = *rig.view().torrents.keys().next().unwrap();
    let spec = |url: &str| TrackerSpec { url: url.to_owned(), tier: 0 };
    rig.session.events.clear();
    rig.session.add_trackers(id, &[spec("http://a/"), spec("http://b/")]);
    rig.session.remove_trackers(id, &["http://a/".to_owned(), "http://none/".to_owned()]);
    rig.session.replace_trackers(id, &[spec("http://a/")]);
    let url = "http://a/".to_owned();
    let event = TrackerEvent { url, local: Endpoint::default(), protocol_version: 1, num_peers: 9 };
    rig.event(key, TorrentEvent::TrackerReply(event));
    rig.answer_questions();
    rig.session.stop(id);
    let events = std::mem::take(&mut rig.session.events).into_iter().map(|event| match event {
        Event::TrackersAdded { added, .. } => format!("added {}", added[0].url),
        Event::TrackersRemoved { urls, .. } => format!("removed {urls:?}"),
        Event::TrackersReset(torrent) => format!("reset to {}", torrent.trackers[0].url),
        Event::TrackerStatusesUpdated { updated, .. } => format!("{:?}", updated[0].status.state),
        Event::TrackerAnswered { url, answer, .. } => format!("{answer:?} from {url}"),
        Event::TorrentStopped(_) => "stopped".to_owned(),
        other => format!("{other:?}"),
    });
    let events: Vec<_> = events.collect();
    let expected = [
        "added http://b/",
        r#"removed ["http://a/"]"#,
        "reset to http://a/",
        "Success from http://a/",
        "Working",
        "NotContacted",
        "stopped",
    ];
    assert_eq!(events, expected);
}

#[test]
fn news_of_the_engine_comes_as_one_event() {
    let mut rig = Rig::new();
    let keys = [rig.add(A), rig.add(B)];
    rig.view();
    rig.session.events.clear();
    let status = |key: &TorrentKey| TorrentStatus { key: key.get(), total_wanted: 5, ..TorrentStatus::default() };
    rig.alert(AlertBody::StatusUpdates(keys.iter().map(status).collect()));
    rig.view();
    let [Event::TorrentsUpdated(torrents)] = &rig.session.events[..] else { panic!("{:?}", rig.session.events) };
    assert_eq!(torrents.iter().map(|torrent| torrent.status.total_wanted).collect::<Vec<_>>(), [5, 5]);
    rig.session.events.clear();
    rig.session.take_view();
    assert!(rig.session.events.is_empty());
}

#[test]
fn a_folder_rename_ends_with_its_last_file() {
    let mut rig = Rig::new();
    let files = tempfile::tempdir().unwrap();
    let fixture = mr_swarm::fixtures().find(|fixture| fixture.name == "v1-multi").unwrap();
    let torrent = fixture.create(files.path(), "http://a/", None).unwrap();
    let params = AddParams::from_torrent(&torrent, mr_swarm::LIMITS).unwrap();
    rig.session.add_torrent(params, &AddOptions::default()).unwrap();
    for (token, search) in rig.searches() {
        rig.session.job_done(JobResult::FilesFound { token, found: search.run() });
    }
    let key = rig.confirm_add().unwrap();
    let torrent = rig.view().torrents.into_values().next().unwrap();
    let count = torrent.files.len();
    for fails in [false, true] {
        let old = if fails { "new" } else { "multi" };
        let new = if fails { "newer" } else { "new" };
        rig.session.events.clear();
        rig.session.rename_folder(torrent.id, old.into(), new.into()).unwrap();
        for (position, file) in torrent.files.iter().enumerate() {
            assert!(rig.session.events.is_empty(), "too early");
            let index = file.engine_index;
            let path = file.path.as_str().replacen("multi", new, 1);
            rig.event(
                key,
                match fails && position == 0 {
                    true => TorrentEvent::FileRenameFailed { index, error: ErrorInfo::default() },
                    false => TorrentEvent::FileRenamed { index, path, old_path: String::new() },
                },
            );
        }
        let (rename, has_failed) = match &rig.session.events[..] {
            [Event::FolderRenamed { rename, .. }] => (rename, false),
            [Event::FolderRenameFailed { rename, .. }] => (rename, true),
            other => panic!("{other:?}"),
        };
        assert_eq!((has_failed, rename.failed.len()), (fails, usize::from(fails)));
        assert_eq!((rename.old_path.as_str(), rename.new_path.as_str()), (old, new));
        assert_eq!(rename.renamed.len(), count - rename.failed.len());
        assert_eq!(rename.renamed[&1], format!("{old}/empty"));
    }
}

#[test]
fn refused_peers_are_logged_with_the_reason() {
    let mut rig = Rig::new();
    let peer = Endpoint { address: "1.2.3.4".to_owned(), port: 80 };
    for (reason, text) in [
        (BlockReason::IpFilter, "IP filter"),
        (BlockReason::PortFilter, "filtered port (80)"),
        (BlockReason::I2pMixed, "I2P mixed mode restrictions"),
        (BlockReason::PrivilegedPorts, "privileged port (80)"),
        (BlockReason::UtpDisabled, "\u{3bc}TP is disabled"),
        (BlockReason::TcpDisabled, "TCP is disabled"),
    ] {
        rig.alert(AlertBody::Session(SessionEvent::PeerBlocked { peer: peer.clone(), reason }));
        let logged = rig.log.peers_since(None).pop().unwrap();
        assert_eq!((logged.address.as_str(), logged.blocked, logged.reason.as_str()), ("1.2.3.4", true, text));
    }
    rig.alert(AlertBody::Session(SessionEvent::PeerBanned(peer)));
    let logged = rig.log.peers_since(None).pop().unwrap();
    assert_eq!((logged.id, logged.blocked, logged.reason.as_str()), (6, false, ""));
}

#[test]
fn an_address_that_the_engine_bans_is_logged() {
    let mut rig = Rig::new();
    rig.alert(AlertBody::Session(SessionEvent::IpBanned("1.2.3.4".to_owned())));
    let logged = rig.log.since(None).pop().unwrap();
    assert_eq!((logged.kind, logged.text.as_str()), (LogKind::Info, "IP banned by libtorrent. IP: 1.2.3.4."));
}

#[test]
fn a_torrent_replaces_its_metadata_download() {
    let mut rig = Rig::new();
    let mut receiver = rig.session.download_metadata(magnet_params(A)).unwrap();
    // The engine has not answered, so it can neither remove the hidden torrent nor take the new one.
    rig.session.add_torrent(magnet_params(A), &AddOptions::default()).unwrap();
    assert_eq!(receiver.try_recv().err(), Some(TryRecvError::Closed));
    assert_eq!(take(&rig.calls).iter().filter(|call| call.starts_with("add")).count(), 1);
    assert!(rig.session.is_known(&magnet_params(A).info().info_hashes));
    rig.confirm_add().unwrap();
    let calls = take(&rig.calls);
    assert!(calls[0].starts_with("remove") && calls[1].starts_with("add"), "{calls:?}");
    rig.confirm_add().unwrap();
    assert_eq!(rig.view().torrents.len(), 1);
}

#[test]
fn a_metadata_download_that_the_engine_refuses_ends() {
    let mut rig = Rig::new();
    let mut receiver = rig.session.download_metadata(magnet_params(A)).unwrap();
    // The first key that a session gives out.
    let key = TorrentKey::new(2).unwrap();
    let result = Err(AddFailure::Error(ErrorInfo { value: 1, ..ErrorInfo::default() }));
    rig.alert(AlertBody::Added { key, result });
    assert_eq!(receiver.try_recv().err(), Some(TryRecvError::Closed));
    assert!(!rig.session.is_known(&magnet_params(A).info().info_hashes));
    assert!(rig.log.since(None).pop().unwrap().text.starts_with("Failed to download torrent metadata. Reason:"));
}

#[test]
fn replacing_the_trackers_tells_the_engine_once() {
    let mut rig = Rig::new();
    rig.add(A);
    take(&rig.calls);
    let id = *rig.view().torrents.keys().next().unwrap();
    let list = |url: &str| [TrackerSpec { url: url.to_owned(), tier: 1 }];
    rig.session.replace_trackers(id, &list("http://b/"));
    let calls = take(&rig.calls);
    assert_eq!(calls.len(), 1);
    assert!(calls[0].contains("replace_trackers [TrackerSpec { url: \"http://b/\", tier: 1 }]"), "{calls:?}");
    rig.session.remove_trackers(id, &["http://unknown/".to_owned()]);
    rig.session.add_trackers(id, &list("http://b/"));
    assert!(take(&rig.calls).is_empty());
}

#[test]
fn only_the_named_trackers_hear_from_us_and_none_when_one_is_removed() {
    let mut rig = Rig::new();
    rig.add(A);
    let id = *rig.view().torrents.keys().next().unwrap();
    let spec = |url: &str| TrackerSpec { url: url.to_owned(), tier: 1 };
    rig.session.add_trackers(id, &[spec("http://b/"), spec("http://c/")]);
    let announces = |rig: &Rig| {
        let mut calls = take(&rig.calls);
        calls.retain(|call| call.contains("announce"));
        calls.into_iter().map(|call| call.split_once(' ').unwrap().1.to_owned()).collect::<Vec<_>>()
    };
    announces(&rig);
    rig.session.reannounce(id, Some(&["http://b/".to_owned(), "http://none/".to_owned()]));
    assert_eq!(announces(&rig), ["force_reannounce Some(1)"]);
    rig.session.reannounce(id, None);
    assert_eq!(announces(&rig), ["force_reannounce None", "force_dht_announce"]);
    rig.session.remove_trackers(id, &["http://b/".to_owned()]);
    assert!(announces(&rig).is_empty());
}

/// The storage of one torrent may be slow. The queue still gets the order of the commands.
#[test]
fn torrents_reach_the_engine_in_the_order_of_the_commands() {
    let mut rig = Rig::new();
    let files = tempfile::tempdir().unwrap();
    for name in ["v1", "v1-multi"] {
        let fixture = mr_swarm::fixtures().find(|fixture| fixture.name == name).unwrap();
        let torrent = fixture.create(files.path(), "http://a/", None).unwrap();
        let params = AddParams::from_torrent(&torrent, mr_swarm::LIMITS).unwrap();
        rig.session.add_torrent(params, &AddOptions::default()).unwrap();
    }
    rig.session.add_torrent(magnet_params(A), &AddOptions::default()).unwrap();
    take(&rig.calls);
    for (token, search) in rig.searches().into_iter().rev() {
        assert!(take(&rig.calls).is_empty(), "a later torrent went first");
        rig.session.job_done(JobResult::FilesFound { token, found: search.run() });
    }
    let mut names = Vec::new();
    while rig.confirm_add().is_some() {
        rig.view();
        let added = rig.session.events.iter().filter_map(|event| match event {
            Event::TorrentAdded(torrent) => Some(torrent.name.clone()),
            _ => None,
        });
        names = added.collect();
    }
    assert_eq!(names, ["single.bin", "multi", "000000000000000000000000000000000000000a"]);
}

/// Prints what a turn costs: `cargo test --release -p mr-core --lib ten_thousand -- --ignored --nocapture`.
#[test]
#[ignore = "a measurement"]
fn ten_thousand_torrents() {
    use std::time::Instant;
    let mut rig = Rig::new();
    for number in 1..=10_000 {
        rig.add(&format!("magnet:?xt=urn:btih:{number:040x}&tr=http://a/&dn=a%20name%20of%20usual%20length"));
        rig.session.flush();
    }
    rig.view();
    rig.session.flush();
    let measure = |what: &str, rig: &mut Rig, turn: &dyn Fn(&mut Rig, i64)| {
        let start = Instant::now();
        for number in 0..100 {
            turn(rig, number);
            rig.session.flush();
            rig.session.take_view();
        }
        println!("{what}: {:?} per turn", start.elapsed() / 100);
    };
    measure("nothing", &mut rig, &|_, _| {});
    measure("statistics", &mut rig, &|rig, number| rig.alert(AlertBody::SessionStats(vec![number; 1000])));
    let id = *rig.session.views.keys().next().unwrap();
    measure("one torrent", &mut rig, &|rig, number| {
        rig.session.set_comment(id, &number.to_string());
    });
}

#[test]
fn rates_come_from_the_time_between_two_reports() {
    let mut rig = Rig::new();
    let mut report = |bytes| {
        rig.alert(AlertBody::SessionStats(vec![bytes; 1000]));
        rig.session.status.rates
    };
    std::thread::sleep(Duration::from_millis(120));
    let first = report(1000);
    assert!(first.dht_upload > 0 && first.dht_upload <= 1000 * 1000 / 120, "{first:?}");
    assert!((first.download - 2 * first.overhead_download).abs() <= 1, "{first:?}");
    assert_eq!(report(500_000), first, "too soon for a rate");
    std::thread::sleep(Duration::from_millis(120));
    assert!(report(1000).tracker_download == 0);
}

#[test]
fn port_forwarding_follows_its_setting() {
    let mut rig = Rig::new();
    let mut forward = |enabled: bool| {
        rig.settings.set("Network/PortForwardingEnabled", &enabled);
        rig.session.apply_settings();
        let mut calls = take(&rig.calls);
        calls.retain(|call| call.contains("enable_upnp"));
        calls
    };
    let switched = |on: bool| [format!(r#"apply_settings {{"enable_natpmp": Bool({on}), "enable_upnp": Bool({on})}}"#)];
    // It is on by default.
    assert!(forward(true).is_empty());
    assert_eq!(forward(false), switched(false));
    assert!(forward(false).is_empty());
    assert_eq!(forward(true), switched(true));
    let log: Vec<_> = rig.log.since(None).into_iter().map(|message| message.text).collect();
    let states: Vec<_> = log.iter().filter_map(|text| text.strip_prefix("UPnP/NAT-PMP support: ")).collect();
    assert_eq!(states, ["ON", "OFF", "ON"]);
}

#[test]
fn ports_of_services_are_forwarded_while_forwarding_is_on() {
    let mut rig = Rig::new();
    let mapped = |rig: &Rig| -> Vec<String> {
        take(&rig.calls).into_iter().filter(|call| call.contains("port_mapping")).collect()
    };
    rig.session.forward_port("webui", Some(8080));
    rig.session.forward_port("webui", Some(8080));
    assert_eq!(mapped(&rig), ["add_port_mapping Tcp 8080"]);
    rig.session.forward_port("webui", Some(8081));
    assert_eq!(mapped(&rig), ["delete_port_mapping 8080", "add_port_mapping Tcp 8081"]);

    rig.session.forward_port("tracker", Some(9000));
    assert_eq!(mapped(&rig), ["add_port_mapping Tcp 9000"]);
    rig.session.forward_port("tracker", Some(8081));
    assert_eq!(mapped(&rig), ["delete_port_mapping 9000"]);
    rig.session.forward_port("webui", None);
    assert!(mapped(&rig).is_empty());

    rig.settings.set("Network/PortForwardingEnabled", &false);
    rig.session.apply_settings();
    rig.session.forward_port("webui", Some(8082));
    assert!(mapped(&rig).is_empty());
    rig.settings.set("Network/PortForwardingEnabled", &true);
    rig.session.apply_settings();
    assert_eq!(mapped(&rig), ["add_port_mapping Tcp 8081", "add_port_mapping Tcp 8082"]);
    rig.session.forward_port("webui", None);
    assert_eq!(mapped(&rig), ["delete_port_mapping 8082"]);
}

#[test]
fn the_filter_file_adds_to_the_banned_addresses() {
    let mut rig = Rig::new();
    let read = |rig: &mut Rig, path: &str, address: &str| {
        let address: std::net::Ipv4Addr = address.parse().unwrap();
        let filter = mr_engine::IpFilter { v4: std::iter::once(address..=address).collect(), v6: Vec::new() };
        rig.session.job_done(JobResult::Filter { path: path.into(), filter });
    };
    let filters = |rig: &Rig| {
        let mut calls = take(&rig.calls);
        calls.retain(|call| call.starts_with("set_ip_filter"));
        calls
    };
    rig.settings.set("State/BannedIPs", &"10.0.0.1".to_owned());
    rig.settings.set("BitTorrent/Session/IPFilter", &"/a.dat".to_owned());
    rig.settings.set("BitTorrent/Session/IPFilteringEnabled", &true);
    rig.session.apply_settings();
    assert_eq!(filters(&rig), ["set_ip_filter [10.0.0.1..=10.0.0.1] []"]);
    assert!(rig.session.jobs.iter().any(|job| matches!(job, Job::ReadFilter(path) if path == "/a.dat")));
    read(&mut rig, "/a.dat", "1.1.1.1");
    assert_eq!(filters(&rig), ["set_ip_filter [10.0.0.1..=10.0.0.1, 1.1.1.1..=1.1.1.1] []"]);

    // The old addresses stay until the new file is read, and a late answer for the old file is ignored.
    rig.settings.set("BitTorrent/Session/IPFilter", &"/b.dat".to_owned());
    rig.session.apply_settings();
    read(&mut rig, "/a.dat", "3.3.3.3");
    assert_eq!(filters(&rig), Vec::<String>::new());
    read(&mut rig, "/b.dat", "2.2.2.2");
    rig.session.ban("10.0.0.2".parse().unwrap());
    let both = "set_ip_filter [10.0.0.1..=10.0.0.1, 10.0.0.2..=10.0.0.2, 2.2.2.2..=2.2.2.2] []";
    assert_eq!(filters(&rig).last().unwrap(), both);

    rig.settings.set("BitTorrent/Session/IPFilteringEnabled", &false);
    rig.session.apply_settings();
    assert_eq!(filters(&rig), ["set_ip_filter [10.0.0.1..=10.0.0.1, 10.0.0.2..=10.0.0.2] []"]);
}

#[test]
fn the_schedule_switches_the_limits_only_when_it_changes() {
    const LAST: i32 = 24 * 60 * 60 * 1000 - 1;
    let mut rig = Rig::new();
    let hours = |rig: &Rig, start: i32, end: i32| {
        for (name, time) in [("start_time", start), ("end_time", end)] {
            rig.settings.set(&format!("Preferences/Scheduler/{name}"), &Value::Variant(Variant::Time(time)));
        }
    };
    let is_alternative = |rig: &Rig| rig.session.status.uses_alternative_limits;
    hours(&rig, 0, LAST);
    rig.session.follow_schedule();
    assert!(!is_alternative(&rig));
    rig.settings.set("BitTorrent/Session/BandwidthSchedulerEnabled", &true);
    rig.session.apply_settings();
    assert!(is_alternative(&rig));
    rig.session.use_alternative_limits(false);
    rig.session.follow_schedule();
    assert!(!is_alternative(&rig));
    hours(&rig, LAST, 0);
    rig.session.use_alternative_limits(true);
    rig.session.follow_schedule();
    assert!(!is_alternative(&rig));
}

/// The settings that a new torrent starts with, unless the user says otherwise.
#[test]
fn new_torrents_follow_the_settings() {
    let mut rig = Rig::new();
    let mut add = |settings: &[(&str, &str)]| {
        for (key, value) in settings {
            rig.settings.set(&format!("BitTorrent/{key}"), &(*value).to_owned());
        }
        let files = tempfile::tempdir().unwrap();
        let fixture = mr_swarm::fixtures().find(|fixture| fixture.name == "v1-multi").unwrap();
        let torrent = fixture.create(files.path(), "http://a/", None).unwrap();
        let params = AddParams::from_torrent(&torrent, mr_swarm::LIMITS).unwrap();
        rig.session.add_torrent(params, &AddOptions::default()).unwrap();
        for (token, search) in rig.searches() {
            rig.session.job_done(JobResult::FilesFound { token, found: search.run() });
        }
        let pending = rig.session.pending_adds.values().next().unwrap();
        let super::PendingAdd::New { params, .. } = pending else { panic!("not a new torrent") };
        let params = params.clone();
        take(&rig.calls);
        rig.confirm_add().unwrap();
        let is_first = take(&rig.calls).iter().any(|call| call.ends_with("queue_position_top"));
        let id = *rig.view().torrents.keys().next().unwrap();
        rig.session.remove(id, false);
        (params, is_first)
    };
    let (params, is_first) = add(&[]);
    let fields = params.engine.fields();
    assert_eq!((params.stopped, params.stop_condition, is_first), (false, StopCondition::None, false));
    assert_eq!(params.content_layout, ContentLayout::Original);
    assert_eq!((fields.max_connections, fields.max_uploads, fields.preallocate), (100, 4, false));
    assert!(fields.file_priorities.iter().all(|priority| *priority > 0));

    let (params, is_first) = add(&[
        ("Session/TorrentStopCondition", "FilesChecked"),
        ("Session/TorrentContentLayout", "NoSubfolder"),
        ("Session/AddTorrentToTopOfQueue", "true"),
        ("Session/MaxConnectionsPerTorrent", "7"),
        ("Session/MaxUploadsPerTorrent", "0"),
        ("Session/Preallocation", "true"),
        ("Session/ExcludedFileNames", "*"),
        ("ExcludedFileNamesEnabled", "true"),
    ]);
    let fields = params.engine.fields();
    assert_eq!((params.stop_condition, is_first), (StopCondition::FilesChecked, true));
    assert_eq!(params.content_layout, ContentLayout::NoSubfolder);
    assert_eq!((fields.max_connections, fields.max_uploads, fields.preallocate), (7, -1, true));
    assert!(fields.file_priorities.contains(&0));

    assert!(add(&[("Session/AddTorrentStopped", "true")]).0.stopped);
}

#[test]
fn local_peers_and_utp_follow_their_switches() {
    let mut rig = Rig::new();
    rig.settings.set("BitTorrent/Session/IgnoreLimitsOnLAN", &true);
    rig.settings.set("BitTorrent/Session/uTPRateLimited", &false);
    rig.session.apply_settings();
    assert!(take(&rig.calls).contains(&"configure_peer_classes true false".to_owned()));
}

#[test]
fn categories_give_paths_in_manual_mode_if_the_settings_say_so() {
    let mut rig = Rig::new();
    let options = crate::CategoryOptions { save_path: "/films".into(), ..Default::default() };
    assert!(rig.session.add_category("films", options));
    assert_ne!(rig.session.suggested_paths("films", Some(false)).0, "/films");
    rig.settings.set("BitTorrent/Session/UseCategoryPathsInManualMode", &true);
    assert_eq!(rig.session.suggested_paths("films", Some(false)).0, "/films");
}

#[test]
fn the_port_of_the_embedded_tracker_is_forwarded_while_it_runs() {
    let mut rig = Rig::new();
    assert_eq!(rig.session.take_tracker_request(), Some(None));
    let apply = |rig: &mut Rig, port: i32, forward: bool, enabled: bool| {
        rig.settings.set("Preferences/Advanced/trackerPort", &port);
        rig.settings.set("Preferences/Advanced/trackerPortForwarding", &forward);
        rig.settings.set("BitTorrent/TrackerEnabled", &enabled);
        rig.session.apply_embedded_tracker();
        let mapped = take(&rig.calls).into_iter().filter(|call| call.contains("port_mapping")).collect::<Vec<_>>();
        (rig.session.take_tracker_request().flatten(), mapped)
    };
    assert_eq!(apply(&mut rig, 9000, true, false), (None, vec![]));
    assert_eq!(apply(&mut rig, 9000, false, true), (Some(9000), vec![]));
    assert_eq!(apply(&mut rig, 9000, true, true), (Some(9000), vec!["add_port_mapping Tcp 9000".to_owned()]));
    let moved = ["delete_port_mapping 9000", "add_port_mapping Tcp 9001"].map(str::to_owned).to_vec();
    assert_eq!(apply(&mut rig, 9001, true, true), (Some(9001), moved));
    assert_eq!(apply(&mut rig, 9001, true, false), (None, vec!["delete_port_mapping 9001".to_owned()]));
}

#[test]
fn changes_to_categories_and_tags_say_which() {
    type Change<'a> = &'a dyn Fn(&mut crate::Session) -> bool;
    let mut rig = Rig::new();
    let mut change = |change: Change| {
        rig.session.events.clear();
        let is_done = change(&mut rig.session);
        let name = |event: &Event| match event {
            Event::CategoryAdded(name) => format!("+{name}"),
            Event::CategoryRemoved(name) => format!("-{name}"),
            Event::CategoryOptionsChanged(name) => format!("={name}"),
            Event::TagAdded(tag) => format!("#{}", tag.as_str()),
            other => panic!("{other:?}"),
        };
        (is_done, rig.session.events.iter().map(name).collect::<Vec<_>>().join(" "))
    };
    let is = |is_done: bool, names: &str| (is_done, names.to_owned());
    // A parent that is missing comes first.
    let add: Change = &|session| session.add_category("a/b", CategoryOptions::default());
    assert_eq!(change(add), is(true, "+a +a/b"));
    assert_eq!(change(add), is(false, ""));
    let options = CategoryOptions { save_path: "/a".into(), ..CategoryOptions::default() };
    let edit: Change = &|session| session.edit_category("a", options.clone());
    assert_eq!(change(edit), is(true, "=a"));
    // The same options again are no change.
    assert_eq!(change(edit), is(true, ""));
    assert_eq!(change(&|session| session.remove_category("a")), is(true, "-a -a/b"));
    let tag: Change = &|session| session.create_tag(&Tag::new("x").unwrap());
    assert_eq!(change(tag), is(true, "#x"));
    assert_eq!(change(tag), is(false, ""));
}

#[test]
fn a_torrent_that_the_engine_refuses_is_announced() {
    let mut rig = Rig::new();
    rig.session.add_torrent(magnet_params(A), &AddOptions::default()).unwrap();
    rig.session.events.clear();
    let key = *rig.session.pending_adds.keys().next().unwrap();
    let result = Err(AddFailure::Error(ErrorInfo { value: 1, ..ErrorInfo::default() }));
    rig.session.handle_alert(mr_engine::Alert { message: "no".to_owned(), body: AlertBody::Added { key, result } });
    let [Event::AddTorrentFailed { hashes, reason }] = &rig.session.events[..] else {
        panic!("{:?}", rig.session.events)
    };
    assert_eq!((*hashes, reason.as_str()), (magnet_params(A).info().info_hashes, "no"));
}

#[test]
fn a_file_error_is_announced_with_its_torrent() {
    let mut rig = Rig::new();
    let key = rig.add(A);
    rig.view();
    rig.session.events.clear();
    let event = TorrentEvent::FileError { path: "/f".to_owned(), error: ErrorInfo::default() };
    let body = AlertBody::Torrent { key: Some(key), event };
    rig.session.handle_alert(mr_engine::Alert { message: "disk full".to_owned(), body });
    let [Event::TorrentIoError { torrent, message }] = &rig.session.events[..] else {
        panic!("{:?}", rig.session.events)
    };
    assert_eq!((torrent.hashes, message.as_str()), (magnet_params(A).info().info_hashes, "disk full"));
}
