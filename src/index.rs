//! Names of all files under the chosen folders, kept in memory so that a search
//! never touches the disk.

use crate::entry::Group;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;

const NO_PARENT: u32 = u32::MAX;

/// Waiting for the disk is most of the work, so several folders are read at once.
const WALKERS: usize = 6;

/// Folders nobody searches for and that hold a huge number of files.
const SKIP: [&str; 9] = [
    "$recycle.bin",
    "system volume information",
    "windows",
    "program files",
    "program files (x86)",
    "programdata",
    "appdata",
    "node_modules",
    ".git",
];

pub fn is_skipped(folder: &str) -> bool {
    SKIP.contains(&folder.to_lowercase().as_str())
}

struct Node {
    parent: u32,
    name: u32,
    lower: u32,
    name_len: u16,
    lower_len: u16,
    is_dir: bool,
}

/// All names sit in two long strings and a node only points into them. That costs
/// far less memory than one `PathBuf` per file.
#[derive(Default)]
pub struct Index {
    nodes: Vec<Node>,
    names: String,
    lower: String,
}

#[derive(Debug, PartialEq)]
pub struct Hit {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
}

#[derive(Default)]
struct Walk {
    index: Index,
    todo: Vec<(PathBuf, u32)>,
    busy: usize,
}

fn walk_folders((walk, changed): &(Mutex<Walk>, Condvar), stop: &AtomicBool) {
    let mut state = walk.lock().unwrap();
    loop {
        // Nothing to do now, but a busy walker may still find more folders.
        while state.todo.is_empty() && state.busy > 0 && !stop.load(Ordering::Relaxed) {
            state = changed.wait(state).unwrap();
        }
        if stop.load(Ordering::Relaxed) {
            changed.notify_all();
            return;
        }
        let Some((dir, parent)) = state.todo.pop() else { return };
        state.busy += 1;
        drop(state);

        let found = read_names(&dir);

        state = walk.lock().unwrap();
        for (name, is_dir) in found {
            let id = state.index.push(parent, &name, is_dir);
            if is_dir {
                state.todo.push((dir.join(&name), id));
            }
        }
        state.busy -= 1;
        changed.notify_all();
    }
}

/// Links and junctions do not count as folders, so a loop cannot trap the walk.
fn read_names(dir: &Path) -> Vec<(String, bool)> {
    let Ok(items) = fs::read_dir(dir) else { return Vec::new() };
    items
        .flatten()
        .filter_map(|item| {
            let is_dir = item.file_type().ok()?.is_dir();
            let name = item.file_name().to_string_lossy().into_owned();
            let skip = is_dir && is_skipped(&name);
            (!skip).then_some((name, is_dir))
        })
        .collect()
}

impl Index {
    /// Walks `roots`. Returns `None` if `stop` was set, so a half index is never used.
    pub fn build(roots: &[PathBuf], stop: &AtomicBool) -> Option<Self> {
        let mut walk = Walk::default();
        for root in roots {
            // A root inside another root would list every file twice.
            if roots.iter().any(|r| r != root && root.starts_with(r)) {
                continue;
            }
            let id = walk.index.push(NO_PARENT, &root.to_string_lossy(), true);
            walk.todo.push((root.clone(), id));
        }
        let shared = (Mutex::new(walk), Condvar::new());
        thread::scope(|scope| {
            for _ in 0..WALKERS {
                scope.spawn(|| walk_folders(&shared, stop));
            }
        });
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let mut index = shared.0.into_inner().unwrap().index;
        index.nodes.shrink_to_fit();
        index.names.shrink_to_fit();
        index.lower.shrink_to_fit();
        Some(index)
    }

