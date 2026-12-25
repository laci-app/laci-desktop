//! What the list and the grid show. Rows are made only when they come into view,
//! so a folder with 10,000 files costs no more than a small one.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::mpsc::{self, Sender};
use std::thread;

use slint::{Image, Model, ModelNotify, ModelTracker, Rgba8Pixel, SharedPixelBuffer, VecModel};

use crate::entry::{Entry, Filter, Group, Parts, is_hidden, kind_name, part};
use crate::system::{format_size, format_time};
use crate::{Line, Row, thousands};
use crate::thumbs::{Job, Loader, Pixels};

/// Pictures kept in memory. The ones not shown for the longest time go first.
const CACHE_BYTES: usize = 48 << 20;

/// Types where a picture of the content helps to recognise the file.
const HAS_PICTURE: [&str; 21] = [
    "jpg", "jpeg", "png", "gif", "bmp", "webp", "heic", "heif", "tif", "tiff", "avif", "svg", "pdf",
    "mp4", "mov", "mkv", "avi", "webm", "docx", "xlsx", "pptx",
];

/// Every file of these types has its own icon.
const OWN_ICON: [&str; 5] = ["exe", "lnk", "ico", "url", "cur"];

struct Cached {
    image: Option<Image>,
    bytes: usize,
    used: u64,
}

struct Pictures {
    loader: Loader,
    cache: HashMap<Job, Cached>,
    bytes: usize,
    clock: u64,
    asked: HashMap<Job, Vec<usize>>,
}

/// How the list looks.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    pub view: View,
    /// 0 small to 3 very big, for the grid.
    pub tile: usize,
    /// Low rows, so that more of them fit.
    pub dense: bool,
    pub parts: Parts,
    /// ".pdf" at the end of the name.
    pub endings: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    /// Folders as cards, files in a table.
    Cards,
    Grid,
    /// Everything in one table.
    Table,
}

/// Width of a tile with its gap, and the height of its picture.
const TILES: [(f32, f32); 4] = [(124.0, 56.0), (172.0, 104.0), (250.0, 168.0), (350.0, 256.0)];
const TILE_GAP: f32 = 6.0;
/// The scroll bar needs this room at the right of the tiles.
pub const EDGE: f32 = 10.0;

pub struct Files {
    all: RefCell<Vec<Entry>>,
    /// The places in `all` that pass the filter, in the order of the list.
    shown: RefCell<Vec<usize>>,
    filter: Cell<Filter>,
    searching: Cell<bool>,
    selected: RefCell<BTreeSet<usize>>,
    look: Cell<Look>,
    width: Cell<f32>,
    layout: RefCell<Layout>,
    /// These wait to be moved, so they are pale.
    cut: RefCell<Vec<PathBuf>>,
    scale: Cell<f32>,
    pictures: RefCell<Pictures>,
    counts: RefCell<HashMap<PathBuf, Count>>,
    counter: Sender<(usize, PathBuf)>,
    lines: ModelNotify,
    /// The tiles of the lines in view. They stay the same while they change, because
    /// new ones would forget the first half of a double click.
    tiles: RefCell<HashMap<usize, Weak<VecModel<Row>>>>,
}

impl Files {
    pub fn new(loader: Loader, counted: impl Fn(usize, PathBuf, Option<usize>) + Send + 'static) -> Rc<Self> {
        Rc::new(Self {
            all: RefCell::default(),
            shown: RefCell::default(),
            filter: Cell::default(),
            searching: Cell::new(false),
            selected: RefCell::default(),
            look: Cell::new(Look { view: View::Cards, tile: 1, dense: false, parts: Parts::None, endings: true }),
            width: Cell::new(0.0),
            layout: RefCell::default(),
            tiles: RefCell::default(),
            cut: RefCell::default(),
            scale: Cell::new(1.0),
            pictures: RefCell::new(Pictures {
                loader,
                cache: HashMap::new(),
                bytes: 0,
                clock: 0,
                asked: HashMap::new(),
            }),
            counts: RefCell::default(),
            counter: count_folders(counted),
            lines: ModelNotify::default(),
        })
    }

