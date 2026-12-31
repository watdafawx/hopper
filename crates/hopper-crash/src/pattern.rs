//! The rules' regexes, let go of while no crash is being read.
//!
//! A compiled regex keeps its program and the scratch space of every thread
//! that searched with it: the hundred or so of the crash rules hold about
//! 30 MB for as long as the app runs, for a few seconds of work. These are
//! compiled on first use, and [`unload_unused`] drops them once a while went
//! by without any; the next crash compiles the ones it needs.

use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

type Slot = Arc<RwLock<Option<regex::Regex>>>;

static ALL: Mutex<Vec<Slot>> = Mutex::new(Vec::new());
/// Whether any was searched with since the last [`unload_unused`].
static USED: AtomicBool = AtomicBool::new(false);

/// A pattern known at build time, with the parts of [`regex::Regex`] the
/// rules use.
pub struct Regex {
    pattern: &'static str,
    kept: Slot,
}

/// `pattern`, compiled when it is first used.
pub fn re(pattern: &'static str) -> Regex {
    let kept = Slot::default();
    ALL.lock().unwrap_or_else(|e| e.into_inner()).push(kept.clone());
    Regex { pattern, kept }
}

impl Regex {
    fn with<T>(&self, search: impl FnOnce(&regex::Regex) -> T) -> T {
        USED.store(true, Ordering::Relaxed);
        if let Some(r) = &*self.kept.read().unwrap_or_else(|e| e.into_inner()) {
            return search(r);
        }
        let r = regex::Regex::new(self.pattern).expect("static regex");
        let found = search(&r);
        *self.kept.write().unwrap_or_else(|e| e.into_inner()) = Some(r);
        found
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.with(|r| r.is_match(text))
    }

    pub fn find<'h>(&self, text: &'h str) -> Option<regex::Match<'h>> {
        self.with(|r| r.find(text))
    }

    pub fn captures<'h>(&self, text: &'h str) -> Option<regex::Captures<'h>> {
        self.with(|r| r.captures(text))
    }

    pub fn captures_iter<'h>(&self, text: &'h str) -> std::vec::IntoIter<regex::Captures<'h>> {
        self.with(|r| r.captures_iter(text).collect::<Vec<_>>()).into_iter()
    }

    pub fn find_iter<'h>(&self, text: &'h str) -> std::vec::IntoIter<regex::Match<'h>> {
        self.with(|r| r.find_iter(text).collect::<Vec<_>>()).into_iter()
    }

    pub fn replace_all<'h>(&self, text: &'h str, with: impl regex::Replacer) -> Cow<'h, str> {
        self.with(|r| r.replace_all(text, with))
    }
}

/// Drops every compiled pattern, unless one was used since the last call.
/// Whether any was dropped.
pub fn unload_unused() -> bool {
    !USED.swap(false, Ordering::Relaxed) && drop_all()
}

fn drop_all() -> bool {
    let mut dropped = false;
    for slot in ALL.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        // One being searched with right now stays.
        if let Ok(mut kept) = slot.try_write() {
            dropped |= kept.take().is_some();
        }
    }
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_pattern_compiles_again() {
        let r = re(r"(\w+)-(\d+)");
        assert_eq!(&r.captures("mod-12").unwrap()[2], "12");
        assert!(drop_all());
        assert!(r.kept.read().unwrap().is_none());
        assert_eq!(r.captures_iter("a-1 b-2").count(), 2);
        assert!(r.kept.read().unwrap().is_some());
    }
}
