//! What the sidebar lists, without its widgets. Ported from upstream's `src/gui/transferlistfilters`.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;

use mr_core::{AnnounceProblem, SessionView, StatusFilter, TorrentFilter, tracker_host};

use crate::compare::natural;
use crate::texts::{Phrase, fill, phrase, tr};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Status,
    Categories,
    Tags,
    /// Only shown when the user separates it from the trackers.
    TrackerStatus,
    Trackers,
}

/// What a row filters by. `None` accepts any torrent, and an empty text those that have none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Status(StatusFilter),
    Category(Option<String>),
    Tag(Option<String>),
    Problem(AnnounceProblem),
    Tracker(Option<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub key: Key,
    pub text: String,
    pub count: usize,
    /// Above 0 for subcategories.
    pub depth: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    pub hides_empty_statuses: bool,
    pub separates_tracker_status: bool,
}

impl Section {
    pub const ALL: [Self; 5] = [Self::Status, Self::Categories, Self::Tags, Self::TrackerStatus, Self::Trackers];

    pub fn title(self) -> Cow<'static, str> {
        match self {
            Self::Status => tr("TransferListFiltersWidget", "Status"),
            Self::Categories => tr("CategoryFilterModel", "Categories"),
            Self::Tags => tr("TagFilterModel", "Tags"),
            Self::TrackerStatus => tr("TransferListFiltersWidget", "Tracker status"),
            Self::Trackers => tr("TransferListFiltersWidget", "Trackers"),
        }
    }

    /// The setting that says whether the section is open.
    pub fn setting(self) -> &'static str {
        match self {
            Self::Status => "TransferListFilters/statusFilterState",
            Self::Categories => "TransferListFilters/CategoryFilterState",
            Self::Tags => "TransferListFilters/TagFilterState",
            Self::TrackerStatus => "TransferListFilters/TrackerStatusFilterState",
            Self::Trackers => "TransferListFilters/trackerFilterState",
        }
    }

    /// The entries of the context menu above those for the torrents, with their actions and icons.
    pub fn entries(self, selected: &Key) -> Vec<(Cow<'static, str>, &'static str, &'static str)> {
        let has_name = selected.name().is_some();
        let entries: &[(Phrase, &str, &str, bool)] = match self {
            Self::Status | Self::TrackerStatus => &[],
            Self::Categories => &[
                (phrase("CategoryFilterWidget", "Add category...", ""), "win.add-category", "list-add", false),
                (phrase("CategoryFilterWidget", "Add subcategory...", ""), "win.add-subcategory", "list-add", true),
                (phrase("CategoryFilterWidget", "Edit category...", ""), "win.edit-category", "edit-rename", true),
                (phrase("CategoryFilterWidget", "Remove category", ""), "win.remove-category", "edit-clear", true),
                (
                    phrase("CategoryFilterWidget", "Remove unused categories", ""),
                    "win.remove-unused-categories",
                    "edit-clear",
                    false,
                ),
            ],
            Self::Tags => &[
                (phrase("TagFilterWidget", "Add tag...", ""), "win.add-tag", "list-add", false),
                (phrase("TagFilterWidget", "Remove tag", ""), "win.remove-tag", "edit-clear", true),
                (phrase("TagFilterWidget", "Remove unused tags", ""), "win.remove-unused-tags", "edit-clear", false),
            ],
            Self::Trackers => {
                &[(phrase("TrackersFilterWidget", "Remove tracker", ""), "win.remove-tracker", "edit-clear", true)]
            }
        };
        let is_shown = |(.., needs_name): &&(Phrase, &str, &str, bool)| has_name || !needs_name;
        entries.iter().filter(is_shown).map(|(label, action, icon, _)| (label.tr(), *action, *icon)).collect()
    }

    /// The first row, which accepts any torrent.
    pub fn any(self) -> Key {
        match self {
            Self::Status => Key::Status(StatusFilter::All),
            Self::Categories => Key::Category(None),
            Self::Tags => Key::Tag(None),
            Self::TrackerStatus | Self::Trackers => Key::Tracker(None),
        }
    }

    pub fn rows(self, view: &SessionView, options: Options) -> Vec<Row> {
        match self {
            Self::Status => statuses(view, options.hides_empty_statuses),
            Self::Categories => categories(view),
            Self::Tags => tags(view),
            Self::TrackerStatus => {
                use AnnounceProblem::{OtherError, TrackerError, Warning};
                let all = Row::counted(self.any(), all_trackers(self), view.torrents.len());
                [all].into_iter().chain(problems(view, [Warning, TrackerError, OtherError])).collect()
            }
            Self::Trackers => trackers(view, !options.separates_tracker_status),
        }
    }
}

