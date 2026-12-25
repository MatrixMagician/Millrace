//! Measures the transfer list with many torrents. usage: transfer_list [rows] [percent that change per update] [all] [picture.png]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk4::prelude::*;
use gtk4::{SortType, Window, glib};
use mr_config::{SettingsStore, Utf8PathBuf};
use mr_core::{SessionView, ShareLimits, StopCondition, TorrentId, TorrentState, TorrentView};
use mr_engine::{InfoHashes, TorrentStatus};
use mr_gui::{Column, TransferList};

fn torrent(number: u32) -> TorrentView {
    // Spreads the values without a source of random numbers.
    let mixed = number.wrapping_mul(2_654_435_761);
    let mut hashes = InfoHashes { has_v1: true, ..InfoHashes::default() };
    hashes.v1[..4].copy_from_slice(&mixed.to_be_bytes());
    let mut torrent = TorrentView {
        id: TorrentId::new(&hashes),
        hashes,
        name: format!("Some.Torrent.With.A.Usual.Name.S{:02}E{:02}.{mixed:08x}", mixed % 30, mixed % 24),
        state: TorrentState::Downloading,
        progress: f64::from(mixed % 1000) / 1000.0,
        category: format!("category {}", mixed % 20),
        tags: Default::default(),
        save_path: "/home/user/Downloads/category".into(),
        download_path: "".into(),
        location: "".into(),
        comment: String::new(),
        is_auto_tmm: false,
        is_stopped: false,
        is_forced: false,
        was_finished: false,
        stop_condition: StopCondition::None,
        share_limits: ShareLimits::default(),
        effective_share_limits: ShareLimits::default(),
        download_limit: 0,
        upload_limit: 0,
        eta: i64::from(mixed % 90_000),
        creator: String::new(),
        creation_date: 1_600_000_000 + i64::from(mixed % 100_000_000),
        trackers: Arc::default(),
        url_seeds: Arc::default(),
        has_first_last_piece_priority: false,
        files: Arc::default(),
        metadata: None,
        error: None,
        status: TorrentStatus { added_time: 1_700_000_000 + i64::from(mixed % 1_000_000), ..Default::default() },
    };
    change(&mut torrent, 0);
    torrent
}

fn change(torrent: &mut TorrentView, round: u32) {
    let seed = u32::from_be_bytes(torrent.hashes.v1[..4].try_into().unwrap_or_default());
    let mixed = seed.wrapping_add(round).wrapping_mul(2_654_435_761) >> 8;
    let status = &mut torrent.status;
    status.download_payload_rate = i32::try_from(mixed % 10_000_000).unwrap_or(0);
    status.upload_payload_rate = i32::try_from(mixed % 1_000_000).unwrap_or(0);
    status.num_peers = i32::try_from(mixed % 100).unwrap_or(0);
    status.total_wanted = i64::from(mixed) * 1000;
    status.all_time_download += i64::from(mixed);
}

fn report(what: &str, times: &mut Vec<Duration>) {
    times.sort();
    if let Some(last) = times.last() {
        let at = |part: usize| times[(times.len() * part / 100).min(times.len() - 1)].as_secs_f64() * 1000.0;
        println!(
            "{what}: n={} p50={:.2} p95={:.2} p99={:.2} max={:.2} ms",
            times.len(),
            at(50),
            at(95),
            at(99),
            last.as_secs_f64() * 1000.0
        );
    }
    times.clear();
}