    pub fn set(&self, items: Vec<Entry>, searching: bool) {
        {
            let mut pictures = self.pictures.borrow_mut();
            pictures.loader.clear();
            pictures.asked.clear();
        }
        *self.all.borrow_mut() = items;
        // Old numbers stay on screen until the new ones are there.
        let mut counts = self.counts.borrow_mut();
        if counts.len() > 5000 {
            counts.clear();
        }
        counts.values_mut().for_each(|c| c.asked = false);
        drop(counts);
        self.searching.set(searching);
        self.apply_filter();
    }

    pub fn filter(&self) -> Filter {
        self.filter.get()
    }

    pub fn set_filter(&self, filter: Filter) {
        self.filter.set(filter);
        self.apply_filter();
    }

    fn apply_filter(&self) {
        let filter = self.filter.get();
        let by = self.look.get().parts;
        let all = self.all.borrow();
        let mut shown: Vec<usize> = (0..all.len()).filter(|&i| filter.allows(&all[i])).collect();
        if by != Parts::None && !self.searching.get() {
            // Stable, so within a part the chosen order stays.
            shown.sort_by_cached_key(|&i| part(&all[i], by).0);
        }
        drop(all);
        *self.shown.borrow_mut() = shown;
        self.selected.borrow_mut().clear();
        self.lay_out();
    }

    pub fn look(&self) -> Look {
        self.look.get()
    }

    pub fn set_look(&self, look: Look) {
        let old = self.look.replace(look);
        if old.parts != look.parts {
            self.apply_filter();
        } else if old != look {
            self.lay_out();
        }
    }

    pub fn set_width(&self, width: f32) {
        self.width.set(width);
        if self.layout.borrow().columns != self.columns() {
            self.lay_out();
        }
    }

    /// Cards for folders keep one size, else they would push the files away.
    fn tile(&self) -> (f32, f32) {
        let look = self.look.get();
        TILES[if look.view == View::Grid { look.tile.min(3) } else { 1 }]
    }

    fn columns(&self) -> usize {
        ((self.width.get() - EDGE + TILE_GAP) / self.tile().0).max(1.0) as usize
    }

    fn lay_out(&self) {
        let (look, searching) = (self.look.get(), self.searching.get());
        let mut parts: Vec<Part> = Vec::new();
        {
            let (all, shown) = (self.all.borrow(), self.shown.borrow());
            // Results are one mixed list, best first.
            let split = !searching && !(look.view == View::Table && look.parts == Parts::None);
            for (i, &place) in shown.iter().enumerate() {
                let entry = &all[place];
                let title = if split { part(entry, look.parts).1 } else { String::new() };
                if parts.last().is_none_or(|p| p.title != title) {
                    parts.push(Part { title, start: i, end: i, folders: 0 });
                }
                let last = parts.last_mut().expect("just pushed");
                last.end = i + 1;
                last.folders += usize::from(entry.is_dir && last.folders == i - last.start);
            }
        }
        // Results show where each file is, and only a table has room for that.
        let view = if searching && look.view == View::Cards { View::Table } else { look.view };
        // A result has a second line of text.
        let row = if look.dense && !searching { 32.0 } else { 44.0 };
        let sizes = Sizes { tile: self.tile().1 + 80.0, row };
        *self.layout.borrow_mut() = Layout::new(&parts, view, self.columns(), sizes);
        self.tiles.borrow_mut().clear();
        self.lines.reset();
    }

    pub fn set_cut(&self, files: Vec<PathBuf>) {
        let old = self.cut.replace(files.clone());
        for index in self.find(&old).into_iter().chain(self.find(&files)) {
            self.row_changed(index);
        }
    }

    /// How many files of each type there are, for the filter buttons.
    pub fn groups(&self) -> BTreeMap<Group, usize> {
        let mut groups = BTreeMap::new();
        for entry in self.all.borrow().iter().filter(|e| self.filter.get().is_recent(e)) {
            *groups.entry(Group::of(&entry.name, entry.is_dir)).or_default() += 1;
        }
        groups
    }

    /// With the ones that the filter hides.
    pub fn all(&self) -> Vec<Entry> {
        self.all.borrow().clone()
    }

    pub fn count_all(&self) -> usize {
        self.all.borrow().len()
    }

    pub fn change(&self, edit: impl FnOnce(&mut Vec<Entry>)) {
        let mut items = self.all.take();
        edit(&mut items);
        self.set(items, self.searching.get());
    }

