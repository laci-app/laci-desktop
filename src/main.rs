#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod archive;
mod cleanup;
mod clipboard;
mod contents;
mod convert;
mod entry;
mod files;
mod http;
mod index;
mod install;
mod laptop;
mod look;
mod ops;
mod pdf;
mod pdf_edit;
mod pdf_stamp;
mod phone;
mod pictures;
mod programs;
mod scan;
mod secure;
mod shell;
mod system;
mod task;
mod thumbs;
mod tree;
mod watch;

use std::cell::{Cell, RefCell};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::winit_030::{EventResult, WinitWindowAccessor, winit};
use slint::{
    ComponentHandle, Image, LogicalPosition, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString,
    Timer, TimerMode, VecModel,
};

use actions::Action;
use convert::Media;
use entry::{Entry, Filter, Group, Parts, SortBy};
use files::{Files, LineModel, Look, View};
use look::{Desk, Root};
use ops::{Change, Done};
use phone::{News, Phone};
use secure::Identity;
use system::{Settings, format_size};
use task::{Outcome, Progress};
use thumbs::Loader;
use tree::Tree;
use watch::Names;

slint::include_modules!();

const MAX_HITS: usize = 300;
/// With a filter on the date so many are looked at, because the index knows no dates.
// ponytail: a newer file below the best 2000 names is missed; keep dates in the index if that hurts.
const MAX_DATED: usize = 2000;
/// Places in the sidebar that are not folders.
const RECENT: &str = "shell:Recent";
const TRASH: &str = "shell:RecycleBinFolder";
const PREVIEW: f32 = 232.0;
/// In the order of `SortBy`, as they are saved.
const SORTS: [SortBy; 5] = [SortBy::Name, SortBy::Modified, SortBy::Size, SortBy::Kind, SortBy::Created];

/// One tab: where it is and where it was.
#[derive(Clone, Default)]
struct Trail {
    here: PathBuf,
    /// What is on screen in place of the folder. Only kept here while another tab is open.
    results: Option<Results>,
    back: Vec<Step>,
    forward: Vec<Step>,
}

/// A place in the history of a tab.
#[derive(Clone)]
struct Step {
    here: PathBuf,
    results: Option<Results>,
}

/// A list that is not a folder, exactly as it was left: a search, or what a tool found.
#[derive(Clone)]
struct Results {
    query: SharedString,
    filter: Filter,
    label: SharedString,
    title: SharedString,
    summary: SharedString,
    message: SharedString,
    sort_column: i32,
    list: Vec<Entry>,
    selected: std::collections::BTreeSet<usize>,
    cursor: i32,
    scroll: f32,
}

/// What the open dialog is for.
#[derive(Clone)]
enum Ask {
    /// A new ZIP with a password.
    LockZip(Vec<PathBuf>),
    OpenZip(PathBuf),
    Laptop(Vec<PathBuf>),
    NewFolder,
    /// With this ending.
    NewFile(&'static str),
    Contents,
    Rename(PathBuf),
    RenameMany(Vec<Entry>),
    ReplaceInNames(Vec<Entry>),
    TakePages(PathBuf, usize),
    Resize(Vec<PathBuf>),
    Tidy(Vec<(PathBuf, PathBuf)>),
}

/// What a finished job shows.
enum Finished {
    /// New files, which undo can remove again.
    Made(String, Vec<PathBuf>),
    Say(String),
    /// This ZIP needs a password. The text says why it is asked.
    Locked(PathBuf, String),
    /// Files to look through, with some already selected.
    List { title: String, summary: String, list: Vec<Entry>, selected: Vec<usize>, empty: String },
}

struct State {
    ui: AppWindow,
    files: Rc<Files>,
    /// All tabs. The open one is kept up to date.
    tabs: RefCell<Vec<Trail>>,
    active: Cell<usize>,
    sort: Cell<(SortBy, bool)>,
    /// Where a Shift selection starts.
    anchor: Cell<usize>,
    names: Arc<RwLock<Names>>,
    /// The folder on screen, for the thread that watches for changes.
    open: Arc<Mutex<PathBuf>>,
    /// Raised for every folder or search, so a late answer to an old one is ignored.
    ticket: Arc<AtomicU64>,
    menu: RefCell<Vec<Action>>,
    submenu: RefCell<Vec<Action>>,
    /// What "Buka dengan" offers at the moment.
    programs: RefCell<Vec<programs::Program>>,
    /// What the button on the notice opens.
    made: RefCell<PathBuf>,
    ask: RefCell<Option<Ask>>,
    /// A change of files is running. An undo now would take back the one before it.
    changing: Cell<u32>,
    undo: RefCell<Vec<(Done, Option<Change>)>>,
    /// What was undone last is at the end.
    redo: RefCell<Vec<Vec<Change>>>,
    /// Letters typed quickly one after the other, to jump to a name.
    typed: RefCell<(String, Option<Instant>)>,
    /// What was selected before a frame was drawn with Ctrl held down.
    framed: RefCell<std::collections::BTreeSet<usize>>,
    tree: RefCell<Tree>,
    places: [Rc<VecModel<Place>>; 3],
    /// Files to select as soon as they are in the list.
    reveal: RefCell<Vec<PathBuf>>,
    job: RefCell<Option<Progress>>,
    ticker: Timer,
    /// Hides the notice after a while.
    notice: Timer,
    dropped: RefCell<Vec<PathBuf>>,
    drop_timer: Timer,
    dragging: Cell<bool>,
    phone: RefCell<Option<Phone>>,
    /// Known devices may send at any time, not only while the window is open.
    ready: Cell<bool>,
    hidden: Cell<bool>,
    pins: RefCell<Vec<PathBuf>>,
    drives: RefCell<Vec<system::Drive>>,
    /// The files of "Terbaru", ready before it is opened.
    recent: RefCell<Vec<Entry>>,
    /// The place in the sidebar that its menu is for.
    side: RefCell<PathBuf>,
    /// What the pane at the right offers, and the work it waits for.
    tools: RefCell<Vec<Action>>,
    weighing: RefCell<Progress>,
    detail: RefCell<Option<Entry>>,
    drive_timer: Timer,
    pdf: pdf_edit::Desk,
}

thread_local! {
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
}

/// Runs `job` on the window's thread. May be called from any thread.
fn on_ui(job: impl FnOnce(&Rc<State>) + Send + 'static) {
    // Fails only when the window is already closed.
    let _ = slint::invoke_from_event_loop(move || with_state(job));
}

fn with_state(job: impl FnOnce(&Rc<State>)) {
    let state = STATE.with_borrow(|s| s.clone());
    if let Some(state) = state {
        job(&state);
    }
}

impl State {
    fn app(&self) -> App<'_> {
        self.ui.global::<App>()
    }

    fn here(&self) -> PathBuf {
        self.tabs.borrow()[self.active.get()].here.clone()
    }

    fn trail<T>(&self, change: impl FnOnce(&mut Trail) -> T) -> T {
        change(&mut self.tabs.borrow_mut()[self.active.get()])
    }

    /// Goes to a folder and remembers the current one for "back".
    fn go(&self, path: PathBuf) {
        let results = self.results();
        self.trail(|t| {
            if (results.is_some() || t.here != path) && !t.here.as_os_str().is_empty() {
                t.back.push(Step { here: std::mem::replace(&mut t.here, path), results });
                t.forward.clear();
            } else {
                t.here = path;
            }
        });
        self.show();
    }

    fn back(&self) {
        // From a list of results, back means the folder they were asked for in.
        if let Some(results) = self.results() {
            self.trail(|t| t.forward.push(Step { here: t.here.clone(), results: Some(results) }));
            return self.show();
        }
        let moved = self.trail(|t| {
            let Some(to) = t.back.pop() else { return false };
            t.forward.push(Step { here: std::mem::replace(&mut t.here, to.here), results: None });
            t.results = to.results;
            true
        });
        if moved {
            self.show();
        }
    }

