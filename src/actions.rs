//! Everything a user can do with files: which menu shows it, and what it does.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Open,
    OpenTab,
    /// The window of Windows with all programs.
    OpenWith,
    /// The number in the list of programs that was made for the menu.
    Program(usize),
    Share,
    ShowPlace,
    Copy,
    Cut,
    Paste,
    Rename,
    ReplaceInNames,
    Delete,
    NewFolder,
    NewTab,
    CloseTab,
    SelectAll,
    Refresh,
    Undo,
    Redo,
    EditPdf,
    /// Inside the PDF editor.
    Pdf(PdfDo),
    MergePdf,
    TakePages,
    SplitPdf,
    ShrinkPdf,
    PdfToPictures,
    PicturesToPdf,
    ShrinkPictures,
    Resize,
    ToJpg,
    ToPng,
    OfficeToPdf,
    Convert(Media),
    Zip,
    LockZip,
    Unzip,
    Twins,
    Biggest,
    Tidy,
    Phone,
    /// The number in the list of known laptops, or a new one.
    Laptop(Option<usize>),
    Ready,
    Duplicate,
    CopyPath,
    Pin,
    Shortcut,
    Properties,
    WindowsMenu,
    /// Opens a second menu in place of this one.
    Sub(Sub),
    New(&'static str),
    PasteLinks,
    /// A shortcut beside the file.
    LinkHere,
    Destroy,
    Invert,
    NewWindow,
    Terminal,
    Edit,
    Print,
    Admin,
    /// A command that Windows itself has in its menu.
    Windows(&'static str),
    Pack(&'static str),
    Contents,
    View(View),
    Tile(usize),
    Parts(Parts),
    /// The switches in the settings.
    Endings,
    Checks,
    Dense,
    Kinds,
    Pane,
    Address,
    FullScreen,
    /// A search only in the open folder.
    Inside(bool),
    SideWindow,
    SideProperties,
    SideMenu,
    Eject,
    EmptyTrash,
    NetworkDrive(bool),
    /// These two work on the place in the sidebar that was clicked.
    SideTab,
    Unpin,
    Sort(SortBy),
    Down(bool),
    Hidden,
    /// Only files of this type, `None` for all.
    Only(Option<Group>),
    /// Only files changed in the last so many days, 0 for all.
    Days(u32),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sub {
    New,
    View,
    Sort,
    Parts,
    /// For the type of the selected files.
    Tools,
    Laptops,
    Programs,
    Clean,
    MoreFile,
    MoreFolder,
}

/// The switches in the settings, each with a line that explains it.
pub const SWITCHES: [(Action, &str, &str); 7] = [
    (Action::Endings, "Tampilkan ekstensi file", "Nama ditulis lengkap, misalnya Surat tugas.pdf."),
    (Action::Hidden, "Tampilkan file tersembunyi", "File sistem yang biasanya tidak perlu disentuh."),
    (Action::Checks, "Kotak centang untuk memilih", "Pilih beberapa file tanpa menahan Ctrl."),
    (Action::Kinds, "Tampilkan kolom jenis file (PDF, Word, Excel)", "Kolom tambahan di tampilan tabel."),
    (Action::Dense, "Baris rapat", "Lebih banyak file terlihat di tampilan tabel."),
    (Action::Pane, "Panel detail di kanan", "Isi, ukuran, dan alat untuk file yang dipilih."),
    (Action::Ready, "Selalu siap menerima file", "Perangkat yang dikenal bisa mengirim selama Laci terbuka."),
];

pub const DAYS: [(u32, &str); 5] =
    [(0, "Kapan saja"), (1, "24 jam terakhir"), (7, "7 hari terakhir"), (30, "30 hari terakhir"), (365, "1 tahun terakhir")];

/// What can be filtered: the types in `groups` with their numbers, and the date.
pub fn for_filter(groups: &[(Group, usize)], searching: bool) -> Vec<Item> {
    let mut menu = Vec::new();
    if searching {
        menu.push(item(Action::Inside(false), "Cari di semua folder"));
        menu.push(item(Action::Inside(true), "Cari di folder ini saja"));
    }
    menu.push((Action::Only(None), "Semua jenis".into(), "", searching));
    menu.extend(groups.iter().map(|&(group, count)| {
        let text = if count == 0 { group.label().to_owned() } else { format!("{} ({})", group.label(), thousands(count)) };
        (Action::Only(Some(group)), text, "", false)
    }));
    menu.extend(DAYS.iter().map(|&(days, text)| (Action::Days(days), text.to_owned(), "", days == 0)));
    menu
}

pub fn for_sort() -> Vec<Item> {
    vec![
        item(Action::Sort(SortBy::Name), "Nama"),
        item(Action::Sort(SortBy::Modified), "Tanggal diubah"),
        item(Action::Sort(SortBy::Created), "Tanggal dibuat"),
        item(Action::Sort(SortBy::Kind), "Jenis"),
        item(Action::Sort(SortBy::Size), "Ukuran"),
        (Action::Down(false), "Naik: A-Z, lama ke baru".into(), "", true),
        item(Action::Down(true), "Turun: Z-A, baru ke lama"),
        (Action::Sub(Sub::Parts), "Kelompokkan".into(), "", true),
    ]
}

fn for_sub(sub: Sub, files: &[Entry], searching: bool) -> Vec<Item> {
    use Action::*;
    match sub {
        self::Sub::Sort => for_sort(),
        self::Sub::New => {
            let mut menu = vec![(NewFolder, "Folder".into(), "Ctrl+Shift+N", false), item(New("txt"), "Dokumen teks")];
            let office = [("docx", "Dokumen Word"), ("xlsx", "Spreadsheet Excel"), ("pptx", "Presentasi PowerPoint")];
            // Offered only when Office is there to open them.
            menu.extend(office.into_iter().filter(|(end, _)| system::template(end).is_some()).map(|(end, text)| item(New(end), text)));
            menu
        }
        self::Sub::View => vec![
            item(View(files::View::Cards), "Kartu folder dan tabel"),
            item(View(files::View::Table), "Semua dalam tabel"),
            (Tile(0), "Ikon kecil".into(), "", true),
            item(Tile(1), "Ikon sedang"),
            item(Tile(2), "Ikon besar"),
            item(Tile(3), "Ikon sangat besar"),
            (Pane, "Panel detail".into(), "Alt+P", true),
            (Sub(self::Sub::Parts), "Kelompokkan".into(), "", false),
        ],
        self::Sub::Parts => vec![
            item(Parts(entry::Parts::None), "Folder dan file saja"),
            item(Parts(entry::Parts::Kind), "Menurut jenis"),
            item(Parts(entry::Parts::Date), "Menurut tanggal diubah"),
            item(Parts(entry::Parts::Size), "Menurut ukuran"),
            item(Parts(entry::Parts::Letter), "Menurut huruf depan"),
        ],
        self::Sub::Clean => for_folder(),
        self::Sub::Tools => tools(files),
        // Made by `State::sub_menu`, which keeps the programs.
        self::Sub::Programs => Vec::new(),
        self::Sub::Laptops => {
            let known = system::load_laptops().into_iter().enumerate();
            let mut menu: Vec<Item> = known.map(|(i, l)| (Laptop(Some(i)), l.name, "", false)).collect();
            menu.push((Laptop(None), "Laptop baru".into(), "", !menu.is_empty()));
            menu
        }
        self::Sub::MoreFile => {
            let one = files.len() == 1;
            let all_files = files.iter().all(|f| !f.is_dir);
            let first = files.first();
            let mut menu = Vec::new();
            if one && all_files && first.is_some_and(|f| system::can(&f.path, "runas")) {
                menu.push(item(Admin, "Jalankan sebagai administrator"));
            }
            if one && first.is_some_and(|f| Group::of(&f.name, f.is_dir) == Group::Picture) {
                menu.push(item(Windows("setdesktopwallpaper"), "Jadikan wallpaper"));
            }
            menu.push((CopyPath, "Copy path".into(), "Ctrl+Shift+C", false));
            if !searching {
                menu.push((Duplicate, "Gandakan".into(), "Ctrl+D", false));
                menu.push(item(LinkHere, "Buat shortcut di sini"));
            }
            menu.push(item(Shortcut, "Taruh shortcut di Desktop"));
            menu.push((LockZip, "Jadikan ZIP berkata sandi".into(), "", true));
            menu.push(item(Pack("7z"), "Jadikan 7z"));
            menu.push(item(Pack("tar"), "Jadikan TAR"));
            menu.push((WindowsMenu, "Menu lengkap Windows".into(), "Shift+F10", true));
            menu.push((Destroy, "Hapus permanen".into(), "Shift+Delete", true));
            menu
        }
        self::Sub::MoreFolder => vec![
            (NewTab, "Buka di tab baru".into(), "Ctrl+T", false),
            (NewWindow, "Buka di jendela baru".into(), "Ctrl+N", false),
            (Address, "Ketik alamat folder".into(), "Ctrl+L", true),
            (CopyPath, "Copy path folder".into(), "Ctrl+Shift+C", false),
            item(Pin, "Pin ke sidebar"),
            (FullScreen, "Layar penuh".into(), "F11", true),
            (WindowsMenu, "Menu lengkap Windows".into(), "Shift+F10", false),
        ],
    }
}

/// (what it does, text, shortcut, a line above it)
pub type Item = (Action, String, &'static str, bool);

fn item(action: Action, text: &str) -> Item {
    (action, text.to_owned(), "", false)
}

fn extension(entry: &Entry) -> String {
    entry.path.extension().unwrap_or_default().to_string_lossy().to_lowercase()
}

/// The menu for the empty space, and the button "Beres-beres".
pub fn for_folder() -> Vec<Item> {
    vec![
        item(Action::Contents, "Cari kata di isi dokumen"),
        item(Action::Twins, "Cari file kembar di sini"),
        item(Action::Biggest, "Cari file terbesar di sini"),
        item(Action::Tidy, "Kelompokkan file per jenis"),
    ]
}

fn for_empty_space(can_paste: bool, can_redo: bool) -> Vec<Item> {
    use Action::*;
    let mut menu = vec![item(Sub(self::Sub::New), "Baru")];
    if can_paste {
        menu.push((Paste, "Tempel".into(), "Ctrl+V", false));
        menu.push(item(PasteLinks, "Tempel sebagai shortcut"));
    }
    menu.push((Undo, "Undo".into(), "Ctrl+Z", false));
    if can_redo {
        menu.push((Redo, "Redo".into(), "Ctrl+Y", false));
    }
    menu.push((Sub(self::Sub::View), "Tampilan".into(), "", true));
    menu.push(item(Sub(self::Sub::Sort), "Urutkan"));
    menu.push((Refresh, "Refresh".into(), "F5", false));
    menu.push((SelectAll, "Pilih semua".into(), "Ctrl+A", true));
    menu.push(item(Invert, "Balik pilihan"));
    menu.push((Terminal, "Buka di Terminal".into(), "", true));
    if !programs::for_folder().is_empty() {
        menu.push(item(Sub(self::Sub::Programs), "Buka dengan"));
    }
    menu.push((Sub(self::Sub::Clean), "Cari dan bereskan".into(), "", true));
    menu.push(item(Sub(self::Sub::MoreFolder), "Lainnya"));
    menu.push((Properties, "Properti".into(), "Alt+Enter", false));
    menu
}

/// The menu of a place in the sidebar. `drive` tells whether it can be pulled out.
pub fn for_place(path: &Path, pinned: bool, drive: Option<bool>) -> Vec<Item> {
    use Action::*;
    if path == Path::new(TRASH) {
        return vec![item(EmptyTrash, "Kosongkan Recycle Bin")];
    }
    let mut menu = vec![item(SideTab, "Buka di tab baru"), item(SideWindow, "Buka di jendela baru")];
    if pinned {
        menu.push(item(Unpin, "Unpin dari sidebar"));
    }
    if let Some(removable) = drive {
        if removable {
            menu.push((Eject, "Keluarkan dengan aman".into(), "", true));
        }
        menu.push((NetworkDrive(true), "Tambah drive jaringan".into(), "", !removable));
        menu.push(item(NetworkDrive(false), "Putuskan drive jaringan"));
    }
    menu.push((SideMenu, "Menu lengkap Windows".into(), "", true));
    menu.push(item(SideProperties, "Properti"));
    menu
}

/// What changes the inside of these files. For the pane at the right and the menus.
pub fn tools_for(files: &[Entry]) -> Vec<Item> {
    let mut menu = tools(files);
    if files.len() > 1 {
        menu.push(item(Action::ReplaceInNames, "Ganti kata di nama"));
    }
    menu.extend(general_tools(files));
    menu
}

/// Only for PDFs, or only for pictures.
fn tools(files: &[Entry]) -> Vec<Item> {
    use Action::*;
    let mut menu = Vec::new();
    let all = |test: &dyn Fn(&Entry) -> bool| files.iter().all(|f| !f.is_dir && test(f));
    if all(&|f| extension(f) == "pdf") {
        if files.len() == 1 {
            menu.push(item(EditPdf, "Edit PDF"));
            menu.push(item(TakePages, "Ambil atau urutkan halaman"));
            menu.push(item(SplitPdf, "Pisah per halaman"));
            menu.push(item(PdfToPictures, "Jadikan gambar"));
        } else {
            menu.push(item(MergePdf, "Gabungkan jadi satu PDF"));
        }
        menu.push(item(ShrinkPdf, "Kecilkan PDF"));
    }
    if all(&|f| pictures::is_readable(&f.path)) {
        menu.push(item(PicturesToPdf, "Jadikan PDF"));
        menu.push(item(ShrinkPictures, "Kecilkan gambar"));
        menu.push(item(Resize, "Ubah ukuran"));
        if !all(&|f| matches!(extension(f).as_str(), "jpg" | "jpeg")) {
            menu.push(item(ToJpg, "Ubah ke JPG"));
        }
        if !all(&|f| extension(f) == "png") {
            menu.push(item(ToPng, "Ubah ke PNG"));
        }
        menu.push(item(Windows("rotate90"), "Putar ke kanan"));
        menu.push(item(Windows("rotate270"), "Putar ke kiri"));
    }
    if all(&|f| convert::has_office(&f.path)) {
        menu.push(item(OfficeToPdf, "Jadikan PDF"));
    }
    if all(&|f| Group::of(&f.name, false) == Group::Video) {
        menu.push(item(Convert(Media::SmallVideo), "Kecilkan video"));
        if !all(&|f| extension(f) == "mp4") {
            menu.push(item(Convert(Media::Mp4), "Ubah ke MP4"));
        }
        menu.push(item(Convert(Media::Mp3), "Ambil suaranya (MP3)"));
    }
    if all(&|f| Group::of(&f.name, false) == Group::Music) {
        if !all(&|f| extension(f) == "mp3") {
            menu.push(item(Convert(Media::Mp3), "Ubah ke MP3"));
        }
        if !all(&|f| extension(f) == "wav") {
            menu.push(item(Convert(Media::Wav), "Ubah ke WAV"));
        }
    }
    menu
}

/// Archives that only the tool of Windows can open.
const OTHER_ARCHIVES: [&str; 6] = ["7z", "rar", "tar", "gz", "tgz", "iso"];

fn general_tools(files: &[Entry]) -> Vec<Item> {
    let one = files.len() == 1 && !files[0].is_dir;
    let is_archive = |f: &Entry| extension(f) == "zip" || OTHER_ARCHIVES.contains(&extension(f).as_str());
    let mut menu = vec![if one && is_archive(&files[0]) {
        item(Action::Unzip, "Extract")
    } else {
        item(Action::Zip, "Jadikan ZIP")
    }];
    if files.iter().all(|f| !f.is_dir) {
        menu.push(item(Action::Phone, "Kirim ke HP"));
        menu.push(item(Action::Sub(Sub::Laptops), "Kirim ke laptop"));
        menu.push(item(Action::Share, "Bagikan"));
    }
    menu
}

pub fn for_files(files: &[Entry], searching: bool) -> Vec<Item> {
    use Action::*;
    let mut menu = Vec::new();
    let one = files.len() == 1;
    let all_files = files.iter().all(|f| !f.is_dir);
    if one {
        menu.push((Open, "Buka".into(), "Enter", false));
        if all_files {
            menu.push(item(Sub(self::Sub::Programs), "Buka dengan"));
            if can_edit(&files[0]) {
                menu.push(item(Edit, "Edit"));
            }
            if system::can(&files[0].path, "print") {
                menu.push(item(Print, "Cetak"));
            }
        } else {
            menu.push(item(OpenTab, "Buka di tab baru"));
            menu.push(item(NewWindow, "Buka di jendela baru"));
            menu.push(item(Terminal, "Buka di Terminal"));
            if !programs::for_folder().is_empty() {
                menu.push(item(Sub(self::Sub::Programs), "Buka dengan"));
            }
            menu.push(item(Pin, "Pin ke sidebar"));
        }
        if searching {
            menu.push(item(ShowPlace, "Buka lokasinya"));
        }
    }
    menu.push((Copy, "Salin".into(), "Ctrl+C", one));
    menu.push((Cut, "Potong".into(), "Ctrl+X", false));
    let many = format!("Ganti nama {} item", files.len());
    menu.push((Rename, if one { "Ganti nama".into() } else { many }, "F2", false));
    if !one {
        menu.push(item(ReplaceInNames, "Ganti kata di nama"));
    }

    let tools_start = menu.len();
    let own = tools(files);
    if own.len() == 1 {
        menu.extend(own);
    } else if !own.is_empty() {
        let text = match Group::of(&files[0].name, false) {
            Group::Pdf => "Alat PDF",
            Group::Picture => "Alat gambar",
            Group::Video => "Alat video",
            Group::Music => "Alat suara",
            _ => "Alat",
        };
        menu.push(item(Sub(self::Sub::Tools), text));
    }
    menu.extend(general_tools(files));
    menu[tools_start].3 = true;
    menu.push(item(Sub(self::Sub::MoreFile), "Lainnya"));
    menu.push((Properties, "Properti".into(), "Alt+Enter", false));
    menu.push((Delete, "Hapus".into(), "Delete", true));
    menu
}

/// How long the longest side of a picture should be.
fn side(text: &str) -> Result<u32, String> {
    let fine = text.trim().parse().ok().filter(|n| (16..=20_000).contains(n));
    fine.ok_or_else(|| "Isi angka dari 16 sampai 20000.".into())
}

fn can_edit(file: &Entry) -> bool {
    match Group::of(&file.name, file.is_dir) {
        Group::Word | Group::Excel | Group::Slides | Group::Text | Group::Picture => true,
        Group::Folder | Group::Archive | Group::App => false,
        _ => system::can(&file.path, "edit"),
    }
}

/// Opens a file to change it, which is not always what a double click does.
fn edit(path: &Path) -> bool {
    if system::can(path, "edit") && system::run(path, "edit") {
        return true;
    }
    let program = match Group::of(&path.to_string_lossy(), false) {
        Group::Text => "notepad.exe",
        Group::Picture => "mspaint.exe",
        _ => return system::run(path, ""),
    };
    std::process::Command::new(program).arg(path).spawn().is_ok()
}

fn has_checks(menu: &[Item]) -> bool {
    menu.iter().any(|m| matches!(m.0, Action::Sort(_) | Action::Days(_) | Action::View(_) | Action::Parts(_)))
}

impl State {
    /// `index` is a file, -1 for the empty space, -2 for the selection as it is. The button
    /// at the top sends -3 and -4 for these two: there a submenu waits for a click.
    pub fn open_menu(&self, index: i32, x: f32, y: f32) {
        let hover = index >= -2;
        let index = if hover { index } else { index + 2 };
        if let Ok(index) = usize::try_from(index)
            && !self.files.is_selected(index)
        {
            self.select(index, false, false);
        }
        let menu = if index == -1 {
            self.files.select([]);
            self.selection_changed();
            if self.files.is_searching() {
                return;
            }
            for_empty_space(clipboard::has_files(), !self.redo.borrow().is_empty())
        } else {
            for_files(&self.files.selection(), self.files.is_searching())
        };
        self.show_menu(menu, x, y);
        self.app().set_menu_hover(hover);
    }

    pub fn show_menu(&self, menu: Vec<Item>, x: f32, y: f32) {
        self.fill_menu(menu);
        let app = self.app();
        app.set_menu_x(x);
        app.set_menu_y(y);
        app.set_menu_hover(false);
        app.set_submenu(ModelRc::default());
        app.set_submenu_of(-1);
        app.set_menu_open(true);
    }

    fn fill_menu(&self, menu: Vec<Item>) {
        let app = self.app();
        app.set_menu(self.menu_entries(&menu));
        app.set_menu_checks(has_checks(&menu));
        *self.menu.borrow_mut() = menu.iter().map(|m| m.0).collect();
        app.set_menu_cursor(-1);
    }

    /// An entry of the open menu was chosen.
    pub fn menu_pick(&self, index: usize) {
        let Some(action) = self.menu.borrow().get(index).copied() else { return };
        match action {
            Action::Sub(_) if self.app().get_menu_hover() => self.menu_enter(index),
            Action::Sub(sub) => self.fill_menu(self.sub_menu(sub)),
            _ => self.menu_do(action),
        }
    }

    /// The mouse rests on an entry: its submenu opens beside the menu, or the open one closes.
    pub fn menu_enter(&self, index: usize) {
        let app = self.app();
        app.set_submenu_of(index as i32);
        app.set_submenu_y(app.get_menu_row_y());
        let menu = match self.menu.borrow().get(index) {
            Some(Action::Sub(sub)) => self.sub_menu(*sub),
            _ => Vec::new(),
        };
        self.fill_submenu(menu);
    }

    fn fill_submenu(&self, menu: Vec<Item>) {
        let app = self.app();
        app.set_submenu_checks(has_checks(&menu));
        app.set_submenu(self.menu_entries(&menu));
        app.set_submenu_cursor(-1);
        *self.submenu.borrow_mut() = menu.iter().map(|m| m.0).collect();
    }

    pub fn submenu_pick(&self, index: usize) {
        let Some(action) = self.submenu.borrow().get(index).copied() else { return };
        match action {
            Action::Sub(sub) => self.fill_submenu(self.sub_menu(sub)),
            _ => self.menu_do(action),
        }
    }

    fn sub_menu(&self, sub: Sub) -> Vec<Item> {
        let selection = self.files.selection();
        if sub != Sub::Programs {
            return for_sub(sub, &selection, self.files.is_searching());
        }
        let file = selection.first().filter(|f| !f.is_dir);
        let list = file.map_or_else(programs::for_folder, |f| programs::for_file(&f.path));
        let mut menu: Vec<Item> = list.iter().enumerate().map(|(i, p)| item(Action::Program(i), &p.name)).collect();
        if file.is_some() {
            menu.push((Action::OpenWith, "Pilih aplikasi lain...".into(), "", !menu.is_empty()));
        }
        *self.programs.borrow_mut() = list;
        menu
    }

    fn menu_do(&self, action: Action) {
        self.app().set_menu_open(false);
        self.ui.invoke_focus_list();
        self.act(action);
    }

    pub fn menu_entries(&self, menu: &[Item]) -> ModelRc<MenuEntry> {
        let entries = menu.iter().map(|(action, text, keys, line)| MenuEntry {
            text: text.as_str().into(),
            keys: (*keys).into(),
            line: *line,
            danger: matches!(action, Action::Pdf(PdfDo::Delete) | Action::Delete | Action::Destroy | Action::EmptyTrash),
            more: matches!(action, Action::Sub(_)),
            checked: self.is_on(*action),
        });
        ModelRc::new(VecModel::from_iter(entries))
    }

    /// Whether a choice in a menu has the check mark.
    pub fn is_on(&self, action: Action) -> bool {
        let (by, down) = self.sort.get();
        let (app, look) = (self.app(), self.files.look());
        match action {
            Action::Sort(this) => this == by && self.app().get_sort_column() >= 0,
            Action::Down(this) => this == down && self.app().get_sort_column() >= 0,
            Action::Hidden => self.hidden.get(),
            Action::Ready => self.ready.get(),
            Action::Only(group) => group == self.files.filter().group,
            Action::Days(days) => days == self.files.filter().days,
            Action::Inside(inside) => inside == self.files.filter().inside,
            Action::View(view) => view == look.view,
            Action::Tile(tile) => look.view == View::Grid && tile == look.tile,
            Action::Parts(parts) => parts == look.parts,
            Action::Endings => look.endings,
            Action::Dense => look.dense,
            Action::Checks => app.get_checks(),
            Action::Kinds => app.get_kinds(),
            Action::Pane => app.get_pane(),
            _ => false,
        }
    }

    pub fn act(&self, action: Action) {
        use Action::*;
        match action {
            NewFolder if !self.files.is_searching() => {
                self.ask_for(Ask::NewFolder, "Folder baru", "", "Nama folder", "", "Buat folder", "Folder baru");
                return;
            }
            Paste if !self.files.is_searching() => return self.paste(),
            NewTab => return self.open_tab(self.here()),
            Pdf(what) => return self.pdf_act(what),
            CloseTab => return self.close_tab(self.active.get()),
            Refresh => return self.refresh(),
            Undo => return self.take_back(),
            Redo => return self.do_again(),
            SelectAll => {
                self.files.select(0..self.files.len());
                return self.selection_changed();
            }
            Invert => {
                let old = self.files.selected();
                self.files.select((0..self.files.len()).filter(|i| !old.contains(i)));
                return self.selection_changed();
            }
            New(end) if !self.files.is_searching() => {
                let (title, name) = match end {
                    "docx" => ("Dokumen Word baru", "Dokumen baru"),
                    "xlsx" => ("Spreadsheet Excel baru", "Spreadsheet baru"),
                    "pptx" => ("Presentasi baru", "Presentasi baru"),
                    _ => ("Dokumen teks baru", "Catatan baru"),
                };
                return self.ask_for(Ask::NewFile(end), title, "", "Nama file", "", "Buat", name);
            }
            PasteLinks if !self.files.is_searching() => {
                return match clipboard::get(self.hwnd()) {
                    Some((files, _)) => self.make_links(files, self.here(), "di folder ini"),
                    None => self.say("Belum ada file yang disalin.".into(), false),
                };
            }
            Contents if !self.files.is_searching() => {
                let text = "Mencari di Word, Excel, PowerPoint, PDF, dan teks di folder ini dan di dalamnya. PDF hasil scan tidak punya teks, jadi tidak ikut.";
                return self.ask_for(Ask::Contents, "Cari kata di isi dokumen", text, "Kata yang dicari", "", "Cari", "");
            }
            View(view) => return self.set_look(Look { view, ..self.files.look() }),
            Tile(tile) => return self.set_look(Look { view: files::View::Grid, tile, ..self.files.look() }),
            Parts(parts) => return self.set_look(Look { parts, ..self.files.look() }),
            Endings => return self.set_look(Look { endings: !self.files.look().endings, ..self.files.look() }),
            Dense => return self.set_look(Look { dense: !self.files.look().dense, ..self.files.look() }),
            Checks | Kinds | Pane => {
                let (app, on) = (self.app(), !self.is_on(action));
                match action {
                    Checks => app.set_checks(on),
                    Kinds => app.set_kinds(on),
                    _ => app.set_pane(on),
                }
                self.save_settings();
                return self.selection_changed();
            }
            Ready => {
                self.ready.set(!self.ready.get());
                self.save_settings();
                self.phone.take();
                if self.ready.get() && let Err(error) = self.start_phone() {
                    self.say(error, false);
                }
                return;
            }
            Address => return self.ui.invoke_focus_address(),
            FullScreen => {
                let window = self.ui.window();
                return window.set_fullscreen(!window.is_fullscreen());
            }
            Inside(inside) => return self.set_filter(Filter { inside, ..self.files.filter() }),
            NewWindow | Terminal => {
                let folder = self.chosen().into_iter().find(|p| p.is_dir()).unwrap_or_else(|| self.here());
                return if action == NewWindow { self.new_window(&folder) } else { self.terminal(folder) };
            }
            EmptyTrash => {
                // Windows asks first. An empty bin counts as a failure there.
                let window = self.hwnd();
                thread::spawn(move || system::empty_trash(window));
                return;
            }
            NetworkDrive(connect) => {
                let window = self.hwnd();
                thread::spawn(move || system::network_drive(window, connect));
                return;
            }
            Phone => return self.open_phone(),
            Twins | Biggest | Tidy => return self.clean(action),
            Sort(by) => {
                let same = self.sort.get().0 == by;
                // Newest and biggest first is what people look for.
                let first = matches!(by, SortBy::Modified | SortBy::Size);
                return self.sort_by(by, if same { self.sort.get().1 } else { first });
            }
            Down(down) => return self.sort_by(self.sort.get().0, down),
            Hidden => {
                self.hidden.set(!self.hidden.get());
                self.save_settings();
                return self.refresh();
            }
            Only(group) => return self.set_filter(Filter { group, ..self.files.filter() }),
            Days(days) => return self.set_filter(Filter { days, ..self.files.filter() }),
            SideTab | Unpin | SideWindow | SideProperties | SideMenu | Eject => {
                let path = self.side.borrow().clone();
                match action {
                    SideTab => self.open_tab(path),
                    SideWindow => self.new_window(&path),
                    SideProperties => self.show_properties(vec![path]),
                    SideMenu => self.windows_menu(vec![path]),
                    Eject => self.windows("eject", vec![path]),
                    _ => {
                        self.pins.borrow_mut().retain(|p| *p != path);
                        self.pins_changed();
                    }
                }
                return;
            }
            // Without a selection these three mean the open folder.
            CopyPath => {
                let paths = self.chosen();
                let lines: Vec<_> = paths.iter().map(|p| p.to_string_lossy()).collect();
                return match clipboard::put_text(&lines.join("\r\n"), self.hwnd()) {
                    Ok(()) => self.say("Path disalin.".into(), false),
                    Err(_) => self.say("Clipboard sedang dipakai aplikasi lain. Coba lagi.".into(), false),
                };
            }
            Pin => {
                for path in self.chosen().into_iter().filter(|p| p.is_dir()) {
                    if !self.pins.borrow().contains(&path) {
                        self.pins.borrow_mut().push(path);
                    }
                }
                return self.pins_changed();
            }
            // Both may run a loop of their own, so not inside of a callback.
            Program(which) => {
                let path = self.chosen().swap_remove(0);
                return on_ui(move |s| {
                    let result = s.programs.borrow().get(which).map(|p| (p.name.clone(), p.open(s.hwnd(), &path)));
                    if let Some((name, Err(error))) = result {
                        s.say(format!("{name} tidak bisa dibuka. ({error})"), false);
                    }
                });
            }
            Properties => return self.show_properties(self.chosen()),
            WindowsMenu => return self.windows_menu(self.chosen()),
            _ => {}
        }
        // The rest works on the selected files.
        let selection = self.files.selection();
        let Some(first) = selection.first().cloned() else { return };
        let paths: Vec<PathBuf> = selection.iter().map(|e| e.path.clone()).collect();
        let count = paths.len();
        match action {
            Open => {
                if let Some(&index) = self.files.find(&paths[..1]).first() {
                    self.open(index);
                }
            }
            OpenTab => self.open_tab(first.path),
            OpenWith => {
                on_ui(move |s| {
                    if let Err(error) = programs::choose(s.hwnd(), &first.path) {
                        s.say(format!("Daftar aplikasi tidak bisa dibuka. ({})", error.message()), false);
                    }
                });
            }
            Share => {
                thread::spawn(move || {
                    let title = if count == 1 { first.name } else { format!("{count} file") };
                    let files = shell::to_share(&paths);
                    on_ui(move |s| {
                        if let Err(error) = files.and_then(|files| shell::share(s.hwnd(), title, files)) {
                            s.say(format!("Jendela Bagikan tidak bisa dibuka. ({})", error.message()), false);
                        }
                    });
                });
            }
            Edit | Print | Admin => {
                thread::spawn(move || {
                    let fine = match action {
                        Edit => edit(&first.path),
                        Print => system::run(&first.path, "print"),
                        _ => system::run(&first.path, "runas"),
                    };
                    if !fine && action != Admin {
                        // Refusing the question for the administrator is no error.
                        on_ui(move |s| s.say(format!("Tidak ada aplikasi yang bisa melakukan ini untuk {}.", first.name), false));
                    }
                });
            }
            Windows(name) => self.windows(name, paths),
            Laptop(which) => self.send_to_laptop(which, paths),
            Destroy => self.change(Change::Destroy(paths)),
            LinkHere if !self.files.is_searching() => self.make_links(paths, self.here(), "di folder ini"),
            Pack(end) => self.start_job(if end == "7z" { "Membuat 7z" } else { "Membuat TAR" }, move |p| {
                Ok(Finished::Made("Arsip sudah jadi".into(), vec![archive::pack_other(&paths, end, p)?]))
            }),
            ShowPlace => {
                if let Some(folder) = first.path.parent() {
                    *self.reveal.borrow_mut() = vec![first.path.clone()];
                    self.go(folder.to_owned());
                }
            }
            Copy | Cut => match clipboard::put(&paths, action == Cut, self.hwnd()) {
                Ok(()) => {
                    let what = if action == Cut { "siap dipindah" } else { "disalin" };
                    self.say(format!("{count} item {what}. Buka folder tujuan, lalu tekan Tempel."), false);
                    self.files.set_cut(if action == Cut { paths } else { Vec::new() });
                    self.selection_changed();
                }
                Err(_) => self.say("Clipboard sedang dipakai aplikasi lain. Coba lagi.".into(), false),
            },
            Duplicate if !self.files.is_searching() => self.change(Change::Copy { files: paths, to: self.here() }),
            Shortcut => {
                if let Some(desktop) = system::places().into_iter().find(|p| p.0 == "Desktop") {
                    self.make_links(paths, desktop.2, "di Desktop");
                }
            }
            Delete => self.change(Change::Delete(paths)),
            Rename if count == 1 => {
                let title = if first.is_dir { "Ganti nama folder" } else { "Ganti nama file" };
                self.ask_for(Ask::Rename(first.path), title, "", "Nama baru", "", "Ganti nama", &first.name);
            }
            Rename => {
                let title = format!("Ganti nama {count} item");
                let start = task::stem(&first.path);
                self.ask_for(Ask::RenameMany(selection), &title, "Nomor urut ditambahkan sendiri, sesuai urutan di daftar.", "Nama baru", "", "Ganti nama", &start);
            }
            ReplaceInNames => {
                let title = format!("Ganti kata di {count} nama");
                self.ask_for(Ask::ReplaceInNames(selection), &title, "", "Cari", "Ganti dengan", "Ganti nama", "");
            }
            EditPdf => self.pdf_open(first.path),
            TakePages => {
                let path = first.path;
                self.start_job("Membaca PDF", move |_| {
                    let pages = pdf::page_count(&path)?;
                    on_ui(move |s| s.ask_pages(path, pages));
                    Ok(Finished::Say(String::new()))
                });
            }
            MergePdf => self.start_job("Menggabungkan PDF", move |p| {
                let made = pdf::merge(&paths, p)?;
                Ok(Finished::Made(format!("{count} PDF digabung sesuai urutan di daftar"), vec![made]))
            }),
            SplitPdf => self.start_job("Memisah halaman", move |p| {
                Ok(Finished::Made("Halaman sudah dipisah".into(), vec![pdf::split(&first.path, p)?]))
            }),
            PdfToPictures => self.start_job("Membuat gambar", move |p| {
                Ok(Finished::Made("Halaman sudah jadi gambar".into(), vec![pdf::to_pictures(&first.path, p)?]))
            }),
            PicturesToPdf => self.start_job("Membuat PDF", move |p| {
                Ok(Finished::Made(format!("{count} gambar jadi satu PDF"), vec![pdf::from_pictures(&paths, p)?]))
            }),
            ShrinkPdf => self.shrink("Mengecilkan PDF", paths, pdf::shrink),
            ShrinkPictures => self.shrink("Mengecilkan gambar", paths, |path, _| pictures::shrink(path)),
            OfficeToPdf => self.start_job("Office sedang membuat PDF", move |p| {
                each(&paths, p, "PDF sudah jadi", |path, _| convert::office_to_pdf(path))
            }),
            Convert(kind) => self.start_job("Mengubah file", move |p| {
                each(&paths, p, "File baru sudah jadi", |path, p| convert::media(path, kind, p))
            }),
            Resize => {
                let text = "Bentuknya tetap, dan file asli tidak diubah. 1280 cukup untuk dikirim atau ditempel di dokumen.";
                self.ask_for(Ask::Resize(paths), "Ubah ukuran gambar", text, "Sisi terpanjang, dalam piksel", "", "Buat", "1280");
            }
            ToJpg | ToPng => self.start_job("Mengubah gambar", move |p| {
                let mut made = Vec::new();
                for (i, path) in paths.iter().enumerate() {
                    p.at(i as u64, count as u64)?;
                    // Pictures that already are the wanted type stay as they are.
                    let kind = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
                    let done = if action == ToPng { kind == "png" } else { kind == "jpg" || kind == "jpeg" };
                    if !done {
                        made.push(pictures::convert(path, action == ToPng)?);
                    }
                }
                Ok(Finished::Made(format!("{} gambar diubah", made.len()), made))
            }),
            Zip => self.start_job("Membuat ZIP", move |p| {
                Ok(Finished::Made("ZIP sudah jadi".into(), vec![archive::pack(&paths, None, p)?]))
            }),
            LockZip => self.ask_for(
                Ask::LockZip(paths),
                "Jadikan ZIP berkata sandi",
                "Penerima perlu Laci, 7-Zip, atau WinRAR untuk membukanya. Kalau kata sandinya lupa, isinya tidak bisa dibuka lagi. Nama file di dalamnya tetap kelihatan.",
                "Kata sandi",
                "",
                "Buat ZIP",
                "",
            ),
            Unzip if extension(&first) == "zip" => self.unzip(first.path, None),
            Unzip => self.start_job("Extract arsip", move |p| {
                Ok(Finished::Made("Arsip sudah di-extract".into(), vec![archive::unpack_other(&first.path, p)?]))
            }),
            _ => {}
        }
    }

    fn unzip(&self, path: PathBuf, password: Option<String>) {
        self.start_job("Extract arsip", move |p| match archive::unpack(&path, password.as_deref(), p) {
            Err(error) if error == archive::LOCKED || error == archive::WRONG_PASSWORD => Ok(Finished::Locked(path, error)),
            made => Ok(Finished::Made("Arsip sudah di-extract".into(), vec![made?])),
        });
    }

    pub fn make_links(&self, files: Vec<PathBuf>, to: PathBuf, place: &'static str) {
        self.start_job("Membuat shortcut", move |_| {
            let mut made = Vec::new();
            for file in &files {
                let name = file.file_name().map_or_else(|| folder_name(file).replace(':', ""), |n| n.to_string_lossy().into_owned());
                let link = ops::free_path(&to, &name, "lnk");
                shell::make_shortcut(file, &link).map_err(|e| format!("Shortcut tidak bisa dibuat. ({})", e.message()))?;
                made.push(link);
            }
            Ok(Finished::Made(format!("{} shortcut {place}", made.len()), made))
        });
    }

    fn show_properties(&self, files: Vec<PathBuf>) {
        match files.as_slice() {
            [one] => {
                if !shell::properties(self.hwnd(), one) {
                    self.say("Windows tidak bisa menampilkan properti ini.".into(), false);
                }
            }
            _ => self.windows("properties", files),
        }
    }

    /// It runs its own loop until it is closed, so not inside of a callback.
    fn windows_menu(&self, files: Vec<PathBuf>) {
        on_ui(move |s| {
            if shell::windows_menu(s.hwnd(), &files).is_err() {
                s.say("Menu Windows tidak bisa dibuka untuk ini.".into(), false);
            }
        });
    }

    fn windows(&self, name: &'static str, files: Vec<PathBuf>) {
        on_ui(move |s| {
            if let Err(error) = shell::command(s.hwnd(), &files, name) {
                s.say(format!("Windows tidak bisa melakukan ini. File-nya tidak berubah. ({})", error.message()), false);
            }
        });
    }

    pub fn new_window(&self, folder: &Path) {
        let started = std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg(folder).spawn());
        if let Err(error) = started {
            self.say(format!("Jendela baru tidak bisa dibuka. ({error})"), false);
        }
    }

    fn terminal(&self, folder: PathBuf) {
        use std::os::windows::process::CommandExt;
        const NEW_CONSOLE: u32 = 0x10;
        let start = |program: &str, words: &[&str]| std::process::Command::new(program).args(words).current_dir(&folder).creation_flags(NEW_CONSOLE).spawn();
        // Without the dot, Windows Terminal may start in the home folder.
        if start("wt.exe", &["-d", "."]).or_else(|_| start("powershell.exe", &[])).is_err() {
            self.say("Terminal tidak bisa dibuka.".into(), false);
        }
    }

    /// The selected files, or else the open folder.
    fn chosen(&self) -> Vec<PathBuf> {
        let selection = self.files.selection();
        if selection.is_empty() { vec![self.here()] } else { selection.into_iter().map(|e| e.path).collect() }
    }

    fn shrink(
        &self,
        label: &str,
        paths: Vec<PathBuf>,
        one: impl Fn(&Path, &Progress) -> Outcome<Option<PathBuf>> + Send + 'static,
    ) {
        self.start_job(label, move |progress| {
            let size = |path: &Path| path.metadata().map_or(0, |m| m.len());
            let (mut made, mut before, mut after, mut same) = (Vec::new(), 0, 0, 0);
            for path in &paths {
                match one(path, progress)? {
                    Some(new) => {
                        before += size(path);
                        after += size(&new);
                        made.push(new);
                    }
                    None => same += 1,
                }
            }
            if made.is_empty() {
                return Ok(Finished::Say("Ukurannya sudah kecil, tidak ada yang perlu diubah.".into()));
            }
            let mut text = format!("Dari {} jadi {}", format_size(before), format_size(after));
            if same > 0 {
                text.push_str(&format!(". {same} file sudah kecil"));
            }
            Ok(Finished::Made(text, made))
        });
    }

    fn clean(&self, action: Action) {
        let folder = self.here();
        if self.files.is_searching() {
            return;
        }
        match action {
            Action::Twins => self.start_job("Mencari file kembar", move |p| {
                let groups = cleanup::twins(&folder, p)?;
                let (mut list, mut selected, mut waste) = (Vec::new(), Vec::new(), 0);
                for group in groups {
                    for (i, entry) in group.into_iter().enumerate() {
                        if i > 0 {
                            selected.push(list.len());
                            waste += entry.size;
                        }
                        list.push(entry);
                    }
                }
                Ok(Finished::List {
                    title: "File kembar".into(),
                    summary: format!("{} salinan, {}. Yang paling lama tidak dipilih", selected.len(), format_size(waste)),
                    empty: "Tidak ada file kembar di folder ini.".into(),
                    list,
                    selected,
                })
            }),
            Action::Biggest => self.start_job("Mencari file terbesar", move |p| {
                let list = cleanup::biggest(&folder, 200, p)?;
                Ok(Finished::List {
                    title: "File terbesar".into(),
                    summary: format!("{} file, terbesar di atas", list.len()),
                    empty: "Tidak ada file di folder ini.".into(),
                    list,
                    selected: Vec::new(),
                })
            }),
            _ => match cleanup::tidy_plan(&folder) {
                Ok(plan) if plan.is_empty() => {
                    self.say("Tidak ada file yang perlu dikelompokkan di sini.".into(), false);
                }
                Ok(plan) => {
                    let text = format!(
                        "{} file di folder ini akan dipindah ke folder Dokumen, Gambar, Video, dan seterusnya. Folder yang sudah ada tidak disentuh, dan bisa di-undo.",
                        plan.len()
                    );
                    self.ask_for(Ask::Tidy(plan), "Kelompokkan file per jenis?", &text, "", "", "Kelompokkan", "");
                }
                Err(error) => self.say(explain(&error), false),
            },
        }
    }

    fn paste(&self) {
        let Some((files, cut)) = clipboard::get(self.hwnd()) else {
            return self.say("Belum ada file yang disalin.".into(), false);
        };
        let to = self.here();
        if cut {
            clipboard::clear(self.hwnd());
            self.files.set_cut(Vec::new());
            self.change(Change::Move { files, to });
        } else {
            self.change(Change::Copy { files, to });
        }
    }

    pub fn hwnd(&self) -> isize {
        window_handle(&self.ui)
    }

    /// Changes files on another thread, with the progress window of Windows.
    pub fn change(&self, change: Change) {
        let owner = self.hwnd();
        self.changing.update(|n| n + 1);
        thread::spawn(move || {
            let result = ops::run(&change, Some(owner));
            on_ui(move |state| {
                state.changing.update(|n| n - 1);
                state.changed(&change, result);
            });
        });
    }

    /// Says so when the last change is not done yet.
    fn still_changing(&self) -> bool {
        let busy = self.changing.get() > 0;
        if busy {
            self.say("Yang tadi belum selesai. Coba lagi sebentar.".into(), false);
        }
        busy
    }

    fn changed(&self, change: &Change, result: windows::core::Result<Done>) {
        let done = match result {
            Ok(done) => done,
            Err(error) => {
                self.refresh();
                return self.say(format!("Tidak berhasil, dan tidak ada yang berubah. ({})", error.message()), false);
            }
        };
        if done.is_empty() {
            if done.incomplete {
                self.say("Tidak ada yang berubah.".into(), false);
            }
            return self.refresh();
        }
        let count = done.moved.len() + done.created.len();
        let mut text = match change {
            Change::Copy { .. } => format!("{count} item disalin"),
            Change::Move { .. } | Change::MoveEach(_) => format!("{count} item dipindah"),
            Change::Delete(_) | Change::Destroy(_) if count == 0 => format!("{} item dihapus permanen", done.gone),
            Change::Delete(_) if done.gone > 0 => {
                format!("{count} item ke Recycle Bin, {} dihapus permanen", done.gone)
            }
            Change::Delete(_) | Change::Destroy(_) => format!("{count} item dihapus ke Recycle Bin"),
            Change::Rename(_) => format!("{count} nama diganti"),
            Change::NewFolder { .. } => "Folder dibuat".into(),
        };
        if done.incomplete {
            text.push_str(". Sebagian tidak berhasil atau dibatalkan");
        }
        if !matches!(change, Change::Delete(_)) {
            let new = done.moved.iter().map(|(_, to)| to.clone()).chain(done.created.iter().cloned());
            *self.reveal.borrow_mut() = new.collect();
        }
        let undo = count > 0;
        if undo {
            self.remember(done, Some(change.clone()));
        }
        self.say(text, undo);
        self.refresh();
    }

    /// `change` is what to run again after an undo. A job has none: its files come back
    /// from the Recycle Bin instead.
    fn remember(&self, done: Done, change: Option<Change>) {
        self.undo.borrow_mut().push((done, change));
        self.redo.borrow_mut().clear();
    }

    pub fn take_back(&self) {
        if self.still_changing() {
            return;
        }
        let Some((done, change)) = self.undo.borrow_mut().pop() else {
            return self.say("Tidak ada yang bisa di-undo.".into(), false);
        };
        let owner = self.hwnd();
        self.changing.update(|n| n + 1);
        thread::spawn(move || {
            let results: Vec<_> = done.undo().iter().map(|c| ops::run(c, Some(owner))).collect();
            let fine = results.iter().all(|r| r.as_ref().is_ok_and(|d| !d.incomplete));
            let again = match change {
                Some(change) => vec![change],
                None => results.iter().flatten().flat_map(Done::undo).collect(),
            };
            on_ui(move |state| {
                state.changing.update(|n| n - 1);
                *state.reveal.borrow_mut() = done.moved.into_iter().map(|(from, _)| from).collect();
                let text = if fine { "Sudah dikembalikan" } else { "Sebagian tidak bisa dikembalikan. Cek Recycle Bin." };
                if fine {
                    state.redo.borrow_mut().push(again);
                }
                state.say(text.into(), false);
                state.refresh();
            });
        });
    }

    fn do_again(&self) {
        if self.still_changing() {
            return;
        }
        let Some(changes) = self.redo.borrow_mut().pop() else {
            return self.say("Tidak ada yang bisa di-redo.".into(), false);
        };
        let owner = self.hwnd();
        self.changing.update(|n| n + changes.len() as u32);
        thread::spawn(move || {
            for change in changes {
                let result = ops::run(&change, Some(owner));
                on_ui(move |state| {
                    state.changing.update(|n| n - 1);
                    // What was undone before this one can still be done again.
                    let rest = state.redo.take();
                    let fine = result.as_ref().is_ok_and(|d| !d.is_empty() && !d.incomplete);
                    state.changed(&change, result);
                    *state.redo.borrow_mut() = rest;
                    if fine {
                        state.say("Sudah di-redo".into(), true);
                    }
                });
            }
        });
    }

    /// Shows a line at the bottom. It goes away by itself.
    pub fn say(&self, text: String, undo: bool) {
        if self.job.borrow().is_some() {
            return; // the running job is more important
        }
        let app = self.app();
        app.set_notice(text.into());
        app.set_notice_undo(undo);
        app.set_notice_open("".into());
        app.set_job_percent(-1);
        self.notice.start(TimerMode::SingleShot, Duration::from_secs(5), || with_state(|s| s.hide_notice()));
    }

    /// Puts a button on the notice that opens what a job made.
    fn offer(&self, made: &[PathBuf]) {
        let target = match made {
            [one] => Some(one.as_path()),
            _ => made.first().and_then(|first| first.parent()),
        };
        let Some(target) = target else { return };
        let folder = target.is_dir();
        // Several new files in the open folder are already on screen, and selected.
        if folder && target == self.here() && !self.files.is_searching() {
            return;
        }
        *self.made.borrow_mut() = target.to_owned();
        self.app().set_notice_open(if folder { "Buka folder" } else { "Buka" }.into());
    }

    pub fn notice_open(&self) {
        self.hide_notice();
        let target = self.made.borrow().clone();
        if target.is_dir() { self.go(target) } else { self.open_file(target) }
    }

    pub fn hide_notice(&self) {
        self.notice.stop();
        self.app().set_notice("".into());
    }

    pub fn notice_action(&self) {
        let job = self.job.borrow().clone();
        match job {
            Some(progress) => progress.stop(),
            None => {
                self.hide_notice();
                self.take_back();
            }
        }
    }

    pub fn start_job(&self, label: &str, work: impl FnOnce(&Progress) -> Outcome<Finished> + Send + 'static) {
        if self.job.borrow().is_some() {
            return; // its progress is on screen
        }
        self.notice.stop();
        let progress = Progress::default();
        *self.job.borrow_mut() = Some(progress.clone());
        let app = self.app();
        app.set_notice(label.into());
        app.set_job_percent(0);
        self.ticker.start(TimerMode::Repeated, Duration::from_millis(100), || {
            with_state(|s| {
                if let Some(progress) = &*s.job.borrow() {
                    s.app().set_job_percent(progress.percent() as i32);
                }
            });
        });
        thread::spawn(move || {
            // A broken file can make a decoder panic. That must not take the app down.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&progress)));
            let result = result.unwrap_or_else(|_| Err("File ini rusak dan tidak bisa diproses. File-nya tidak berubah.".into()));
            on_ui(move |state| state.job_done(result));
        });
    }

    fn job_done(&self, result: Outcome<Finished>) {
        self.ticker.stop();
        self.job.take();
        self.hide_notice();
        match result {
            Err(error) => self.say(error, false),
            Ok(Finished::Say(text)) if text.is_empty() => {}
            Ok(Finished::Say(text)) => self.say(text, false),
            Ok(Finished::Locked(path, text)) => self.ask_for(Ask::OpenZip(path), "Extract", &text, "Kata sandi", "", "Buka", ""),
            Ok(Finished::Made(text, made)) => {
                *self.reveal.borrow_mut() = made.clone();
                self.say(text, !made.is_empty());
                self.offer(&made);
                if !made.is_empty() {
                    self.remember(Done { created: made, ..Default::default() }, None);
                }
                self.refresh();
            }
            Ok(Finished::List { title, summary, list, selected, empty }) => {
                self.next_ticket(); // a folder that is still loading must not replace this
                let message = if list.is_empty() { empty } else { String::new() };
                let summary = if list.is_empty() { String::new() } else { summary };
                self.files.set_filter(Filter::default());
                self.app().set_sort_column(-1);
                self.app().set_title(title.into());
                self.app().set_summary(summary.as_str().into());
                self.fill(list, true, message);
                self.files.select(selected);
                self.selection_changed();
                if !summary.is_empty() {
                    self.say(summary, false);
                }
            }
        }
    }

    fn ask_pages(&self, path: PathBuf, pages: usize) {
        let text = format!("PDF ini punya {pages} halaman. Tulis halaman yang diambil, sesuai urutan yang kamu mau.");
        self.ask_for(Ask::TakePages(path, pages), "Ambil atau urutkan halaman", &text, "Halaman, contoh: 1-3, 5, 8", "", "Buat PDF baru", &format!("1-{pages}"));
    }

    #[allow(clippy::too_many_arguments)]
    fn ask_for(&self, ask: Ask, title: &str, text: &str, label: &str, label2: &str, ok: &str, start: &str) {
        let app = self.app();
        app.set_field(start.into());
        app.set_field2("".into());
        // Only the name is selected, so typing keeps the extension.
        let stem = match &ask {
            Ask::Rename(path) if !path.is_dir() => Path::new(start).file_stem().map_or(-1, |s| s.len() as i32),
            _ => -1,
        };
        self.app().set_field_start(stem);
        let kind = if label.is_empty() { "confirm" } else { "ask" };
        *self.ask.borrow_mut() = Some(ask);
        self.open_dialog(Dialog {
            kind: kind.into(),
            title: title.into(),
            text: text.into(),
            label: label.into(),
            label2: label2.into(),
            ok: ok.into(),
        });
        self.check_dialog();
    }

    pub fn open_dialog(&self, dialog: Dialog) {
        let app = self.app();
        app.set_menu_open(false);
        app.set_dialog_error("".into());
        app.set_dialog_note("".into());
        app.set_dialog(dialog);
    }

    pub fn close_dialog(&self) {
        self.ask.take();
        if self.ready.get() {
            if let Some(phone) = &*self.phone.borrow() {
                phone.end_code();
                phone.offer(Vec::new());
                phone.offer_text(String::new());
            }
        } else {
            self.phone.take(); // stops the connection
        }
        self.app().set_dialog(Dialog::default());
        self.app().set_dialog_image(Image::default());
        self.ui.invoke_focus_list();
    }

    /// Checks while the user types and shows what would happen.
    pub fn check_dialog(&self) {
        let app = self.app();
        let (field, field2) = (app.get_field(), app.get_field2());
        if app.get_dialog().kind == "phone" {
            if let Some(phone) = &*self.phone.borrow() {
                phone.offer_text(field.into());
            }
            return;
        }
        let ask = self.ask.borrow();
        let result: Outcome<String> = match &*ask {
            Some(Ask::NewFolder) => valid(&field).map(|()| String::new()),
            Some(Ask::NewFile(end)) => {
                let name = format!("{field}.{end}");
                if !field.is_empty() && self.here().join(&name).symlink_metadata().is_ok() {
                    Err("Nama ini sudah dipakai di folder ini.".into())
                } else {
                    valid(&field).and_then(|()| valid(&name)).map(|()| format!("Jadi: {name}"))
                }
            }
            Some(Ask::Rename(path)) => valid(&field).and_then(|()| {
                let target = path.with_file_name(field.as_str());
                let same = target.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase();
                if !same && target.symlink_metadata().is_ok() {
                    return Err("Nama ini sudah dipakai di folder ini.".into());
                }
                let changed = target.extension() != path.extension() && !path.is_dir();
                Ok(if changed { "Ekstensi file berubah, jadi file mungkin tidak bisa dibuka lagi.".into() } else { String::new() })
            }),
            Some(Ask::RenameMany(files)) => numbered(files, &field).map(|new| preview(&new)),
            Some(Ask::ReplaceInNames(files)) => {
                if field.is_empty() { Ok(String::new()) } else { replaced(files, &field, &field2).map(|new| preview(&new)) }
            }
            Some(Ask::TakePages(_, count)) => {
                pdf::parse_pages(&field, *count).map(|pages| format!("PDF baru berisi {} halaman", pages.len()))
            }
            Some(Ask::Resize(_)) => side(&field).map(|_| String::new()),
            Some(Ask::LockZip(_) | Ask::OpenZip(_)) if field.is_empty() => Err("Isi kata sandinya.".into()),
            Some(Ask::Laptop(_)) => {
                let code = field.chars().filter(char::is_ascii_digit).count();
                if code == 6 && laptop::parse_address(&field2).is_some() {
                    Ok(String::new())
                } else {
                    Err("Isi kode 6 angka dan alamat yang tampil di laptop tujuan.".into())
                }
            }
            _ => Ok(String::new()),
        };
        let (note, error) = match result {
            Ok(note) => (note, String::new()),
            Err(error) => (String::new(), error),
        };
        app.set_dialog_note(note.into());
        app.set_dialog_error(error.into());
    }

    pub fn accept_dialog(&self) {
        self.check_dialog();
        let app = self.app();
        if !app.get_dialog_error().is_empty() {
            return;
        }
        let (field, field2) = (app.get_field().to_string(), app.get_field2().to_string());
        let ask = self.ask.borrow().clone();
        // Closing first also makes a double press of Enter harmless.
        self.close_dialog();
        match ask {
            Some(Ask::NewFolder) => self.change(Change::NewFolder { parent: self.here(), name: field }),
            Some(Ask::NewFile(end)) => {
                let folder = self.here();
                self.start_job("Membuat file", move |_| {
                    let target = ops::free_path(&folder, &field, end);
                    let made = match system::template(end) {
                        // Not a copy, which would keep the date of the template.
                        Some(template) => std::fs::read(template).and_then(|empty| std::fs::write(&target, empty)),
                        None => std::fs::File::create_new(&target).map(drop),
                    };
                    made.map_err(task::cannot_write)?;
                    Ok(Finished::Made("File baru dibuat".into(), vec![target]))
                });
            }
            Some(Ask::Contents) if !field.trim().is_empty() => {
                let folder = self.here();
                self.start_job("Membaca isi dokumen", move |p| {
                    let (list, unread) = contents::find(&folder, &field, p)?;
                    let rest = if unread > 0 { format!(". {unread} dokumen tidak bisa dibaca") } else { String::new() };
                    Ok(Finished::List {
                        title: format!("Isi: {}", field.trim()),
                        summary: format!("{} dokumen{rest}", list.len()),
                        empty: format!("Tidak ada dokumen di folder ini yang isinya memuat \"{}\"{rest}.", field.trim()),
                        list,
                        selected: Vec::new(),
                    })
                });
            }
            Some(Ask::Rename(path)) => {
                if path.file_name().is_some_and(|n| n != field.as_str()) {
                    self.change(Change::Rename(vec![(path, field)]));
                }
            }
            Some(Ask::RenameMany(files)) => {
                if let Ok(new) = numbered(&files, &field) {
                    self.change(Change::Rename(new));
                }
            }
            Some(Ask::ReplaceInNames(files)) if !field.is_empty() => {
                if let Ok(new) = replaced(&files, &field, &field2) {
                    self.change(Change::Rename(new));
                }
            }
            Some(Ask::TakePages(path, count)) => {
                if let Ok(pages) = pdf::parse_pages(&field, count) {
                    self.start_job("Membuat PDF", move |_| {
                        let text = format!("PDF baru berisi {} halaman", pages.len());
                        Ok(Finished::Made(text, vec![pdf::take(&path, &pages)?]))
                    });
                }
            }
            Some(Ask::Resize(files)) => {
                if let Ok(longest) = side(&field) {
                    self.shrink("Mengubah ukuran gambar", files, move |path, _| pictures::resize(path, longest));
                }
            }
            Some(Ask::LockZip(files)) => self.start_job("Membuat ZIP", move |p| {
                Ok(Finished::Made("ZIP berkata sandi sudah jadi".into(), vec![archive::pack(&files, Some(&field), p)?]))
            }),
            Some(Ask::OpenZip(path)) => self.unzip(path, Some(field)),
            Some(Ask::Laptop(files)) => {
                let Some(address) = laptop::parse_address(&field2) else { return };
                let code: String = field.chars().filter(char::is_ascii_digit).collect();
                self.start_job("Mengirim ke laptop", move |p| send_files(laptop::meet(address, &code)?, &files, p));
            }
            Some(Ask::Tidy(plan)) => self.change(Change::MoveEach(plan)),
            _ => {}
        }
    }

    fn send_to_laptop(&self, which: Option<usize>, files: Vec<PathBuf>) {
        if let Some(known) = which.and_then(|i| system::load_laptops().into_iter().nth(i)) {
            return self.start_job("Mengirim ke laptop", move |p| send_files(laptop::meet_again(&known)?, &files, p));
        }
        self.ask_for(
            Ask::Laptop(files),
            "Kirim ke laptop",
            "Di laptop tujuan, buka Laci lalu klik Kirim lewat HP atau laptop di kiri bawah. Kode dan alamatnya tampil di sana.",
            "Kode 6 angka",
            "Alamat",
            "Kirim",
            "",
        );
        self.app().set_dialog_error("".into());
        self.app().set_dialog_note("Mencari laptop di Wi-Fi ini...".into());
        thread::spawn(|| {
            let found = laptop::find();
            on_ui(move |state| {
                if !matches!(&*state.ask.borrow(), Some(Ask::Laptop(_))) {
                    return;
                }
                let app = state.app();
                app.set_dialog_error("".into());
                if let [(name, address)] = &found[..] && app.get_field2().is_empty() {
                    app.set_field2(address.to_string().into());
                    app.set_dialog_note(format!("Ketemu {name}. Tinggal isi kodenya.").into());
                } else if found.is_empty() {
                    app.set_dialog_note("Belum ketemu. Isi alamat yang tampil di laptop tujuan.".into());
                } else {
                    let list: Vec<_> = found.iter().map(|(name, address)| format!("{name}: {address}")).collect();
                    app.set_dialog_note(list.join("\n").into());
                }
            });
        });
    }

    /// The window shows a code and a QR code. The server runs as long as the window, or
    /// always when the user has chosen that in the settings.
    fn open_phone(&self) {
        if let Err(error) = self.start_phone() {
            return self.say(error, false);
        }
        let offered: Vec<PathBuf> =
            self.files.selection().into_iter().filter(|e| !e.is_dir).map(|e| e.path).collect();
        let count = offered.len();
        let phone = self.phone.borrow();
        let Some(phone) = &*phone else { return };
        phone.offer(offered);
        let code = match phone.new_code() {
            Ok(code) => code,
            Err(error) => return self.say(error, false),
        };
        let offer = match count {
            0 => String::new(),
            n => format!(" {n} file yang kamu pilih bisa diambil di sana."),
        };
        self.app().set_field("".into());
        self.open_dialog(Dialog {
            kind: "phone".into(),
            title: "Kirim lewat HP atau laptop".into(),
            label: "Teks yang bisa diambil di sana".into(),
            text: format!(
                "HP: scan dengan kamera. Laptop: di Laci pilih Kirim ke laptop, atau buka alamat ini di browser.\n\n\
                 Semua harus di Wi-Fi yang sama.{offer} Kiriman masuk ke Downloads, folder Dari HP."
            )
            .into(),
            ..Default::default()
        });
        self.app().set_dialog_image(qr_image(&phone.url));
        self.show_code(Some(&code));
        self.app().set_dialog_address(phone.address.as_str().into());
    }

    /// The phones and laptops that need no code, the newest first.
    pub fn show_devices(&self) {
        let devices: Vec<_> =
            system::load_devices().into_iter().rev().map(|d| Switch { text: d.name.into(), on: d.looks, ..Default::default() }).collect();
        self.app().set_devices(ModelRc::new(VecModel::from(devices)));
    }

    /// Tells the server which phones may look into the laptop.
    fn let_look(&self, phone: &Phone) {
        let keys = system::load_devices().into_iter().filter(|d| d.looks).map(|d| d.key).collect();
        let names = self.names.clone();
        let find = move |query: &str, inside: Option<&Path>| find_for_phone(&names, query, inside);
        let desk = Desk { places: Box::new(places_for_phone), find: Box::new(find), recent: Box::new(recent_for_phone), pins: Box::new(system::load_pins) };
        phone.let_look(keys, desk);
    }

    /// `index` as in `show_devices`.
    pub fn flip_device(&self, index: usize) {
        let mut devices = system::load_devices();
        let Some(device) = devices.iter_mut().rev().nth(index) else { return };
        device.looks = !device.looks;
        let looks = device.looks;
        if let Err(error) = system::save_devices(&devices) {
            return self.say(error.to_string(), false);
        }
        if let Some(phone) = &*self.phone.borrow() {
            self.let_look(phone);
        }
        // Without this the phone finds the laptop only while the window with the code is open.
        if looks && !self.ready.get() {
            self.act(Action::Ready);
        }
        self.show_devices();
    }

    /// Does nothing when it runs already.
    pub fn start_phone(&self) -> Outcome<()> {
        let address = phone::own_address()?;
        // Another Wi-Fi means another address.
        if self.phone.borrow().as_ref().is_some_and(|p| p.address.starts_with(&format!("{address}:"))) {
            return Ok(());
        }
        self.phone.take();
        let downloads = system::places().into_iter().find(|p| p.0 == "Downloads").map(|p| p.2);
        let inbox = downloads.unwrap_or_else(|| self.here()).join(system::INBOX);
        let known = system::load_devices().into_iter().map(|d| d.key).collect();
        let file = |name: &str| system::settings_file(name).map_err(|e| e.to_string());
        let identity = Identity::load(&file("sertifikat.der")?, &file("kunci.der")?)?;
        let phone = phone::start(address, identity, inbox, known, |news| on_ui(move |state| state.phone_news(news)))?;
        self.let_look(&phone);
        *self.phone.borrow_mut() = Some(phone);
        Ok(())
    }

    fn show_code(&self, code: Option<&str>) {
        self.app().set_dialog_code(code.map_or("-".into(), |code| format!("{} {}", &code[..3], &code[3..])).into());
    }

    fn phone_news(&self, news: News) {
        let text = match news {
            News::Code(code) => return self.show_code(code.as_deref()),
            News::File(path) => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                format!("{name} masuk ke folder Dari HP")
            }
            News::Text(text) => match clipboard::put_text(&text, self.hwnd()) {
                Ok(()) => "Teks sudah diterima. Tinggal tempel (Ctrl+V)".into(),
                Err(error) => error.message(),
            },
            News::Known(key, name) => {
                let mut devices = system::load_devices();
                devices.push(system::Device { key, name: name.clone(), looks: false });
                match system::save_devices(&devices) {
                    Ok(()) => format!("{name} tersambung. Lain kali tidak perlu kode"),
                    Err(error) => error.to_string(),
                }
            }
        };
        if self.app().get_dialog().kind == "phone" {
            self.app().set_dialog_note(text.into());
        } else {
            self.say(text, false);
        }
    }
}

/// The own folders first, then every drive in the laptop. Network drives may be offline and
/// would keep the phone waiting.
fn places_for_phone() -> Vec<Root> {
    let own = system::places().into_iter().filter(|p| ["Desktop", "Documents", "Downloads", "Pictures"].contains(&p.0));
    let own = own.map(|(name, _, path)| Root { key: name.into(), name: name.into(), path });
    let drives = system::drives().into_iter().filter(|d| !d.remote);
    let key = |path: &Path| path.to_string_lossy().trim_end_matches('\\').to_owned();
    own.chain(drives.map(|d| Root { key: key(&d.path), name: d.name, path: d.path })).collect()
}

/// As in "Terbaru". A file on a network drive that is offline would keep the phone waiting, so then it goes without.
fn recent_for_phone() -> Vec<PathBuf> {
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || tell.send(shell::recent()));
    told.recv_timeout(Duration::from_secs(2)).unwrap_or_default()
}

/// As in the search field of the window: from memory, and only a flash drive is really read.
fn find_for_phone(names: &RwLock<Names>, query: &str, inside: Option<&Path>) -> Outcome<(Vec<PathBuf>, usize)> {
    const TIME: Duration = Duration::from_secs(10);
    let names = names.read().unwrap();
    let index = names.index.as_ref().ok_or("Laptop masih membaca nama file. Coba lagi sebentar.")?;
    let (hits, total) = match inside {
        Some(folder) if !index.knows(folder) => {
            drop(names);
            let start = Instant::now();
            let found = index::search_disk(folder, query, MAX_HITS, None, || start.elapsed() > TIME);
            found.ok_or("Isinya terlalu banyak. Buka foldernya dulu, lalu cari lagi.")?
        }
        _ => index.search(query, &names.recent, MAX_HITS, None, inside),
    };
    Ok((hits.into_iter().map(|h| h.path).collect(), total))
}

fn send_files((laptop, base): (laptop::Laptop, String), files: &[PathBuf], progress: &Progress) -> Outcome<Finished> {
    let mut known = system::load_laptops();
    known.retain(|l| l.name != laptop.name);
    known.push(laptop.clone());
    let remembered = system::save_laptops(&known);
    laptop::send(&laptop, &base, files, progress)?;
    let note = if remembered.is_err() { " Laptopnya tidak bisa diingat, jadi nanti perlu kode lagi." } else { "" };
    Ok(Finished::Say(format!("{} file terkirim ke {}.{note}", files.len(), laptop.name)))
}

/// Makes one new file from each. When one fails, the ones before it stay.
fn each(files: &[PathBuf], progress: &Progress, text: &str, one: impl Fn(&Path, &Progress) -> Outcome<PathBuf>) -> Outcome<Finished> {
    let mut made = Vec::new();
    for (i, path) in files.iter().enumerate() {
        progress.at(i as u64, files.len() as u64)?;
        match one(path, progress) {
            Ok(new) => made.push(new),
            Err(error) if made.is_empty() || error == task::CANCELLED => return Err(error),
            Err(error) => return Ok(Finished::Made(format!("{} dari {} jadi. {error}", made.len(), files.len()), made)),
        }
    }
    Ok(Finished::Made(text.into(), made))
}

pub fn window_handle(ui: &AppWindow) -> isize {
    handle_of(ui.window())
}

pub fn handle_of(window: &slint::Window) -> isize {
    match window.window_handle().window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
        _ => 0,
    }
}

