//! The screen "Edit PDF": pages to move, turn and write on. Nothing is written before the
//! user saves, and then it is a new file.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Condvar;

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
use windows::core::HSTRING;

use super::*;
use pdf_stamp::{Mark, Page, Problem, Source, Stamp, What, turned};

// The menu needs it, and the code from Slint leaves it out.
impl Eq for PdfDo {}

/// The box for a page in the overview, as in pdf.slint.
const CARD: (f32, f32) = (148.0, 196.0);
/// So many pages before and after what is in sight keep their picture.
const NEAR: usize = 40;
const LETTERS: [f32; 16] = [6.0, 8.0, 9.0, 10.0, 11.0, 12.0, 14.0, 16.0, 18.0, 20.0, 24.0, 28.0, 36.0, 48.0, 72.0, 96.0];

/// Everything of this screen that lives as long as the window.
#[derive(Default)]
pub struct Desk {
    editor: RefCell<Option<Editor>>,
    question: RefCell<Option<Question>>,
}

/// What the question on top is about.
#[derive(Clone)]
enum Question {
    /// The first of these files needs a password. They go before this page, or are edited.
    Open(Vec<PathBuf>, Option<usize>),
    Lock,
    /// Changes are not saved. The window closes too, or only the editor.
    Leave { quit: bool },
}

/// The pages and what was done to them.
struct Book {
    pages: Vec<Page>,
    picked: BTreeSet<usize>,
    cursor: usize,
    /// Where a Shift selection starts.
    anchor: usize,
    undo: Vec<Vec<Page>>,
    redo: Vec<Vec<Page>>,
    /// What the last step was. The same again (one more letter, one more bit of a drag)
    /// belongs to it.
    step: &'static str,
}

impl Book {
    fn new(source: &Arc<Source>) -> Self {
        Self { pages: pages_of(source), picked: BTreeSet::new(), cursor: 0, anchor: 0, undo: Vec::new(), redo: Vec::new(), step: "" }
    }

    /// Call before a change. Steps with a name go together until something else happens.
    fn remember(&mut self, step: &'static str) {
        if step.is_empty() || step != self.step {
            self.undo.push(self.pages.clone());
            self.redo.clear();
        }
        self.step = step;
    }

    fn go_back(&mut self, forward: bool) {
        let (from, to) = if forward { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        let Some(pages) = from.pop() else { return };
        to.push(std::mem::replace(&mut self.pages, pages));
        self.step = "";
        let count = self.pages.len();
        self.picked.retain(|&p| p < count);
        self.cursor = self.cursor.min(count - 1);
        self.anchor = self.anchor.min(count - 1);
    }

    fn select(&mut self, at: usize, ctrl: bool, shift: bool) {
        self.cursor = at;
        if shift {
            self.picked = (self.anchor.min(at)..=self.anchor.max(at)).collect();
            return;
        }
        self.anchor = at;
        if !ctrl {
            self.picked = [at].into();
        } else if !self.picked.remove(&at) {
            self.picked.insert(at);
        }
    }

    /// Moves the selected pages to the gap before page `to`.
    fn move_to(&mut self, to: usize) {
        let to = to - self.picked.range(..to).count();
        let end = to + self.picked.len();
        if self.picked.iter().copied().eq(to..end) {
            return;
        }
        self.remember("");
        let mut moved = Vec::new();
        for &at in self.picked.iter().rev() {
            moved.insert(0, self.pages.remove(at));
        }
        self.pages.splice(to..to, moved);
        self.picked = (to..end).collect();
        (self.cursor, self.anchor) = (to, to);
    }

    fn insert(&mut self, at: usize, pages: Vec<Page>) {
        self.remember("");
        self.picked = (at..at + pages.len()).collect();
        (self.cursor, self.anchor) = (at, at);
        self.pages.splice(at..at, pages);
    }

    fn delete(&mut self) {
        self.remember("");
        let picked = std::mem::take(&mut self.picked);
        let mut at = 0..;
        self.pages.retain(|_| !picked.contains(&at.next().unwrap()));
        self.cursor = picked.first().copied().unwrap_or(0).min(self.pages.len() - 1);
        self.anchor = self.cursor;
    }
}

fn pages_of(source: &Arc<Source>) -> Vec<Page> {
    (0..source.sizes.len()).map(|index| Page { source: source.clone(), index, turn: 0, marks: Vec::new() }).collect()
}

/// A picture that the painter makes.
#[derive(Clone, PartialEq)]
enum Paint {
    /// For the overview, with everything on it.
    Card(Page, u32),
    /// The open page without the marks, which lie on top of it.
    Sheet(Page, u32),
    Mark(What, u8, u32, u32),
}

impl Paint {
    fn draw(&self) -> Option<image::RgbaImage> {
        match self {
            Self::Card(page, width) => pdf_stamp::draw_page(page, *width, true),
            Self::Sheet(page, width) => pdf_stamp::draw_page(page, *width, false),
            Self::Mark(what, turn, width, height) => pdf_stamp::draw_mark(what, *turn, *width, *height),
        }
    }
}

#[derive(Default)]
struct Waiting {
    /// The most urgent one is at the end.
    list: Vec<Paint>,
    busy: Option<Paint>,
    closed: bool,
}

/// One thread that draws what is wanted most. The list is made anew whenever something
/// changes, so nothing is drawn that scrolled away long ago.
struct Painter(Arc<(Mutex<Waiting>, Condvar)>);

impl Painter {
    fn new() -> Self {
        let shared = Arc::new((Mutex::new(Waiting::default()), Condvar::new()));
        let mine = shared.clone();
        thread::spawn(move || {
            loop {
                let paint = {
                    let mut waiting = mine.0.lock().unwrap();
                    loop {
                        if waiting.closed {
                            return;
                        }
                        if let Some(paint) = waiting.list.pop() {
                            waiting.busy = Some(paint.clone());
                            break paint;
                        }
                        waiting = mine.1.wait(waiting).unwrap();
                    }
                };
                // A broken picture inside a PDF must not end the thread.
                let picture = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| paint.draw())).ok().flatten();
                on_ui(move |s| s.pdf_painted(paint, picture));
            }
        });
        Self(shared)
    }

    fn want(&self, mut list: Vec<Paint>) {
        let mut waiting = self.0.0.lock().unwrap();
        list.retain(|p| waiting.busy.as_ref() != Some(p));
        list.reverse();
        waiting.list = list;
        self.0.1.notify_one();
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        self.0.0.lock().unwrap().closed = true;
        self.0.1.notify_one();
    }
}

