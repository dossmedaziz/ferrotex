//! Watches the open project folder and reports changes made by other programs.

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use notify_debouncer_full::notify::event::ModifyKind;
use notify_debouncer_full::notify::{EventKind, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{
    DebounceEventResult, DebouncedEvent, Debouncer, RecommendedCache, new_debouncer,
};

use crate::error::{AppError, Result};
use crate::files::TEMP_PREFIX;
use crate::paths::ProjectRoot;

const DEBOUNCE: Duration = Duration::from_millis(300);

/// Watching stops when this is dropped.
pub struct ProjectWatcher {
    _debouncer: Debouncer<RecommendedWatcher, RecommendedCache>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Change {
    /// Files or folders were added, removed or renamed, so the tree must be listed again.
    pub structure: bool,
    /// Events were lost, so anything may have changed.
    pub everything: bool,
    /// Relative paths that were touched.
    pub paths: BTreeSet<String>,
    /// Set when watching itself ran into a problem.
    pub error: Option<String>,
}

impl ProjectWatcher {
    pub fn start(root: &ProjectRoot, on_change: impl Fn(Change) + Send + 'static) -> Result<Self> {
        let base = root.path().to_path_buf();
        let mut debouncer = new_debouncer(DEBOUNCE, None, move |result: DebounceEventResult| {
            let change = match result {
                Ok(events) => summarise(&base, &events),
                Err(errors) => Some(Change {
                    everything: true,
                    structure: true,
                    error: errors.first().map(ToString::to_string),
                    ..Change::default()
                }),
            };
            if let Some(change) = change {
                on_change(change);
            }
        })
        .map_err(|e| AppError::Watch(e.to_string()))?;
        debouncer
            .watch(root.path(), RecursiveMode::Recursive)
            .map_err(|e| AppError::Watch(e.to_string()))?;
        Ok(Self {
            _debouncer: debouncer,
        })
    }
}

fn summarise(base: &Path, events: &[DebouncedEvent]) -> Option<Change> {
    let mut change = Change::default();
    for event in events {
        if event.need_rescan() {
            change.everything = true;
            change.structure = true;
            continue;
        }
        // Reading a file also produces events. Reacting to those would never end.
        if event.kind.is_access() {
            continue;
        }
        let mut relevant = false;
        for path in &event.paths {
            let Ok(relative) = path.strip_prefix(base) else {
                continue;
            };
            let ignored = relative.components().any(|part| {
                let name = part.as_os_str().to_string_lossy();
                name == ".git" || name.starts_with(TEMP_PREFIX)
            });
            // A rename from a temporary file still matters for its destination.
            if !ignored {
                relevant = true;
                change.paths.insert(relative.to_string_lossy().into_owned());
            }
        }
        let structural = matches!(
            event.kind,
            EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
        );
        change.structure |= relevant && structural;
    }
    (change.structure || !change.paths.is_empty()).then_some(change)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::mpsc;

    #[test]
    fn reports_outside_changes_but_not_reads() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("main.tex"), "a").unwrap();
        let root = ProjectRoot::open(tmp.path()).unwrap();
        let (sender, changes) = mpsc::channel();
        let _watcher = ProjectWatcher::start(&root, move |c| drop(sender.send(c))).unwrap();

        fs::read(tmp.path().join("main.tex")).unwrap();
        fs::write(tmp.path().join(format!("{TEMP_PREFIX}x")), "t").unwrap();
        assert!(changes.recv_timeout(Duration::from_millis(900)).is_err());

        fs::write(tmp.path().join("main.tex"), "b").unwrap();
        let change = changes.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(change.paths.contains("main.tex"));

        fs::create_dir(tmp.path().join("sub")).unwrap();
        let change = changes.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(change.structure);

        fs::write(tmp.path().join("sub/new.tex"), "n").unwrap();
        let change = changes.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            change.paths.contains("sub/new.tex"),
            "new folders are watched"
        );
    }
}