    fn push(&mut self, parent: u32, name: &str, is_dir: bool) -> u32 {
        let id = self.nodes.len() as u32;
        let (name_at, lower_at) = (self.names.len() as u32, self.lower.len() as u32);
        self.names.push_str(name);
        self.lower.extend(name.chars().flat_map(char::to_lowercase));
        self.nodes.push(Node {
            parent,
            name: name_at,
            lower: lower_at,
            name_len: name.len() as u16,
            lower_len: (self.lower.len() as u32 - lower_at) as u16,
            is_dir,
        });
        id
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    #[cfg(test)]
    pub fn memory_bytes(&self) -> usize {
        self.nodes.capacity() * size_of::<Node>() + self.names.capacity() + self.lower.capacity()
    }

    fn name(&self, node: &Node) -> &str {
        &self.names[node.name as usize..node.name as usize + node.name_len as usize]
    }

    fn lower(&self, node: &Node) -> &str {
        &self.lower[node.lower as usize..node.lower as usize + node.lower_len as usize]
    }

    fn path(&self, mut id: u32) -> PathBuf {
        let mut parts = Vec::new();
        while id != NO_PARENT {
            let node = &self.nodes[id as usize];
            parts.push(self.name(node));
            id = node.parent;
        }
        parts.iter().rev().collect()
    }

    fn find(&self, folder: &Path) -> Option<u32> {
        // A drive is its own root and has no file name.
        let name = folder.file_name().unwrap_or(folder.as_os_str()).to_string_lossy().to_lowercase();
        (0..self.nodes.len() as u32).find(|&id| {
            let node = &self.nodes[id as usize];
            node.is_dir && (node.parent == NO_PARENT || self.lower(node) == name) && self.path(id) == folder
        })
    }

    pub fn knows(&self, folder: &Path) -> bool {
        self.find(folder).is_some()
    }

    fn is_below(&self, node: &Node, folder: u32) -> bool {
        let mut above = node.parent;
        while above != NO_PARENT {
            if above == folder {
                return true;
            }
            above = self.nodes[above as usize].parent;
        }
        false
    }

    /// Every word of `query` must be in the name, in any order. Best matches first.
    /// Also returns how many names matched in total.
    // ponytail: one linear pass, fine for about a million names; split over threads if it lags.
    ///
    /// `recent` holds files that were made after the index was built.
    pub fn search<'a>(
        &self,
        query: &str,
        recent: impl IntoIterator<Item = &'a PathBuf>,
        limit: usize,
        group: Option<Group>,
        inside: Option<&Path>,
    ) -> (Vec<Hit>, usize) {
        let query = query.trim().to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        if words.is_empty() {
            return (Vec::new(), 0);
        }
        let newer: Vec<Hit> = recent
            .into_iter()
            .filter_map(|path| {
                let name = path.file_name()?.to_string_lossy();
                let lower = name.to_lowercase();
                words.iter().all(|w| lower.contains(w)).then_some(())?;
                let is_dir = path.is_dir();
                group.is_none_or(|g| g == Group::of(&lower, is_dir)).then_some(())?;
                inside.is_none_or(|folder| path.starts_with(folder)).then_some(())?;
                Some(Hit { path: path.clone(), name: name.into_owned(), is_dir })
            })
            .take(limit)
            .collect();
        // A folder that is not in the index has nothing in it that is.
        let folder = inside.map(|folder| self.find(folder).unwrap_or(NO_PARENT));
        let mut found: Vec<(u8, u16, u32)> = Vec::new();
        for (id, node) in self.nodes.iter().enumerate() {
            if node.parent == NO_PARENT {
                continue; // the chosen folder itself
            }
            let name = self.lower(node);
            if words.iter().all(|w| name.contains(w))
                && group.is_none_or(|g| g == Group::of(name, node.is_dir))
                && folder.is_none_or(|f| self.is_below(node, f))
            {
                found.push((rank(name, &query, words[0]), node.name_len, id as u32));
            }
        }
        let total = found.len();
        if total > limit && limit > 0 {
            found.select_nth_unstable(limit - 1);
            found.truncate(limit);
        }
        found.sort_unstable();
        let hits = found.iter().take(limit).map(|&(_, _, id)| {
            let node = &self.nodes[id as usize];
            Hit { path: self.path(id), name: self.name(node).to_owned(), is_dir: node.is_dir }
        });
        let mut hits: Vec<Hit> = hits.collect();
        // The index may know some of them already.
        let newer: Vec<Hit> = newer.into_iter().filter(|n| hits.iter().all(|h| h.path != n.path)).collect();
        let total = total + newer.len();
        if !newer.is_empty() {
            hits.splice(0..0, newer);
            hits.sort_by_key(|h| rank(&h.name.to_lowercase(), &query, words[0]));
            hits.truncate(limit);
        }
        (hits, total)
    }
}

/// The same search for a folder that is not in the index. `None` when `stop` said so.
pub fn search_disk(
    root: &Path,
    query: &str,
    limit: usize,
    group: Option<Group>,
    stop: impl Fn() -> bool,
) -> Option<(Vec<Hit>, usize)> {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let (mut todo, mut hits) = (vec![root.to_owned()], Vec::new());
    while let Some(dir) = todo.pop() {
        if stop() {
            return None;
        }
        for (name, is_dir) in read_names(&dir) {
            let lower = name.to_lowercase();
            let path = dir.join(&name);
            if is_dir {
                todo.push(path.clone());
            }
            if words.iter().all(|w| lower.contains(w)) && group.is_none_or(|g| g == Group::of(&lower, is_dir)) {
                hits.push(Hit { path, name, is_dir });
            }
        }
    }
    let total = hits.len();
    hits.sort_by_cached_key(|h| (rank(&h.name.to_lowercase(), &query, words.first().unwrap_or(&"")), h.name.len()));
    hits.truncate(limit);
    Some((hits, total))
}