struct Editor {
    file: PathBuf,
    main: Arc<Source>,
    /// The file has this password, and so will the new one.
    password: Option<String>,
    book: Book,
    painter: Painter,
    /// Pixels for each unit of the window.
    pixels: f32,

    /// Columns, first row and rows of the overview.
    grid: (usize, usize, usize),
    cards: HashMap<(*const Source, usize), (Page, Image)>,
    card_rows: Rc<VecModel<PdfCard>>,

    /// The page that is open large, and what is chosen on it.
    page: Option<usize>,
    mark: Option<usize>,
    sheet: Option<(Paint, Image)>,
    drawn: Vec<(Paint, Image)>,
    /// The last picture of the chosen mark, until there is a new one.
    last: Option<Image>,
    mark_rows: Rc<VecModel<PdfMark>>,
    /// Width for the page, and the top and height of what is in sight.
    room: (f32, f32, f32),
    zoom: f32,
    /// The signature is read only once, and is in the new file only once.
    stamp: Option<(PathBuf, Arc<Stamp>)>,
}

impl Editor {
    fn changed(&self) -> bool {
        // Only a text without letters is not a change.
        self.book.undo.first().is_some_and(|first| *first != self.finished_pages())
    }

    fn finished_pages(&self) -> Vec<Page> {
        let mut pages = self.book.pages.clone();
        pages.iter_mut().for_each(|p| p.marks.retain(|m| !is_blank(&m.what)));
        pages
    }

    /// How big one point of the open page is in the window.
    fn scale(&self, page: &Page) -> f32 {
        self.room.0.clamp(200.0, 860.0) / page.shown_size().0 * self.zoom
    }

    /// Nothing is chosen any more. A text that stayed empty goes away without a trace.
    fn let_go(&mut self) {
        if let (Some(page), Some(mark)) = (self.page, self.mark.take())
            && let Some(marks) = self.book.pages.get_mut(page).map(|p| &mut p.marks)
            && marks.get(mark).is_some_and(|m| is_blank(&m.what))
        {
            marks.remove(mark);
            if self.book.undo.last() == Some(&self.book.pages) {
                self.book.undo.pop();
            }
        }
        self.book.step = "";
        self.last = None;
    }

    fn open_page(&mut self, page: Option<usize>) {
        self.let_go();
        self.page = page.map(|p| p.min(self.book.pages.len() - 1));
        if let Some(page) = self.page {
            self.book.select(page, false, false);
        }
        self.sheet = None;
        self.drawn.clear();
    }

    /// Puts something new on the open page. `at` is its top left corner as shown, in points.
    fn add_mark(&mut self, what: What, (w, h): (f32, f32), at: Option<(f32, f32)>) {
        self.let_go();
        let Some(index) = self.page else { return };
        let page = &self.book.pages[index];
        let (scale, (width, height)) = (self.scale(page), page.shown_size());
        let (top, bottom) = ((self.room.1 / scale).max(0.0), ((self.room.1 + self.room.2) / scale).min(height));
        let (x, y) = at.unwrap_or(((width - w) / 2.0, (top + bottom - h) / 2.0));
        self.book.remember("");
        let page = &mut self.book.pages[index];
        // Upright for the one who looks at it now.
        let turn = (4 - page.turn) % 4;
        let at = turned([x, y, w, h], (width, height), turn);
        page.marks.push(Mark { what, at, turn });
        self.mark = Some(page.marks.len() - 1);
        self.change_mark("new", |_, _| {});
        self.book.step = "write";
    }

    /// Changes the chosen mark, with its place as shown, and keeps it on the page.
    fn change_mark(&mut self, step: &'static str, change: impl FnOnce(&mut What, &mut [f32; 4])) {
        let (Some(page), Some(mark)) = (self.page, self.mark) else { return };
        if step != "new" {
            self.book.remember(step);
        }
        let page = &mut self.book.pages[page];
        let (size, shown) = (page.size(), page.shown_size());
        let mark = &mut page.marks[mark];
        let mut at = turned(mark.at, size, page.turn);
        change(&mut mark.what, &mut at);
        if let Some((w, h)) = mark.what.text_size() {
            // An empty text still needs room for the mouse.
            let w = w.max(h * 2.0 * f32::from(u8::from(is_blank(&mark.what))));
            (at[2], at[3]) = if (mark.turn + page.turn) % 2 == 1 { (h, w) } else { (w, h) };
        }
        at[0] = at[0].clamp(0.0, (shown.0 - at[2]).max(0.0));
        at[1] = at[1].clamp(0.0, (shown.1 - at[3]).max(0.0));
        mark.at = turned(at, shown, 4 - page.turn);
    }

    fn chosen(&self) -> Option<&Mark> {
        self.book.pages.get(self.page?)?.marks.get(self.mark?)
    }

    fn resize(&mut self, dx: f32, dy: f32) {
        self.change_mark("resize", |what, at| {
            let [_, _, w, h] = *at;
            // Along the side that the mouse went further.
            let grow = ((w + dx) / w).max((h + dy) / h);
            match what {
                What::Text { size, .. } => *size = ((*size * grow * 2.0).round() / 2.0).clamp(4.0, 200.0),
                What::Picture { .. } => {
                    let grow = grow.max(10.0 / w.min(h)).min(3000.0 / w.max(h));
                    (at[2], at[3]) = (w * grow, h * grow);
                }
            }
        });
    }

    fn card_width(&self, page: &Page) -> u32 {
        let (w, h) = page.shown_size();
        ((CARD.0 / w).min(CARD.1 / h) * w * self.pixels).round().max(1.0) as u32
    }

    fn painted(&mut self, paint: Paint, picture: Option<image::RgbaImage>) {
        self.painter.0.0.lock().unwrap().busy = None;
        // What cannot be drawn is an empty picture, so that it is not tried for ever.
        let picture = picture.unwrap_or_else(|| image::RgbaImage::from_pixel(1, 1, image::Rgba([255; 4])));
        let picture = Image::from_rgba8(SharedPixelBuffer::clone_from_slice(&picture, picture.width(), picture.height()));
        match &paint {
            Paint::Card(page, _) => {
                self.cards.insert((Arc::as_ptr(&page.source), page.index), (page.clone(), picture));
            }
            Paint::Sheet(..) => self.sheet = Some((paint, picture)),
            Paint::Mark(what, ..) => {
                if self.chosen().is_some_and(|m| m.what == *what) {
                    self.last = Some(picture.clone());
                }
                self.drawn.push((paint, picture));
            }
        }
    }

