//! The open views and the memory policy over them, apart from AppKit so it can be tested. Each
//! live view is a WebContent process (about 20 MB for a plain page, 150 MB and up for a dev app):
//! a few hidden ones stay alive to come back at once, and the rest park. A parked view is closed,
//! its address and a picture of it kept, and loads again when its tab shows.

/// How many hidden views stay alive until settings say (browserLiveHidden).
const LIVE_HIDDEN: usize = 2;
/// How many agents' tabs draw out of sight at once until settings say (browserAgentDrawn), each
/// in a panel at full rate: past it, the least recently used sleeps.
const AWAKE_DRAWN: usize = 12;

pub struct Registry<V> {
    views: Vec<Entry<V>>,
    live_hidden: usize,
    awake_drawn: usize,
    /// Every hide gets the next number: a park timer set by one tells a later one apart.
    hides: u64,
    /// Every use of an awake view gets the next number, to tell which went longest unused.
    uses: u64,
}

struct Entry<V> {
    id: String,
    root: String,
    state: State<V>,
    /// The page as it last showed, taken as it went out of sight: what it parks with.
    picture: Option<String>,
    /// In use by the agents of the pane that opened it: out of its tab's sight, it's Offscreen.
    awake: bool,
    /// Shown, with something of the app page's over it for now (a menu, the maximized terminal).
    covered: bool,
    /// The use (`touch`) it last had.
    used: u64,
}

enum State<V> {
    /// Placed in its tab, or about to be.
    Shown(V),
    /// Out of sight since the hide numbered so.
    Hidden(V, u64),
    /// Out of its tab's sight but drawn, in a panel of its own off every screen, while it's
    /// awake: it neither parks nor counts toward the cap.
    Offscreen(V),
    Parked(Parked),
}

/// What the view's host does as the registry moves it.
#[derive(Debug, PartialEq)]
pub enum Step {
    Stay,
    /// Drawn in its panel, off every screen.
    Offscreen,
    /// Hidden under what covers it, still its tab's.
    Cover,
    /// Out of sight since the hide numbered so: its park timer starts, and the hidden past the
    /// cap park.
    Hide(u64, Vec<(String, u64)>),
}

/// A parked view: where it was, and how it looked.
#[derive(Debug, PartialEq)]
pub struct Parked {
    pub url: String,
    /// A JPEG data URL, when WebKit gave one.
    pub snapshot: Option<String>,
}

impl<V> Entry<V> {
    fn view(&self) -> Option<&V> {
        match &self.state {
            State::Shown(v) | State::Hidden(v, _) | State::Offscreen(v) => Some(v),
            State::Parked(_) => None,
        }
    }

    /// The state, as `f` makes it from the one it had.
    fn restate(&mut self, f: impl FnOnce(State<V>) -> State<V>) {
        let was = std::mem::replace(&mut self.state, State::Parked(placeholder()));
        self.state = f(was);
    }

    fn into_view(self) -> Option<V> {
        match self.state {
            State::Shown(v) | State::Hidden(v, _) | State::Offscreen(v) => Some(v),
            State::Parked(_) => None,
        }
    }
}

impl<V> Default for Registry<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> Registry<V> {
    pub const fn new() -> Self {
        Self {
            views: Vec::new(),
            live_hidden: LIVE_HIDDEN,
            awake_drawn: AWAKE_DRAWN,
            hides: 0,
            uses: 0,
        }
    }

    fn entry(&mut self, id: &str) -> Option<&mut Entry<V>> {
        self.views.iter_mut().find(|e| e.id == id)
    }