    fn forward(&self) {
        let results = self.results();
        let moved = self.trail(|t| {
            let Some(to) = t.forward.pop() else { return false };
            // Results lie on top of their folder, and going back from them already leads there.
            if results.is_some() || to.results.is_none() || to.here != t.here {
                t.back.push(Step { here: t.here.clone(), results });
            }
            (t.here, t.results) = (to.here, to.results);
            true
        });
        if moved {
            self.show();
        }
    }

    /// What is on screen, if it is not a folder.
    fn results(&self) -> Option<Results> {
        let app = self.app();
        self.files.is_searching().then(|| Results {
            query: app.get_query(),
            filter: self.files.filter(),
            label: app.get_here(),
            title: app.get_title(),
            summary: app.get_summary(),
            message: app.get_message(),
            sort_column: app.get_sort_column(),
            list: self.files.all(),
            selected: self.files.selected(),
            cursor: app.get_cursor(),
            scroll: self.ui.invoke_scroll_place(),
        })
    }

    fn show_results(&self, old: Results) {
        let ticket = self.next_ticket();
        let app = self.app();
        app.set_query(old.query);
        app.set_here(old.label);
        app.set_title(old.title);
        app.set_summary(old.summary);
        app.set_sort_column(old.sort_column);
        self.files.set_filter(old.filter);
        self.fill(old.list, true, old.message.into());
        self.show_filters();
        if self.files.len() == 0 && !app.get_query().is_empty() {
            // It may have been left while the names were still being read.
            return self.search(app.get_query().into());
        }
        self.files.select(old.selected);
        app.set_cursor(old.cursor);
        self.anchor.set(old.cursor.max(0) as usize);
        self.selection_changed();
        // The list knows its height only after it was drawn once.
        Timer::single_shot(Duration::from_millis(50), move || {
            with_state(|s| {
                if s.ticket.load(Ordering::Relaxed) == ticket {
                    s.ui.invoke_scroll_to(old.scroll);
                }
            });
        });
        // Something may have been deleted or renamed meanwhile.
        self.refresh();
    }

    fn open_tab(&self, path: PathBuf) {
        let results = self.results();
        self.trail(|t| t.results = results);
        self.tabs.borrow_mut().push(Trail { here: path, ..Default::default() });
        self.active.set(self.tabs.borrow().len() - 1);
        self.show();
    }

    fn pick_tab(&self, index: usize) {
        if index < self.tabs.borrow().len() && index != self.active.get() {
            let results = self.results();
            self.trail(|t| t.results = results);
            self.active.set(index);
            self.show();
        }
    }

    fn close_tab(&self, index: usize) {
        let count = self.tabs.borrow().len();
        if count == 1 {
            // As in Explorer, the last tab takes the window with it.
            let _ = slint::quit_event_loop();
        }
        if count == 1 || index >= count {
            return;
        }
        self.tabs.borrow_mut().remove(index);
        let active = self.active.get();
        if index < active || active == count - 1 {
            self.active.set(active - 1);
        }
        if index == active { self.show() } else { self.show_tabs() }
    }

    fn show_tabs(&self) {
        let tabs = self.tabs.borrow();
        let tabs = tabs.iter().enumerate().map(|(i, t)| Tab {
            name: folder_name(&t.here).into(),
            active: i == self.active.get(),
        });
        self.app().set_tabs(ModelRc::new(VecModel::from_iter(tabs)));
    }

    /// Shows the folder of the open tab from the top.
    fn show(&self) {
        let trail = self.trail(|t| t.clone());
        *self.open.lock().unwrap() = trail.here.clone();
        let app = self.app();
        app.set_query("".into());
        self.files.set_filter(Filter::default());
        app.set_sort_column(self.sort.get().0 as i32);
        app.set_here(text(&trail.here));
        app.set_title(folder_name(&trail.here).into());
        app.set_can_back(!trail.back.is_empty());
        app.set_can_forward(!trail.forward.is_empty());
        app.set_can_up(trail.here.parent().is_some());
        let mut crumbs: Vec<Crumb> = trail
            .here
            .ancestors()
            .skip(1)
            .map(|p| Crumb { name: folder_name(p).into(), path: text(p) })
            .collect();
        crumbs.reverse();
        app.set_crumbs(ModelRc::new(VecModel::from(crumbs)));
        self.show_tabs();
        self.read_tree();
        match self.trail(|t| t.results.take()) {
            Some(results) => self.show_results(results),
            None => self.load(false),
        }
    }

    /// Reads the list again. Selection and place stay.
    fn refresh(&self) {
        if self.files.is_searching() {
            // A search result only loses what is gone.
            if self.files.has_missing() {
                self.files.change(|list| list.retain(|e| e.path.symlink_metadata().is_ok()));
                self.app().set_cursor(-1);
                self.selection_changed();
            }
        } else {
            self.load(true);
        }
    }

    fn load(&self, keep: bool) {
        let path = self.here();
        let ticket = self.next_ticket();
        let (by, down) = self.sort.get();
        let hidden = self.hidden.get();
        // A network folder can take seconds, so the window never waits for it.
        thread::spawn(move || {
            let list = entry::list_dir(&path, hidden).map(|mut list| {
                entry::sort(&mut list, by, down);
                list
            });
            on_ui(move |state| {
                if state.ticket.load(Ordering::Relaxed) == ticket {
                    state.show_list(list, keep);
                }
            });
        });
    }

    fn show_list(&self, list: io::Result<Vec<Entry>>, keep: bool) {
        let (list, message) = match list {
            Ok(list) if list.is_empty() => {
                (list, "Folder ini kosong. Seret file ke sini, atau tekan Folder baru.".to_owned())
            }
            Ok(list) => (list, String::new()),
            Err(error) => (Vec::new(), explain(&error)),
        };
        let reveal = self.reveal.take();
        if !keep {
            self.fill(list, false, message);
        } else if self.files.is_same(&list) {
            // Windows also reports changes that change nothing here. Replacing the list
            // anyway would swallow a click that comes at that moment. An empty folder that
            // is gone now has the same list, but another message.
            self.app().set_message(message.into());
        } else {
            let selected: Vec<PathBuf> = self.files.selection().into_iter().map(|e| e.path).collect();
            let cursor = usize::try_from(self.app().get_cursor()).ok().and_then(|i| self.files.get(i));
            self.app().set_message(message.into());
            self.files.set(list, false);
            self.files.select(self.files.find(&selected));
            let cursor = cursor.and_then(|e| self.files.find(&[e.path]).first().copied());
            self.app().set_cursor(cursor.map_or(-1, |i| i as i32));
        }
        self.describe();
        self.read_tree();
        let new = self.files.find(&reveal);
        if let Some(&first) = new.first() {
            self.files.select(new);
            self.anchor.set(first);
            self.app().set_cursor(first as i32);
            self.show_row(first);
        }
        self.selection_changed();
    }

    /// The filter buttons and the line at the bottom, for a folder.
    fn describe(&self) {
        let app = self.app();
        self.show_filters();
        let groups = self.files.groups();
        let (all, shown) = (self.files.count_all(), self.files.len());
        if all > 0 && shown == 0 {
            app.set_message("Tidak ada yang cocok dengan filter ini. File-nya masih ada. Tekan Filter, lalu pilih Semua jenis dan Kapan saja.".into());
        }
        let folders = groups.get(&Group::Folder).copied().unwrap_or(0);
        app.set_summary(
            match all {
                0 => String::new(),
                _ if shown < all => format!("{} dari {} ditampilkan", thousands(shown), thousands(all)),
                _ => format!("{} folder, {} file", thousands(folders), thousands(all - folders)),
            }
            .into(),
        );
    }

