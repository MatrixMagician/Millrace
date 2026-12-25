//! The bars that show the pieces of a torrent. Ported from upstream's `piecesbar.cpp`, `downloadedpiecesbar.cpp` and
//! `pieceavailabilitybar.cpp`.

use crate::texts::tr;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gtk4::gdk::{ModifierType, RGBA};
use gtk4::prelude::*;
use gtk4::{DrawingArea, EventControllerMotion, cairo, glib};
use mr_core::{FileView, TorrentView};
use mr_engine::Metadata;
use mr_net::friendly_unit;

const HEIGHT: i32 = 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Progress,
    Availability,
}

struct Inner {
    kind: Kind,
    torrent: RefCell<Option<Arc<TorrentView>>>,
    /// How many peers have each piece, or 1 for a piece that is there.
    pieces: RefCell<Vec<i32>>,
    /// 1 for a piece that is on its way.
    partial: RefCell<Vec<i32>>,
    /// The pixels of the file under the pointer, from the first to the last.
    highlighted: Cell<Option<(i64, i64)>>,
}

/// The style sheet gives it the color of the pieces, and that of missing pieces as its background.
pub struct PiecesBar {
    pub widget: DrawingArea,
    inner: Rc<Inner>,
}

impl PiecesBar {
    pub fn new(kind: Kind) -> Self {
        let widget = DrawingArea::builder().content_height(HEIGHT).hexpand(true).has_tooltip(true).build();
        widget.add_css_class("pieces");
        let inner = Rc::new(Inner {
            kind,
            torrent: RefCell::default(),
            pieces: RefCell::default(),
            partial: RefCell::default(),
            highlighted: Cell::default(),
        });
        let drawn = Rc::clone(&inner);
        widget.set_draw_func(move |area, context, width, height| {
            // An error stays in the context, which goes away after this.
            let _ = drawn.draw(area.color(), context, width, height);
        });
        let explained = Rc::clone(&inner);
        widget.connect_query_tooltip(move |area, x, _, _, tooltip| {
            let seat = area.display().default_seat();
            let keyboard = seat.and_then(|seat| seat.keyboard());
            let has_shift = keyboard.is_some_and(|keys| keys.modifier_state().contains(ModifierType::SHIFT_MASK));
            let text = explained.explain(area.color(), i64::from(x), i64::from(area.width()), has_shift);
            tooltip.set_markup(text.as_deref());
            text.is_some()
        });
        let motion = EventControllerMotion::new();
        let (pointed, area) = (Rc::clone(&inner), widget.downgrade());
        motion.connect_motion(move |_, x, _| {
            let Some(area) = area.upgrade() else { return };
            let range = pointed.file_at(x as i64, i64::from(area.width()));
            if pointed.highlighted.replace(range) != range {
                area.queue_draw();
            }
        });
        let (left, area) = (Rc::clone(&inner), widget.downgrade());
        motion.connect_leave(move |_| {
            left.highlighted.set(None);
            area.upgrade().inspect(DrawingArea::queue_draw);
        });
        widget.add_controller(motion);
        Self { widget, inner }
    }

    /// Forgets the pieces if it is another torrent.
    pub fn set_torrent(&self, torrent: Option<Arc<TorrentView>>) {
        let id = |torrent: &Option<Arc<TorrentView>>| torrent.as_ref().map(|torrent| torrent.id);
        if id(&torrent) != id(&self.inner.torrent.borrow()) {
            self.inner.highlighted.set(None);
            self.set_pieces(Vec::new(), Vec::new());
        }
        *self.inner.torrent.borrow_mut() = torrent;
    }

    pub fn set_pieces(&self, pieces: Vec<i32>, partial: Vec<i32>) {
        if *self.inner.pieces.borrow() != pieces || *self.inner.partial.borrow() != partial {
            *self.inner.pieces.borrow_mut() = pieces;
            *self.inner.partial.borrow_mut() = partial;
            self.widget.queue_draw();
        }
    }
}

impl Inner {
    fn draw(&self, piece: RGBA, context: &cairo::Context, width: i32, height: i32) -> Result<(), cairo::Error> {
        let count = usize::try_from(width).unwrap_or(0);
        let (pieces, partial) = (scale(&self.pieces.borrow(), count), scale(&self.partial.borrow(), count));
        let on_its_way = partial_color(piece);
        for (x, (value, partial)) in pieces.into_iter().zip(partial).enumerate() {
            let filled = value + partial;
            if filled <= 0.0 {
                continue;
            }
            let color = mix(piece, on_its_way, (partial / filled) as f32);
            set_color(context, color, filled.min(1.0));
            context.rectangle(x as f64, 0.0, 1.0, height.into());
            context.fill()?;
        }
        if let Some((first, last)) = self.highlighted.get() {
            set_color(context, mix(piece, RGBA::BLACK, 0.5), 0.35);
            context.rectangle(first as f64, 0.0, (last - first + 1) as f64, height.into());
            context.fill()?;
        }
        Ok(())
    }

