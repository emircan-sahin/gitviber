//! The list's shape: a section per saved project, the open one first, a card per tab.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gitviber_ui::projects::project_name;
use gpui::{AppContext as _, Context, Task};

use super::{SessionEntry, SessionsSidebar};

/// A tab's rows, one per pane.
pub(super) type Card = Vec<SessionEntry>;

pub(super) struct Section {
    /// The saved project's folder; None: in none of them ("Other").
    pub project: Option<String>,
    /// It's the window's own project.
    pub open: bool,
    pub cards: Vec<Card>,
}

/// A child of the list, in order: what the keys' scroll index counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Item {
    Header(usize),
    Card(usize, usize),
}

/// The panel's rows, a card for each tab.
pub(super) fn cards(rows: Vec<SessionEntry>) -> Vec<Card> {
    let mut out: Vec<Card> = Vec::new();
    for row in rows {
        match out.last_mut() {
            Some(card)
                if card[0].group_id == row.group_id
                    && card[0].panel.entity_id() == row.panel.entity_id() =>
            {
                card.push(row)
            }
            _ => out.push(vec![row]),
        }
    }
    out
}

/// The saved project `dir` is in: the deepest of those holding it, else the one whose main
/// worktree `main` is, for a linked worktree kept outside its project.
pub(super) fn project_of<'a>(
    projects: &'a [String],
    dir: &Path,
    main: Option<&Path>,
) -> Option<&'a String> {
    projects
        .iter()
        .filter(|p| dir.starts_with(p))
        .max_by_key(|p| p.len())
        .or_else(|| main.and_then(|m| projects.iter().find(|p| Path::new(p) == m)))
}

/// `cards` sectioned by project: `open` first, then `projects`' own order, "Other" last. A tab
/// is one card, placed by its first pane's folder.
pub(super) fn sections(
    cards: Vec<Card>,
    projects: &[String],
    open: Option<&str>,
    homes: &Homes,
) -> Vec<Section> {
    let mut by_rank: std::collections::BTreeMap<usize, Section> = Default::default();
    for card in cards {
        let dir = &card[0].tab_dir;
        let project = project_of(projects, dir, homes.main_of(dir));
        let rank = match project {
            Some(p) if Some(p.as_str()) == open => 0,
            Some(p) => 1 + projects.iter().position(|q| q == p).unwrap_or(0),
            None => usize::MAX,
        };
        by_rank
            .entry(rank)
            .or_insert_with(|| Section {
                project: project.cloned(),
                open: rank == 0,
                cards: Vec::new(),
            })
            .cards
            .push(card);
    }
    by_rank.into_values().collect()
}

/// Writes each row's second line: its state, then where it runs, which is the branch when the
/// project has more than one in use, else the folder. Never the project's name, which the
/// header says, nor the title again. A plain terminal with nothing to say there has its number,
/// which tells rows of the same name apart.
pub(super) fn describe(sections: &mut [Section]) {
    for section in sections {
        let name = section.project.as_deref().map(project_name);
        let mut branches = section
            .cards
            .iter()
            .flatten()
            .filter_map(|r| r.branch.as_ref());
        let first = branches.next();
        let several = first.is_some_and(|f| branches.any(|b| b != f));
        for row in section.cards.iter_mut().flatten() {
            let place = row
                .branch
                .as_deref()
                .filter(|_| several)
                .or_else(|| Some(row.folder.as_str()).filter(|f| Some(*f) != name))
                .filter(|p| *p != row.title);
            let number = std::mem::take(&mut row.subtitle);
            let lead = row
                .state
                .or((place.is_none() && !number.is_empty()).then_some(number.as_str()));
            row.subtitle = lead
                .into_iter()
                .chain(place)
                .collect::<Vec<_>>()
                .join(" · ");
        }
    }
}

/// The list's children: every header, and the cards of the sections not in `collapsed`.
pub(super) fn items(sections: &[Section], collapsed: &HashSet<Option<String>>) -> Vec<Item> {
    let mut out = Vec::new();
    for (s, section) in sections.iter().enumerate() {
        out.push(Item::Header(s));
        if !collapsed.contains(&section.project) {
            out.extend((0..section.cards.len()).map(|c| Item::Card(s, c)));
        }
    }
    out
}

enum Home {
    Reading(#[allow(dead_code)] Task<()>),
    Read(Option<PathBuf>),
}

/// The main worktree of each tab's folder that no saved project holds, read off the UI thread.
#[derive(Default)]
pub(super) struct Homes(HashMap<Arc<Path>, Home>);

impl Homes {
    pub fn main_of(&self, dir: &Path) -> Option<&Path> {
        match self.0.get(dir)? {
            Home::Read(main) => main.as_deref(),
            Home::Reading(_) => None,
        }
    }

    #[cfg(test)]
    pub fn put(&mut self, dir: &Path, main: Option<PathBuf>) {
        self.0.insert(dir.into(), Home::Read(main));
    }
}

impl SessionsSidebar {
    /// Looks up the repository of every tab folder in `cards` that `projects` don't hold, and
    /// forgets the folders no tab is in any more.
    pub(super) fn learn_homes(
        &mut self,
        cards: &[Card],
        projects: &[String],
        cx: &mut Context<Self>,
    ) {
        let outside: HashSet<&Arc<Path>> = cards
            .iter()
            .map(|c| &c[0].tab_dir)
            .filter(|d| project_of(projects, d, None).is_none())
            .collect();
        self.homes.0.retain(|dir, _| outside.contains(dir));
        if !gitviber_ui::has_core(cx) {
            return;
        }
        for dir in outside {
            if self.homes.0.contains_key(dir) {
                continue;
            }
            let core = gitviber_ui::core(cx);
            let (dir, path) = (dir.clone(), dir.to_string_lossy().into_owned());
            let key = dir.clone();
            let read = cx.spawn(async move |this, cx| {
                let main = cx
                    .background_spawn(async move {
                        gitviber_core::api::repo::folder_repo(&core, path)
                            .ok()
                            .and_then(|r| r.main)
                            .map(PathBuf::from)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    let found = main.is_some();
                    this.homes.0.insert(key, Home::Read(main));
                    if found {
                        cx.notify();
                    }
                });
            });
            self.homes.0.insert(dir, Home::Reading(read));
        }
    }
}