    /// Fills the rows of the overview and tells what still has to be drawn.
    fn show_cards(&mut self, wanted: &mut Vec<Paint>) {
        let (columns, first, rows) = self.grid;
        let count = self.book.pages.len();
        // One more row above and below, so that scrolling does not show empty places.
        let start = first.saturating_sub(1) * columns;
        let slots = (rows + 2) * columns;
        let end = (start + slots).min(count);
        let model = &self.card_rows;
        while model.row_count() > slots {
            model.remove(model.row_count() - 1);
        }
        for slot in 0..slots {
            // The same page stays in the same slot while the list scrolls.
            let at = start + (slot + slots - start % slots) % slots;
            let page = self.book.pages.get(at);
            let known = page.and_then(|p| self.cards.get(&(Arc::as_ptr(&p.source), p.index)));
            let card = PdfCard {
                at: if at < end { at as i32 } else { -1 },
                picture: known.map(|k| k.1.clone()).unwrap_or_default(),
                selected: self.book.picked.contains(&at),
            };
            match model.row_data(slot) {
                None => model.push(card),
                Some(old) if old != card => model.set_row_data(slot, card),
                _ => {}
            }
        }
        // First what is in sight, then what is near.
        let near = start.saturating_sub(NEAR)..(end + NEAR).min(count);
        let order = (start..end).chain(end..near.end).chain(near.start..start);
        let mut keep = HashSet::new();
        for page in order.map(|i| &self.book.pages[i]) {
            let key = (Arc::as_ptr(&page.source), page.index);
            keep.insert(key);
            if self.cards.get(&key).is_none_or(|(old, _)| old != page) {
                wanted.push(Paint::Card(page.clone(), self.card_width(page)));
            }
        }
        self.cards.retain(|key, _| keep.contains(key));
    }

    /// Fills the marks of the open page. Returns the size of the page in the window.
    fn show_marks(&mut self, index: usize, wanted: &mut Vec<Paint>) -> (f32, f32) {
        let page = self.book.pages[index].clone();
        let (scale, shown) = (self.scale(&page), page.shown_size());
        let marks = page.marks.iter().enumerate().map(|(i, mark)| {
            let [x, y, w, h] = turned(mark.at, page.size(), page.turn).map(|v| v * scale);
            let turn = (mark.turn + page.turn) % 4;
            let pixels = |v: f32| (v * self.pixels).round().max(1.0) as u32;
            let paint = Paint::Mark(mark.what.clone(), turn, pixels(w), pixels(h));
            let (is_text, blank) = (matches!(mark.what, What::Text { .. }), is_blank(&mark.what));
            let picture = self.drawn.iter().find(|d| d.0 == paint).map(|d| d.1.clone());
            if picture.is_none() && !blank {
                wanted.push(paint);
            }
            let old = || self.drawn.iter().rev().find(|d| matches!(&d.0, Paint::Mark(what, t, ..) if *what == mark.what && *t == turn));
            let last = || self.last.clone().filter(|_| self.mark == Some(i));
            let picture = if blank { None } else { picture.or_else(|| old().map(|d| d.1.clone())).or_else(last) }.unwrap_or_default();
            let own = picture.size();
            PdfMark {
                x,
                y,
                width: w,
                height: h,
                picture_width: if is_text { own.width as f32 / self.pixels } else { w },
                picture_height: if is_text { own.height as f32 / self.pixels } else { h },
                picture,
                text: match &mark.what {
                    What::Text { text, .. } => text.as_str().into(),
                    What::Picture { .. } => "Gambar".into(),
                },
                blank,
            }
        });
        let marks: Vec<PdfMark> = marks.collect();
        let model = &self.mark_rows;
        while model.row_count() > marks.len() {
            model.remove(model.row_count() - 1);
        }
        for (i, mark) in marks.into_iter().enumerate() {
            match model.row_data(i) {
                None => model.push(mark),
                Some(old) if old != mark => model.set_row_data(i, mark),
                _ => {}
            }
        }
        let used = |what: &What| page.marks.iter().any(|m| m.what == *what);
        self.drawn.retain(|d| matches!(&d.0, Paint::Mark(what, ..) if used(what)));

        let width = ((shown.0 * scale * self.pixels).round() as u32).min(4000);
        let sheet = Paint::Sheet(Page { marks: Vec::new(), ..page }, width);
        if self.sheet.as_ref().is_none_or(|s| s.0 != sheet) {
            wanted.push(sheet);
        }
        (shown.0 * scale, shown.1 * scale)
    }

    /// The best picture of the open page that there is already.
    fn sheet_picture(&self, page: &Page) -> Image {
        match &self.sheet {
            Some((Paint::Sheet(old, _), picture)) if old.source == page.source && old.index == page.index && old.turn == page.turn => picture.clone(),
            _ => {
                let card = self.cards.get(&(Arc::as_ptr(&page.source), page.index));
                card.filter(|c| c.0 == *page && page.marks.is_empty()).map(|c| c.1.clone()).unwrap_or_default()
            }
        }
    }
}

fn is_blank(what: &What) -> bool {
    matches!(what, What::Text { text, .. } if text.trim().is_empty())
}

