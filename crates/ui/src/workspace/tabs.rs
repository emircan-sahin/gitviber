//! The center's tabs as a plain list: dedupe by key, one preview tab that a single click reuses
//! and a double click (or an edit) keeps, closed tabs to reopen where they were, and browser-like
//! stepping. Pure, so it's tested without a window.

use gpui_kit::SharedString;

/// Which tabs Close Others / to the Left / to the Right / All close, around one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabGroup {
    Others,
    Left,
    Right,
    All,
}

#[derive(Clone, Debug)]
pub struct TabEntry<T> {
    pub key: SharedString,
    /// Shown in italics; the next preview open replaces it.
    pub preview: bool,
    /// The tab whose page opened this one (a popup): closed while active, it hands back to it.
    pub opener: Option<SharedString>,
    pub item: T,
}

/// A closed tab: its key and where it was. Nothing of its view stays: reopening builds it
/// again from the key.
#[derive(Clone, Debug, PartialEq)]
pub struct ClosedTab {
    pub key: SharedString,
    pub index: usize,
}

/// Closed tabs kept for reopening, as browsers keep them.
const CLOSED_CAP: usize = 20;

#[derive(Clone, Debug)]
pub struct Tabs<T> {
    tabs: Vec<TabEntry<T>>,
    active: Option<SharedString>,
    closed: Vec<ClosedTab>,
}

impl<T> Default for Tabs<T> {
    fn default() -> Self {
        Self {
            tabs: Vec::new(),
            active: None,
            closed: Vec::new(),
        }
    }
}

/// What `open` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opened {
    /// The tab was open already and is active now.
    Existing,
    /// It took the preview tab's place, which went away.
    ReplacedPreview,
    Added,
}

impl<T> Tabs<T> {
    pub fn tabs(&self) -> &[TabEntry<T>] {
        &self.tabs
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn active_key(&self) -> Option<&SharedString> {
        self.active.as_ref()
    }

    pub fn active(&self) -> Option<&TabEntry<T>> {
        let key = self.active.as_ref()?;
        self.tabs.iter().find(|t| &t.key == key)
    }

    pub fn active_index(&self) -> Option<usize> {
        let key = self.active.as_ref()?;
        self.position(key)
    }

    pub fn position(&self, key: &str) -> Option<usize> {
        self.tabs.iter().position(|t| t.key.as_ref() == key)
    }

    pub fn get(&self, key: &str) -> Option<&TabEntry<T>> {
        self.tabs.iter().find(|t| t.key.as_ref() == key)
    }

    pub fn can_reopen(&self) -> bool {
        !self.closed.is_empty()
    }

    /// Opens `key` and makes it active. Open already: it stays where it is, kept when `preview` is
    /// false. Else a preview open takes the preview tab's place; `make` runs only for a new tab.
    pub fn open(&mut self, key: SharedString, preview: bool, make: impl FnOnce() -> T) -> Opened {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.key == key) {
            tab.preview = tab.preview && preview;
            self.active = Some(key);
            return Opened::Existing;
        }
        let entry = TabEntry {
            key: key.clone(),
            preview,
            opener: None,
            item: make(),
        };
        self.active = Some(key);
        match self.tabs.iter().position(|t| t.preview).filter(|_| preview) {
            Some(at) => {
                self.tabs[at] = entry;
                Opened::ReplacedPreview
            }
            None => {
                self.tabs.push(entry);
                Opened::Added
            }
        }
    }

    /// A new tab, active and at the end, with the preview tab left where it is: for a caller
    /// that looks at that one before `take_place`.
    pub fn open_keeping(&mut self, key: SharedString, preview: bool, make: impl FnOnce() -> T) {
        if self.position(&key).is_none() {
            self.tabs.push(TabEntry {
                key: key.clone(),
                preview,
                opener: None,
                item: make(),
            });
        }
        self.active = Some(key);
    }

    /// The tab under `new` moves to where the one under `old` is, which goes: what a preview
    /// open does to the preview before it.
    pub fn take_place(&mut self, new: &str, old: &str) {
        let (Some(from), Some(to)) = (self.position(new), self.position(old)) else {
            return;
        };
        if from != to {
            self.tabs.swap(from, to);
            self.tabs.remove(from);
        }
    }