fn qr_image(text: &str) -> Image {
    const SCALE: usize = 8;
    let Ok(code) = qrcode::QrCode::new(text) else { return Image::default() };
    let (side, colors) = (code.width(), code.to_colors());
    let pixels = (side * SCALE) as u32;
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(pixels, pixels);
    for (i, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = (i % (side * SCALE) / SCALE, i / (side * SCALE) / SCALE);
        let shade = if colors[y * side + x] == qrcode::Color::Dark { 0 } else { 255 };
        *pixel = Rgba8Pixel::new(shade, shade, shade, 255);
    }
    Image::from_rgba8(buffer)
}

fn valid(name: &str) -> Outcome<()> {
    ops::name_problem(name).map_or(Ok(()), |problem| Err(problem.into()))
}

fn preview(new: &[(PathBuf, String)]) -> String {
    let names: Vec<&str> = new.iter().take(3).map(|(_, name)| name.as_str()).collect();
    match new.len() {
        0 => "Tidak ada nama yang berubah".into(),
        1..=3 => format!("Jadi: {}", names.join(", ")),
        count => format!("Jadi: {}, dan {} lagi", names.join(", "), count - 3),
    }
}

/// "Rapat 1.jpg", "Rapat 2.jpg", with as many digits as the last number needs.
fn numbered(files: &[Entry], name: &str) -> Outcome<Vec<(PathBuf, String)>> {
    valid(name)?;
    let digits = files.len().to_string().len();
    let new = files.iter().enumerate().map(|(i, file)| {
        let end = file.path.extension().filter(|_| !file.is_dir);
        let end = end.map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        (file.path.clone(), format!("{name} {:0digits$}{end}", i + 1))
    });
    check_names(new.collect())
}