    pub fn len(&self) -> usize {
        self.shown.borrow().len()
    }

    pub fn get(&self, index: usize) -> Option<Entry> {
        let place = *self.shown.borrow().get(index)?;
        self.all.borrow().get(place).cloned()
    }

    /// The places in the list of these files.
    pub fn find(&self, paths: &[PathBuf]) -> Vec<usize> {
        let (all, shown) = (self.all.borrow(), self.shown.borrow());
        (0..shown.len()).filter(|&i| paths.contains(&all[shown[i]].path)).collect()
    }

    pub fn is_same(&self, list: &[Entry]) -> bool {
        !self.searching.get() && *self.all.borrow() == list
    }

    /// Whether these results are the ones on screen.
    pub fn is_same_result(&self, list: &[Entry]) -> bool {
        self.searching.get() && !list.is_empty() && *self.all.borrow() == list
    }

    pub fn has_missing(&self) -> bool {
        self.all.borrow().iter().any(|e| e.path.symlink_metadata().is_err())
    }

    pub fn is_searching(&self) -> bool {
        self.searching.get()
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.selected.borrow().contains(&index)
    }

    pub fn selection(&self) -> Vec<Entry> {
        self.selected.borrow().iter().filter_map(|&i| self.get(i)).collect()
    }

    pub fn select(&self, wanted: impl IntoIterator<Item = usize>) {
        let wanted: BTreeSet<usize> = wanted.into_iter().filter(|&i| i < self.len()).collect();
        let before = self.selected.replace(wanted.clone());
        for &index in before.symmetric_difference(&wanted) {
            self.row_changed(index);
        }
    }

    pub fn toggle(&self, index: usize) {
        let mut wanted = self.selected.borrow().clone();
        if !wanted.remove(&index) {
            wanted.insert(index);
        }
        self.select(wanted);
    }

    pub fn set_scale(&self, scale: f32) {
        self.scale.set(scale);
    }

    /// A worker finished a picture.
    pub fn picture_ready(&self, job: Job, pixels: Option<Pixels>) {
        let rows = {
            let mut pictures = self.pictures.borrow_mut();
            let rows = pictures.asked.remove(&job).unwrap_or_default();
            pictures.keep(job, pixels);
            rows
        };
        for index in rows {
            self.row_changed(index);
        }
    }

    /// A big picture of one file for the pane at the right. Empty until it is ready.
    pub fn preview(&self, entry: &Entry, side: f32) -> Image {
        let side = (side * self.scale.get()).round() as u32;
        self.pictures.borrow_mut().find(usize::MAX, entry, side, true).unwrap_or_default()
    }

    fn row_changed(&self, index: usize) {
        if index < self.len() {
            let layout = self.layout.borrow();
            let line = layout.line_of(index);
            let Some(Slot::Tiles(first, _)) = layout.slots.get(line) else { return self.lines.row_changed(line) };
            // A line that is not in view has no tiles, and is made anew when it comes.
            let tiles = self.tiles.borrow().get(&line).and_then(Weak::upgrade);
            if let (Some(tiles), Some(row)) = (tiles, self.row(index, self.tile().1, true)) {
                tiles.set_row_data(index - first, row);
            }
        }
    }

    fn row(&self, index: usize, side: f32, grid: bool) -> Option<Row> {
        let entry = &self.get(index)?;
        let side = (side * self.scale.get()).round() as u32;
        let place = match entry.path.parent() {
            Some(parent) if self.searching.get() => parent.to_string_lossy().as_ref().into(),
            _ => Default::default(),
        };
        let inside = if entry.is_dir { self.count_in(index, &entry.path) } else { None };
        let size = match inside {
            Some(0) => "Kosong".into(),
            Some(count) => format!("{} item", thousands(count)),
            None if entry.is_dir => String::new(),
            None => format_size(entry.size),
        };
        let group = Group::of(&entry.name, entry.is_dir);
        let name = match entry.path.file_stem() {
            Some(stem) if !entry.is_dir && !self.look.get().endings => stem.to_string_lossy().into_owned(),
            _ => entry.name.clone(),
        };
        Some(Row {
            name: name.into(),
            kind: kind_name(entry).into(),
            faded: self.cut.borrow().contains(&entry.path),
            place,
            modified: entry.modified.map(format_time).unwrap_or_default().into(),
            size: size.into(),
            is_dir: entry.is_dir,
            full: inside.is_some_and(|count| count > 0),
            icon: group.icon().into(),
            paper: paper(entry).into(),
            picture: self.pictures.borrow_mut().find(index, entry, side, grid).unwrap_or_default(),
            selected: self.is_selected(index),
            blank: false,
        })
    }