    /// Writes on the button what the filter lets through.
    fn show_filters(&self) {
        let filter = self.files.filter();
        let days = actions::DAYS.iter().find(|d| d.0 == filter.days && d.0 > 0).map(|d| d.1);
        let parts: Vec<&str> = filter.group.map(Group::label).into_iter().chain(days).collect();
        self.app().set_filter(parts.join(", ").into());
    }

    fn open_filter_menu(&self, x: f32, y: f32) {
        // A search looks for every type, a folder offers only what is in it.
        let all = [Group::Folder, Group::Word, Group::Excel, Group::Pdf, Group::Slides, Group::Picture, Group::Video, Group::Archive];
        let mut groups: Vec<(Group, usize)> = if self.app().get_query().is_empty() {
            self.files.groups().into_iter().collect()
        } else {
            all.map(|g| (g, 0)).to_vec()
        };
        if let Some(group) = self.files.filter().group.filter(|g| groups.iter().all(|o| o.0 != *g)) {
            groups.push((group, 0));
        }
        self.show_menu(actions::for_filter(&groups, !self.app().get_query().is_empty()), x, y);
    }

    fn set_filter(&self, filter: Filter) {
        self.files.set_filter(filter);
        self.app().set_cursor(-1);
        self.anchor.set(0);
        let query = self.app().get_query();
        if query.is_empty() {
            self.app().set_message("".into());
            self.show_row(0);
            self.describe();
            self.selection_changed();
        } else {
            self.show_filters();
            self.search(query.into());
        }
    }

    fn save_settings(&self) {
        let app = self.app();
        let (by, down) = self.sort.get();
        let look = self.files.look();
        let settings = Settings {
            theme: app.get_theme(),
            sort: by as i32,
            down,
            view: look.view as i32,
            pane: app.get_pane(),
            hidden: self.hidden.get(),
            tile: look.tile as i32,
            parts: look.parts as i32,
            dense: look.dense,
            checks: app.get_checks(),
            kinds: app.get_kinds(),
            endings: look.endings,
            ready: self.ready.get(),
            widths: [app.get_kind_width(), app.get_date_width(), app.get_size_width()].map(|w| w as i32),
        };
        if let Err(error) = settings.save() {
            self.say(format!("Pilihan tampilan tidak tersimpan. ({error})"), false);
        }
    }

    fn set_look(&self, look: Look) {
        let selected: Vec<PathBuf> = self.files.selection().into_iter().map(|e| e.path).collect();
        self.files.set_look(look);
        self.app().set_view(look.view as i32);
        self.files.select(self.files.find(&selected));
        self.app().set_cursor(-1);
        self.selection_changed();
        self.save_settings();
    }

    fn show_switches(&self) {
        let switches = actions::SWITCHES.map(|(action, text, note)| Switch { text: text.into(), note: note.into(), on: self.is_on(action) });
        self.app().set_switches(ModelRc::new(VecModel::from_iter(switches)));
    }

    fn fill(&self, list: Vec<Entry>, searching: bool, message: String) {
        self.anchor.set(0);
        self.app().set_cursor(-1);
        self.app().set_message(message.into());
        self.files.set(list, searching);
        if searching {
            self.app().set_can_back(true);
        }
        self.show_row(0);
        self.selection_changed();
    }

    fn show_row(&self, index: usize) {
        self.ui.invoke_show_row(self.files.line_of(index) as i32);
    }

    fn selection_changed(&self) {
        let selection = self.files.selection();
        let size: u64 = selection.iter().map(|e| e.size).sum();
        let what = if size > 0 { format!("{} dipilih, {}", thousands(selection.len()), format_size(size)) } else { format!("{} dipilih", thousands(selection.len())) };
        self.app().set_selection_text(what.into());
        self.app().set_selected(selection.len() as i32);
        self.app().set_can_paste(clipboard::has_files() && !self.files.is_searching());
        self.app().set_listing(self.files.is_searching());
        self.show_detail(selection);
    }

    fn search(&self, query: String) {
        if query.trim().is_empty() {
            self.show();
            return;
        }
        if typed_path(&query).is_some() {
            return; // Enter goes there
        }
        self.show_filters();
        let filter = self.files.filter();
        let ticket = self.next_ticket();
        let inside = filter.inside.then(|| self.here());
        let (names, current) = (self.names.clone(), self.ticket.clone());
        thread::spawn(move || {
            let names = names.read().unwrap();
            if current.load(Ordering::Relaxed) != ticket {
                return; // the user typed on
            }
            let limit = if filter.days > 0 { MAX_DATED } else { MAX_HITS };
            let inside = inside.as_deref();
            let found = match (&names.index, inside) {
                // Not every folder is in the index, for example on a network drive.
                (Some(index), Some(folder)) if !index.knows(folder) => {
                    drop(names);
                    let stop = || current.load(Ordering::Relaxed) != ticket;
                    let Some(found) = index::search_disk(folder, &query, limit, filter.group, stop) else { return };
                    return show_hits(Some(found), query, filter, ticket);
                }
                (Some(index), _) => Some(index.search(&query, &names.recent, limit, filter.group, inside)),
                (None, _) => None,
            };
            // The watcher waits for this lock.
            drop(names);
            show_hits(found, query, filter, ticket);
        });
    }

    fn show_found(&self, query: &str, found: Option<(Vec<Entry>, usize)>) {
        let app = self.app();
        app.set_title("Hasil pencarian".into());
        app.set_sort_column(-1);
        let Some((list, total)) = found else {
            app.set_summary("".into());
            let message = "Nama file sedang dibaca untuk pertama kali. Hasil muncul sendiri sebentar lagi.";
            self.fill(Vec::new(), true, message.into());
            return;
        };
        let summary = if total > list.len() {
            format!("{} cocok, {} teratas ditampilkan", thousands(total), list.len())
        } else {
            format!("{} cocok", list.len())
        };
        let message = if list.is_empty() {
            let filtered = if self.files.filter() == Filter::default() { "" } else { " dengan filter ini" };
            format!("Tidak ada nama file yang memuat \"{}\"{filtered}.", query.trim())
        } else {
            String::new()
        };
        app.set_summary(summary.into());
        self.fill(list, true, message);
    }

    fn sort_by(&self, by: SortBy, down: bool) {
        self.sort.set((by, down));
        self.app().set_sort_column(by as i32);
        self.app().set_sort_down(down);
        let selected: Vec<PathBuf> = self.files.selection().into_iter().map(|e| e.path).collect();
        self.files.change(|list| entry::sort(list, by, down));
        self.files.select(self.files.find(&selected));
        self.app().set_cursor(-1);
        self.selection_changed();
        self.save_settings();
    }

    /// A click on the name of a column. The second click turns the order around.
    fn sort_column(&self, column: i32) {
        let by = SORTS[column.clamp(0, 4) as usize];
        if self.app().get_sort_column() == column {
            self.sort_by(by, !self.sort.get().1);
        } else {
            self.sort_by(by, matches!(by, SortBy::Modified | SortBy::Size | SortBy::Created));
        }
    }

    /// Opens a place of the sidebar.
    fn go_to(&self, place: &str) {
        match place {
            RECENT => self.show_recent(),
            TRASH => {
                thread::spawn(|| system::run(Path::new(TRASH), ""));
            }
            "laci:hp" => self.act(Action::Phone),
            "laci:atur" => self.app().invoke_show_about(),
            path => self.go(PathBuf::from(path)),
        }
    }

    fn show_recent(&self) {
        let ticket = self.next_ticket();
        self.files.set_filter(Filter::default());
        // What was there the last time, at once. Then what is new.
        self.fill_recent(self.recent.borrow().clone(), "Sebentar...");
        self.read_recent(move |state| {
            if state.ticket.load(Ordering::Relaxed) == ticket && !state.files.is_same_result(&state.recent.borrow()) {
                state.fill_recent(state.recent.borrow().clone(), "Belum ada file yang dibuka akhir-akhir ini.");
            }
        });
    }