fn replaced(files: &[Entry], find: &str, with: &str) -> Outcome<Vec<(PathBuf, String)>> {
    let mut new = Vec::new();
    for file in files {
        // The extension decides which program opens the file, so it stays.
        let end = file.path.extension().filter(|_| !file.is_dir);
        let end = end.map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let stem = file.name[..file.name.len().saturating_sub(end.len())].replace(find, with);
        if stem.trim().is_empty() {
            return Err(format!("Nama {} akan jadi kosong.", file.name));
        }
        new.push((file.path.clone(), format!("{stem}{end}")));
    }
    check_names(new)
}

/// No two files may get the same name, and none may take the name of another file.
fn check_names(new: Vec<(PathBuf, String)>) -> Outcome<Vec<(PathBuf, String)>> {
    let mut taken = std::collections::HashSet::new();
    for (path, name) in &new {
        valid(name)?;
        let target = path.with_file_name(name);
        let same = target.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase();
        if !taken.insert(target.to_string_lossy().to_lowercase()) || (!same && target.symlink_metadata().is_ok()) {
            return Err(format!("Nama {name} sudah dipakai. Pilih nama lain."));
        }
    }
    Ok(new.into_iter().filter(|(path, name)| path.file_name().is_some_and(|n| n != name.as_str())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool) -> Entry {
        Entry { name: name.into(), path: Path::new(r"C:\tidak-ada-9137").join(name), is_dir, size: 1, modified: None, created: None }
    }

    fn names(new: Outcome<Vec<(PathBuf, String)>>) -> Vec<String> {
        new.unwrap().into_iter().map(|(_, name)| name).collect()
    }

    #[test]
    fn new_names() {
        let files = [entry("a.jpg", false), entry("Map v1.0", true), entry("c", false)];
        assert_eq!(names(numbered(&files, "Rapat")), ["Rapat 1.jpg", "Rapat 2", "Rapat 3"]);
        assert!(numbered(&files, "a/b").is_err());
        let files = [entry("draft jpg.jpg", false), entry("lain.jpg", false)];
        assert_eq!(names(replaced(&files, "jpg", "foto")), ["draft foto.jpg"]);
        let files = [entry("a1.txt", false), entry("a2.txt", false)];
        assert!(replaced(&files, "1", "2").is_err(), "two files with one name");
        assert!(replaced(&[entry("a.txt", false)], "a", "").is_err(), "empty name");
    }

    #[test]
    fn menus_fit_the_files() {
        // Everything that can be reached from the menu of these files.
        let has = |files: &[Entry], action| {
            let menu = for_files(files, false);
            let below = menu.iter().filter_map(|i| if let Action::Sub(sub) = i.0 { Some(for_sub(sub, files, false)) } else { None });
            below.flatten().chain(menu.clone()).any(|i| i.0 == action)
        };
        let (pdf, jpg, dir) = (entry("a.PDF", false), entry("b.jpg", false), entry("map.pdf", true));
        assert!(has(std::slice::from_ref(&pdf), Action::SplitPdf) && !has(std::slice::from_ref(&pdf), Action::MergePdf));
        assert!(has(&[pdf.clone(), pdf.clone()], Action::MergePdf));
        assert!(!has(&[pdf.clone(), jpg.clone()], Action::MergePdf) && !has(std::slice::from_ref(&dir), Action::SplitPdf));
        assert!(has(std::slice::from_ref(&jpg), Action::PicturesToPdf) && !has(std::slice::from_ref(&jpg), Action::ToJpg));
        assert!(has(&[jpg], Action::Edit) && !has(std::slice::from_ref(&dir), Action::Edit));
        assert!(!has(std::slice::from_ref(&dir), Action::Phone) && has(std::slice::from_ref(&dir), Action::Pin));
        assert!(has(&[entry("a.rar", false)], Action::Unzip) && !has(&[entry("a.rar", true)], Action::Unzip));
        assert!(tools_for(&[dir]).iter().all(|i| i.0 == Action::Zip));
        assert!(side(" 1280 ") == Ok(1280) && side("0").is_err() && side("besar").is_err() && side("-5").is_err());
        // A menu must fit on the screen of a small laptop.
        assert!(for_empty_space(true, true).len() <= 16);
    }
}