    /// How many items are in a folder. The first time it is asked for, not yet known.
    fn count_in(&self, index: usize, folder: &Path) -> Option<usize> {
        let mut counts = self.counts.borrow_mut();
        let known = counts.entry(folder.to_owned()).or_default();
        if !std::mem::replace(&mut known.asked, true) {
            // The thread ends only together with the program.
            let _ = self.counter.send((index, folder.to_owned()));
        }
        known.items
    }

    pub fn count_ready(&self, index: usize, folder: &Path, items: Option<usize>) {
        if let Some(known) = self.counts.borrow_mut().get_mut(folder) {
            known.items = items;
        }
        if self.get(index).is_some_and(|e| e.path == folder) {
            self.row_changed(index);
        }
    }

    /// The line that a file is in.
    pub fn line_of(&self, index: usize) -> usize {
        // With the first file the title above it comes into view too.
        if index == 0 { 0 } else { self.layout.borrow().line_of(index) }
    }

    /// The file above or below this one.
    pub fn next_line(&self, index: usize, down: bool) -> usize {
        self.layout.borrow().next_line(index, down)
    }

    /// Whether a file has others beside it.
    pub fn in_tiles(&self, index: usize) -> bool {
        let layout = self.layout.borrow();
        matches!(layout.slots.get(layout.line_of(index)), Some(Slot::Tiles(..)))
    }

    /// The files that a frame drawn with the mouse touches.
    pub fn within(&self, x: (f32, f32), y: (f32, f32)) -> BTreeSet<usize> {
        self.layout.borrow().within(x, y, self.width.get() - EDGE)
    }

    pub fn selected(&self) -> BTreeSet<usize> {
        self.selected.borrow().clone()
    }
}

#[derive(Default)]
struct Count {
    asked: bool,
    items: Option<usize>,
}

/// Counts what is in folders, one after the other.
fn count_folders(done: impl Fn(usize, PathBuf, Option<usize>) + Send + 'static) -> Sender<(usize, PathBuf)> {
    let (send, receive) = mpsc::channel::<(usize, PathBuf)>();
    thread::spawn(move || {
        for (index, folder) in receive {
            let visible = |item: &std::fs::DirEntry| item.metadata().is_ok_and(|m| !is_hidden(&m));
            let items = std::fs::read_dir(&folder).ok().map(|items| items.flatten().filter(visible).count());
            done(index, folder, items);
        }
    });
    send
}

/// "PDF", "XLSX". A long ending is only a dot in the name.
pub fn paper(entry: &Entry) -> String {
    let end = entry.path.extension().unwrap_or_default().to_string_lossy().to_uppercase();
    if end.is_empty() || end.len() > 5 { "FILE".into() } else { end }
}

/// Files that belong together. Its folders come first.
struct Part {
    title: String,
    start: usize,
    end: usize,
    folders: usize,
}

#[derive(Clone, Copy, Default)]
struct Sizes {
    tile: f32,
    row: f32,
}

#[derive(Clone, PartialEq, Debug)]
enum Slot {
    Title(String),
    /// The names of the columns.
    Head,
    /// First file, and the one after the last.
    Tiles(usize, usize),
    /// A file, and whether it is the last of its table.
    Row(usize, bool),
}

/// Which files stand in which line, and how high the lines are.
#[derive(Default)]
struct Layout {
    slots: Vec<Slot>,
    /// The line of each file.
    lines: Vec<u32>,
    columns: usize,
    sizes: Sizes,
}