impl Key {
    /// Of the category, tag or tracker. The rows for all torrents and for those without one have no name.
    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Category(name) | Self::Tag(name) | Self::Tracker(name) => {
                name.as_deref().filter(|name| !name.is_empty())
            }
            Self::Status(_) | Self::Problem(_) => None,
        }
    }

    /// The name of upstream's icon.
    pub fn icon(&self) -> &'static str {
        match self {
            Self::Status(status) => status_icon(*status),
            Self::Category(_) => "view-categories",
            Self::Tag(_) => "tags",
            Self::Problem(AnnounceProblem::Warning) => "tracker-warning",
            Self::Problem(_) => "tracker-error",
            Self::Tracker(Some(host)) if host.is_empty() => "trackerless",
            Self::Tracker(_) => "trackers",
        }
    }

    pub fn apply(&self, filter: &mut TorrentFilter) {
        match self {
            Self::Status(status) => filter.status = *status,
            Self::Category(category) => filter.category.clone_from(category),
            Self::Tag(tag) => filter.tag.clone_from(tag),
            Self::Problem(problem) => filter.problem = Some(*problem),
            // Leaves the problem alone, which the other section may have set.
            Self::Tracker(host) => filter.tracker_host.clone_from(host),
        }
    }
}

impl Row {
    /// For a name of the user, and for a title that upstream translates without the number.
    fn new(key: Key, name: &str, count: usize) -> Self {
        Self { key, text: format!("{name} ({count})"), count, depth: 0 }
    }

    /// `text` has a place for the number.
    fn counted(key: Key, text: Phrase, count: usize) -> Self {
        Self { key, text: fill(&text.tr(), &[&count.to_string()]), count, depth: 0 }
    }
}

fn statuses(view: &SessionView, hides_empty: bool) -> Vec<Row> {
    let row = |status: StatusFilter| {
        let count = view.torrents.values().filter(|torrent| status.matches(torrent)).count();
        Row::counted(Key::Status(status), status_text(status), count)
    };
    let is_shown = |row: &Row| !hides_empty || row.count > 0 || row.key == Section::Status.any();
    StatusFilter::ALL.into_iter().map(row).filter(is_shown).collect()
}

fn status_text(status: StatusFilter) -> Phrase {
    match status {
        StatusFilter::All => phrase("StatusFilterWidget", "All (%1)", ""),
        StatusFilter::Downloading => phrase("StatusFilterWidget", "Downloading (%1)", ""),
        StatusFilter::Seeding => phrase("StatusFilterWidget", "Seeding (%1)", ""),
        StatusFilter::Completed => phrase("StatusFilterWidget", "Completed (%1)", ""),
        StatusFilter::Running => phrase("StatusFilterWidget", "Running (%1)", ""),
        StatusFilter::Stopped => phrase("StatusFilterWidget", "Stopped (%1)", ""),
        StatusFilter::Active => phrase("StatusFilterWidget", "Active (%1)", ""),
        StatusFilter::Inactive => phrase("StatusFilterWidget", "Inactive (%1)", ""),
        StatusFilter::Stalled => phrase("StatusFilterWidget", "Stalled (%1)", ""),
        StatusFilter::StalledUploading => phrase("StatusFilterWidget", "Stalled Uploading (%1)", ""),
        StatusFilter::StalledDownloading => phrase("StatusFilterWidget", "Stalled Downloading (%1)", ""),
        StatusFilter::Checking => phrase("StatusFilterWidget", "Checking (%1)", ""),
        StatusFilter::Moving => phrase("StatusFilterWidget", "Moving (%1)", ""),
        StatusFilter::Errored => phrase("StatusFilterWidget", "Errored (%1)", ""),
    }
}