    fn read_recent(&self, then: impl FnOnce(&Rc<State>) + Send + 'static) {
        thread::spawn(move || {
            let list = shell::recent().into_iter().filter_map(|path| path.metadata().ok().map(|m| cleanup::entry(path, &m)));
            let list: Vec<Entry> = list.collect();
            on_ui(move |state| {
                *state.recent.borrow_mut() = list;
                then(state);
            });
        });
    }

    fn fill_recent(&self, list: Vec<Entry>, empty: &str) {
        let app = self.app();
        app.set_query("".into());
        app.set_here(RECENT.into());
        app.set_title("Terbaru".into());
        app.set_sort_column(-1);
        app.set_summary(format!("{} file yang terakhir dibuka", list.len()).into());
        let message = if list.is_empty() { empty } else { "" };
        self.fill(list, true, message.into());
        self.show_filters();
    }

    /// Enter in the search box: a pasted address opens.
    fn search_entered(&self, query: &str) {
        let Some(path) = typed_path(query) else { return self.ui.invoke_focus_list() };
        // A server that is off can take many seconds to answer.
        thread::spawn(move || {
            let (is_dir, exists) = (path.is_dir(), path.exists());
            on_ui(move |s| match path.parent() {
                _ if is_dir => s.go(path),
                Some(folder) if exists => {
                    *s.reveal.borrow_mut() = vec![path.clone()];
                    s.go(folder.to_owned());
                }
                _ => s.say("Alamat itu tidak ditemukan.".into(), false),
            });
        });
    }

    fn pins_changed(&self) {
        if let Err(error) = system::save_pins(&self.pins.borrow()) {
            self.say(format!("Pin tidak tersimpan. ({error})"), false);
        }
        self.show_sidebar();
    }

    fn show_sidebar(&self) {
        let place = |name: &str, icon: &str, path: &Path| Place {
            name: name.into(),
            icon: icon.into(),
            path: text(path),
            ..Default::default()
        };
        let tree = self.tree.borrow();
        // A place, and below it the folders that are open in the tree.
        let with_tree = |first: Place, path: &Path| {
            let count = tree.count(path).map(thousands).unwrap_or_default();
            let note = if first.note.is_empty() { count.into() } else { first.note.clone() };
            let mut lines = vec![Place { note, branch: tree.has_folders(path), open: tree.is_open(path), ..first }];
            lines.extend(tree.below(path).into_iter().map(|b| match b.rest {
                0 => Place {
                    note: b.count.map(thousands).unwrap_or_default().into(),
                    depth: b.depth,
                    branch: b.has_folders,
                    open: b.open,
                    ..place(&folder_name(&b.path), "folder", &b.path)
                },
                // Too many for the sidebar. The list at the right has them all.
                rest => Place { depth: b.depth, ..place(&format!("{} folder lagi", thousands(rest)), "more", &b.path) },
            }));
            lines
        };
        let mut places = vec![place("Terbaru", "clock", Path::new(RECENT))];
        for (name, icon, path) in system::places() {
            places.extend(with_tree(place(name, icon, &path), &path));
        }
        places.push(place("Recycle Bin", "trash", Path::new(TRASH)));
        let pins = self.pins.borrow();
        let pins = pins.iter().flat_map(|p| with_tree(Place { pinned: true, ..place(&folder_name(p), "folder", p) }, p));
        let drives = self.drives.borrow();
        let drives = drives.iter().flat_map(|d| {
            let free = d.space.map(|(free, _)| format_size(free)).unwrap_or_default();
            let icon = if d.path.parent().is_some() { "phone" } else { "drive" };
            with_tree(Place { note: free.into(), ..place(&d.name, icon, &d.path) }, &d.path)
        });
        for (model, new) in self.places.iter().zip([places, pins.collect(), drives.collect()]) {
            update(model, new);
        }
    }

    /// Opens the tree down to the open folder, and reads what is new there.
    fn read_tree(&self) {
        let here = self.here();
        let mut roots: Vec<PathBuf> = system::places().into_iter().map(|p| p.2).collect();
        roots.extend(self.pins.borrow().iter().cloned());
        roots.extend(self.drives.borrow().iter().map(|d| d.path.clone()));
        let wanted = self.tree.borrow_mut().follow(&here, &roots);
        self.show_sidebar();
        self.read_folders(wanted);
    }

    fn read_folders(&self, folders: Vec<PathBuf>) {
        let hidden = self.hidden.get();
        // Counting on a network drive would ask the server for every folder.
        let remote: Vec<PathBuf> = self.drives.borrow().iter().filter(|d| d.remote).map(|d| d.path.clone()).collect();
        thread::spawn(move || {
            for folder in folders {
                let far = folder.to_string_lossy().starts_with(r"\\") || remote.iter().any(|r| folder.starts_with(r));
                let found = tree::read(&folder, hidden, far);
                on_ui(move |s| {
                    s.tree.borrow_mut().found(folder, found);
                    s.show_sidebar();
                });
            }
        });
    }

    fn toggle_tree(&self, folder: &Path) {
        if self.tree.borrow_mut().toggle(folder) {
            self.read_folders(vec![folder.to_owned()]);
        }
        self.show_sidebar();
    }

    /// Asks again what drives there are and how full they are.
    fn read_drives(&self) {
        thread::spawn(|| {
            let drives = system::drives();
            on_ui(move |s| {
                *s.drives.borrow_mut() = drives;
                s.show_sidebar();
            });
        });
    }

    /// The pane at the right: what is selected, or else the open folder.
    fn show_detail(&self, selection: Vec<Entry>) {
        self.weighing.borrow().stop();
        let app = self.app();
        if !app.get_pane() {
            return;
        }
        let tools = if !selection.is_empty() {
            actions::tools_for(&selection)
        } else if self.files.is_searching() {
            Vec::new()
        } else {
            actions::for_folder()
        };
        *self.tools.borrow_mut() = tools.iter().map(|t| t.0).collect();
        app.set_detail_tools(self.menu_entries(&tools));

        let total: u64 = selection.iter().map(|e| e.size).sum();
        let (count, one) = (selection.len(), selection.into_iter().next());
        let (title, lines, entry) = match one {
            Some(entry) if count == 1 => {
                let mut lines = vec![("Jenis", entry::kind_name(&entry))];
                if !entry.is_dir {
                    lines.push(("Ukuran", format_size(entry.size)));
                }
                lines.push(("Diubah", entry.modified.map(system::format_time).unwrap_or_default()));
                lines.push(("Dibuat", entry.created.map(system::format_time).unwrap_or_default()));
                if let Some(folder) = entry.path.parent().filter(|_| self.files.is_searching()) {
                    lines.push(("Lokasi", folder.to_string_lossy().into_owned()));
                }
                (entry.name.clone(), lines, Some(entry))
            }
            Some(_) => (format!("{} item dipilih", thousands(count)), vec![("Ukuran", format_size(total))], None),
            None if self.files.is_searching() => ("Pilih file untuk melihat detailnya".into(), Vec::new(), None),
            None => {
                let here = self.here();
                let lines = vec![("Isi", app.get_summary().to_string())];
                let entry = Entry { name: folder_name(&here), path: here, is_dir: true, size: 0, modified: None, created: None };
                (entry.name.clone(), lines, Some(entry))
            }
        };
        app.set_detail_title(title.into());
        app.set_detail_text("".into());
        self.set_detail_lines(lines.clone());
        *self.detail.borrow_mut() = entry.clone();
        self.show_preview();
        // Not for the open folder: that would read a whole drive again and again.
        if let Some(entry) = entry.filter(|_| count == 1) {
            self.look_closer(entry, lines);
        }
    }