    /// The worktree a view, live or parked, was made for.
    pub fn root_of(&self, id: &str) -> Option<&str> {
        self.views
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.root.as_str())
    }

    /// A live view; a parked one has none.
    pub fn get(&self, id: &str) -> Option<&V> {
        self.views.iter().find(|e| e.id == id)?.view()
    }

    /// A new view, shown, or Offscreen when it's an agent's awake; one parked under the same id
    /// makes way.
    pub fn insert(&mut self, id: &str, root: &str, view: V, awake: bool) {
        self.views.retain(|e| e.id != id);
        self.views.push(Entry {
            id: id.into(),
            root: root.into(),
            state: if awake {
                State::Offscreen(view)
            } else {
                State::Shown(view)
            },
            picture: None,
            awake,
            covered: false,
            used: 0,
        });
        self.touch(id);
    }

    /// Takes a parked view out, for its tab to load again.
    pub fn unpark(&mut self, id: &str) -> Option<Parked> {
        let at = self.views.iter().position(|e| e.id == id)?;
        if !matches!(self.views[at].state, State::Parked(_)) {
            return None;
        }
        match self.views.remove(at).state {
            State::Parked(p) => Some(p),
            _ => None,
        }
    }

    /// Closed, parked or not; the view when it was live.
    pub fn remove(&mut self, id: &str) -> Option<V> {
        let at = self.views.iter().position(|e| e.id == id)?;
        self.views.remove(at).into_view()
    }

    /// Every view of a worktree, out of the registry.
    pub fn remove_root(&mut self, root: &str) -> Vec<V> {
        let (gone, kept): (Vec<_>, _) = std::mem::take(&mut self.views)
            .into_iter()
            .partition(|e| e.root == root);
        self.views = kept;
        gone.into_iter().filter_map(Entry::into_view).collect()
    }

    pub fn take_all(&mut self) -> Vec<V> {
        std::mem::take(&mut self.views)
            .into_iter()
            .filter_map(Entry::into_view)
            .collect()
    }

    pub fn live(&self) -> Vec<&V> {
        self.views.iter().filter_map(Entry::view).collect()
    }

    /// The live views of the worktree that holds `dir`.
    pub fn within(&self, dir: &str) -> Vec<&V> {
        let inside = |root: &str| dir == root || dir.starts_with(&format!("{root}/"));
        self.views
            .iter()
            .filter(|e| inside(&e.root))
            .filter_map(Entry::view)
            .collect()
    }

    pub fn show(&mut self, id: &str) {
        if let Some(e) = self.entry(id) {
            e.covered = false;
            e.restate(|s| match s {
                State::Hidden(v, _) | State::Offscreen(v) => State::Shown(v),
                s => s,
            });
        }
    }

    /// Something of the app page's over a shown view: an awake one is drawn off-screen meanwhile,
    /// as hidden WebKit stops its frames; any other hides.
    pub fn cover(&mut self, id: &str) -> Step {
        match self.entry(id) {
            Some(e) if matches!(e.state, State::Shown(_)) => {
                e.covered = true;
                if e.awake {
                    Step::Offscreen
                } else {
                    Step::Cover
                }
            }
            _ => Step::Stay,
        }
    }

    /// In use by its pane's agents: out of sight or covered, it's drawn off-screen from now on.
    /// None when it was awake already, or isn't live.
    pub fn wake(&mut self, id: &str) -> Option<Step> {
        let e = self.entry(id).filter(|e| e.view().is_some() && !e.awake)?;
        e.awake = true;
        let mut step = if e.covered {
            Step::Offscreen
        } else {
            Step::Stay
        };
        e.restate(|s| match s {
            State::Hidden(v, _) | State::Offscreen(v) => {
                step = Step::Offscreen;
                State::Offscreen(v)
            }
            s => s,
        });
        Some(step)
    }

    /// No longer in use by its agents: out of sight it hides as any other, covered it hides
    /// under the cover. None when it wasn't awake.
    pub fn sleep(&mut self, id: &str) -> Option<Step> {
        let e = self.entry(id).filter(|e| e.awake)?;
        e.awake = false;
        if matches!(e.state, State::Offscreen(_)) {
            return self.hide(id).map(|(since, over)| Step::Hide(since, over));
        }
        Some(if e.covered { Step::Cover } else { Step::Stay })
    }

    /// Out of sight: the hide's number, for its park timer, and the hidden views past the cap
    /// (the longest hidden first) with theirs. None for a view that isn't live, or one awake,
    /// which goes Offscreen instead.
    pub fn hide(&mut self, id: &str) -> Option<(u64, Vec<(String, u64)>)> {
        self.hides += 1;
        let since = self.hides;
        let e = self.entry(id)?;
        e.view()?;
        e.covered = false;
        let awake = e.awake;
        e.restate(|s| match s {
            State::Shown(v) | State::Hidden(v, _) | State::Offscreen(v) => {
                if awake {
                    State::Offscreen(v)
                } else {
                    State::Hidden(v, since)
                }
            }
            s => s,
        });
        (!awake).then(|| (since, self.over_cap()))
    }

    /// Drawn in its panel for its agents: out of sight, or under a cover.
    pub fn offscreen(&self, id: &str) -> bool {
        self.views.iter().any(|e| {
            e.id == id
                && (matches!(e.state, State::Offscreen(_))
                    || e.awake && e.covered && matches!(e.state, State::Shown(_)))
        })
    }

    /// An agent's command on it now.
    pub fn touch(&mut self, id: &str) {
        self.uses += 1;
        let used = self.uses;
        if let Some(e) = self.entry(id) {
            e.used = used;
        }
    }

    /// Every view drawn off-screen, the longest unused first.
    pub fn drawn(&self) -> Vec<String> {
        let mut drawn: Vec<&Entry<V>> = self
            .views
            .iter()
            .filter(|e| self.offscreen(&e.id))
            .collect();
        drawn.sort_by_key(|e| e.used);
        drawn.into_iter().map(|e| e.id.clone()).collect()
    }

    /// The views to sleep to bring those drawn off-screen down to the cap, the longest unused
    /// first, passing over `keep` and any `pinned`: a pinned one stays awake, over the cap if
    /// need be.
    pub fn past_cap(&self, keep: &str, pinned: impl Fn(&V) -> bool) -> Vec<String> {
        let drawn = self.drawn();
        let over = drawn.len().saturating_sub(self.awake_drawn);
        drawn
            .into_iter()
            .filter(|id| id != keep && self.get(id).is_some_and(|v| !pinned(v)))
            .take(over)
            .collect()
    }

    pub fn set_awake_drawn(&mut self, n: usize) {
        self.awake_drawn = n;
    }

    pub fn awake(&self, id: &str) -> bool {
        self.views.iter().any(|e| e.id == id && e.awake)
    }

    /// Fewer to keep alive: those past it park now.
    pub fn set_live_hidden(&mut self, n: usize) -> Vec<(String, u64)> {
        self.live_hidden = n;
        self.over_cap()
    }

    fn over_cap(&self) -> Vec<(String, u64)> {
        let mut hidden: Vec<(String, u64)> = self
            .views
            .iter()
            .filter_map(|e| match e.state {
                State::Hidden(_, since) => Some((e.id.clone(), since)),
                _ => None,
            })
            .collect();
        // The most recently hidden stay.
        hidden.sort_by_key(|h| std::cmp::Reverse(h.1));
        hidden.split_off(self.live_hidden.min(hidden.len()))
    }

    /// A parked view, left where it is.
    pub fn parked(&self, id: &str) -> Option<&Parked> {
        self.views.iter().find_map(|e| match &e.state {
            State::Parked(p) if e.id == id => Some(p),
            _ => None,
        })
    }

    /// Whether the view is on show in its tab (something may still be drawn over it).
    pub fn shown(&self, id: &str) -> bool {
        self.views
            .iter()
            .any(|e| e.id == id && matches!(e.state, State::Shown(_)))
    }

    /// The hidden views, with their hides' numbers.
    pub fn hidden(&self) -> Vec<(String, u64)> {
        self.views
            .iter()
            .filter_map(|e| match e.state {
                State::Hidden(_, since) => Some((e.id.clone(), since)),
                _ => None,
            })
            .collect()
    }

    /// The page's picture, which may come after it parked: then it's the parked one's.
    pub fn set_picture(&mut self, id: &str, picture: Option<String>) {
        if let Some(e) = self.entry(id) {
            match &mut e.state {
                State::Parked(p) => p.snapshot = picture,
                _ => e.picture = picture,
            }
        }
    }

    /// Whether the hide numbered `since` still stands: the view hasn't shown or closed since.
    pub fn still_hidden(&self, id: &str, since: u64) -> bool {
        self.views
            .iter()
            .any(|e| e.id == id && matches!(e.state, State::Hidden(_, s) if s == since))
    }

    /// Parks a view hidden since `since`, giving its view to close; None when it showed again
    /// (or closed) since. With no picture of its own, it keeps the one taken as it hid.
    pub fn park(&mut self, id: &str, since: u64, mut parked: Parked) -> Option<V> {
        if !self.still_hidden(id, since) {
            return None;
        }
        let e = self.entry(id)?;
        if parked.snapshot.is_none() {
            parked.snapshot = e.picture.take();
        }
        let mut view = None;
        e.restate(|s| match s {
            State::Hidden(v, _) => {
                view = Some(v);
                State::Parked(parked)
            }
            s => s,
        });
        view
    }
}