fn run_for(time: Duration, mut step: impl FnMut()) {
    let context = glib::MainContext::default();
    let end = Instant::now() + time;
    while Instant::now() < end {
        step();
        context.iteration(false);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args().skip(1).filter_map(|text| text.parse::<u32>().ok());
    let (count, percent) = (arguments.next().unwrap_or(10_000), arguments.next().unwrap_or(10));
    gtk4::init()?;
    let mut torrents: BTreeMap<TorrentId, Arc<TorrentView>> =
        (1..=count).map(torrent).map(|torrent| (torrent.id, Arc::new(torrent))).collect();
    let folder = tempfile::tempdir()?;
    let path = Utf8PathBuf::try_from(folder.path().join("Millrace.conf"))?;
    let list = TransferList::new(&Arc::new(SettingsStore::open(path)?));
    let all_columns = std::env::args().any(|argument| argument == "all");
    for column in list.table.columns().iter::<gtk4::ColumnViewColumn>().flatten().filter(|_| all_columns) {
        column.set_visible(true);
    }
    let window = Window::builder().default_width(1900).default_height(1000).child(&list.widget).build();
    window.present();
    let view = |torrents: &BTreeMap<_, _>| SessionView { torrents: torrents.clone(), ..SessionView::default() };
    let start = Instant::now();
    list.update(&view(&torrents));
    println!(
        "rows={count} changing={percent}% all columns={all_columns} first update: {:.1} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );

    // The work of each frame, from its start to the end of its painting.
    let frames: Rc<RefCell<Vec<Duration>>> = Rc::default();
    let begin = Rc::new(RefCell::new(Instant::now()));
    let clock = window.frame_clock().ok_or("the window has no clock")?;
    clock.connect_before_paint({
        let begin = Rc::clone(&begin);
        move |_| *begin.borrow_mut() = Instant::now()
    });
    clock.connect_after_paint({
        let (begin, frames) = (Rc::clone(&begin), Rc::clone(&frames));
        move |_| frames.borrow_mut().push(begin.borrow().elapsed())
    });
    run_for(Duration::from_secs(1), || ());
    println!("renderer: {}", window.renderer().map(|renderer| renderer.type_().name().to_owned()).unwrap_or_default());
    frames.borrow_mut().clear();

    if let Some(path) = std::env::args().find(|argument| argument.ends_with(".png")) {
        let snapshot = gtk4::Snapshot::new();
        let (width, height) = (f64::from(window.width()), f64::from(window.height()));
        gtk4::WidgetPaintable::new(Some(&window)).snapshot(&snapshot, width, height);
        let node = snapshot.to_node().ok_or("nothing is drawn")?;
        window.renderer().ok_or("the window has no renderer")?.render_texture(node, None).save_to_png(path)?;
        return Ok(());
    }

    let columns: Vec<_> = list.table.columns().iter::<gtk4::ColumnViewColumn>().flatten().collect();
    let sorted_by = |column: Column| &columns[Column::ALL.iter().position(|known| *known == column).unwrap_or(0)];
    for column in [Column::DownSpeed, Column::Name, Column::AddedOn] {
        for order in [SortType::Ascending, SortType::Descending] {
            let start = Instant::now();
            list.table.sort_by_column(Some(sorted_by(column)), order);
            println!("sort by {column:?} {order:?}: {:.1} ms", start.elapsed().as_secs_f64() * 1000.0);
            run_for(Duration::from_millis(300), || ());
            report("    frames after it", &mut frames.borrow_mut());
        }
    }

    let adjustment = list.widget.vadjustment();
    let scroll = |step: f64| {
        let end = adjustment.upper() - adjustment.page_size();
        let next = adjustment.value() + step;
        adjustment.set_value(if next > end { 0.0 } else { next });
    };
    for step in [60.0, 300.0] {
        adjustment.set_value(0.0);
        run_for(Duration::from_millis(300), || ());
        frames.borrow_mut().clear();
        let tick = window.add_tick_callback({
            let adjustment = adjustment.clone();
            move |_, _| {
                adjustment.set_value(adjustment.value() + step);
                glib::ControlFlow::Continue
            }
        });
        run_for(Duration::from_secs(5), || ());
        tick.remove();
        println!("scrolled to {} of {}", adjustment.value(), adjustment.upper() - adjustment.page_size());
        report(&format!("frames while scrolling by {step} px"), &mut frames.borrow_mut());
    }
    for _ in 0..100 {
        scroll(5000.0);
        run_for(Duration::from_millis(20), || ());
    }
    report("frames while jumping by 5000 px", &mut frames.borrow_mut());

    for column in [Column::Name, Column::DownSpeed] {
        list.table.sort_by_column(Some(sorted_by(column)), SortType::Descending);
        run_for(Duration::from_millis(300), || ());
        // From the top, where a user looks for the fastest.
        list.widget.vadjustment().set_value(0.0);
        run_for(Duration::from_millis(300), || ());
        frames.borrow_mut().clear();
        let mut updates = Vec::new();
        for round in 1..=20 {
            for (index, torrent) in torrents.values_mut().enumerate() {
                if (index as u32 + round) % 100 < percent {
                    change(Arc::make_mut(torrent), round);
                }
            }
            let next = view(&torrents);
            let start = Instant::now();
            list.update(&next);
            updates.push(start.elapsed());
            run_for(Duration::from_millis(100), || ());
        }
        report(&format!("updates sorted by {column:?}"), &mut updates);
        report("frames after updates", &mut frames.borrow_mut());
    }
    Ok(())
}