    fn set_detail_lines(&self, lines: Vec<(&'static str, String)>) {
        let lines = lines.into_iter().filter(|l| !l.1.is_empty());
        let lines = lines.map(|(label, value)| Fact { label: label.into(), value: value.into() });
        self.app().set_detail_lines(ModelRc::new(VecModel::from_iter(lines)));
    }

    fn show_preview(&self) {
        let detail = self.detail.borrow();
        let picture = detail.as_ref().filter(|e| !e.is_dir).map(|e| self.files.preview(e, PREVIEW)).unwrap_or_default();
        self.app().set_detail_picture(picture);
        self.app().set_detail_folder(detail.as_ref().is_some_and(|e| e.is_dir));
        let file = detail.as_ref().filter(|e| !e.is_dir);
        self.app().set_detail_paper(file.map(files::paper).unwrap_or_default().into());
    }

    /// What takes a moment: the size of a folder, the measures of a picture.
    fn look_closer(&self, entry: Entry, mut lines: Vec<(&'static str, String)>) {
        let progress = Progress::default();
        *self.weighing.borrow_mut() = progress.clone();
        thread::spawn(move || {
            // Going through the list with the arrow keys should not start this each time.
            thread::sleep(Duration::from_millis(250));
            if progress.is_stopped() {
                return;
            }
            if entry.is_dir {
                let Ok((count, size)) = cleanup::weigh(&entry.path, &progress) else { return };
                lines.push(("Isi", format!("{} file, {}", thousands(count), format_size(size))));
            } else if let Some(text) = contents::beginning(&entry.path) {
                on_ui(move |s| {
                    if !progress.is_stopped() {
                        s.app().set_detail_text(text.into());
                    }
                });
                return;
            } else if let Some((width, height)) = pictures::measures(&entry.path) {
                lines.push(("Dimensi", format!("{width} x {height}")));
            } else {
                return;
            }
            on_ui(move |s| {
                if !progress.is_stopped() {
                    s.set_detail_lines(lines);
                }
            });
        });
    }

    fn open(&self, index: usize) {
        let Some(entry) = self.files.get(index) else { return };
        if entry.is_dir {
            self.go(entry.path);
            return;
        }
        self.open_file(entry.path);
    }

    fn open_file(&self, path: PathBuf) {
        // Starting a program can take a while.
        thread::spawn(move || {
            // A shortcut to a folder opens here, and not in Explorer.
            if let Some(folder) = shell::folder_of_shortcut(&path) {
                return on_ui(move |s| s.go(folder));
            }
            if !system::run(&path, "") {
                on_ui(move |state| {
                    state.say(format!("{} tidak bisa dibuka. File-nya tidak berubah.", folder_name(&path)), false);
                });
            }
        });
    }

    fn select(&self, index: usize, ctrl: bool, shift: bool) {
        self.app().set_cursor(index as i32);
        if shift {
            let from = self.anchor.get();
            self.files.select(from.min(index)..=from.max(index));
            self.selection_changed();
            return;
        }
        self.anchor.set(index);
        if ctrl {
            self.files.toggle(index);
        } else if !self.files.is_selected(index) {
            // A press on a selected file may start a drag of the whole selection,
            // so that one waits for the release.
            self.files.select([index]);
        }
        self.selection_changed();
    }

    fn move_cursor(&self, to: usize, shift: bool) {
        let to = to.min(self.files.len().saturating_sub(1));
        self.app().set_cursor(to as i32);
        if shift {
            let from = self.anchor.get();
            self.files.select(from.min(to)..=from.max(to));
        } else {
            self.anchor.set(to);
            self.files.select([to]);
        }
        self.selection_changed();
        self.show_row(to);
    }

    /// Returns whether the key did something.
    fn key(&self, key: &str, ctrl: bool, shift: bool) -> bool {
        let app = self.app();
        let is = |wanted: Key| SharedString::from(wanted) == key;
        // The window puts this in front when Alt is held down.
        if let Some(key) = key.strip_prefix("alt+") {
            let is = |wanted: Key| SharedString::from(wanted) == key;
            match key {
                _ if is(Key::LeftArrow) => self.back(),
                _ if is(Key::RightArrow) => self.forward(),
                _ if is(Key::UpArrow) => self.up(),
                _ if is(Key::Return) => self.act(Action::Properties),
                "d" | "D" => self.act(Action::Address),
                "p" | "P" => self.act(Action::Pane),
                _ => return false,
            }
            return true;
        }
        if is(Key::Backspace) {
            self.up();
            return true;
        }
        if is(Key::F5) {
            self.refresh();
            return true;
        }
        let action = match key.to_lowercase().as_str() {
            "c" if ctrl && shift => Some(Action::CopyPath),
            "c" if ctrl => Some(Action::Copy),
            "x" if ctrl => Some(Action::Cut),
            "v" if ctrl => Some(Action::Paste),
            "z" if ctrl => Some(Action::Undo),
            "y" if ctrl => Some(Action::Redo),
            "l" if ctrl => Some(Action::Address),
            _ if is(Key::F4) => Some(Action::Address),
            _ if is(Key::F11) => Some(Action::FullScreen),
            "n" if ctrl && shift => Some(Action::NewFolder),
            "n" if ctrl => Some(Action::NewWindow),
            "d" if ctrl => Some(Action::Duplicate),
            _ if is(Key::F10) && shift => Some(Action::WindowsMenu),
            "t" if ctrl => Some(Action::NewTab),
            "w" if ctrl => Some(Action::CloseTab),
            _ if is(Key::Delete) && shift => Some(Action::Destroy),
            _ if is(Key::Delete) => Some(Action::Delete),
            _ if is(Key::F2) => Some(Action::Rename),
            _ => None,
        };
        if let Some(action) = action {
            self.act(action);
            return true;
        }
        if ctrl && (is(Key::Tab) || is(Key::Backtab)) {
            let count = self.tabs.borrow().len();
            let step = if shift || is(Key::Backtab) { count - 1 } else { 1 };
            self.pick_tab((self.active.get() + step) % count);
            return true;
        }
        // Ctrl+F is taken by the window itself, so that it works from everywhere.
        if key == "/" || is(Key::F3) || (ctrl && key.eq_ignore_ascii_case("e")) {
            self.ui.invoke_focus_search();
            return true;
        }
        if is(Key::Escape) {
            if !self.files.is_searching() && app.get_query().is_empty() {
                self.files.select([]);
                self.selection_changed();
            } else {
                self.show();
            }
            return true;
        }
        let count = self.files.len();
        if count == 0 {
            return false;
        }
        let cursor = usize::try_from(app.get_cursor()).ok().filter(|&i| i < count);
        let at = cursor.unwrap_or(0);
        let tiles = self.files.in_tiles(at);
        let next = |step: usize| if cursor.is_some() { at + step } else { 0 };
        let page = |down: bool| (0..if tiles { 3 } else { 10 }).fold(at, |at, _| self.files.next_line(at, down));
        if ctrl && [Key::DownArrow, Key::UpArrow, Key::LeftArrow, Key::RightArrow].into_iter().any(is) {
            // Only the cursor moves, and the space bar selects what is under it.
            let to = match () {
                _ if is(Key::DownArrow) => self.files.next_line(at, true),
                _ if is(Key::UpArrow) => self.files.next_line(at, false),
                _ if is(Key::RightArrow) => (at + 1).min(count - 1),
                _ => at.saturating_sub(1),
            };
            app.set_cursor(to as i32);
            self.show_row(to);
        } else if is(Key::DownArrow) || is(Key::UpArrow) {
            self.move_cursor(cursor.map_or(0, |at| self.files.next_line(at, is(Key::DownArrow))), shift);
        } else if is(Key::RightArrow) && tiles {
            self.move_cursor(next(1), shift);
        } else if is(Key::LeftArrow) && tiles {
            self.move_cursor(at.saturating_sub(1), shift);
        } else if is(Key::Home) {
            self.move_cursor(0, shift);
        } else if is(Key::End) {
            self.move_cursor(count - 1, shift);
        } else if is(Key::PageDown) || is(Key::PageUp) {
            self.move_cursor(page(is(Key::PageDown)), shift);
        } else if is(Key::Return) {
            match cursor {
                Some(index) => self.open(index),
                None => return false,
            }
        } else if is(Key::Menu) {
            let (x, y) = (self.app().get_menu_home_x(), self.app().get_menu_home_y());
            self.open_menu(if self.files.selected().is_empty() { -1 } else { -2 }, x, y);
        } else if key == " " {
            self.files.toggle(at);
            self.selection_changed();
        } else if ctrl && key.eq_ignore_ascii_case("a") {
            self.act(Action::SelectAll);
        } else if let (false, Some(letter)) = (ctrl, key.chars().next().filter(|c| c.is_alphanumeric())) {
            // Typing jumps to the next name that starts with it. Letters that follow
            // quickly make a longer beginning, but the same letter again goes on.
            let mut typed = self.typed.borrow_mut();
            let quick = typed.1.replace(Instant::now()).is_some_and(|t| t.elapsed() < Duration::from_millis(900));
            if !quick {
                typed.0.clear();
            }
            let letter = letter.to_lowercase().to_string();
            if typed.0 != letter {
                typed.0.push_str(&letter);
            }
            let from = if typed.0 == letter { next(1) } else { at };
            let starts = |i: &usize| self.files.get(*i).is_some_and(|e| e.name.to_lowercase().starts_with(&typed.0));
            let found = (from..count).chain(0..count).find(starts);
            drop(typed);
            match found {
                Some(index) => self.move_cursor(index, false),
                None => return false,
            }
        } else {
            return false;
        }
        true
    }

    fn up(&self) {
        let here = self.here();
        if let Some(parent) = here.parent() {
            // The folder you came from is selected, so you see where you were.
            *self.reveal.borrow_mut() = vec![here.clone()];
            self.go(parent.to_owned());
        }
    }

    /// Hands the selected files to Windows. Returns when they are dropped.
    fn drag_out(&self) {
        let paths: Vec<PathBuf> = self.files.selection().into_iter().map(|e| e.path).collect();
        if paths.is_empty() {
            return;
        }
        self.dragging.set(true);
        let window = self.ui.window();
        let result = drag::start_drag(
            &window.window_handle(),
            drag::DragItem::Files(paths),
            drag::Image::Raw(Vec::new()),
            |_, _| {},
            drag::Options::default(),
        );
        if result.is_err() {
            self.say("File tidak bisa diseret keluar. File-nya tidak berubah.".into(), false);
        }
        // Windows swallowed the release of the button, so the window still thinks it is down.
        let position = LogicalPosition::new(-1.0, -1.0);
        window.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        window.dispatch_event(WindowEvent::PointerExited);
        // A drop into this window itself is handled a moment later.
        Timer::single_shot(Duration::from_millis(300), || with_state(|s| s.dragging.set(false)));
    }

    /// Not inside a mouse callback, because it moves the mouse there once more.
    fn row_under_mouse(&self) -> Option<usize> {
        let (x, y) = system::cursor_in(self.hwnd());
        let scale = self.ui.window().scale_factor();
        self.app().set_hovered(-1);
        self.app().set_hovered_place("".into());
        // The file that is there reports itself, so its place need not be known here.
        self.ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x / scale, y / scale) });
        usize::try_from(self.app().get_hovered()).ok().filter(|&row| row < self.files.len())
    }

    /// Windows reports dropped files one by one, so wait until all are in.
    fn file_dropped(&self, path: &Path) {
        let first = self.dropped.borrow().is_empty();
        self.dropped.borrow_mut().push(path.to_owned());
        if !first {
            return;
        }
        let row = self.row_under_mouse();
        let own = self.dragging.get();
        const SHIFT: u16 = 0x10;
        const CONTROL: u16 = 0x11;
        const ALT: u16 = 0x12;
        let keys = [SHIFT, CONTROL, ALT].map(system::is_down);
        let place = Some(self.app().get_hovered_place().to_string()).filter(|p| !p.is_empty());
        self.drop_timer.start(TimerMode::SingleShot, Duration::from_millis(80), move || {
            with_state(|s| s.drop_files(row, place.as_deref(), own, keys));
        });
    }

    /// As in Explorer: Shift moves, Ctrl copies, Alt makes shortcuts. Without a key, files
    /// of this window move on the same drive, and everything else is copied.
    fn drop_files(&self, row: Option<usize>, place: Option<&str>, own: bool, [shift, ctrl, alt]: [bool; 3]) {
        let files = self.dropped.take();
        if self.pdf_is_open() {
            return self.pdf_add(files);
        }
        let folder = row.and_then(|i| self.files.get(i)).filter(|e| e.is_dir).map(|e| e.path);
        let to = match (folder, place) {
            (Some(folder), _) => folder,
            (None, Some(TRASH)) => return self.change(Change::Delete(files)),
            // The other places without a path take no files.
            (None, Some(place)) => match PathBuf::from(place) {
                path if path.is_absolute() => path,
                _ => return,
            },
            (None, None) if self.files.is_searching() || (own && !ctrl && !alt) => return,
            (None, None) => self.here(),
        };
        if files.contains(&to) {
            return;
        }
        let drive = |path: &Path| path.components().next().map(|c| c.as_os_str().to_ascii_lowercase());
        let same_drive = files.iter().all(|f| drive(f) == drive(&to));
        if alt {
            self.make_links(files, to, "dibuat");
        } else if shift || (own && !ctrl && same_drive) {
            self.change(Change::Move { files, to });
        } else {
            self.change(Change::Copy { files, to });
        }
    }

    /// A frame drawn with the mouse selects what it touches.
    fn frame(&self, x: (f32, f32), y: (f32, f32)) {
        let mut wanted = self.files.within(x, y);
        wanted.extend(self.framed.borrow().iter());
        if wanted != self.files.selected() {
            self.files.select(wanted);
            self.selection_changed();
        }
    }

    fn next_ticket(&self) -> u64 {
        self.ticket.fetch_add(1, Ordering::Relaxed) + 1
    }
}

