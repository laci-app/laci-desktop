//! Notices files that appear or disappear, so the list and the search stay right
//! without pressing refresh.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use notify::event::ModifyKind;
use notify::{Event, EventKind, RecursiveMode, Watcher};

use crate::index::{Index, is_skipped};

/// So many new files make every search slower, so then all names are read again.
const MAX_RECENT: usize = 20_000;
const REBUILD_AFTER: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub struct Names {
    pub index: Option<Index>,
    /// Made or renamed since the index was built.
    pub recent: HashSet<PathBuf>,
}

#[derive(Default)]
struct Inbox {
    new: Vec<PathBuf>,
    /// Something in the open folder changed, or a file anywhere is gone.
    refresh: bool,
    /// Windows could not keep up, so events are missing.
    lost: bool,
}

/// Reads all names, then keeps them up to date. `ready` runs when the index is new,
/// `changed` when the list on screen may be out of date.
pub fn start(
    roots: Vec<PathBuf>,
    open: Arc<Mutex<PathBuf>>,
    names: Arc<RwLock<Names>>,
    ready: impl Fn() + Send + Sync + 'static,
    changed: impl Fn() + Send + 'static,
) {
    thread::spawn(move || {
        let events: Arc<Mutex<Inbox>> = Arc::default();
        let inbox = events.clone();
        let watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
            let Ok(event) = event else { return };
            let open = open.lock().unwrap().clone();
            let mut inbox = inbox.lock().unwrap();
            inbox.lost |= event.need_rescan();
            let renamed = matches!(event.kind, EventKind::Modify(ModifyKind::Name(_)));
            let is_new = renamed || event.kind.is_create();
            for path in event.paths {
                // The open folder counts even where search does not look.
                inbox.refresh |= path == open || path.parent() == Some(&open);
                if !in_skipped(&path) {
                    inbox.refresh |= renamed || event.kind.is_remove();
                    if is_new && inbox.new.len() <= MAX_RECENT {
                        inbox.new.push(path);
                    }
                }
            }
        });
        // Without a watcher the app still works, only F5 is needed.
        let mut watcher = watcher.ok();
        for root in &roots {
            if let Some(watcher) = &mut watcher {
                let _ = watcher.watch(root, RecursiveMode::Recursive);
            }
        }

        let never = AtomicBool::new(false);
        let build = || {
            let index = Index::build(&roots, &never);
            let mut names = names.write().unwrap();
            names.recent.clear();
            names.index = index;
            drop(names);
            ready();
        };
        // Reading all names can take a while on a slow disk. The open folder must not
        // wait for that, so it runs beside this loop.
        thread::scope(|scope| {
            let mut building = Some(scope.spawn(build));
            let mut built = Instant::now();
            let mut lost = false;
            loop {
                thread::sleep(Duration::from_millis(400));
                let done = building.as_ref().is_none_or(|b| b.is_finished());
                let (new, refresh, missed) = {
                    let mut inbox = events.lock().unwrap();
                    // A finished build clears the recent names, so new ones wait for it.
                    let new = if done { std::mem::take(&mut inbox.new) } else { Vec::new() };
                    (new, std::mem::take(&mut inbox.refresh), std::mem::take(&mut inbox.lost))
                };
                lost |= missed;
                if !new.is_empty() {
                    names.write().unwrap().recent.extend(new);
                }
                if refresh || missed {
                    changed();
                }
                if !done {
                    continue;
                }
                if building.take().is_some() {
                    built = Instant::now();
                }
                let recent = names.read().unwrap().recent.len();
                if recent > MAX_RECENT || ((lost || recent > 0) && built.elapsed() > REBUILD_AFTER) {
                    lost = false;
                    building = Some(scope.spawn(build));
                }
            }
        });
    });
}

fn in_skipped(path: &Path) -> bool {
    path.parent()
        .is_some_and(|p| p.components().any(|c| is_skipped(&c.as_os_str().to_string_lossy())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;

    #[test]
    fn new_files_are_found() {
        // Under the project, because the temporary folder is inside AppData, which is skipped.
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("uji-pantau-{}", std::process::id()));
        fs::create_dir_all(root.join("dalam")).unwrap();
        let names: Arc<RwLock<Names>> = Arc::default();
        let (ready, is_ready) = mpsc::channel();
        let (changed, has_changed) = mpsc::channel();
        let hidden = root.join("AppData");
        fs::create_dir(&hidden).unwrap();
        let open = Arc::new(Mutex::new(hidden.clone()));
        start(vec![root.clone()], open, names.clone(), move || ready.send(()).unwrap(), move || {
            let _ = changed.send(());
        });
        let wait = Duration::from_secs(10);
        is_ready.recv_timeout(wait).unwrap();
        fs::write(hidden.join("undangan rahasia.txt"), "x").unwrap();
        has_changed.recv_timeout(wait).expect("the open folder counts even if search skips it");
        fs::write(root.join("dalam/Undangan rapat.txt"), "x").unwrap();
        for _ in 0..100 {
            if !names.read().unwrap().recent.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let names = names.read().unwrap();
        let (hits, _) = names.index.as_ref().unwrap().search("undangan", &names.recent, 9, None, None);
        assert_eq!(hits.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }
}