fn can_add(path: &Path) -> bool {
    pictures::is_readable(path) || path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Connects the screen. The rest of the app calls only the `pub` functions below.
pub fn connect(ui: &AppWindow) {
    let pdf = ui.global::<Pdf>();
    pdf.on_act(|what| with_state(|s| s.pdf_act(what)));
    pdf.on_key(|key, ctrl, shift| {
        let mut used = false;
        with_state(|s| used = s.pdf_key(&key, ctrl, shift));
        used
    });
    pdf.on_lay_out(|columns, first, rows| {
        with_state(|s| s.pdf_edit(|e| e.grid = (columns.max(1) as usize, first.max(0) as usize, rows.max(1) as usize)));
    });
    pdf.on_press(|at, ctrl, shift| {
        with_state(|s| {
            s.pdf_edit(|e| match usize::try_from(at) {
                // A press on a selected page may start a drag, so that one waits for the release.
                Ok(at) if e.book.picked.contains(&at) && !ctrl && !shift => e.book.cursor = at,
                Ok(at) => e.book.select(at, ctrl, shift),
                Err(_) if !ctrl => e.book.picked.clear(),
                Err(_) => {}
            });
            s.pdf_focus(false);
        });
    });
    pdf.on_release(|at, ctrl, shift| {
        if !ctrl && !shift {
            with_state(|s| s.pdf_edit(|e| e.book.select(at as usize, false, false)));
        }
    });
    pdf.on_enter(|at| with_state(|s| s.pdf_edit(|e| e.open_page(Some(at as usize)))));
    pdf.on_drop(|to| with_state(|s| s.pdf_edit(|e| e.book.move_to(to as usize))));
    pdf.on_context(|at, x, y| {
        with_state(|s| {
            s.pdf_edit(|e| match usize::try_from(at) {
                Ok(at) if !e.book.picked.contains(&at) => e.book.select(at, false, false),
                _ => {}
            });
            s.show_menu(s.pdf_menu(), x, y);
        });
    });
    pdf.on_room(|width, top, height| {
        with_state(|s| {
            // Only a new width changes what is shown.
            let old = s.pdf.editor.borrow_mut().as_mut().map(|e| std::mem::replace(&mut e.room, (width, top, height)));
            if old.is_some_and(|old| old.0 != width) {
                s.pdf_show();
            }
        });
    });
    pdf.on_mark_press(|at| {
        with_state(|s| {
            s.pdf_edit(|e| {
                let at = usize::try_from(at).ok();
                if at != e.mark {
                    // An empty text before this one takes a place when it goes.
                    let before = e.mark.filter(|old| at.is_some_and(|at| *old < at));
                    let count = e.mark_rows.row_count();
                    e.let_go();
                    let gone = e.page.is_some_and(|p| e.book.pages[p].marks.len() < count);
                    e.mark = if gone && before.is_some() { at.map(|at| at - 1) } else { at };
                }
                // Every press starts a step of its own.
                e.book.step = "";
            });
            s.pdf_focus(false);
        });
    });
    pdf.on_mark_move(|dx, dy| {
        with_state(|s| {
            s.pdf_edit(|e| {
                let Some(scale) = e.page.map(|p| e.scale(&e.book.pages[p])) else { return };
                e.change_mark("move", |_, at| (at[0], at[1]) = (at[0] + dx / scale, at[1] + dy / scale));
            });
        });
    });
    pdf.on_mark_resize(|dx, dy| {
        with_state(|s| {
            s.pdf_edit(|e| {
                let Some(scale) = e.page.map(|p| e.scale(&e.book.pages[p])) else { return };
                e.resize(dx / scale, dy / scale);
            });
        });
    });
    pdf.on_mark_type(|_| with_state(|s| s.pdf_focus(true)));
    pdf.on_mark_edited(|new| {
        with_state(|s| {
            s.pdf_edit(|e| {
                e.change_mark("write", |what, _| {
                    if let What::Text { text, .. } = what {
                        *text = new.replace('\r', "");
                    }
                });
            });
        });
    });
    pdf.on_write_at(|x, y| {
        with_state(|s| {
            let place = s.pdf.editor.borrow().as_ref().and_then(|e| Some(e.scale(&e.book.pages[e.page?])));
            if let Some(scale) = place {
                s.pdf_add_text(Some((x / scale, y / scale)));
            }
        });
    });
    pdf.on_answer(|answer| with_state(|s| s.pdf_answered(&answer)));
    ui.window().on_close_requested(|| {
        let mut stay = false;
        with_state(|s| {
            stay = s.pdf().get_busy() || s.pdf_changed();
            if stay && !s.pdf().get_busy() {
                s.pdf_ask(Question::Leave { quit: true }, false);
            }
        });
        if stay { slint::CloseRequestResponse::KeepWindowShown } else { slint::CloseRequestResponse::HideWindow }
    });
}

impl State {
    fn pdf(&self) -> Pdf<'_> {
        self.ui.global::<Pdf>()
    }

    pub fn pdf_is_open(&self) -> bool {
        self.pdf.editor.borrow().is_some()
    }

    fn pdf_changed(&self) -> bool {
        self.pdf.editor.borrow().as_ref().is_some_and(Editor::changed)
    }

    /// Changes the editor and shows the result.
    fn pdf_edit(&self, change: impl FnOnce(&mut Editor)) {
        if let Some(editor) = self.pdf.editor.borrow_mut().as_mut() {
            change(editor);
        }
        self.pdf_show();
    }

    fn pdf_show(&self) {
        let mut editor = self.pdf.editor.borrow_mut();
        let Some(e) = editor.as_mut() else { return };
        let pdf = self.pdf();
        let (count, selected) = (e.book.pages.len(), e.book.picked.len());
        let mut wanted = Vec::new();
        if let Some(index) = e.page {
            let (width, height) = e.show_marks(index, &mut wanted);
            pdf.set_page_width(width);
            pdf.set_page_height(height);
            pdf.set_page_picture(e.sheet_picture(&e.book.pages[index]));
        }
        e.show_cards(&mut wanted);
        e.painter.want(wanted);
        pdf.set_count(count as i32);
        pdf.set_selected(selected as i32);
        pdf.set_cursor(e.book.cursor as i32);
        pdf.set_page(e.page.map_or(-1, |p| p as i32));
        pdf.set_changed(e.changed());
        pdf.set_can_undo(!e.book.undo.is_empty());
        let summary = match (e.page, selected) {
            (Some(_), _) if e.mark.is_some() => "Seret untuk memindah, tarik sudutnya untuk mengubah ukuran".to_owned(),
            (Some(page), _) => format!("Halaman {} dari {}", page + 1, thousands(count)),
            (None, 0) => format!("{} halaman. Seret untuk mengubah urutan", thousands(count)),
            _ => format!("{} dari {} halaman dipilih", thousands(selected), thousands(count)),
        };
        pdf.set_summary(summary.into());
        match e.chosen().map(|m| &m.what) {
            Some(What::Text { text, size }) => {
                pdf.set_mark_is_text(true);
                // Setting it again would move the place where the user types.
                if pdf.get_mark_text() != text.as_str() {
                    pdf.set_mark_text(text.as_str().into());
                }
                pdf.set_mark_size(size.to_string().replace('.', ",").into());
                let missing: Vec<String> = pdf_stamp::encode(text).1.iter().map(char::to_string).collect();
                let note = format!("Tidak bisa ditulis di PDF, jadi tidak ikut: {}", missing.join(" "));
                pdf.set_mark_note(if missing.is_empty() { String::new() } else { note }.into());
            }
            Some(What::Picture { stamp, clear }) => {
                pdf.set_mark_is_text(false);
                pdf.set_mark_solid(stamp.solid);
                pdf.set_mark_clear(*clear);
            }
            None => {}
        }
        pdf.set_mark(e.mark.map_or(-1, |m| m as i32));
    }

    fn pdf_painted(&self, paint: Paint, picture: Option<image::RgbaImage>) {
        self.pdf_edit(|e| e.painted(paint, picture));
    }

    /// Gives the keys to the pages, or to the text that is typed.
    fn pdf_focus(&self, typing: bool) {
        let pdf = self.pdf();
        pdf.set_typing(typing);
        pdf.set_focus_asked(pdf.get_focus_asked() + 1);
    }

    pub fn pdf_open(&self, file: PathBuf) {
        self.pdf_load(vec![file], None, None);
    }

    /// Files that were dropped on the window or chosen.
    pub fn pdf_add(&self, files: Vec<PathBuf>) {
        let files: Vec<PathBuf> = files.into_iter().filter(|f| can_add(f)).collect();
        if files.is_empty() {
            return self.say("Yang bisa ditambahkan hanya PDF dan gambar.".into(), false);
        }
        let at = self.pdf.editor.borrow().as_ref().map(|e| e.book.picked.last().map_or(e.book.pages.len(), |p| p + 1));
        if at.is_some() && !self.pdf().get_busy() {
            self.pdf_load(files, None, at);
        }
    }

    fn pdf_load(&self, mut files: Vec<PathBuf>, mut password: Option<String>, at: Option<usize>) {
        self.start_job(if at.is_some() { "Menambah halaman" } else { "Membuka PDF" }, move |progress| {
            let tried = password.is_some();
            let first = files[0].clone();
            let (mut sources, mut result, mut used) = (Vec::new(), Ok(()), None);
            while let Some(file) = files.first() {
                if progress.is_stopped() {
                    return Err(task::CANCELLED.into());
                }
                used = password.take();
                match Source::open(file, used.as_deref()) {
                    Ok(source) => sources.push(Arc::new(source)),
                    Err(Problem::Locked) => break,
                    Err(Problem::Other(error)) => {
                        result = Err(error);
                        files.clear();
                        break;
                    }
                }
                files.remove(0);
            }
            on_ui(move |s| {
                match (at, sources.first()) {
                    (_, None) => {}
                    (None, Some(source)) => s.pdf_start(first.clone(), source.clone(), used),
                    (Some(at), _) => {
                        let pages = sources.iter().flat_map(pages_of).collect();
                        s.pdf_edit(|e| {
                            e.open_page(None);
                            let at = at.min(e.book.pages.len());
                            e.book.insert(at, pages);
                        });
                        s.pdf_scroll();
                    }
                }
                if !files.is_empty() {
                    let wrong = tried && files[0] == first;
                    s.pdf_ask(Question::Open(files, at.map(|at| at + sources.iter().map(|s| s.sizes.len()).sum::<usize>())), wrong);
                }
            });
            result.map(|()| Finished::Say(String::new()))
        });
    }

    fn pdf_start(&self, file: PathBuf, main: Arc<Source>, password: Option<String>) {
        let pdf = self.pdf();
        pdf.set_name(file.file_name().unwrap_or_default().to_string_lossy().as_ref().into());
        let editor = Editor {
            file,
            password,
            book: Book::new(&main),
            main,
            painter: Painter::new(),
            pixels: self.ui.window().scale_factor(),
            grid: (1, 0, 1),
            cards: HashMap::new(),
            card_rows: Rc::default(),
            page: None,
            mark: None,
            sheet: None,
            drawn: Vec::new(),
            last: None,
            mark_rows: Rc::default(),
            room: (600.0, 0.0, 500.0),
            zoom: 1.0,
            stamp: None,
        };
        pdf.set_cards(editor.card_rows.clone().into());
        pdf.set_marks(editor.mark_rows.clone().into());
        *self.pdf.editor.borrow_mut() = Some(editor);
        self.pdf_show();
        pdf.set_open(true);
        self.pdf_focus(false);
    }

    fn pdf_close(&self) {
        let pdf = self.pdf();
        pdf.set_open(false);
        pdf.set_busy(false);
        pdf.set_page(-1);
        pdf.set_mark(-1);
        pdf.set_cards(ModelRc::default());
        pdf.set_marks(ModelRc::default());
        pdf.set_page_picture(Image::default());
        self.pdf.editor.take();
        self.ui.invoke_focus_list();
    }

    fn pdf_scroll(&self) {
        self.pdf().set_show_asked(self.pdf().get_show_asked() + 1);
    }

    fn pdf_ask(&self, question: Question, wrong: bool) {
        let pdf = self.pdf();
        let (kind, text) = match &question {
            Question::Open(files, _) => {
                let name = files[0].file_name().unwrap_or_default().to_string_lossy().into_owned();
                ("open", format!("{name} perlu kata sandi untuk dibuka."))
            }
            Question::Lock => ("lock", "File baru hanya bisa dibuka dengan kata sandi ini. Catat baik-baik, karena kalau lupa tidak ada cara lain untuk membukanya.".to_owned()),
            Question::Leave { .. } => ("leave", "Perubahan di PDF ini belum disimpan. Kalau disimpan, hasilnya jadi file baru dan file aslinya tetap.".to_owned()),
        };
        pdf.set_password("".into());
        pdf.set_ask_text(text.into());
        pdf.set_ask_error(if wrong { "Kata sandinya belum cocok. Coba lagi." } else { "" }.into());
        *self.pdf.question.borrow_mut() = Some(question);
        self.app().set_menu_open(false);
        pdf.set_ask(kind.into());
    }

    fn pdf_answered(&self, answer: &str) {
        let pdf = self.pdf();
        let password = pdf.get_password().to_string();
        let question = self.pdf.question.borrow().clone();
        if answer == "yes" && password.is_empty() && !matches!(question, Some(Question::Leave { .. })) {
            return;
        }
        self.pdf.question.take();
        pdf.set_ask("".into());
        pdf.set_password("".into());
        self.ui.invoke_focus_list();
        match (question, answer) {
            (Some(Question::Open(files, at)), "yes") => self.pdf_load(files, Some(password), at),
            (Some(Question::Lock), "yes") => self.pdf_save(Some(password), false),
            (Some(Question::Leave { quit }), "yes") => {
                let password = self.pdf.editor.borrow().as_ref().and_then(|e| e.password.clone());
                self.pdf_save(password, quit);
            }
            (Some(Question::Leave { quit }), "no") => {
                self.pdf_close();
                if quit {
                    let _ = slint::quit_event_loop();
                }
            }
            _ => {}
        }
    }

    /// Always to a new file. The editor closes when it is there.
    fn pdf_save(&self, password: Option<String>, quit: bool) {
        if self.job.borrow().is_some() {
            return;
        }
        self.pdf_edit(Editor::let_go);
        let (file, main, pages) = match self.pdf.editor.borrow().as_ref() {
            Some(e) => (e.file.clone(), e.main.clone(), e.finished_pages()),
            None => return,
        };
        self.pdf().set_busy(true);
        self.start_job("Menyimpan PDF", move |progress| {
            let folder = file.parent().unwrap_or(Path::new(""));
            let name = task::stem(&file);
            // Not "(diedit) (diedit)" for a file that was edited before.
            let name = name.split(" (diedit)").next().unwrap_or_default();
            let target = ops::free_path(folder, &format!("{name} (diedit)"), "pdf");
            let write = || pdf_stamp::write(&main, &pages, password.as_deref(), &target, progress);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(write))
                .unwrap_or_else(|_| Err("PDF ini rusak dan tidak bisa disimpan. File aslinya tidak berubah.".into()));
            let fine = result.is_ok();
            on_ui(move |s| {
                s.pdf().set_busy(false);
                if fine {
                    s.pdf_close();
                }
                if fine && quit {
                    let _ = slint::quit_event_loop();
                }
            });
            let made = result?;
            let name = made.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let lock = if password.is_some() { " dengan kata sandi" } else { "" };
            Ok(Finished::Made(format!("Disimpan{lock} sebagai {name}"), vec![made]))
        });
    }

    fn pdf_menu(&self) -> Vec<actions::Item> {
        let editor = self.pdf.editor.borrow();
        let Some(e) = editor.as_ref() else { return Vec::new() };
        let item = |what, text: &str, keys, line| (Action::Pdf(what), text.to_owned(), keys, line);
        let mut menu = Vec::new();
        if e.page.is_some() {
            menu.push(item(PdfDo::Text, "Tambah teks", "T", false));
            menu.push(item(PdfDo::Sign, "Tambah tanda tangan", "", false));
            menu.push(item(PdfDo::OtherSign, "Pilih gambar lain", "", false));
            menu.push(item(PdfDo::Bigger, "Perbesar", "Ctrl +", true));
            menu.push(item(PdfDo::Smaller, "Perkecil", "Ctrl -", false));
        } else {
            menu.push(item(PdfDo::Add, "Tambah halaman dari file", "", false));
            menu.push(item(PdfDo::SelectAll, "Pilih semua", "Ctrl+A", false));
        }
        if e.page.is_some() || !e.book.picked.is_empty() {
            menu.push(item(PdfDo::TurnRight, "Putar ke kanan", "Ctrl+R", true));
            menu.push(item(PdfDo::TurnLeft, "Putar ke kiri", "Ctrl+Shift+R", false));
        }
        if e.page.is_none() && !e.book.picked.is_empty() {
            menu.push(item(PdfDo::Earlier, "Geser ke depan", "Ctrl+Kiri", false));
            menu.push(item(PdfDo::Later, "Geser ke belakang", "Ctrl+Kanan", false));
        }
        if !e.book.redo.is_empty() {
            menu.push(item(PdfDo::Redo, "Ulangi", "Ctrl+Y", true));
        }
        menu.push(item(PdfDo::SaveLocked, "Simpan dengan kata sandi", "", true));
        if e.page.is_none() && !e.book.picked.is_empty() {
            menu.push(item(PdfDo::Delete, "Hapus halaman", "Delete", true));
        }
        menu
    }

    pub fn pdf_act(&self, what: PdfDo) {
        if self.pdf().get_busy() {
            return;
        }
        match what {
            PdfDo::Undo | PdfDo::Redo => self.pdf_edit(|e| {
                e.let_go();
                e.book.go_back(what == PdfDo::Redo);
                e.page = e.page.map(|p| p.min(e.book.pages.len() - 1));
            }),
            PdfDo::Save => {
                let password = self.pdf.editor.borrow().as_ref().and_then(|e| e.password.clone());
                if self.pdf_changed() {
                    self.pdf_save(password, false);
                }
            }
            PdfDo::SaveLocked => self.pdf_ask(Question::Lock, false),
            PdfDo::Leave => {
                let page = self.pdf.editor.borrow().as_ref().and_then(|e| e.page);
                if page.is_some() {
                    self.pdf_edit(|e| e.open_page(None));
                    self.pdf_scroll();
                    self.pdf_focus(false);
                } else if self.pdf_changed() {
                    self.pdf_ask(Question::Leave { quit: false }, false);
                } else {
                    self.pdf_close();
                }
            }
            PdfDo::Open => self.pdf_edit(|e| e.open_page(Some(e.book.picked.first().copied().unwrap_or(e.book.cursor)))),
            PdfDo::Next => self.pdf_edit(|e| e.open_page(e.page.map(|p| p + 1))),
            PdfDo::Previous => self.pdf_edit(|e| e.open_page(e.page.map(|p| p.saturating_sub(1)))),
            PdfDo::TurnRight | PdfDo::TurnLeft => self.pdf_edit(|e| {
                let picked = e.page.map_or_else(|| e.book.picked.clone(), |p| [p].into());
                if !picked.is_empty() {
                    e.let_go();
                    e.book.remember("");
                }
                for at in picked {
                    let page = &mut e.book.pages[at];
                    page.turn = (page.turn + if what == PdfDo::TurnRight { 1 } else { 3 }) % 4;
                }
            }),
            PdfDo::Delete => {
                let mut all = false;
                self.pdf_edit(|e| match (e.page, e.mark) {
                    (Some(page), Some(mark)) => {
                        e.book.remember("");
                        e.book.pages[page].marks.remove(mark);
                        e.mark = None;
                        e.let_go();
                    }
                    (Some(_), None) => {}
                    _ if e.book.picked.is_empty() => {}
                    _ if e.book.picked.len() == e.book.pages.len() => all = true,
                    _ => e.book.delete(),
                });
                if all {
                    self.say("PDF harus punya paling sedikit satu halaman.".into(), false);
                }
                self.pdf_focus(false);
            }
            PdfDo::Add => self.pdf_choose("Tambah halaman dari PDF atau gambar", true, |s, files| s.pdf_add(files)),
            PdfDo::SelectAll => self.pdf_edit(|e| e.book.picked = (0..e.book.pages.len()).collect()),
            PdfDo::Earlier | PdfDo::Later => {
                self.pdf_edit(|e| {
                    let (Some(&first), Some(&last)) = (e.book.picked.first(), e.book.picked.last()) else { return };
                    e.book.move_to(if what == PdfDo::Earlier { first.saturating_sub(1) } else { (last + 2).min(e.book.pages.len()) });
                });
                self.pdf_scroll();
            }
            PdfDo::Bigger => self.pdf_edit(|e| e.zoom = (e.zoom * 1.25).min(4.0)),
            PdfDo::Smaller => self.pdf_edit(|e| e.zoom = (e.zoom / 1.25).max(0.4)),
            PdfDo::Fit => self.pdf_edit(|e| e.zoom = 1.0),
            PdfDo::Text => self.pdf_add_text(None),
            PdfDo::Sign => match remembered_sign() {
                Some(path) => self.pdf_sign(path, false),
                None => self.pdf_act(PdfDo::OtherSign),
            },
            PdfDo::OtherSign => {
                self.pdf_choose("Pilih gambar tanda tangan atau cap", false, |s, files| {
                    if let Some(path) = files.into_iter().next() {
                        let replace = s.pdf.editor.borrow().as_ref().is_some_and(|e| matches!(e.chosen(), Some(Mark { what: What::Picture { .. }, .. })));
                        s.pdf_sign(path, replace);
                    }
                });
            }
            PdfDo::LettersUp | PdfDo::LettersDown => self.pdf_edit(|e| {
                let up = what == PdfDo::LettersUp;
                e.change_mark("letters", |what, _| {
                    let What::Text { size, .. } = what else { return };
                    let mut sizes = LETTERS.iter().copied();
                    *size = if up { sizes.find(|s| s > size) } else { sizes.rfind(|s| s < size) }.unwrap_or(*size);
                });
            }),
            PdfDo::ClearPaper => self.pdf_edit(|e| {
                e.change_mark("", |what, _| {
                    if let What::Picture { clear, .. } = what {
                        *clear = !*clear;
                    }
                });
            }),
        }
    }

    fn pdf_add_text(&self, at: Option<(f32, f32)>) {
        self.pdf_edit(|e| {
            let what = What::Text { text: String::new(), size: 12.0 };
            let (_, h) = what.text_size().unwrap_or_default();
            // The line stands on the spot that was clicked.
            e.add_mark(what, (h * 2.0, h), at.map(|(x, y)| (x, y - h * 0.7)));
        });
        self.pdf_focus(true);
    }

    fn pdf_sign(&self, path: PathBuf, replace: bool) {
        let known = self.pdf.editor.borrow().as_ref().and_then(|e| e.stamp.clone()).filter(|s| s.0 == path);
        if let Some((_, stamp)) = known {
            return self.pdf_put_sign(stamp, replace);
        }
        self.start_job("Membuka gambar", move |_| {
            let stamp = Arc::new(Stamp::open(&path)?);
            on_ui(move |s| {
                if let Err(error) = system::settings_file("tanda-tangan.txt").and_then(|f| std::fs::write(f, path.to_string_lossy().as_bytes())) {
                    s.say(format!("Gambar ini tidak diingat untuk lain kali. ({error})"), false);
                }
                s.pdf_edit(|e| e.stamp = Some((path, stamp.clone())));
                s.pdf_put_sign(stamp, replace);
            });
            Ok(Finished::Say(String::new()))
        });
    }

    fn pdf_put_sign(&self, stamp: Arc<Stamp>, replace: bool) {
        self.pdf_edit(|e| {
            let shape = stamp.shape();
            let what = What::Picture { clear: stamp.on_paper, stamp };
            if replace {
                return e.change_mark("", |old, at| {
                    // The old width, also when it lies on its side.
                    at[3] = at[2] * shape;
                    *old = what;
                });
            }
            // About 5 cm wide, or high.
            let width = 140.0 / shape.max(1.0);
            e.add_mark(what, (width, width * shape), None);
        });
        self.pdf_focus(false);
    }

    fn pdf_choose(&self, title: &'static str, pages: bool, then: impl FnOnce(&Rc<State>, Vec<PathBuf>) + Send + 'static) {
        let owner = self.hwnd();
        thread::spawn(move || {
            let files = choose(owner, title, pages).unwrap_or_default();
            if !files.is_empty() {
                on_ui(move |s| then(s, files));
            }
        });
    }

    fn pdf_key(&self, key: &str, ctrl: bool, shift: bool) -> bool {
        let is = |wanted: Key| SharedString::from(wanted) == key;
        let (page, mark, cursor, count, columns) = match self.pdf.editor.borrow().as_ref() {
            Some(e) => (e.page, e.mark, e.book.cursor, e.book.pages.len(), e.grid.0),
            None => return false,
        };
        let letter = key.to_lowercase();
        let action = match letter.as_str() {
            "z" if ctrl && shift => Some(PdfDo::Redo),
            "z" if ctrl => Some(PdfDo::Undo),
            "y" if ctrl => Some(PdfDo::Redo),
            "s" if ctrl => Some(PdfDo::Save),
            "r" if ctrl && shift => Some(PdfDo::TurnLeft),
            "r" if ctrl => Some(PdfDo::TurnRight),
            "a" if ctrl && page.is_none() => Some(PdfDo::SelectAll),
            "+" | "=" if ctrl && page.is_some() => Some(PdfDo::Bigger),
            "-" if ctrl && page.is_some() => Some(PdfDo::Smaller),
            "0" if ctrl && page.is_some() => Some(PdfDo::Fit),
            "t" if !ctrl && page.is_some() => Some(PdfDo::Text),
            _ if is(Key::Delete) => Some(PdfDo::Delete),
            _ if is(Key::LeftArrow) && ctrl && page.is_none() => Some(PdfDo::Earlier),
            _ if is(Key::RightArrow) && ctrl && page.is_none() => Some(PdfDo::Later),
            _ if is(Key::PageDown) && page.is_some() => Some(PdfDo::Next),
            _ if is(Key::PageUp) && page.is_some() => Some(PdfDo::Previous),
            _ => None,
        };
        if let Some(action) = action {
            self.pdf_act(action);
            return true;
        }
        if is(Key::Menu) || (is(Key::F10) && shift) {
            self.show_menu(self.pdf_menu(), 60.0, 116.0);
            return true;
        }
        let arrow = match () {
            _ if is(Key::LeftArrow) => (-1.0, 0.0),
            _ if is(Key::RightArrow) => (1.0, 0.0),
            _ if is(Key::UpArrow) => (0.0, -1.0),
            _ if is(Key::DownArrow) => (0.0, 1.0),
            _ => (0.0, 0.0),
        };
        if let Some(page) = page {
            match mark {
                _ if is(Key::Escape) && mark.is_some() => self.pdf_edit(Editor::let_go),
                _ if is(Key::Escape) => self.pdf_act(PdfDo::Leave),
                // The space bar goes through what is on the page.
                _ if key == " " => self.pdf_edit(|e| {
                    e.let_go();
                    let marks = e.book.pages[page].marks.len();
                    e.mark = if marks == 0 { None } else { Some(mark.map_or(0, |m| (m + 1) % marks)) };
                }),
                Some(_) if is(Key::Return) => self.pdf_focus(true),
                Some(_) if arrow != (0.0, 0.0) => {
                    let step = if shift { 10.0 } else { 1.0 };
                    self.pdf_edit(|e| e.change_mark("nudge", |_, at| (at[0], at[1]) = (at[0] + arrow.0 * step, at[1] + arrow.1 * step)));
                }
                None if is(Key::RightArrow) => self.pdf_act(PdfDo::Next),
                None if is(Key::LeftArrow) => self.pdf_act(PdfDo::Previous),
                _ => return false,
            }
            return true;
        }
        let to = match () {
            _ if is(Key::Escape) => {
                let none = self.pdf.editor.borrow().as_ref().is_some_and(|e| e.book.picked.is_empty());
                if none { self.pdf_act(PdfDo::Leave) } else { self.pdf_edit(|e| e.book.picked.clear()) }
                return true;
            }
            _ if is(Key::Return) => {
                self.pdf_edit(|e| e.open_page(Some(cursor)));
                return true;
            }
            _ if key == " " => {
                self.pdf_edit(|e| e.book.select(cursor, true, false));
                return true;
            }
            _ if is(Key::LeftArrow) => cursor.saturating_sub(1),
            _ if is(Key::RightArrow) => cursor + 1,
            _ if is(Key::UpArrow) => cursor.checked_sub(columns).unwrap_or(cursor),
            _ if is(Key::DownArrow) => cursor + columns,
            _ if is(Key::PageUp) => cursor.saturating_sub(columns * 3),
            _ if is(Key::PageDown) => cursor + columns * 3,
            _ if is(Key::Home) => 0,
            _ if is(Key::End) => count - 1,
            _ => return false,
        };
        self.pdf_edit(|e| e.book.select(to.min(count - 1), false, shift));
        self.pdf_scroll();
        true
    }
}