/// Turns names into files and shows them. Runs on the thread of the search.
fn show_hits(found: Option<(Vec<index::Hit>, usize)>, query: String, filter: Filter, ticket: u64) {
    let found = found.map(|(hits, total)| {
        let hidden = total - hits.len();
        let mut list: Vec<Entry> = hits
            .into_iter()
            .filter_map(|hit| {
                // Gone since the index was made: do not show it.
                let meta = hit.path.metadata().ok()?;
                Some(Entry {
                    name: hit.name,
                    path: hit.path,
                    is_dir: hit.is_dir,
                    size: if hit.is_dir { 0 } else { meta.len() },
                    modified: meta.modified().ok(),
                    created: meta.created().ok(),
                })
            })
            .collect();
        if filter.days > 0 {
            list.retain(|e| filter.is_recent(e));
            let total = list.len();
            list.truncate(MAX_HITS);
            return (list, total);
        }
        let total = list.len() + hidden;
        (list, total)
    });
    on_ui(move |state| {
        if state.ticket.load(Ordering::Relaxed) == ticket {
            state.show_found(&query, found);
        }
    });
}

/// "D:\Surat" or "\\server\bersama", also with the quotes that Explorer copies.
fn typed_path(query: &str) -> Option<PathBuf> {
    let query = query.trim().trim_matches('"');
    let is_drive = query.len() > 2 && query.as_bytes()[0].is_ascii_alphabetic() && query[1..].starts_with(":\\");
    (is_drive || query.starts_with(r"\\")).then(|| PathBuf::from(query))
}