    /// A popup's tab, kept and active, right after its opener `beside` and the popups that one
    /// opened before, as browsers place it; at the end when `beside` isn't open. Open already:
    /// it's made active where it is.
    pub fn open_beside(
        &mut self,
        key: SharedString,
        beside: SharedString,
        make: impl FnOnce() -> T,
    ) -> Opened {
        if self.position(&key).is_some() {
            return self.open(key, false, make);
        }
        let at = self.position(&beside).map_or(self.tabs.len(), |at| {
            let kin = self.tabs[at + 1..]
                .iter()
                .take_while(|t| t.opener.as_ref() == Some(&beside))
                .count();
            at + 1 + kin
        });
        self.tabs.insert(
            at,
            TabEntry {
                key: key.clone(),
                preview: false,
                opener: Some(beside),
                item: make(),
            },
        );
        self.active = Some(key);
        Opened::Added
    }

    /// A tab at the end, the active one left as it is: one opened in the background.
    pub fn add(&mut self, key: SharedString, make: impl FnOnce() -> T) {
        if self.position(&key).is_none() {
            self.tabs.push(TabEntry {
                key,
                preview: false,
                opener: None,
                item: make(),
            });
        }
    }

    pub fn activate(&mut self, key: &str) -> bool {
        let found = self.position(key).is_some();
        if found {
            self.active = Some(SharedString::from(key.to_string()));
        }
        found
    }