fn remembered_sign() -> Option<PathBuf> {
    let text = system::settings_file("tanda-tangan.txt").and_then(std::fs::read_to_string).ok()?;
    Some(PathBuf::from(text.trim())).filter(|p| p.is_file())
}

/// The window of Windows to choose files. Call it on its own thread.
fn choose(owner: isize, title: &str, pages: bool) -> windows::core::Result<Vec<PathBuf>> {
    let mut kinds: Vec<String> = pictures::READABLE.iter().map(|e| format!("*.{e}")).collect();
    if pages {
        kinds.insert(0, "*.pdf".into());
    }
    let (name, kinds) = (HSTRING::from(if pages { "PDF dan gambar" } else { "Gambar" }), HSTRING::from(kinds.join(";")));
    let filter = COMDLG_FILTERSPEC { pszName: windows::core::PCWSTR(name.as_ptr()), pszSpec: windows::core::PCWSTR(kinds.as_ptr()) };
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        dialog.SetTitle(&HSTRING::from(title))?;
        dialog.SetFileTypes(&[filter])?;
        let many = if pages { FOS_ALLOWMULTISELECT } else { Default::default() };
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM | many)?;
        dialog.Show(Some(HWND(owner as *mut _)))?;
        let found = dialog.GetResults()?;
        (0..found.GetCount()?)
            .map(|i| {
                let text = found.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?;
                let path = text.to_string().map(PathBuf::from).unwrap_or_default();
                CoTaskMemFree(Some(text.0.cast()));
                Ok(path)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_move_and_come_back() {
        let path = std::env::temp_dir().join(format!("laci-buku-{}.png", std::process::id()));
        image::RgbImage::new(4, 4).save(&path).unwrap();
        let Ok(source) = Source::open(&path, None) else { panic!("cannot open") };
        std::fs::remove_file(path).unwrap();
        let source = Arc::new(source);
        let mut book = Book::new(&source);
        book.pages = (0..6).map(|index| Page { index, ..book.pages[0].clone() }).collect();
        let order = |book: &Book| book.pages.iter().map(|p| p.index).collect::<Vec<_>>();

        book.select(1, false, false);
        book.select(4, true, false);
        book.move_to(6);
        assert_eq!(order(&book), [0, 2, 3, 5, 1, 4]);
        assert_eq!(book.picked, [4, 5].into());
        // Into their own place: nothing happens, and there is nothing to undo.
        for same in 4..=6 {
            book.move_to(same);
        }
        assert_eq!(book.undo.len(), 1);
        book.move_to(0);
        assert_eq!(order(&book), [1, 4, 0, 2, 3, 5]);
        book.delete();
        assert_eq!(order(&book), [0, 2, 3, 5]);
        book.insert(1, pages_of(&source));
        assert_eq!((order(&book), book.picked.clone()), (vec![0, 0, 2, 3, 5], [1].into()));
        (0..4).for_each(|_| book.go_back(false));
        assert_eq!(order(&book), [0, 1, 2, 3, 4, 5]);
        book.go_back(false);
        (0..2).for_each(|_| book.go_back(true));
        assert_eq!(order(&book), [1, 4, 0, 2, 3, 5]);
        // Letters that are typed one after the other are one step.
        let steps = book.undo.len();
        ["write", "write", "move", "", ""].into_iter().for_each(|s| book.remember(s));
        assert_eq!((book.undo.len(), book.redo.len()), (steps + 4, 0));
    }
}
