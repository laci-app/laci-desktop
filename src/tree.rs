//! The folders below the places in the sidebar.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::entry::list_dir;

/// More folders than this in one folder would bury the rest of the sidebar.
const MAX_SHOWN: usize = 30;
/// And fewer where the user did not ask for them.
const MAX_FOLLOWED: usize = 8;

#[derive(Clone, Default)]
pub struct Folder {
    path: PathBuf,
    count: Option<usize>,
    has_folders: bool,
}

/// What reading a folder found.
#[derive(Default)]
pub struct Found {
    count: usize,
    folders: Vec<Folder>,
}

#[derive(Default)]
pub struct Tree {
    /// Opened by the user, and opened to show where the open folder is.
    chosen: BTreeSet<PathBuf>,
    followed: BTreeSet<PathBuf>,
    known: BTreeMap<PathBuf, Found>,
    here: PathBuf,
}

/// One line below a place.
pub struct Branch {
    pub path: PathBuf,
    pub depth: i32,
    pub count: Option<usize>,
    pub has_folders: bool,
    pub open: bool,
    /// Not a folder, but so many more that are not shown. `path` is the one they are in.
    pub rest: usize,
}

/// `far` is a network drive, where only the folder itself is read.
pub fn read(folder: &Path, hidden: bool, far: bool) -> Found {
    let Ok(list) = list_dir(folder, hidden) else { return Found::default() };
    let folders = list.iter().filter(|e| e.is_dir).enumerate().map(|(i, e)| {
        if far || i >= MAX_SHOWN * 4 {
            return Folder { path: e.path.clone(), count: None, has_folders: true };
        }
        let inside = list_dir(&e.path, hidden).unwrap_or_default();
        Folder { path: e.path.clone(), count: Some(inside.len()), has_folders: inside.iter().any(|e| e.is_dir) }
    });
    Found { count: list.len(), folders: folders.collect() }
}

impl Tree {
    /// Opens the way from one of `roots` down to `here`. Returns the folders to read.
    pub fn follow(&mut self, here: &Path, roots: &[PathBuf]) -> Vec<PathBuf> {
        self.here = here.to_owned();
        self.followed.clear();
        // The nearest one, so a folder in Documents does not open the whole drive too.
        if let Some(root) = roots.iter().filter(|r| here.starts_with(r)).max_by_key(|r| r.components().count()) {
            let way = here.ancestors().take_while(|p| p.starts_with(root));
            // A place itself opens only when something inside of it is shown.
            self.followed.extend(way.filter(|p| *p != root || here != root).map(Path::to_owned));
        }
        let new_roots = roots.iter().filter(|r| !self.known.contains_key(*r)).cloned();
        let mut wanted: BTreeSet<PathBuf> = new_roots.collect();
        wanted.extend(self.followed.iter().filter(|p| **p == here || !self.known.contains_key(*p)).cloned());
        wanted.insert(here.to_owned());
        wanted.into_iter().collect()
    }

    pub fn found(&mut self, folder: PathBuf, found: Found) {
        self.known.insert(folder, found);
    }

    /// Returns whether the folder is open now and has to be read.
    pub fn toggle(&mut self, folder: &Path) -> bool {
        if self.is_open(folder) {
            self.chosen.remove(folder);
            self.followed.remove(folder);
            return false;
        }
        self.chosen.insert(folder.to_owned())
    }

    pub fn is_open(&self, folder: &Path) -> bool {
        self.chosen.contains(folder) || self.followed.contains(folder)
    }

    pub fn count(&self, folder: &Path) -> Option<usize> {
        self.known.get(folder).map(|f| f.count)
    }

    pub fn has_folders(&self, folder: &Path) -> bool {
        self.known.get(folder).is_some_and(|f| !f.folders.is_empty())
    }

    /// The lines below a place, top to bottom.
    pub fn below(&self, place: &Path) -> Vec<Branch> {
        let mut lines = Vec::new();
        self.add(place, 1, &mut lines);
        lines
    }

    fn add(&self, folder: &Path, depth: i32, lines: &mut Vec<Branch>) {
        let Some(found) = self.known.get(folder).filter(|_| self.is_open(folder)) else { return };
        let on_the_way = |f: &Folder| self.here.starts_with(&f.path) || self.chosen.contains(&f.path);
        let limit = if self.chosen.contains(folder) { MAX_SHOWN } else { MAX_FOLLOWED };
        let shown = found.folders.iter().enumerate().filter(|(i, f)| *i < limit || on_the_way(f));
        let mut count = 0;
        for (_, f) in shown {
            count += 1;
            let open = self.is_open(&f.path) && f.has_folders;
            lines.push(Branch { path: f.path.clone(), depth, count: f.count, has_folders: f.has_folders, open, rest: 0 });
            self.add(&f.path, depth + 1, lines);
        }
        if count < found.folders.len() {
            let rest = found.folders.len() - count;
            lines.push(Branch { path: folder.to_owned(), depth, count: None, has_folders: false, open: false, rest });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn opens_down_to_the_folder() {
        let root = std::env::temp_dir().join(format!("laci-pohon-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for name in ["Keuangan/2026/Mei", "Pegawai"] {
            fs::create_dir_all(root.join("Dokumen").join(name)).unwrap();
        }
        for i in 0..40 {
            fs::create_dir_all(root.join(format!("Dokumen/Pegawai/{i:02}"))).unwrap();
        }
        let roots = [root.clone(), root.join("Dokumen")];
        let mut tree = Tree::default();
        let go = |tree: &mut Tree, to: &Path| {
            for folder in tree.follow(to, &roots) {
                let found = read(&folder, false, false);
                tree.found(folder, found);
            }
        };
        let names = |tree: &Tree, root: &Path| -> Vec<String> {
            let name = |b: &Branch| b.path.file_name().unwrap().to_string_lossy().into_owned();
            tree.below(root).iter().map(|b| format!("{}{}{}", b.depth, name(b), if b.rest > 0 { "+" } else { "" })).collect()
        };
        go(&mut tree, &roots[1]);
        assert!(names(&tree, &roots[1]).is_empty(), "a place alone stays closed");
        go(&mut tree, &roots[1].join("Keuangan"));
        assert_eq!(names(&tree, &roots[1]), ["1Keuangan", "22026", "1Pegawai"]);
        assert!(names(&tree, &roots[0]).is_empty(), "only the nearest place opens");
        assert_eq!((tree.count(&roots[1]), tree.has_folders(&roots[1])), (Some(2), true));

        go(&mut tree, &roots[1].join("Pegawai").join("39"));
        let all = names(&tree, &roots[1]);
        assert_eq!((all.len(), all[10].as_str(), all[11].as_str()), (12, "239", "2Pegawai+"));
        assert!(!tree.toggle(&roots[1].join("Pegawai")) && names(&tree, &roots[1]).len() == 2);
        assert!(tree.toggle(&roots[1].join("Pegawai")) && names(&tree, &roots[1]).len() > 30);
        fs::remove_dir_all(root).unwrap();
    }
}