    /// Only for a file that has the piece under the pointer for itself.
    fn file_at(&self, x: i64, width: i64) -> Option<(i64, i64)> {
        let torrent = self.torrent.borrow();
        let (torrent, metadata) = (torrent.as_ref()?, torrent.as_ref()?.metadata.as_ref()?);
        let map = PixelMap::new(metadata, width)?;
        match files_in(torrent, metadata, map.piece_at(x)?)[..] {
            [file] => map.pixels_of(file),
            _ => None,
        }
    }

    fn explain(&self, piece: RGBA, x: i64, width: i64, has_shift: bool) -> Option<String> {
        let torrent = self.torrent.borrow();
        let torrent = torrent.as_ref()?;
        if let Some(metadata) = torrent.metadata.as_ref().filter(|_| has_shift) {
            let index = PixelMap::new(metadata, width)?.piece_at(x)?;
            let files = files_in(torrent, metadata, index);
            let title = match files[..] {
                [] => return None,
                [file] if file.size == piece_size(metadata, index) => tr("PiecesBar", "File in this piece:"),
                [_] => tr("PiecesBar", "File in these pieces:"),
                _ => tr("PiecesBar", "Files in this piece:"),
            };
            let line = |file: &&FileView| {
                let path = glib::markup_escape_text(file.path.as_str());
                format!("\n{}  {path}", friendly_unit(file.size.try_into().ok()))
            };
            return Some(title.into_owned() + &files.iter().map(line).collect::<String>());
        }
        let line = |color: RGBA, text: &str| {
            let part = |part: f32| (part * 255.0).round() as u8;
            let (red, green, blue) = (part(color.red()), part(color.green()), part(color.blue()));
            format!("<span color=\"#{red:02x}{green:02x}{blue:02x}\">■</span> {text}\n")
        };
        let legend = match self.kind {
            Kind::Progress => {
                let partial = line(partial_color(piece), &tr("DownloadedPiecesBar", "Partial pieces"));
                let missing = tr("DownloadedPiecesBar", "Missing pieces");
                let completed = line(piece, &tr("DownloadedPiecesBar", "Completed pieces"));
                format!("□ {missing}\n{partial}{completed}")
            }
            Kind::Availability => {
                let unavailable = tr("PieceAvailabilityBar", "Unavailable pieces");
                format!("□ {unavailable}\n{}", line(piece, &tr("PieceAvailabilityBar", "Available pieces")))
            }
        };
        let hint = if has_shift {
            tr("PiecesBar", "Wait until metadata become available to see detailed information")
        } else {
            tr("PiecesBar", "Hold Shift key for detailed information")
        };
        Some(legend + &hint)
    }
}

fn set_color(context: &cairo::Context, color: RGBA, alpha: f64) {
    context.set_source_rgba(color.red().into(), color.green().into(), color.blue().into(), alpha);
}

fn mix(from: RGBA, to: RGBA, ratio: f32) -> RGBA {
    let part = |from: f32, to: f32| from * (1.0 - ratio) + to * ratio;
    RGBA::new(part(from.red(), to.red()), part(from.green(), to.green()), part(from.blue(), to.blue()), 1.0)
}

thread_local! {
    static PARTIAL: Cell<Option<RGBA>> = const { Cell::new(None) };
}

/// The color of a theme for pieces that are on their way. A style sheet has no place for a second color of the text.
pub fn set_partial_color(color: Option<RGBA>) {
    PARTIAL.set(color);
}

/// Without a theme it is green, with the saturation and lightness of the color for pieces.
fn partial_color(piece: RGBA) -> RGBA {
    if let Some(color) = PARTIAL.get() {
        return color;
    }
    let parts = [piece.red(), piece.green(), piece.blue()];
    let (max, min) = (parts.into_iter().fold(0.0, f32::max), parts.into_iter().fold(1.0, f32::min));
    // The hue decides only which of the parts is the largest one.
    RGBA::new(min, max, min, 1.0)
}

/// The average of the pieces behind each pixel, where 1 stands for the largest value of all.
fn scale(pieces: &[i32], width: usize) -> Vec<f64> {
    let max = pieces.iter().copied().max().unwrap_or(0);
    if max <= 0 || width == 0 {
        return vec![0.0; width];
    }
    let ratio = pieces.len() as f64 / width as f64;
    let pixel = |x: usize| {
        let (from, to) = (x as f64 * ratio, (x + 1) as f64 * ratio);
        let last = (to.ceil() as usize).min(pieces.len());
        let covered = |index: usize| (to.min((index + 1) as f64) - from.max(index as f64)).max(0.0);
        let sum: f64 = (from as usize..last).map(|index| covered(index) * f64::from(pieces[index])).sum();
        (sum / (ratio * f64::from(max))).min(1.0)
    };
    (0..width).map(pixel).collect()
}

/// Relates the pixels of a bar to the bytes of a torrent.
struct PixelMap<'a> {
    metadata: &'a Metadata,
    bytes_per_pixel: i64,
    width: i64,
}

