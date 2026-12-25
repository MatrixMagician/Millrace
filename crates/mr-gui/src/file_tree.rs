//! The files of a torrent as a tree of folders. Ported from upstream's `torrentcontentmodel.cpp`,
//! `torrentcontentmodelfolder.cpp` and the content adaptor in `addnewtorrentdialog.cpp`.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

use mr_config::{Utf8Path, Utf8PathBuf};
use mr_core::{ContentLayout, apply_layout, is_valid_file_name, plan_file_rename, plan_folder_rename, root_folder};

use crate::compare::natural;
use crate::texts::{fill, tr, tr_as};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// Of a folder whose files differ.
    Mixed,
    Ignored,
    Normal,
    High,
    Maximum,
}

impl Priority {
    pub fn from_number(number: u8) -> Self {
        match number {
            0 => Self::Ignored,
            6 => Self::High,
            7 => Self::Maximum,
            _ => Self::Normal,
        }
    }

    /// `None` for a mixed priority, which no file can have.
    pub fn number(self) -> Option<u8> {
        match self {
            Self::Mixed => None,
            Self::Ignored => Some(0),
            Self::Normal => Some(1),
            Self::High => Some(6),
            Self::Maximum => Some(7),
        }
    }

    pub fn text(self) -> Cow<'static, str> {
        match self {
            Self::Mixed => tr_as("TorrentContentModelItem", "Mixed", "Mixed (priorities"),
            Self::Ignored => tr_as("TorrentContentModelItem", "Do not download", "Do not download (priority)"),
            Self::Normal => tr_as("TorrentContentModelItem", "Normal", "Normal (priority)"),
            Self::High => tr_as("TorrentContentModelItem", "High", "High (priority)"),
            Self::Maximum => tr_as("TorrentContentModelItem", "Maximum", "Maximum (priority)"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Off,
    Partial,
    On,
}

/// A file or a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub path: Utf8PathBuf,
    pub size: i64,
    /// `None` for a folder.
    pub file: Option<usize>,
    /// With those that the filter hides, because a change of a folder reaches them too.
    pub children: Vec<Rc<Node>>,
    pub is_shown: bool,
}

impl Node {
    pub fn is_folder(&self) -> bool {
        self.file.is_none()
    }

    /// Of the file, or of every file below the folder.
    pub fn files(&self) -> Vec<usize> {
        let below = self.children.iter().flat_map(|child| child.files());
        self.file.into_iter().chain(below).collect()
    }

    /// Folders come first. Ported from `TorrentContentFilterModel::lessThan`.
    pub fn by_name(&self, other: &Self) -> Ordering {
        other.is_folder().cmp(&self.is_folder()).then_with(|| natural(&self.name, &other.name))
    }
}

/// How far a file or folder is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Progress {
    /// From 0 to 1.
    pub done: f64,
    /// In bytes.
    pub remaining: f64,
    /// The share that peers have. Below 0 if it is not known.
    pub availability: f64,
}

/// The files of a torrent, with what the user changes about them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contents {
    paths: Vec<Utf8PathBuf>,
    sizes: Vec<i64>,
    priorities: Vec<Priority>,
    /// The share that is there, and the one that peers have. Empty for a torrent that is not added yet.
    progress: Vec<(f64, f64)>,
    /// The folder around all files, as the author of the torrent made it.
    original_root: Option<String>,
    has_root: bool,
}

impl Contents {
    pub fn new(files: impl IntoIterator<Item = (Utf8PathBuf, i64, Priority)>) -> Self {
        let mut contents = Self::default();
        for (path, size, priority) in files {
            contents.paths.push(path);
            contents.sizes.push(size);
            contents.priorities.push(priority);
        }
        contents.original_root = root_folder(&contents.paths);
        contents.has_root = contents.original_root.is_some();
        contents
    }

    pub fn paths(&self) -> &[Utf8PathBuf] {
        &self.paths
    }

    pub fn priorities(&self) -> Vec<u8> {
        self.priorities.iter().filter_map(|priority| priority.number()).collect()
    }

    pub fn set_progress(&mut self, progress: impl IntoIterator<Item = (f64, f64)>) {
        self.progress = progress.into_iter().collect();
    }