const fn placeholder() -> Parked {
    Parked {
        url: String::new(),
        snapshot: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parked(url: &str) -> Parked {
        Parked {
            url: url.into(),
            snapshot: Some("data:image/jpeg;base64,AA==".into()),
        }
    }

    #[test]
    fn an_awake_view_is_drawn_offscreen_and_neither_parks_nor_counts_until_it_sleeps() {
        let mut r = Registry::new();
        r.insert("new", "/w", 0, true);
        assert!(r.offscreen("new") && r.awake("new") && !r.shown("new"));
        for (id, n) in [("a", 1), ("b", 2), ("c", 3)] {
            r.insert(id, "/w", n, false);
        }
        let (a, _) = r.hide("a").unwrap();
        assert_eq!(r.wake("a"), Some(Step::Offscreen));
        assert_eq!(
            r.wake("b"),
            Some(Step::Stay),
            "an awake view on show stays so"
        );
        assert_eq!(r.wake("a"), None, "already awake");
        assert!(r.offscreen("a") && r.get("a") == Some(&1) && r.shown("b"));
        assert!(r.hidden().is_empty() && !r.still_hidden("a", a));
        assert_eq!(r.park("a", a, parked("http://x.test/")), None);
        // Out of sight while awake: off-screen, not Hidden.
        assert_eq!(r.hide("b"), None);
        assert!(r.offscreen("b"));
        assert!(r.set_live_hidden(0).is_empty(), "none hidden to park");
        // Asleep off-screen: hidden at once, and past the cap of none, parking.
        let Some(Step::Hide(b, over)) = r.sleep("b") else {
            panic!("asleep off-screen, it hides")
        };
        assert_eq!(over, [("b".to_string(), b)]);
        assert!(!r.offscreen("b") && !r.awake("b") && r.sleep("b").is_none());
        let (since, _) = r.hide("c").unwrap();
        r.park("c", since, parked("http://x.test/"));
        assert_eq!(r.wake("c"), None, "a parked view isn't live");
        assert!(r.wake("nope").is_none() && r.sleep("nope").is_none());
    }

    #[test]
    fn past_the_cap_a_view_that_is_kept_or_pinned_stays_awake_and_the_next_sleeps() {
        let mut r = Registry::new();
        for (id, n) in [("a", 1), ("b", 2), ("c", 3), ("d", 4)] {
            r.insert(id, "/w", n, true);
        }
        r.set_awake_drawn(2);
        assert_eq!(r.past_cap("", |_| false), ["a", "b"]);
        // The one a command is about to use is passed over for the next.
        assert_eq!(r.past_cap("a", |_| false), ["b", "c"]);
        // One holding a key (view 2) too: the next longest unused sleeps in its place.
        assert_eq!(r.past_cap("a", |n| *n == 2), ["c", "d"]);
        // All pinned: none sleeps, the cap is exceeded.
        assert!(r.past_cap("", |_| true).is_empty());
        // Within the cap, none.
        r.set_awake_drawn(4);
        assert!(r.past_cap("", |_| false).is_empty());
    }

    #[test]
    fn a_parked_view_comes_back_once_where_it_was() {
        let mut r = Registry::new();
        r.insert("a", "/w", 1, false);
        let (since, _) = r.hide("a").unwrap();
        r.park("a", since, parked("http://localhost:3000/docs"));
        assert_eq!(r.unpark("a"), Some(parked("http://localhost:3000/docs")));
        assert_eq!(r.unpark("a"), None);
        r.insert("a", "/w", 2, false);
        assert_eq!(r.unpark("a"), None, "a live view isn't parked");
        assert_eq!(r.get("a"), Some(&2));
    }

    #[test]
    fn closing_takes_parked_views_too_and_gives_only_live_ones() {
        let mut r = Registry::new();
        r.insert("a", "/w/one", 1, false);
        r.insert("b", "/w/one", 2, false);
        r.insert("c", "/w/two", 3, false);
        let (since, _) = r.hide("a").unwrap();
        r.park("a", since, parked("http://x.test/"));
        assert_eq!(r.remove_root("/w/one"), [2]);
        assert_eq!(r.unpark("a"), None);
        assert_eq!(r.remove("c"), Some(3));
        r.insert("d", "/w/one", 4, false);
        let (since, _) = r.hide("d").unwrap();
        r.park("d", since, parked("http://x.test/"));
        assert_eq!(r.remove("d"), None);
        assert_eq!(r.unpark("d"), None);
        assert!(r.take_all().is_empty());
        {
            let mut r = Registry::new();
            r.insert("a", "/w/one", 1, false);
            r.insert("b", "/w/one-two", 2, false);
            r.insert("c", "/w/one/", 3, false);
            assert_eq!(r.remove_root("/w/one"), [1]);
            assert_eq!(r.get("b"), Some(&2));
            assert_eq!(r.get("c"), Some(&3));
            assert_eq!(r.remove_root("/w/missing"), Vec::<i32>::new());
        }
        {
            let mut r = Registry::new();
            r.insert("a", "/w/app", 1, false);
            r.insert("b", "/w/app-2", 2, false);
            r.insert("c", "/w/app/nested", 3, false);
            assert_eq!(r.within("/w/app/"), [&1]);
            assert_eq!(r.within("/w/app/nested/src"), [&1, &3]);
            assert_eq!(r.within("/w/app-2/x"), [&2]);
            assert!(r.within("/w/ap").is_empty());
            assert!(r.within("").is_empty());
            // A parked view isn't a live one.
            let (since, _) = r.hide("c").unwrap();
            r.park("c", since, parked("http://x.test/"));
            assert_eq!(r.within("/w/app/nested/src"), [&1]);
        }
    }

    /// A cheap generator, so the fuzz below is the same on every run.
    fn lcg(seed: &mut u64) -> usize {
        *seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (*seed >> 33) as usize
    }

    /// What a view is in the model the fuzz checks the registry against.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Is {
        Shown,
        Hidden(u64),
        Parked,
    }

    #[test]
    fn random_shows_hides_parks_and_closes_keep_to_the_cap_and_the_latest_hide() {
        let mut r = Registry::new();
        let mut model: Vec<(String, String, u32, Is)> = Vec::new();
        // Park timers set and not yet run: (id, the hide that set it).
        let mut timers: Vec<(String, u64)> = Vec::new();
        let mut cap = LIVE_HIDDEN;
        let mut seed = 11;
        let park_now = |r: &mut Registry<u32>,
                        model: &mut Vec<(String, String, u32, Is)>,
                        id: &str,
                        since: u64| {
            let expected = model
                .iter()
                .position(|m| m.0 == id && m.3 == Is::Hidden(since));
            let got = r.park(id, since, parked("http://localhost:5173/"));
            match expected {
                Some(at) => {
                    assert_eq!(got, Some(model[at].2), "{id} hidden since {since}");
                    model[at].3 = Is::Parked;
                }
                None => assert_eq!(got, None, "{id}: a stale hide ({since}) parks nothing"),
            }
        };
        for n in 0..20_000u32 {
            let id = format!("t{}", lcg(&mut seed) % 12);
            let root = format!("/w/{}", lcg(&mut seed) % 3);
            match lcg(&mut seed) % 9 {
                // A tab shows: its view made, or a parked one made again, or the live one shown.
                0 | 1 => match model.iter().position(|m| m.0 == id) {
                    Some(at) if model[at].3 == Is::Parked => {
                        assert!(r.unpark(&id).is_some());
                        model.remove(at);
                        r.insert(&id, &root, n, false);
                        model.push((id, root, n, Is::Shown));
                    }
                    Some(at) => {
                        assert_eq!(r.unpark(&id), None, "a live view isn't parked");
                        r.show(&id);
                        model[at].3 = Is::Shown;
                    }
                    None => {
                        r.insert(&id, &root, n, false);
                        model.push((id, root, n, Is::Shown));
                    }
                },
                // Out of sight: the cap parks the longest hidden at once.
                2 | 3 => {
                    let got = r.hide(&id);
                    let at = model.iter().position(|m| m.0 == id);
                    match at {
                        Some(at) if model[at].3 != Is::Parked => {
                            let (since, over) = got.expect("a live view hides");
                            model[at].3 = Is::Hidden(since);
                            timers.push((id.clone(), since));
                            for (gone, since) in over {
                                park_now(&mut r, &mut model, &gone, since);
                            }
                        }
                        _ => assert_eq!(got, None, "{id} isn't live"),
                    }
                }
                // A park timer runs, maybe long after a later show or hide.
                4 | 5 if !timers.is_empty() => {
                    let (id, since) = timers.swap_remove(lcg(&mut seed) % timers.len());
                    let stands = model.iter().any(|m| m.0 == id && m.3 == Is::Hidden(since));
                    assert_eq!(r.still_hidden(&id, since), stands);
                    park_now(&mut r, &mut model, &id, since);
                }
                6 => {
                    let at = model.iter().position(|m| m.0 == id);
                    let live = at.and_then(|at| (model[at].3 != Is::Parked).then(|| model[at].2));
                    if let Some(at) = at {
                        model.remove(at);
                    }
                    assert_eq!(r.remove(&id), live);
                }
                7 => {
                    cap = lcg(&mut seed) % 5;
                    for (gone, since) in r.set_live_hidden(cap) {
                        park_now(&mut r, &mut model, &gone, since);
                    }
                }
                _ => {
                    let live: Vec<u32> = model
                        .iter()
                        .filter(|m| m.1 == root && m.3 != Is::Parked)
                        .map(|m| m.2)
                        .collect();
                    model.retain(|m| m.1 != root);
                    assert_eq!(r.remove_root(&root), live);
                }
            }
            // Never more hidden and alive than the cap, and every live one where the model says.
            let hidden = model
                .iter()
                .filter(|m| matches!(m.3, Is::Hidden(_)))
                .count();
            assert!(hidden <= cap, "{hidden} hidden past a cap of {cap}");
            for m in &model {
                let live = (m.3 != Is::Parked).then_some(&m.2);
                assert_eq!(r.get(&m.0), live, "{m:?}");
            }
        }
        let live: Vec<u32> = model
            .iter()
            .filter(|m| m.3 != Is::Parked)
            .map(|m| m.2)
            .collect();
        assert_eq!(r.take_all(), live);
    }
}