impl<'a> PixelMap<'a> {
    /// `None` for a torrent with fewer bytes than the bar has pixels.
    fn new(metadata: &'a Metadata, width: i64) -> Option<Self> {
        let is_usable = width > 0 && metadata.total_size >= width && metadata.piece_length > 0;
        is_usable.then(|| Self { metadata, bytes_per_pixel: metadata.total_size / width, width })
    }

    fn piece_at(&self, x: i64) -> Option<i64> {
        let byte = x * self.bytes_per_pixel + self.bytes_per_pixel / 2;
        (0..self.width).contains(&x).then(|| byte / i64::from(self.metadata.piece_length))
    }

    fn pixels_of(&self, file: &FileView) -> Option<(i64, i64)> {
        let entry = self.metadata.files.get(usize::try_from(file.engine_index).ok()?)?;
        let length = i64::from(self.metadata.piece_length);
        let (first, last) = (entry.offset / length, (entry.offset + entry.size - 1) / length);
        let end = last * length + piece_size(self.metadata, last) - 1;
        Some((first * length / self.bytes_per_pixel, end / self.bytes_per_pixel))
    }
}

/// The last piece may be smaller than the others.
fn piece_size(metadata: &Metadata, index: i64) -> i64 {
    let length = i64::from(metadata.piece_length);
    length.min(metadata.total_size - index * length)
}

/// Without padding and empty files.
fn files_in<'a>(torrent: &'a TorrentView, metadata: &Metadata, piece: i64) -> Vec<&'a FileView> {
    let start = piece * i64::from(metadata.piece_length);
    let end = start + piece_size(metadata, piece);
    let is_inside = |file: &&FileView| {
        let entry = usize::try_from(file.engine_index).ok().and_then(|index| metadata.files.get(index));
        entry.is_some_and(|entry| entry.size > 0 && entry.offset < end && entry.offset + entry.size > start)
    };
    torrent.files.iter().filter(is_inside).collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mr_core::{FileView, TorrentView};
    use mr_engine::{FileEntry, InfoHashes, Metadata};

    use super::{PixelMap, files_in, scale};
    use crate::testing::torrent;

    #[test]
    fn pixels_average_their_pieces() {
        assert_eq!(scale(&[], 3), [0.0; 3]);
        assert_eq!(scale(&[0, 0], 2), [0.0; 2]);
        assert_eq!(scale(&[1, 0], 4), [1.0, 1.0, 0.0, 0.0]);
        assert_eq!(scale(&[1, 1, 0, 1], 2), [1.0, 0.5]);
        assert_eq!(scale(&[4, 2, 0, 0], 2), [0.75, 0.0]);
        // The middle piece counts half for each of the two pixels.
        let shares = scale(&[1, 1, 0], 2);
        assert!((shares[0] - 1.0).abs() < 1e-9 && (shares[1] - 1.0 / 3.0).abs() < 1e-9, "{shares:?}");
    }

    /// Two files and an empty one in pieces of 100 bytes, with 10 bytes for each of 25 pixels.
    fn example() -> TorrentView {
        let entry = |path: &str, offset, size| FileEntry { path: path.to_owned(), size, offset, is_pad: false };
        let files = vec![entry("a", 0, 150), entry("empty", 150, 0), entry("b", 150, 100)];
        let view = |(index, entry): (i32, &FileEntry)| FileView {
            path: mr_config::Utf8Path::new(&entry.path).into(),
            size: entry.size,
            priority: 1,
            progress: 0.0,
            disk_path: mr_config::Utf8Path::new(&entry.path).into(),
            engine_index: index,
        };
        let views: Vec<_> = (0..).zip(&files).map(view).collect();
        let metadata = Metadata {
            name: "t".to_owned(),
            info_hashes: InfoHashes::default(),
            piece_length: 100,
            num_pieces: 3,
            total_size: 250,
            is_private: false,
            files,
        };
        TorrentView { files: views.into(), metadata: Some(Arc::new(metadata)), ..torrent() }
    }

    #[test]
    fn pixels_lead_to_files() {
        let torrent = example();
        let metadata = torrent.metadata.as_deref().unwrap();
        let map = PixelMap::new(metadata, 25).unwrap();
        assert_eq!([0, 9, 10, 24].map(|x| map.piece_at(x)), [Some(0), Some(0), Some(1), Some(2)]);
        assert_eq!((map.piece_at(-1), map.piece_at(25)), (None, None));
        let names =
            |piece| files_in(&torrent, metadata, piece).iter().map(|file| file.path.as_str()).collect::<Vec<_>>();
        assert_eq!([names(0), names(1), names(2)], [vec!["a"], vec!["a", "b"], vec!["b"]]);
        // Whole pieces, up to the end of the shorter last one.
        assert_eq!(map.pixels_of(&torrent.files[0]), Some((0, 19)));
        assert_eq!(map.pixels_of(&torrent.files[2]), Some((10, 24)));
        assert!(PixelMap::new(metadata, 251).is_none());
    }
}