impl Layout {
    fn new(parts: &[Part], view: View, columns: usize, sizes: Sizes) -> Self {
        let mut layout = Self { columns, sizes, ..Default::default() };
        for part in parts {
            if !part.title.is_empty() {
                layout.slots.push(Slot::Title(part.title.clone()));
            }
            let tiles_end = match view {
                View::Grid => part.end,
                View::Cards => part.start + part.folders,
                View::Table => part.start,
            };
            for first in (part.start..tiles_end).step_by(columns) {
                let end = (first + columns).min(tiles_end);
                layout.lines.extend((first..end).map(|_| layout.slots.len() as u32));
                layout.slots.push(Slot::Tiles(first, end));
            }
            if view == View::Cards && tiles_end < part.end {
                layout.slots.push(Slot::Head);
            }
            for file in tiles_end..part.end {
                layout.lines.push(layout.slots.len() as u32);
                layout.slots.push(Slot::Row(file, file + 1 == part.end));
            }
        }
        layout
    }

    fn height(&self, slot: &Slot) -> f32 {
        match slot {
            Slot::Title(_) => 46.0,
            Slot::Head => 44.0,
            Slot::Tiles(..) => self.sizes.tile,
            // Room for the round edge of the table.
            Slot::Row(_, last) => self.sizes.row + if *last { 6.0 } else { 0.0 },
        }
    }

    fn line_of(&self, index: usize) -> usize {
        self.lines.get(index).map_or(0, |&line| line as usize)
    }

    fn next_line(&self, index: usize, down: bool) -> usize {
        let line = self.line_of(index);
        let column = match self.slots.get(line) {
            Some(Slot::Tiles(first, _)) => index - first,
            _ => 0,
        };
        let to = |slot: &Slot| match slot {
            Slot::Tiles(first, end) => Some((first + column).min(end - 1)),
            Slot::Row(file, _) => Some(*file),
            _ => None,
        };
        let found = if down {
            self.slots.iter().skip(line + 1).find_map(to)
        } else {
            self.slots[..line.min(self.slots.len())].iter().rev().find_map(to)
        };
        found.unwrap_or(index)
    }

    fn within(&self, x: (f32, f32), y: (f32, f32), width: f32) -> BTreeSet<usize> {
        let mut found = BTreeSet::new();
        let mut top = 0.0;
        for slot in &self.slots {
            let bottom = top + self.height(slot);
            if top > y.1 {
                break;
            }
            if bottom >= y.0 {
                match slot {
                    Slot::Row(file, _) => {
                        found.insert(*file);
                    }
                    Slot::Tiles(first, end) => {
                        let step = (width + TILE_GAP) / self.columns as f32;
                        let left = |file: usize| (file - first) as f32 * step;
                        found.extend((*first..*end).filter(|&f| left(f) <= x.1 && left(f) + step - TILE_GAP >= x.0));
                    }
                    _ => {}
                }
            }
            top = bottom;
        }
        found
    }
}

impl Pictures {
    /// A picture of the content, or for programs and shortcuts their own icon. The list
    /// shows only the icons.
    fn find(&mut self, index: usize, entry: &Entry, size: u32, content: bool) -> Option<Image> {
        let extension = entry.path.extension().filter(|_| !entry.is_dir)?.to_string_lossy().to_lowercase();
        let icon = OWN_ICON.contains(&extension.as_str());
        if !icon && !(content && HAS_PICTURE.contains(&extension.as_str())) {
            return None;
        }
        let modified = entry.modified.filter(|_| !icon);
        self.cached_or_ask(index, Job { path: entry.path.clone(), size, icon, modified })
    }

    fn cached_or_ask(&mut self, index: usize, job: Job) -> Option<Image> {
        self.clock += 1;
        if let Some(cached) = self.cache.get_mut(&job) {
            cached.used = self.clock;
            return cached.image.clone();
        }
        let rows = self.asked.entry(job.clone()).or_default();
        if !rows.contains(&index) {
            rows.push(index);
        }
        self.loader.request(job);
        None
    }

    fn keep(&mut self, job: Job, pixels: Option<Pixels>) {
        let bytes = pixels.as_ref().map_or(0, |p| p.rgba.len());
        let image = pixels.map(|p| {
            Image::from_rgba8_premultiplied(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
                &p.rgba, p.width, p.height,
            ))
        });
        self.clock += 1;
        self.bytes += bytes;
        if let Some(old) = self.cache.insert(job, Cached { image, bytes, used: self.clock }) {
            self.bytes -= old.bytes;
        }
        if self.bytes > CACHE_BYTES {
            // Free a quarter at once, so this sort does not run for every picture.
            let mut oldest: Vec<_> = self.cache.iter().map(|(j, c)| (c.used, j.clone())).collect();
            oldest.sort_unstable_by_key(|(used, _)| *used);
            for (_, job) in oldest {
                if self.bytes <= CACHE_BYTES / 4 * 3 {
                    break;
                }
                if let Some(old) = self.cache.remove(&job) {
                    self.bytes -= old.bytes;
                }
            }
        }
    }
}