/// Changes only what is different, so that a click in this moment is not lost.
fn update(model: &VecModel<Place>, new: Vec<Place>) {
    while model.row_count() > new.len() {
        model.remove(model.row_count() - 1);
    }
    for (i, place) in new.into_iter().enumerate() {
        match model.row_data(i) {
            None => model.push(place),
            Some(old) if old != place => model.set_row_data(i, place),
            _ => {}
        }
    }
}

fn text(path: &Path) -> SharedString {
    path.to_string_lossy().as_ref().into()
}

fn folder_name(path: &Path) -> String {
    match path.file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => path.to_string_lossy().trim_end_matches('\\').to_owned(),
    }
}

fn explain(error: &io::Error) -> String {
    let reason = match error.kind() {
        io::ErrorKind::NotFound => "Folder ini tidak ada lagi, mungkin dipindah atau drive-nya dicabut.",
        io::ErrorKind::PermissionDenied => "Windows tidak memberi izin untuk membuka folder ini.",
        _ => "Folder ini tidak bisa dibaca.",
    };
    format!("{reason} Isinya tidak berubah. Tekan F5 untuk mencoba lagi.\n\n{error}")
}

fn thousands(number: usize) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(digit);
    }
    out
}

/// The title bar and the scroll bars follow the choice too.
fn apply_theme(ui: &AppWindow, theme: i32) {
    ui.global::<App>().set_theme(theme);
    dress(ui.window(), theme, |dark| ui.invoke_use_dark(dark));
}

fn dress(window: &slint::Window, theme: i32, use_dark: impl FnOnce(bool)) {
    let dark = window.with_winit_window(|window| {
        use winit::window::Theme;
        window.set_theme(match theme {
            1 => Some(Theme::Light),
            2 => Some(Theme::Dark),
            _ => None,
        });
        window.theme() == Some(Theme::Dark)
    });
    let dark = if theme == 0 { dark.unwrap_or(false) } else { theme == 2 };
    use_dark(dark);
    // The same as `canvas` in theme.slint.
    system::paint_title_bar(actions::handle_of(window), if dark { 0x121212 } else { 0xf5f5f5 });
}