    /// Changes the item of the tab under `key`, when there is one.
    pub fn set(&mut self, key: &str, f: impl FnOnce(&mut T)) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.key.as_ref() == key) {
            f(&mut tab.item);
        }
    }

    /// Keeps a preview tab: a double click on it, or an edit in it.
    pub fn pin(&mut self, key: &str) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.key.as_ref() == key) {
            tab.preview = false;
        }
    }

    /// Closes `keys`, remembering where each was for Reopen Closed Tab (unless `remember` is
    /// false: a tab that can't come back as it was). The active one hands over to its opener
    /// (a popup's), else its right neighbour, else its left, never to a `hidden` tab: with only
    /// those left, none is active. Returns the closed tabs' items, for the caller to drop.
    pub fn close(
        &mut self,
        keys: &[SharedString],
        remember: bool,
        hidden: impl Fn(&T) -> bool,
    ) -> Vec<T> {
        let was_active = self.active_index();
        let mut opener = None;
        let mut closed_now = Vec::new();
        let mut removed = Vec::new();
        let mut slots: Vec<Option<TabEntry<T>>> = Vec::with_capacity(self.tabs.len());
        for (index, tab) in std::mem::take(&mut self.tabs).into_iter().enumerate() {
            if keys.contains(&tab.key) {
                if was_active == Some(index) {
                    opener = tab.opener.clone();
                }
                if remember {
                    closed_now.push(ClosedTab {
                        key: tab.key.clone(),
                        index,
                    });
                }
                removed.push(tab.item);
                slots.push(None);
            } else {
                slots.push(Some(tab));
            }
        }
        // The leftmost comes back first, so each returns to its own place.
        closed_now.reverse();
        self.closed.retain(|c| !keys.contains(&c.key));
        self.closed.extend(closed_now);
        let overflow = self.closed.len().saturating_sub(CLOSED_CAP);
        self.closed.drain(..overflow);
        if let Some(at) = was_active.filter(|i| slots[*i].is_none()) {
            let shown = |t: &&TabEntry<T>| !hidden(&t.item);
            let back =
                opener.and_then(|o| slots.iter().flatten().filter(shown).find(|t| t.key == o));
            let right = slots[at..].iter().flatten().find(shown);
            let left = slots[..at].iter().rev().flatten().find(shown);
            self.active = back.or(right).or(left).map(|t| t.key.clone());
        }
        self.tabs = slots.into_iter().flatten().collect();
        removed
    }

    /// Removes and returns the live entry under `key` without adding it to the reopen stack.
    /// Hands active focus over cleanly like `close`.
    pub fn take(&mut self, key: &str, hidden: impl Fn(&T) -> bool) -> Option<TabEntry<T>> {
        let index = self.position(key)?;
        let was_active = self.active_index() == Some(index);
        let entry = self.tabs.remove(index);
        if was_active {
            let shown = |t: &&TabEntry<T>| !hidden(&t.item);
            let back = entry
                .opener
                .as_ref()
                .and_then(|o| self.tabs.iter().filter(shown).find(|t| t.key == *o));
            let right = self.tabs[index..].iter().find(shown);
            let left = self.tabs[..index].iter().rev().find(shown);
            self.active = back.or(right).or(left).map(|t| t.key.clone());
        }
        Some(entry)
    }

    /// Appends a live `entry` (kept, not preview) and makes it active.
    pub fn push_entry(&mut self, mut entry: TabEntry<T>) {
        entry.preview = false;
        let key = entry.key.clone();
        if let Some(at) = self.position(&key) {
            self.tabs[at] = entry;
        } else {
            self.tabs.push(entry);
        }
        self.active = Some(key);
    }

    /// Inserts a live `entry` (kept, not preview) at `index` (clamped) and makes it active.
    pub fn insert_entry(&mut self, index: usize, mut entry: TabEntry<T>) {
        entry.preview = false;
        let key = entry.key.clone();
        if let Some(at) = self.position(&key) {
            self.tabs.remove(at);
            let dst = if at < index { index - 1 } else { index }.min(self.tabs.len());
            self.tabs.insert(dst, entry);
        } else {
            let dst = index.min(self.tabs.len());
            self.tabs.insert(dst, entry);
        }
        self.active = Some(key);
    }

    /// The tab under `key` goes under `new_key` in its place, its item from `make`, active if it
    /// was and as kept as it was; nothing is remembered for reopening. A tab open under `new_key`
    /// already takes it in instead (a preview only if both were). Returns the old item.
    pub fn replace(
        &mut self,
        key: &str,
        new_key: SharedString,
        make: impl FnOnce() -> T,
    ) -> Option<T> {
        let at = self.position(key)?;
        let was_active = self.active_index() == Some(at);
        let old = match self.position(&new_key) {
            Some(twin) => {
                let preview = self.tabs[at].preview;
                self.tabs[twin].preview &= preview;
                self.tabs.remove(at).item
            }
            None => {
                let entry = TabEntry {
                    key: new_key.clone(),
                    preview: self.tabs[at].preview,
                    opener: self.tabs[at].opener.clone(),
                    item: make(),
                };
                std::mem::replace(&mut self.tabs[at], entry).item
            }
        };
        if was_active {
            self.active = Some(new_key);
        }
        Some(old)
    }

    /// The last closed tab, taken off the list; None when there's none.
    pub fn take_reopen(&mut self) -> Option<ClosedTab> {
        self.closed.pop()
    }

    /// Records a closed tab on the reopen stack (e.g. one closed from a secondary split).
    pub fn push_closed(&mut self, key: SharedString, index: usize) {
        self.closed.retain(|c| c.key != key);
        self.closed.push(ClosedTab { key, index });
        let overflow = self.closed.len().saturating_sub(CLOSED_CAP);
        self.closed.drain(..overflow);
    }

    /// Puts a reopened tab back at `index` (as far as the list reaches), kept and active.
    pub fn insert(&mut self, index: usize, key: SharedString, item: T) {
        if self.position(&key).is_none() {
            let at = index.min(self.tabs.len());
            self.tabs.insert(
                at,
                TabEntry {
                    key: key.clone(),
                    preview: false,
                    opener: None,
                    item,
                },
            );
        }
        self.active = Some(key);
    }

    /// The keys `which` names around the tab at `index`.
    pub fn group(&self, index: usize, which: TabGroup) -> Vec<SharedString> {
        self.group_matching(index, which, |_| true)
    }

    /// The keys `which` names around `index`, keeping only entries that pass `include`.
    pub fn group_matching(
        &self,
        index: usize,
        which: TabGroup,
        include: impl Fn(&T) -> bool,
    ) -> Vec<SharedString> {
        self.tabs
            .iter()
            .enumerate()
            .filter(|(j, t)| {
                include(&t.item)
                    && match which {
                        TabGroup::Others => *j != index,
                        TabGroup::Left => *j < index,
                        TabGroup::Right => *j > index,
                        TabGroup::All => true,
                    }
            })
            .map(|(_, t)| t.key.clone())
            .collect()
    }

    /// Next or previous tab, wrapping, as in browsers.
    pub fn step(&mut self, dir: isize) {
        let n = self.tabs.len() as isize;
        if n < 2 {
            return;
        }
        let at = self.active_index().unwrap_or(0) as isize;
        let next = (at + dir).rem_euclid(n) as usize;
        self.active = Some(self.tabs[next].key.clone());
    }

    /// Go to Tab 1–8 (⌃1–⌃8, the classic keys' ⌘1–⌘8); out of range does nothing.
    pub fn go_to(&mut self, index: usize) {
        if let Some(tab) = self.tabs.get(index) {
            self.active = Some(tab.key.clone());
        }
    }

    pub fn go_to_last(&mut self) {
        if let Some(tab) = self.tabs.last() {
            self.active = Some(tab.key.clone());
        }
    }

    /// Moves the tab at `from` to `to`, the others shifting.
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from < self.tabs.len() && to < self.tabs.len() && from != to {
            let tab = self.tabs.remove(from);
            self.tabs.insert(to, tab);
        }
    }

    /// The active tab one place left (-1) or right (1).
    pub fn move_active(&mut self, dir: isize) {
        self.move_active_visible(dir, |_| false);
    }

    /// Moves the active tab past any hidden tabs to the previous (-1) or next (1) visible slot.
    /// Returns true if it moved.
    pub fn move_active_visible(&mut self, dir: isize, hidden: impl Fn(&T) -> bool) -> bool {
        let Some(at) = self.active_index() else {
            return false;
        };
        if hidden(&self.tabs[at].item) {
            return false;
        }
        let target = if dir < 0 {
            (0..at).rev().find(|&i| !hidden(&self.tabs[i].item))
        } else if dir > 0 {
            ((at + 1)..self.tabs.len()).find(|&i| !hidden(&self.tabs[i].item))
        } else {
            None
        };
        let Some(to) = target else {
            return false;
        };
        self.move_tab(at, to);
        true
    }

    pub fn items(&self) -> impl Iterator<Item = &T> {
        self.tabs.iter().map(|t| &t.item)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys<T>(tabs: &Tabs<T>) -> Vec<String> {
        tabs.tabs()
            .iter()
            .map(|t| format!("{}{}", t.key, if t.preview { "*" } else { "" }))
            .collect()
    }

    fn k(s: &str) -> SharedString {
        SharedString::from(s.to_string())
    }

    fn none_hidden(_: &u32) -> bool {
        false
    }

    fn open_all(tabs: &mut Tabs<u32>, keys: &[&str]) {
        for (i, key) in keys.iter().enumerate() {
            tabs.open(k(key), false, || i as u32);
        }
    }

    #[test]
    fn a_popup_opens_after_its_opener_and_the_popups_it_opened_before() {
        let mut tabs: Tabs<u32> = Tabs::default();
        open_all(&mut tabs, &["a", "b", "c"]);
        assert_eq!(tabs.open_beside(k("p1"), k("a"), || 9), Opened::Added);
        assert_eq!(keys(&tabs), ["a", "p1", "b", "c"]);
        assert_eq!(tabs.active_key().unwrap(), "p1");
        tabs.open_beside(k("p2"), k("a"), || 9);
        assert_eq!(keys(&tabs), ["a", "p1", "p2", "b", "c"]);
        // Open already: shown where it is.
        tabs.activate("c");
        assert_eq!(
            tabs.open_beside(k("p1"), k("a"), || unreachable!()),
            Opened::Existing
        );
        assert_eq!(keys(&tabs), ["a", "p1", "p2", "b", "c"]);
        assert_eq!(tabs.active_key().unwrap(), "p1");
    }

    #[test]
    fn another_openers_popup_beside_it_isnt_kin() {
        let mut tabs: Tabs<u32> = Tabs::default();
        open_all(&mut tabs, &["a", "b"]);
        tabs.open_beside(k("q1"), k("b"), || 9);
        tabs.move_tab(2, 1);
        assert_eq!(keys(&tabs), ["a", "q1", "b"]);
        tabs.open_beside(k("p1"), k("a"), || 9);
        assert_eq!(keys(&tabs), ["a", "p1", "q1", "b"]);
    }

    #[test]
    fn a_popup_whose_opener_is_gone_goes_to_the_end() {
        let mut tabs: Tabs<u32> = Tabs::default();
        open_all(&mut tabs, &["a"]);
        tabs.open_beside(k("p"), k("zzz"), || 9);
        assert_eq!(keys(&tabs), ["a", "p"]);
    }

    #[test]
    fn a_closed_popup_hands_back_to_its_opener_while_that_is_open() {
        let mut tabs: Tabs<u32> = Tabs::default();
        open_all(&mut tabs, &["a", "b"]);
        tabs.open_beside(k("p"), k("a"), || 9);
        tabs.close(&[k("p")], true, none_hidden);
        assert_eq!(tabs.active_key().unwrap(), "a", "not its right neighbour b");

        // Its opener closed first: the usual neighbour.
        tabs.open_beside(k("p"), k("a"), || 9);
        tabs.close(&[k("a")], true, none_hidden);
        assert_eq!(tabs.active_key().unwrap(), "p", "still open");
        tabs.close(&[k("p")], true, none_hidden);
        assert_eq!(tabs.active_key().unwrap(), "b");

        // Not active when it closed: what is stays.
        tabs.open(k("a"), false, || 0);
        tabs.open_beside(k("p"), k("a"), || 9);
        tabs.activate("b");
        tabs.close(&[k("p")], true, none_hidden);
        assert_eq!(tabs.active_key().unwrap(), "b");

        // Not a popup: its neighbour, not anyone's opener.
        tabs.close(&[k("b")], true, none_hidden);
        assert_eq!(tabs.active_key().unwrap(), "a");

        // Closed with its opener in one go: the usual neighbour.
        open_all(&mut tabs, &["c"]);
        tabs.open_beside(k("p"), k("a"), || 9);
        tabs.close(&[k("a"), k("p")], true, none_hidden);
        assert_eq!(tabs.active_key().unwrap(), "c");
    }

    #[test]
    fn closing_never_hands_over_to_a_hidden_tab() {
        let hidden = |item: &u32| *item == 99;
        let mut tabs: Tabs<u32> = Tabs::default();
        open_all(&mut tabs, &["a", "b"]);
        tabs.add(k("h"), || 99);
        // Its right neighbour is hidden: the left one.
        tabs.close(&[k("b")], true, hidden);
        assert_eq!(tabs.active_key().unwrap(), "a");
        // Past a hidden one to the next shown.
        tabs.open(k("c"), false, || 3);
        tabs.activate("a");
        tabs.close(&[k("a")], true, hidden);
        assert_eq!(tabs.active_key().unwrap(), "c");
        // Only hidden ones left: none active, so the center shows its empty state.
        tabs.close(&[k("c")], true, hidden);
        assert_eq!(keys(&tabs), ["h"]);
        assert!(tabs.active_key().is_none());
        // A hidden opener isn't handed back to either.
        open_all(&mut tabs, &["d"]);
        tabs.open_beside(k("p"), k("h"), || 9);
        tabs.close(&[k("p")], true, hidden);
        assert_eq!(tabs.active_key().unwrap(), "d");
    }

    #[test]
    fn open_dedupes_and_reuses_the_preview() {
        let mut tabs: Tabs<u32> = Tabs::default();
        assert_eq!(tabs.open(k("a"), true, || 1), Opened::Added);
        assert_eq!(tabs.open(k("b"), true, || 2), Opened::ReplacedPreview);
        assert_eq!(keys(&tabs), ["b*"]);
        assert_eq!(
            tabs.open(k("b"), false, || unreachable!()),
            Opened::Existing
        );
        assert_eq!(keys(&tabs), ["b"]);
        tabs.open(k("c"), true, || 3);
        tabs.open(k("d"), false, || 4);
        assert_eq!(keys(&tabs), ["b", "c*", "d"]);
        assert_eq!(tabs.active_key().unwrap(), "d");
        // A preview open of a kept tab doesn't make it a preview again.
        tabs.open(k("b"), true, || unreachable!());
        assert_eq!(keys(&tabs), ["b", "c*", "d"]);
        tabs.pin("c");
        tabs.open(k("e"), true, || 5);
        assert_eq!(keys(&tabs), ["b", "c", "d", "e*"]);
    }

    #[test]
    fn closing_hands_over_right_then_left() {
        let mut tabs: Tabs<u32> = Tabs::default();
        for (i, key) in ["a", "b", "c"].iter().enumerate() {
            tabs.open(k(key), false, || i as u32);
        }
        tabs.activate("b");
        let gone = tabs.close(&[k("b")], true, none_hidden);
        assert_eq!(gone, [1]);
        assert_eq!(tabs.active_key().unwrap(), "c");
        tabs.close(&[k("c")], true, none_hidden);
        assert_eq!(tabs.active_key().unwrap(), "a");
        tabs.close(&[k("a")], false, none_hidden);
        assert!(tabs.is_empty());
        assert!(tabs.active_key().is_none());
        assert_eq!(tabs.take_reopen().unwrap().key, "c");
    }

    #[test]
    fn reopen_puts_tabs_back_in_place_leftmost_first() {
        let mut tabs: Tabs<u32> = Tabs::default();
        for (i, key) in ["a", "b", "c", "d"].iter().enumerate() {
            tabs.open(k(key), false, || i as u32);
        }
        tabs.close(&[k("b"), k("d")], true, none_hidden);
        assert_eq!(keys(&tabs), ["a", "c"]);
        let first = tabs.take_reopen().unwrap();
        assert_eq!((first.key.as_ref(), first.index), ("b", 1));
        tabs.insert(first.index, first.key, 1);
        let second = tabs.take_reopen().unwrap();
        tabs.insert(second.index, second.key, 3);
        assert_eq!(keys(&tabs), ["a", "b", "c", "d"]);
        assert_eq!(tabs.active_key().unwrap(), "d");
        assert!(!tabs.can_reopen());
    }

    #[test]
    fn replace_keeps_the_place_and_a_twin_takes_it_in() {
        let mut tabs: Tabs<u32> = Tabs::default();
        tabs.open(k("a"), false, || 1);
        tabs.open(k("b"), true, || 2);
        tabs.open(k("c"), false, || 3);
        tabs.activate("b");
        assert_eq!(tabs.replace("b", k("b2"), || 20), Some(2));
        assert_eq!(keys(&tabs), ["a", "b2*", "c"]);
        assert_eq!(tabs.active_key().unwrap(), "b2");
        // Onto an open tab: one tab, kept, active.
        assert_eq!(tabs.replace("b2", k("c"), || unreachable!()), Some(20));
        assert_eq!(keys(&tabs), ["a", "c"]);
        assert_eq!(tabs.active_key().unwrap(), "c");
        assert_eq!(tabs.replace("zz", k("y"), || 0), None);
        assert!(!tabs.can_reopen());
    }

    #[test]
    fn groups_steps_and_moves() {
        let mut tabs: Tabs<()> = Tabs::default();
        for key in ["a", "b", "c", "d"] {
            tabs.open(k(key), false, || ());
        }
        assert_eq!(tabs.group(1, TabGroup::Others), [k("a"), k("c"), k("d")]);
        assert_eq!(tabs.group(1, TabGroup::Left), [k("a")]);
        assert_eq!(tabs.group(1, TabGroup::Right), [k("c"), k("d")]);
        tabs.step(1);
        assert_eq!(tabs.active_key().unwrap(), "a");
        tabs.step(-1);
        assert_eq!(tabs.active_key().unwrap(), "d");
        tabs.go_to(1);
        tabs.move_active(1);
        assert_eq!(keys(&tabs), ["a", "c", "b", "d"]);
        tabs.go_to(9);
        assert_eq!(tabs.active_key().unwrap(), "b");
        tabs.go_to_last();
        assert_eq!(tabs.active_key().unwrap(), "d");
    }

    #[test]
    fn move_active_visible_jumps_over_hidden_tabs_and_group_matching_excludes_them() {
        let hidden = |v: &u32| *v == 99;
        let mut tabs: Tabs<u32> = Tabs::default();
        tabs.open(k("a"), false, || 1);
        tabs.open(k("h1"), false, || 99);
        tabs.open(k("h2"), false, || 99);
        tabs.open(k("b"), false, || 2);
        tabs.open(k("h3"), false, || 99);
        tabs.activate("a");

        assert_eq!(
            tabs.group_matching(0, TabGroup::Right, |v| !hidden(v)),
            [k("b")]
        );
        assert_eq!(
            tabs.group_matching(0, TabGroup::Others, |v| !hidden(v)),
            [k("b")]
        );
        assert!(
            tabs.group_matching(0, TabGroup::Left, |v| !hidden(v))
                .is_empty()
        );

        // Moving left at the first visible tab is a no-op.
        assert!(!tabs.move_active_visible(-1, hidden));
        // Moving right jumps over h1 and h2 past b.
        assert!(tabs.move_active_visible(1, hidden));
        let visible = |t: &Tabs<u32>| -> Vec<String> {
            t.tabs()
                .iter()
                .filter(|e| !hidden(&e.item))
                .map(|e| e.key.to_string())
                .collect()
        };
        assert_eq!(visible(&tabs), ["b", "a"]);
        // Moving right again is a no-op even though h3 sits to the right.
        assert!(!tabs.move_active_visible(1, hidden));
        // Moving left swaps back with b.
        assert!(tabs.move_active_visible(-1, hidden));
        assert_eq!(visible(&tabs), ["a", "b"]);
    }
}