/// The lines on screen. A line is a title, a row, or several tiles.
pub struct LineModel(pub Rc<Files>);

impl Model for LineModel {
    type Data = Line;
    fn row_count(&self) -> usize {
        self.0.layout.borrow().slots.len()
    }
    fn row_data(&self, line: usize) -> Option<Line> {
        let files = &self.0;
        let layout = files.layout.borrow();
        let slot = layout.slots.get(line)?;
        let height = layout.height(slot);
        let empty = Line { height, ..Default::default() };
        Some(match slot {
            Slot::Title(title) => Line { title: title.into(), ..empty },
            Slot::Head => Line { kind: 1, ..empty },
            Slot::Tiles(first, end) => {
                let known = files.tiles.borrow().get(&line).and_then(Weak::upgrade);
                let cells = known.unwrap_or_else(|| {
                    let cells = (*first..first + layout.columns).map(|i| {
                        let blank = Row { blank: true, ..Default::default() };
                        Some(i).filter(|i| i < end).and_then(|i| files.row(i, files.tile().1, true)).unwrap_or(blank)
                    });
                    let cells = Rc::new(VecModel::from_iter(cells));
                    files.tiles.borrow_mut().insert(line, Rc::downgrade(&cells));
                    cells
                });
                Line { kind: 2, first: *first as i32, cells: cells.into(), ..empty }
            }
            Slot::Row(file, last) => {
                Line { kind: 3, first: *file as i32, last: *last, file: files.row(*file, 20.0, false)?, ..empty }
            }
        })
    }
    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.0.lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_of_every_view() {
        // 5 folders and 4 files, 3 in a line.
        let parts = [
            Part { title: "Folder".into(), start: 0, end: 5, folders: 5 },
            Part { title: "File".into(), start: 5, end: 9, folders: 0 },
        ];
        let sizes = Sizes { tile: 100.0, row: 40.0 };
        let cards = Layout::new(&parts, View::Cards, 3, sizes);
        use Slot::*;
        assert_eq!(cards.slots, [
            Title("Folder".into()), Tiles(0, 3), Tiles(3, 5),
            Title("File".into()), Head, Row(5, false), Row(6, false), Row(7, false), Row(8, true),
        ]);
        assert_eq!((0..9).map(|i| cards.line_of(i)).collect::<Vec<_>>(), [1, 1, 1, 2, 2, 5, 6, 7, 8]);
        let steps = |layout: &Layout, down| (0..9).map(|i| layout.next_line(i, down)).collect::<Vec<_>>();
        assert_eq!(steps(&cards, true), [3, 4, 4, 5, 5, 6, 7, 8, 8]);
        assert_eq!(steps(&cards, false), [0, 1, 2, 0, 1, 3, 5, 6, 7]);
        // Tiles are 100 wide with a gap of 6, and the first line starts below its title.
        let hit = |x, y| cards.within(x, y, 312.0).into_iter().collect::<Vec<_>>();
        assert_eq!(hit((110.0, 120.0), (50.0, 60.0)), [1]);
        assert_eq!(hit((0.0, 312.0), (0.0, 250.0)), [0, 1, 2, 3, 4]);
        assert!(hit((0.0, 5.0), (0.0, 20.0)).is_empty());
        assert_eq!(hit((300.0, 310.0), (340.0, 9999.0)), [5, 6, 7, 8]);

        let grid = Layout::new(&parts, View::Grid, 3, sizes);
        assert_eq!(steps(&grid, true), [3, 4, 4, 5, 6, 8, 8, 8, 8]);
        let table = Layout::new(&[Part { title: String::new(), start: 0, end: 9, folders: 5 }], View::Table, 3, sizes);
        assert!(table.slots.len() == 9 && table.next_line(0, true) == 1);
        let empty = Layout::new(&[], View::Cards, 3, sizes);
        assert_eq!((empty.line_of(0), empty.next_line(0, true)), (0, 0));
    }
}