fn main() -> Result<(), slint::PlatformError> {
    if let Some(code) = install::run() {
        std::process::exit(code);
    }
    install::sweep_beside_me();
    let ui = AppWindow::new()?;
    let files = Files::new(Loader::new(|job, pixels| {
        on_ui(move |state| {
            let shown = state.detail.borrow().as_ref().is_some_and(|e| e.path == job.path);
            let big = job.size > 150 && (shown || job.icon);
            state.files.picture_ready(job, pixels);
            if big {
                state.show_preview();
            }
        });
    }), |index, folder, items| on_ui(move |s| s.files.count_ready(index, &folder, items)));
    let app = ui.global::<App>();
    app.set_lines(ModelRc::new(LineModel(files.clone())));

    let settings = Settings::load();
    let theme = settings.theme;
    let sort = SORTS[settings.sort as usize];
    app.set_sort_column(settings.sort);
    app.set_sort_down(settings.down);
    app.set_view(settings.view);
    app.set_pane(settings.pane);
    app.set_checks(settings.checks);
    app.set_kinds(settings.kinds);
    app.set_kind_width(settings.widths[0] as f32);
    app.set_date_width(settings.widths[1] as f32);
    app.set_size_width(settings.widths[2] as f32);
    files.set_look(Look {
        view: [View::Cards, View::Grid, View::Table][settings.view as usize],
        tile: settings.tile as usize,
        dense: settings.dense,
        parts: [Parts::None, Parts::Kind, Parts::Date, Parts::Size, Parts::Letter][settings.parts as usize],
        endings: settings.endings,
    });
    let place_models: [Rc<VecModel<Place>>; 3] = Default::default();
    app.set_places(place_models[0].clone().into());
    app.set_pins(place_models[1].clone().into());
    app.set_drives(place_models[2].clone().into());
    let places = system::places();
    let drives = system::drives();

    // Every callback goes through the thread local, so none of them keeps the window alive.
    app.on_go(|path| with_state(|s| s.go_to(&path)));
    app.on_back(|| with_state(|s| s.back()));
    app.on_forward(|| with_state(|s| s.forward()));
    app.on_up(|| with_state(|s| s.up()));
    app.on_pick_tab(|i| with_state(|s| s.pick_tab(i as usize)));
    app.on_close_tab(|i| with_state(|s| s.close_tab(i as usize)));
    app.on_new_tab(|| with_state(|s| s.act(Action::NewTab)));
    app.on_search(|query| with_state(|s| s.search(query.into())));
    app.on_search_entered(|query| with_state(|s| s.search_entered(&query)));
    app.on_sort(|column| with_state(|s| s.sort_column(column)));
    app.on_sort_menu(|x, y| with_state(|s| s.show_menu(actions::for_sort(), x, y)));
    app.on_filter_menu(|x, y| with_state(|s| s.open_filter_menu(x, y)));
    app.on_pick_view(|grid| {
        with_state(|s| {
            let view = if grid { View::Grid } else { View::Cards };
            s.act(Action::View(view));
        });
    });
    app.on_zoom(|bigger| {
        with_state(|s| {
            // Ctrl and the wheel: from the table to ever bigger pictures.
            let look = s.files.look();
            let action = match (look.view, look.tile, bigger) {
                (View::Grid, tile, true) => Action::Tile((tile + 1).min(3)),
                (View::Grid, 0, false) => Action::View(View::Cards),
                (View::Grid, tile, false) => Action::Tile(tile - 1),
                (_, _, true) => Action::Tile(0),
                _ => return,
            };
            if !s.is_on(action) {
                s.act(action);
            }
        });
    });
    app.on_flip(|index| {
        with_state(|s| {
            s.act(actions::SWITCHES[index as usize].0);
            s.show_switches();
        });
    });
    app.on_toggle_tree(|path| with_state(|s| s.toggle_tree(Path::new(path.as_str()))));
    app.on_address(|path| with_state(|s| s.search_entered(&path)));
    app.on_frame(|x1, y1, x2, y2| with_state(|s| s.frame((x1.min(x2), x1.max(x2)), (y1.min(y2), y1.max(y2)))));
    app.on_side_context(|path, pinned, x, y| {
        with_state(|s| {
            *s.side.borrow_mut() = PathBuf::from(path.as_str());
            let path = PathBuf::from(path.as_str());
            let drive = s.drives.borrow().iter().find(|d| d.path == path && path.parent().is_none()).map(|d| d.removable);
            s.show_menu(actions::for_place(&path, pinned, drive), x, y);
        });
    });
    app.on_pick_tool(|index| {
        with_state(|s| {
            let action = s.tools.borrow().get(index as usize).copied();
            if let Some(action) = action {
                s.act(action);
            }
        });
    });
    app.on_open(|index| with_state(|s| s.open(index as usize)));
    app.on_open_in_tab(|index| {
        with_state(|s| {
            if let Some(folder) = s.files.get(index as usize).filter(|e| e.is_dir) {
                s.open_tab(folder.path);
            }
        });
    });
    app.on_select(|index, ctrl, shift| {
        with_state(|s| {
            match usize::try_from(index) {
                Ok(index) => s.select(index, ctrl, shift),
                Err(_) => {
                    let keep = if ctrl { s.files.selected() } else { Default::default() };
                    s.files.select(keep.iter().copied());
                    *s.framed.borrow_mut() = keep;
                    s.app().set_cursor(-1);
                    s.selection_changed();
                    // A list that is just being replaced has no rows for a moment, and then
                    // a click on a file lands on the empty space.
                    on_ui(move |s| {
                        if let Some(index) = s.row_under_mouse() {
                            s.select(index, ctrl, shift);
                        }
                    });
                }
            }
            s.ui.invoke_focus_list();
        });
    });
    app.on_released(|index, ctrl, shift| {
        with_state(|s| {
            if !ctrl && !shift {
                s.files.select([index as usize]);
                s.selection_changed();
            }
        });
    });
    // After the callback, because dragging runs its own loop until the drop.
    app.on_drag_out(|_| on_ui(|s| s.drag_out()));
    app.on_set_width(|width| {
        with_state(|s| {
            s.files.set_scale(s.ui.window().scale_factor());
            s.files.set_width(width);
        });
    });
    app.on_key(|key, ctrl, shift| {
        let mut used = false;
        with_state(|s| used = s.key(&key, ctrl, shift));
        used
    });

    app.on_menu_enter(|index| with_state(|s| s.menu_enter(index as usize)));
    app.on_submenu_pick(|index| with_state(|s| s.submenu_pick(index as usize)));
    app.on_notice_open_made(|| with_state(|s| s.notice_open()));
    app.on_context(|index, x, y| with_state(|s| s.open_menu(index, x, y)));
    app.on_tools_menu(|x, y| with_state(|s| s.show_menu(actions::for_folder(), x, y)));
    app.on_menu_pick(|index| with_state(|s| s.menu_pick(index as usize)));
    app.on_do_copy(|| with_state(|s| s.act(Action::Copy)));
    app.on_do_cut(|| with_state(|s| s.act(Action::Cut)));
    app.on_do_paste(|| with_state(|s| s.act(Action::Paste)));
    app.on_do_rename(|| with_state(|s| s.act(Action::Rename)));
    app.on_do_delete(|| with_state(|s| s.act(Action::Delete)));
    app.on_do_new_folder(|| with_state(|s| s.act(Action::NewFolder)));
    app.on_do_phone(|| with_state(|s| s.act(Action::Phone)));
    app.on_dialog_edited(|| with_state(|s| s.check_dialog()));
    app.on_dialog_ok(|| with_state(|s| s.accept_dialog()));
    app.on_dialog_cancel(|| with_state(|s| s.close_dialog()));
    app.on_notice_action(|| with_state(|s| s.notice_action()));
    app.on_notice_close(|| with_state(|s| s.hide_notice()));
    app.on_show_about(|| {
        with_state(|s| {
            s.show_switches();
            s.show_devices();
            s.open_dialog(Dialog {
                kind: "about".into(),
                title: "Pengaturan".into(),
                text: format!("Laci {}", env!("CARGO_PKG_VERSION")).into(),
                ..Default::default()
            });
        });
    });
    app.on_columns_changed(|| with_state(|s| s.save_settings()));
    app.on_forget_devices(|| {
        with_state(|s| {
            if let Err(error) = system::save_devices(&[]) {
                return s.say(error.to_string(), false);
            }
            if let Some(phone) = &*s.phone.borrow() {
                phone.forget_devices();
            }
            s.close_dialog();
            s.say("Semua HP dan laptop sudah dilupakan".into(), false);
        });
    });
    app.on_flip_device(|index| with_state(|s| s.flip_device(index as usize)));
    app.on_show_devices(|| {
        with_state(|s| {
            s.open_dialog(Dialog {
                kind: "devices".into(),
                title: "HP dan laptop yang kenal".into(),
                text: "HP yang dinyalakan bisa melihat dan mengambil file di semua drive laptop ini selama Laci terbuka, \
                       kecuali file tersembunyi. Dari HP tidak bisa menghapus atau mengubah apa pun."
                    .into(),
                ..Default::default()
            });
        });
    });
    app.on_set_theme(|theme| {
        with_state(|s| {
            apply_theme(&s.ui, theme);
            s.save_settings();
        });
    });

    pdf_edit::connect(&ui);
    ui.window().on_winit_window_event(|_, event| {
        use winit::event::{ElementState, MouseButton, WindowEvent};
        match event {
            WindowEvent::DroppedFile(path) => with_state(|s| s.file_dropped(path)),
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Back, .. } => {
                with_state(|s| if s.pdf_is_open() { s.pdf_act(PdfDo::Leave) } else { s.back() });
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Forward, .. } => {
                with_state(|s| if !s.pdf_is_open() { s.forward() });
            }
            WindowEvent::ThemeChanged(_) => {
                // After Slint has set its own colors.
                on_ui(|s| apply_theme(&s.ui, s.app().get_theme()));
            }
            // Something may have been copied in Explorer in the meantime.
            WindowEvent::Focused(true) => with_state(|s| s.app().set_can_paste(clipboard::has_files() && !s.files.is_searching())),
            _ => {}
        }
        EventResult::Propagate
    });

    // A folder given on the command line, else the first place in the sidebar.
    // The shell only accepts full paths with backslashes.
    let start = std::env::args_os().nth(1).and_then(|p| std::path::absolute(p).ok());
    let start = start.filter(|p| p.is_dir());
    let start = start.or_else(|| places.first().map(|p| p.2.clone()));

    let state = Rc::new(State {
        files,
        tabs: RefCell::new(vec![Trail { here: start.unwrap_or_else(|| r"C:\".into()), ..Default::default() }]),
        active: Cell::new(0),
        sort: Cell::new((sort, settings.down)),
        anchor: Cell::new(0),
        names: Arc::default(),
        open: Arc::default(),
        ticket: Arc::default(),
        menu: RefCell::default(),
        submenu: RefCell::default(),
        programs: RefCell::default(),
        made: RefCell::default(),
        ask: RefCell::default(),
        changing: Cell::default(),
        undo: RefCell::default(),
        redo: RefCell::default(),
        typed: RefCell::default(),
        framed: RefCell::default(),
        tree: RefCell::default(),
        places: place_models.clone(),
        reveal: RefCell::default(),
        job: RefCell::default(),
        ticker: Timer::default(),
        notice: Timer::default(),
        dropped: RefCell::default(),
        drop_timer: Timer::default(),
        dragging: Cell::new(false),
        phone: RefCell::default(),
        ready: Cell::new(settings.ready),
        hidden: Cell::new(settings.hidden),
        pins: RefCell::new(system::load_pins()),
        drives: RefCell::default(),
        recent: RefCell::default(),
        side: RefCell::default(),
        tools: RefCell::default(),
        weighing: RefCell::default(),
        detail: RefCell::default(),
        drive_timer: Timer::default(),
        pdf: Default::default(),
        ui,
    });
    STATE.set(Some(state.clone()));
    state.show();
    state.read_recent(|_| {});

    let roots: Vec<PathBuf> = drives.iter().filter(|d| !d.remote).map(|d| d.path.clone()).collect();
    *state.drives.borrow_mut() = drives;
    state.read_tree();
    let letters = Cell::new(system::drive_letters());
    state.drive_timer.start(TimerMode::Repeated, Duration::from_secs(2), move || {
        // Costs nothing, so a flash drive shows up by itself.
        let now = system::drive_letters();
        if letters.replace(now) != now {
            with_state(|s| s.read_drives());
        }
    });
    watch::start(
        roots,
        state.open.clone(),
        state.names.clone(),
        || {
            on_ui(|s| {
                // Someone typed before the names were read.
                let query = s.app().get_query();
                if !query.is_empty() && s.files.len() == 0 {
                    s.search(query.into());
                }
            });
        },
        || on_ui(|s| s.refresh()),
    );

    // The window exists only once the event loop runs.
    on_ui(move |s| {
        apply_theme(&s.ui, theme);
        s.ui.invoke_focus_list();
        if s.ready.get() {
            let _ = s.start_phone(); // no network now; opening the window tries again
        }
    });
    state.ui.run()?;
    STATE.set(None);
    Ok(())
}