    /// Whether the tree of both has the same files and folders.
    pub fn has_same_tree(&self, other: &Self) -> bool {
        self.paths == other.paths && self.sizes == other.sizes
    }

    /// A folder leaves out what is not downloaded, unless there is nothing else.
    pub fn progress(&self, node: &Node) -> Progress {
        let priority = self.state(node).0;
        if let Some(file) = node.file {
            let (done, availability) = self.progress.get(file).copied().unwrap_or((0.0, -1.0));
            let remaining = if priority == Priority::Ignored { 0.0 } else { node.size as f64 * (1.0 - done) };
            return Progress { done, remaining, availability };
        }
        let (mut size, mut done, mut remaining, mut availability) = (0.0, 0.0, 0.0, None);
        for child in &node.children {
            if priority != Priority::Ignored && self.state(child).0 == Priority::Ignored {
                continue;
            }
            let (weight, progress) = (child.size as f64, self.progress(child));
            size += weight;
            done += weight * progress.done;
            remaining += progress.remaining;
            if progress.availability >= 0.0 {
                *availability.get_or_insert(0.0) += weight * progress.availability;
            }
        }
        if size <= 0.0 {
            return Progress { done: 1.0, remaining: 0.0, availability: -1.0 };
        }
        Progress { done: done / size, remaining, availability: availability.map_or(-1.0, |sum| sum / size) }
    }

    /// Of the files that will be downloaded.
    pub fn wanted_size(&self) -> i64 {
        let files = self.sizes.iter().zip(&self.priorities);
        files.filter(|(_, priority)| **priority != Priority::Ignored).map(|(size, _)| size).sum()
    }

    pub fn set_priority(&mut self, files: &[usize], priority: Priority) {
        // A folder can only become mixed through its files.
        if priority == Priority::Mixed {
            return;
        }
        for file in files {
            if let Some(current) = self.priorities.get_mut(*file) {
                *current = priority;
            }
        }
    }

    /// What a file or folder shows.
    pub fn state(&self, node: &Node) -> (Priority, Check) {
        if let Some(file) = node.file {
            let priority = self.priorities[file];
            return (priority, if priority == Priority::Ignored { Check::Off } else { Check::On });
        }
        let priorities: Vec<_> = node.children.iter().map(|child| self.state(child).0).collect();
        let first = priorities.first().copied().unwrap_or(Priority::Normal);
        let priority = if priorities.iter().all(|other| *other == first) { first } else { Priority::Mixed };
        let is_partial = |child: &Priority| matches!(child, Priority::Ignored | Priority::Mixed);
        let check = match priority {
            Priority::Ignored => Check::Off,
            Priority::Mixed if priorities.iter().any(is_partial) => Check::Partial,
            _ => Check::On,
        };
        (priority, check)
    }

    /// Keeps the new names of files and folders.
    pub fn apply_layout(&mut self, layout: ContentLayout) {
        let has_root = match layout {
            ContentLayout::Original => self.original_root.is_some(),
            ContentLayout::Subfolder => true,
            ContentLayout::NoSubfolder => false,
        };
        if has_root == self.has_root {
            return;
        }
        self.has_root = has_root;
        match &self.original_root {
            Some(root) if has_root => {
                for path in &mut self.paths {
                    *path = Utf8Path::new(root).join(&path);
                }
            }
            _ if has_root => apply_layout(ContentLayout::Subfolder, &mut self.paths),
            _ => apply_layout(ContentLayout::NoSubfolder, &mut self.paths),
        }
    }

    /// An error has upstream's text for the user.
    pub fn rename(&mut self, node: &Node, name: &str) -> Result<(), String> {
        let name = name.trim();
        if name == node.name {
            return Ok(());
        }
        if !is_valid_file_name(name) {
            return Err(fill(&tr("TorrentContentModel", "The name is invalid: \"%1\""), &[name]));
        }
        let new = node.path.parent().unwrap_or(Utf8Path::new("")).join(name);
        let paths = self.paths.iter().map(Utf8PathBuf::as_path);
        let renames = if node.is_folder() {
            plan_folder_rename(paths, &node.path, &new)?
        } else {
            vec![plan_file_rename(paths, &node.path, &new)?]
        };
        for (index, path) in renames {
            self.paths[index] = path;
        }
        Ok(())
    }