fn status_icon(status: StatusFilter) -> &'static str {
    match status {
        StatusFilter::All => "filter-all",
        StatusFilter::Downloading => "downloading",
        StatusFilter::Seeding => "upload",
        StatusFilter::Completed => "checked-completed",
        StatusFilter::Running => "torrent-start",
        StatusFilter::Stopped => "stopped",
        StatusFilter::Active => "filter-active",
        StatusFilter::Inactive => "filter-inactive",
        StatusFilter::Stalled => "filter-stalled",
        StatusFilter::StalledUploading => "stalledUP",
        StatusFilter::StalledDownloading => "stalledDL",
        StatusFilter::Checking => "force-recheck",
        StatusFilter::Moving => "set-location",
        StatusFilter::Errored => "error",
    }
}

fn categories(view: &SessionView) -> Vec<Row> {
    // A torrent counts for its category and for every category above it.
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for torrent in view.torrents.values() {
        let category = torrent.category.as_str();
        *counts.entry(category).or_default() += 1;
        for (slash, _) in category.match_indices('/') {
            *counts.entry(&category[..slash]).or_default() += 1;
        }
    }
    let count = |name: &str| counts.get(name).copied().unwrap_or(0);
    let mut names: Vec<&str> = view.categories.iter().map(|(name, _)| name.as_str()).collect();
    names.sort_by(|left, right| tree_order(left, right));
    let mut rows = vec![
        Row::new(Key::Category(None), &tr("CategoryFilterModel", "All"), view.torrents.len()),
        Row::new(Key::Category(Some(String::new())), &tr("CategoryFilterModel", "Uncategorized"), count("")),
    ];
    rows.extend(names.into_iter().map(|name| {
        let shown = name.rsplit('/').next().unwrap_or(name);
        let row = Row::new(Key::Category(Some(name.to_owned())), shown, count(name));
        Row { depth: name.matches('/').count(), ..row }
    }));
    rows
}

/// Puts each category right before its subcategories.
fn tree_order(left: &str, right: &str) -> Ordering {
    let (mut left, mut right) = (left.split('/'), right.split('/'));
    loop {
        match (left.next(), right.next()) {
            (Some(a), Some(b)) => match natural(a, b).then_with(|| a.cmp(b)) {
                Ordering::Equal => {}
                order => return order,
            },
            (a, b) => return a.is_some().cmp(&b.is_some()),
        }
    }
}

fn tags(view: &SessionView) -> Vec<Row> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for tag in view.torrents.values().flat_map(|torrent| &torrent.tags) {
        *counts.entry(tag.as_str()).or_default() += 1;
    }
    let untagged = view.torrents.values().filter(|torrent| torrent.tags.is_empty()).count();
    let mut names: Vec<&str> = view.tags.iter().map(|tag| tag.as_str()).collect();
    names.sort_by(|left, right| natural(left, right).then_with(|| left.cmp(right)));
    let mut rows = vec![
        Row::new(Key::Tag(None), &tr("TagFilterModel", "All"), view.torrents.len()),
        Row::new(Key::Tag(Some(String::new())), &tr("TagFilterModel", "Untagged"), untagged),
    ];
    let row = |name: &str| Row::new(Key::Tag(Some(name.to_owned())), name, counts.get(name).copied().unwrap_or(0));
    rows.extend(names.into_iter().map(row));
    rows
}

fn problems(view: &SessionView, order: [AnnounceProblem; 3]) -> impl Iterator<Item = Row> {
    order.into_iter().map(|problem| {
        let filter = TorrentFilter { problem: Some(problem), ..TorrentFilter::default() };
        let text = match problem {
            AnnounceProblem::Warning => phrase("TrackersFilterWidget", "Warning (%1)", ""),
            AnnounceProblem::TrackerError => phrase("TrackersFilterWidget", "Tracker error (%1)", ""),
            AnnounceProblem::OtherError => phrase("TrackersFilterWidget", "Other error (%1)", ""),
        };
        let count = view.torrents.values().filter(|torrent| filter.matches(torrent)).count();
        Row::counted(Key::Problem(problem), text, count)
    })
}