/// Lower is better.
fn rank(name: &str, query: &str, first_word: &str) -> u8 {
    let stem = Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    if name == query || stem == query {
        0
    } else if name.starts_with(query) {
        1
    } else if name.contains(query) && starts_a_word(name, query) {
        2
    } else if starts_a_word(name, first_word) {
        3
    } else {
        4
    }
}

fn starts_a_word(name: &str, word: &str) -> bool {
    name.match_indices(word)
        .any(|(at, _)| name[..at].chars().next_back().is_none_or(|c| !c.is_alphanumeric()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn sample() -> (PathBuf, Index) {
        let root = std::env::temp_dir().join(format!("laci-index-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("Keuangan/2026")).unwrap();
        fs::create_dir_all(root.join("node_modules/laporan")).unwrap();
        for file in [
            "Keuangan/2026/Laporan Bulanan Mei.xlsx",
            "Keuangan/Laporan.pdf",
            "Keuangan/draftlaporan.docx",
            "Keuangan/ÉTÉ laporan.txt",
            "foto.jpg",
        ] {
            fs::write(root.join(file), b"x").unwrap();
        }
        let index = Index::build(&[root.clone(), root.join("Keuangan")], &AtomicBool::new(false)).unwrap();
        (root, index)
    }

    #[test]
    fn finds_ranks_and_rebuilds_paths() {
        let (root, index) = sample();
        let (hits, total) = index.search("laporan", &[], 10, None, None);
        let names: Vec<_> = hits.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(
            names,
            ["Laporan.pdf", "Laporan Bulanan Mei.xlsx", "ÉTÉ laporan.txt", "draftlaporan.docx"]
        );
        assert_eq!(total, 4, "nested root counted twice or node_modules not skipped");
        assert!(hits.iter().all(|h| h.path.is_file()));

        assert_eq!(index.search("mei LAPORAN", &[], 10, None, None).0[0].name, "Laporan Bulanan Mei.xlsx");
        assert_eq!(index.search("été", &[], 10, None, None).1, 1);
        assert_eq!(index.search("laporan", &[], 2, None, None).0.len(), 2);
        assert_eq!(index.search("   ", &[], 10, None, None), (Vec::new(), 0));
        assert_eq!(index.search("tidakada", &[], 10, None, None).1, 0);
        assert!(index.search("laporan", &[], 10, Some(Group::Pdf), None).0.iter().all(|h| h.name == "Laporan.pdf"));
        assert_eq!(index.search("laporan", &[], 10, Some(Group::Pdf), None).1, 1);

        let below = |folder: &Path| index.search("laporan", &[], 10, None, Some(folder)).1;
        assert_eq!([below(&root), below(&root.join("Keuangan/2026")), below(Path::new(r"C:\tidak-ada"))], [4, 1, 0]);
        let disk = search_disk(&root.join("Keuangan"), "laporan", 9, None, || false).unwrap();
        assert_eq!((disk.1, disk.0[0].name.as_str()), (4, "Laporan.pdf"));
        assert!(search_disk(&root, "laporan", 9, None, || true).is_none());
        assert!(index.knows(&root.join("Keuangan")) && !index.knows(&root.join("node_modules")));

        let new = root.join("laporan.txt");
        fs::write(&new, b"x").unwrap();
        let (hits, total) = index.search("laporan", &[new.clone(), root.join("foto.jpg")], 3, None, None);
        assert_eq!((hits.len(), total), (3, 5));
        assert_eq!(hits[0].path, new);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn stopping_gives_no_index() {
        assert!(Index::build(&[std::env::temp_dir()], &AtomicBool::new(true)).is_none());
    }

    /// Reads names only. Run with: cargo test --release -- --ignored --nocapture real_disk
    #[test]
    #[ignore]
    fn real_disk() {
        let roots = [PathBuf::from(std::env::var("USERPROFILE").unwrap()), PathBuf::from(r"D:\")];
        let start = Instant::now();
        let index = Index::build(&roots, &AtomicBool::new(false)).unwrap();
        println!(
            "{} nama, dibangun {:?}, {:.1} MB",
            index.len(),
            start.elapsed(),
            index.memory_bytes() as f64 / 1e6
        );
        for query in ["a", "laporan", "readme md", "zzzzqq"] {
            let start = Instant::now();
            let (hits, total) = index.search(query, &[], 200, None, None);
            println!("{query:?}: {total} cocok, {} tampil, {:?}", hits.len(), start.elapsed());
        }
    }
}