    /// Gives a file a new path. An error has upstream's text for the user.
    pub fn move_file(&mut self, file: usize, new: &Utf8Path) -> Result<(), String> {
        let paths = self.paths.iter().map(Utf8PathBuf::as_path);
        let (index, path) = plan_file_rename(paths, &self.paths[file], new)?;
        self.paths[index] = path;
        Ok(())
    }

    /// The top of the tree, sorted by name. A folder is shown if its name matches, or that of anything below it.
    pub fn tree(&self, is_match: &dyn Fn(&str) -> bool) -> Vec<Rc<Node>> {
        let files = self.paths.iter().map(|path| path.as_str()).enumerate().collect();
        self.nodes(Utf8Path::new(""), files, is_match)
    }

    /// `files` are paths relative to `folder`.
    fn nodes(&self, folder: &Utf8Path, files: Vec<(usize, &str)>, is_match: &dyn Fn(&str) -> bool) -> Vec<Rc<Node>> {
        let mut nodes = Vec::new();
        let mut folders: HashMap<&str, Vec<(usize, &str)>> = HashMap::new();
        for (index, path) in files {
            match path.split_once('/') {
                Some((name, rest)) => folders.entry(name).or_default().push((index, rest)),
                None => nodes.push(Rc::new(Node {
                    name: path.to_owned(),
                    path: folder.join(path),
                    size: self.sizes[index],
                    file: Some(index),
                    children: Vec::new(),
                    is_shown: is_match(path),
                })),
            }
        }
        nodes.extend(folders.into_iter().map(|(name, files)| {
            let path = folder.join(name);
            let children = self.nodes(&path, files, is_match);
            Rc::new(Node {
                name: name.to_owned(),
                path,
                size: children.iter().map(|child| child.size).sum(),
                file: None,
                is_shown: is_match(name) || children.iter().any(|child| child.is_shown),
                children,
            })
        }));
        // Names that differ only in case would change places otherwise.
        nodes.sort_by(|a, b| a.by_name(b).then_with(|| a.name.cmp(&b.name)));
        nodes
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use mr_core::ContentLayout::{NoSubfolder, Original, Subfolder};

    use super::{Check, Contents, Node, Priority};

    fn contents(files: &[(&str, i64)]) -> Contents {
        Contents::new(files.iter().map(|(path, size)| ((*path).into(), *size, Priority::Normal)))
    }

    fn sample() -> Contents {
        contents(&[("t/b10.txt", 1), ("t/b9.txt", 2), ("t/sub/c.bin", 4), ("t/sub/d.txt", 8), ("t/A.txt", 16)])
    }

    fn all(contents: &Contents) -> Vec<Rc<Node>> {
        contents.tree(&|_| true)
    }

    /// One line for each node, with two spaces for each folder around it.
    fn outline(nodes: &[Rc<Node>], depth: usize) -> Vec<String> {
        let lines = |node: &Rc<Node>| {
            let line = format!("{}{} {}", "  ".repeat(depth), node.name, node.size);
            [vec![line], outline(&node.children, depth + 1)].concat()
        };
        nodes.iter().filter(|node| node.is_shown).flat_map(lines).collect()
    }

    #[test]
    fn folders_come_first_and_add_up_their_files() {
        let expected = ["t 31", "  sub 12", "    c.bin 4", "    d.txt 8", "  A.txt 16", "  b9.txt 2", "  b10.txt 1"];
        assert_eq!(outline(&all(&sample()), 0), expected);
    }

    #[test]
    fn a_file_may_have_the_name_of_a_folder() {
        let nodes = all(&contents(&[("a", 1), ("a/b", 2)]));
        assert_eq!(nodes.iter().map(|node| node.is_folder()).collect::<Vec<_>>(), [true, false]);
    }

    #[test]
    fn a_filter_keeps_the_folders_around_a_match() {
        let shown = |text: &str| outline(&sample().tree(&|name| name.contains(text)), 0);
        // The sizes stay those of the whole folder.
        assert_eq!(shown("c.b"), ["t 31", "  sub 12", "    c.bin 4"]);
        assert_eq!(shown("sub"), ["t 31", "  sub 12"]);
        assert!(shown("nothing").is_empty());

        // A change of a folder reaches the files that are hidden.
        let mut contents = sample();
        let folder = Rc::clone(&contents.tree(&|name| name.contains("c.b"))[0]);
        contents.set_priority(&folder.files(), Priority::Ignored);
        assert_eq!(contents.priorities(), [0; 5]);
    }

    #[test]
    fn a_folder_shows_what_its_files_have_in_common() {
        let mut contents = sample();
        let state = |contents: &Contents| {
            let nodes = all(contents);
            let (top, sub) = (&nodes[0], &nodes[0].children[0]);
            [contents.state(top), contents.state(sub)]
        };
        assert_eq!(state(&contents), [(Priority::Normal, Check::On); 2]);
        contents.set_priority(&[2], Priority::High);
        assert_eq!(state(&contents), [(Priority::Mixed, Check::Partial), (Priority::Mixed, Check::On)]);
        contents.set_priority(&[2], Priority::Ignored);
        assert_eq!(state(&contents), [(Priority::Mixed, Check::Partial); 2]);
        assert_eq!((contents.wanted_size(), contents.priorities()), (27, vec![1, 1, 0, 1, 1]));
        contents.set_priority(&all(&contents)[0].files(), Priority::Ignored);
        assert_eq!(state(&contents), [(Priority::Ignored, Check::Off); 2]);
        contents.set_priority(&[0], Priority::Mixed);
        assert_eq!(contents.priorities(), [0; 5]);
    }

    #[test]
    fn a_folder_is_as_far_as_what_it_downloads() {
        let mut contents = contents(&[("t/a", 10), ("t/b", 30), ("t/c", 60), ("t/d", 0)]);
        contents.set_progress([(1.0, 1.0), (0.5, 0.0), (0.0, -1.0), (0.0, 1.0)]);
        contents.set_priority(&[2], Priority::Ignored);
        let top = Rc::clone(&all(&contents)[0]);
        let progress = contents.progress(&top);
        assert_eq!((progress.done, progress.remaining, progress.availability), (0.625, 15.0, 0.25));
        contents.set_priority(&top.files(), Priority::Ignored);
        let progress = contents.progress(&top);
        assert_eq!((progress.done, progress.remaining), (0.25, 0.0));
    }

    #[test]
    fn layouts_come_and_go() {
        let paths = |contents: &Contents| contents.paths().iter().map(ToString::to_string).collect::<Vec<_>>();
        let mut with_root = contents(&[("t/a", 1), ("t/b/c", 1)]);
        with_root.apply_layout(NoSubfolder);
        assert_eq!(paths(&with_root), ["a", "b/c"]);
        with_root.apply_layout(Original);
        assert_eq!(paths(&with_root), ["t/a", "t/b/c"]);
        with_root.apply_layout(Subfolder);
        assert_eq!(paths(&with_root), ["t/a", "t/b/c"]);

        let mut single = contents(&[("film.mkv", 1)]);
        single.apply_layout(Subfolder);
        assert_eq!(paths(&single), ["film/film.mkv"]);
        single.apply_layout(Original);
        assert_eq!(paths(&single), ["film.mkv"]);

        // Only one folder goes, even if all files share the next one too.
        let mut nested = contents(&[("t/u/a", 1), ("t/u/b", 1)]);
        nested.apply_layout(NoSubfolder);
        nested.apply_layout(NoSubfolder);
        assert_eq!(paths(&nested), ["u/a", "u/b"]);
    }

    #[test]
    fn renaming() {
        let mut contents = sample();
        let sub = all(&contents)[0].children[0].clone();
        assert_eq!(contents.rename(&sub, " new "), Ok(()));
        assert_eq!(contents.paths()[2], "t/new/c.bin");
        let file = all(&contents)[0].children[1].clone();
        assert_eq!(contents.rename(&file, "A.txt"), Ok(()));
        for (name, message) in [
            ("b9.txt", "The file already exists: 't/b9.txt'."),
            ("a/b", "The name is invalid: \"a/b\""),
            ("..", "The name is invalid: \"..\""),
        ] {
            assert_eq!(contents.rename(&file, name), Err(message.to_owned()));
        }
        assert_eq!(contents.paths()[4], "t/A.txt");
        assert_eq!(contents.rename(&file, "a.txt"), Ok(()));
        assert_eq!(contents.paths()[4], "t/a.txt");
    }
}