fn all_trackers(section: Section) -> Phrase {
    match section {
        Section::TrackerStatus => phrase("TrackerStatusFilterWidget", "All (%1)", "this is for the tracker filter"),
        _ => phrase("TrackersFilterWidget", "All (%1)", "this is for the tracker filter"),
    }
}

fn trackers(view: &SessionView, has_problems: bool) -> Vec<Row> {
    // Most torrents share a few trackers, so each URL is only parsed once.
    let mut hosts: HashMap<&str, String> = HashMap::new();
    for tracker in view.torrents.values().flat_map(|torrent| torrent.trackers.iter()) {
        hosts.entry(&tracker.url).or_insert_with(|| tracker_host(&tracker.url));
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for torrent in view.torrents.values() {
        let mut of_torrent: Vec<&str> =
            torrent.trackers.iter().map(|tracker| hosts[tracker.url.as_str()].as_str()).collect();
        of_torrent.sort_unstable();
        of_torrent.dedup();
        for host in of_torrent {
            *counts.entry(host).or_default() += 1;
        }
    }
    let trackerless = view.torrents.values().filter(|torrent| torrent.trackers.is_empty()).count();
    let mut rows = vec![
        Row::counted(Key::Tracker(None), all_trackers(Section::Trackers), view.torrents.len()),
        Row::counted(
            Key::Tracker(Some(String::new())),
            phrase("TrackersFilterWidget", "Trackerless (%1)", ""),
            trackerless,
        ),
    ];
    if has_problems {
        use AnnounceProblem::{OtherError, TrackerError, Warning};
        rows.extend(problems(view, [TrackerError, OtherError, Warning]));
    }
    let mut counts: Vec<(&str, usize)> = counts.into_iter().collect();
    counts.sort_by(|(left, _), (right, _)| natural(left, right).then_with(|| left.cmp(right)));
    rows.extend(counts.into_iter().map(|(host, count)| Row::new(Key::Tracker(Some(host.to_owned())), host, count)));
    rows
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;
    use std::sync::Arc;

    use mr_core::{
        AnnounceProblem, AnnounceStatus, Categories, SessionView, StatusFilter, Tag, TorrentFilter, TorrentId,
        TorrentState, TorrentView, TrackerState, TrackerStatus,
    };
    use mr_engine::InfoHashes;

    use super::{Key, Options, Section};
    use crate::testing::torrent;

    fn view(changes: &[fn(&mut TorrentView)]) -> SessionView {
        let torrents = changes.iter().zip(1..).map(|(change, number)| {
            let mut torrent = torrent();
            torrent.hashes = InfoHashes { has_v1: true, v1: [number; 20], ..InfoHashes::default() };
            torrent.id = TorrentId::new(&torrent.hashes);
            change(&mut torrent);
            (torrent.id, Arc::new(torrent))
        });
        SessionView { torrents: torrents.collect(), ..SessionView::default() }
    }

    fn tracker(url: &str, state: TrackerState) -> TrackerStatus {
        let status = AnnounceStatus { state, ..AnnounceStatus::default() };
        TrackerStatus { url: url.to_owned(), status, ..TrackerStatus::default() }
    }

    fn texts(section: Section, view: &SessionView, options: Options) -> Vec<String> {
        let rows = section.rows(view, options);
        rows.iter().map(|row| format!("{}{}", "-".repeat(row.depth), row.text)).collect()
    }

    /// Every row has to count what the list shows once it is selected.
    fn assert_counts(view: &SessionView) {
        for section in Section::ALL {
            for row in section.rows(view, Options::default()) {
                let mut filter = TorrentFilter::default();
                row.key.apply(&mut filter);
                let shown = view.torrents.values().filter(|torrent| filter.matches(torrent)).count();
                assert_eq!(shown, row.count, "{row:?}");
            }
        }
    }

    #[test]
    fn statuses() {
        let view = view(&[|_| (), |torrent| torrent.state = TorrentState::StalledUploading]);
        let all = texts(Section::Status, &view, Options::default());
        assert_eq!((all.len(), all[0].as_str(), all[9].as_str()), (14, "All (2)", "Stalled Uploading (1)"));
        let options = Options { hides_empty_statuses: true, ..Options::default() };
        assert_eq!(
            texts(Section::Status, &view, options),
            [
                "All (2)",
                "Downloading (1)",
                "Seeding (1)",
                "Completed (1)",
                "Running (2)",
                "Inactive (2)",
                "Stalled (1)",
                "Stalled Uploading (1)"
            ]
        );
        let empty = texts(Section::Status, &SessionView::default(), options);
        assert_eq!(empty, ["All (0)"]);
        assert_counts(&view);
    }

    #[test]
    fn only_named_rows_can_be_removed() {
        let labels = |section: Section, key: Key| -> Vec<Cow<str>> {
            section.entries(&key).into_iter().map(|(label, ..)| label).collect()
        };
        let tag = |name: &str| Key::Tag(Some(name.to_owned()));
        assert_eq!(labels(Section::Tags, tag("a")), ["Add tag...", "Remove tag", "Remove unused tags"]);
        for key in [Key::Tag(None), tag("")] {
            assert_eq!(labels(Section::Tags, key), ["Add tag...", "Remove unused tags"]);
        }
        assert!(labels(Section::Trackers, Key::Problem(AnnounceProblem::Warning)).is_empty());
        assert!(labels(Section::Status, Section::Status.any()).is_empty());
    }

    #[test]
    fn the_saved_selection_is_an_index() {
        let keys = Section::Status.rows(&SessionView::default(), Options::default());
        for (row, status) in keys.iter().zip(StatusFilter::ALL) {
            assert_eq!(row.key, Key::Status(status));
        }
    }

    #[test]
    fn categories_form_a_tree() {
        let mut view = view(&[
            |_| (),
            |torrent| torrent.category = "films/old/silent".to_owned(),
            |torrent| torrent.category = "films".to_owned(),
        ]);
        let mut categories = Categories::default();
        for name in ["films/old/silent", "films 2", "season 10", "season 9"] {
            categories.add(name, Default::default());
        }
        view.categories = Arc::new(categories);
        assert_eq!(
            texts(Section::Categories, &view, Options::default()),
            [
                "All (3)",
                "Uncategorized (1)",
                "films (2)",
                "-old (1)",
                "--silent (1)",
                "films 2 (0)",
                "season 9 (0)",
                "season 10 (0)"
            ]
        );
        assert_counts(&view);
    }

    #[test]
    fn tags() {
        let mut view = view(&[|_| (), |torrent| torrent.tags.extend(Tag::new("b"))]);
        view.tags = Arc::new(["b", "A"].into_iter().filter_map(Tag::new).collect());
        let rows = texts(Section::Tags, &view, Options::default());
        assert_eq!(rows, ["All (2)", "Untagged (1)", "A (0)", "b (1)"]);
        assert_counts(&view);
    }

    #[test]
    fn trackers() {
        let view = view(&[
            |_| (),
            |torrent| {
                let trackers = [
                    tracker("http://b.example/1", TrackerState::TrackerError),
                    tracker("http://b.example/2", TrackerState::Working),
                    tracker("udp://a.example:1", TrackerState::Unreachable),
                ];
                torrent.trackers = trackers.into();
            },
            |torrent| torrent.trackers = [tracker("http://b.example/1", TrackerState::NotContacted)].into(),
        ]);
        assert_eq!(
            texts(Section::Trackers, &view, Options::default()),
            [
                "All (3)",
                "Trackerless (1)",
                "Tracker error (1)",
                "Other error (1)",
                "Warning (0)",
                "a.example (1)",
                "b.example (2)"
            ]
        );
        let options = Options { separates_tracker_status: true, ..Options::default() };
        let rows = texts(Section::Trackers, &view, options);
        assert_eq!(rows, ["All (3)", "Trackerless (1)", "a.example (1)", "b.example (2)"]);
        let rows = texts(Section::TrackerStatus, &view, options);
        assert_eq!(rows, ["All (3)", "Warning (0)", "Tracker error (1)", "Other error (1)"]);
        assert_counts(&view);
    }
}
