//! A tree listed folder by folder as they open: what the explorer shows. Every open folder is
//! listed again on a refresh; a folder gone since (agents delete them) closes quietly. Pure, so
//! the rules are tested without a window.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use gpui_kit::SharedString;

/// A file or folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub name: SharedString,
    /// Repo-relative.
    pub path: SharedString,
    pub is_dir: bool,
    pub ignored: bool,
}

impl From<gitviber_core::fs::Entry> for Node {
    fn from(e: gitviber_core::fs::Entry) -> Self {
        Node {
            name: e.name.into(),
            path: e.path.into(),
            is_dir: e.is_dir,
            ignored: e.ignored,
        }
    }
}

/// Names as a person sorts them: case aside, numbers by value ("file2" before "file10").
pub fn natural_cmp(mut a: &str, mut b: &str) -> Ordering {
    loop {
        match (a.as_bytes().first().copied(), b.as_bytes().first().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let la = a.bytes().take_while(u8::is_ascii_digit).count();
                let lb = b.bytes().take_while(u8::is_ascii_digit).count();
                let (na, ra) = a.split_at(la);
                let (nb, rb) = b.split_at(lb);
                let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
                a = ra;
                b = rb;
            }
            (Some(x), Some(y)) if x.is_ascii() && y.is_ascii() => {
                let ord = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                a = &a[1..];
                b = &b[1..];
            }
            _ => {
                let x = a.chars().next().unwrap();
                let y = b.chars().next().unwrap();
                let ord = x.to_lowercase().cmp(y.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                a = &a[x.len_utf8()..];
                b = &b[y.len_utf8()..];
            }
        }
    }
}

/// Folders first, then by name; exact case breaks a tie so the order is stable.
pub fn compare_nodes(a: &Node, b: &Node) -> Ordering {
    b.is_dir
        .cmp(&a.is_dir)
        .then_with(|| natural_cmp(&a.name, &b.name))
        .then_with(|| a.name.cmp(&b.name))
}

/// One row on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub node: Node,
    pub depth: usize,
}

/// What a listing did to the tree.
#[derive(Debug, PartialEq, Eq)]
pub enum Listed {
    Changed,
    /// The same entries as shown: nothing to redraw.
    Same,
    /// A newer listing of the folder was asked for.
    Stale,
    /// The repo's root couldn't be listed; it stays open so the tree comes back.
    RootFailed(String),
    /// The folder is gone: closed.
    Closed,
}

#[derive(Default)]
pub struct LazyTree {
    children: HashMap<SharedString, Vec<Node>>,
    expanded: HashSet<SharedString>,
    /// Per folder: a slow, older listing must not overwrite a newer one.
    requests: HashMap<SharedString, u64>,
}

impl LazyTree {
    pub fn new() -> Self {
        let mut tree = LazyTree::default();
        tree.expanded.insert("".into());
        tree
    }

    pub fn is_open(&self, path: &str) -> bool {
        self.expanded.contains(path)
    }

    pub fn expanded(&self) -> impl Iterator<Item = &SharedString> {
        self.expanded.iter()
    }

    pub fn children(&self, path: &str) -> Option<&[Node]> {
        self.children.get(path).map(Vec::as_slice)
    }

    /// A listing of `path` starts; its id goes back with the answer.
    pub fn begin(&mut self, path: &SharedString) -> u64 {
        let id = self.requests.entry(path.clone()).or_default();
        *id += 1;
        *id
    }

    pub fn listed(
        &mut self,
        path: &SharedString,
        id: u64,
        result: Result<Vec<Node>, String>,
    ) -> Listed {
        if self.requests.get(path) != Some(&id) {
            return Listed::Stale;
        }
        match result {
            Ok(mut nodes) => {
                if self
                    .children
                    .get(path)
                    .is_some_and(|shown| same(shown, &nodes))
                {
                    return Listed::Same;
                }
                nodes.sort_by(compare_nodes);
                self.children.insert(path.clone(), nodes);
                Listed::Changed
            }
            Err(e) if path.is_empty() => {
                // Its old rows can't be reached now; it stays open so the tree comes back.
                self.children.insert(path.clone(), Vec::new());
                Listed::RootFailed(e)
            }
            Err(_) => {
                self.expanded.remove(path);
                self.children.remove(path);
                Listed::Closed
            }
        }
    }

    /// Opens or closes a folder; true when it should be listed (always on open: the cached
    /// listing may be from before something changed it).
    pub fn set_open(&mut self, path: &str, open: bool) -> bool {
        if open {
            self.expanded.insert(path.to_string().into());
        } else {
            self.expanded.remove(path);
        }
        open
    }

    /// Opens the folders down to `path` (and `path` itself when `enter`); the ones to list.
    pub fn open_to(&mut self, path: &str, enter: bool) -> Vec<SharedString> {
        let parts: Vec<&str> = path.split('/').collect();
        let upto = if enter {
            parts.len()
        } else {
            parts.len().saturating_sub(1)
        };
        let dirs: Vec<SharedString> = (1..=upto)
            .map(|i| SharedString::from(parts[..i].join("/")))
            .collect();
        self.expanded.extend(dirs.iter().cloned());
        dirs
    }

    /// Closes everything but the root.
    pub fn collapse_all(&mut self) {
        self.expanded.retain(|p| p.is_empty());
    }

    /// A folder renamed: what was open inside it stays open under its new name; the ones to list.
    pub fn renamed(&mut self, from: &str, to: &str) -> Vec<SharedString> {
        let inside = |p: &str| p == from || p.starts_with(&format!("{from}/"));
        let moved: Vec<SharedString> = self
            .expanded
            .iter()
            .filter(|p| inside(p))
            .cloned()
            .collect();
        let mut out = Vec::new();
        for p in moved {
            self.expanded.remove(&p);
            let next: SharedString = format!("{to}{}", &p[from.len()..]).into();
            self.expanded.insert(next.clone());
            out.push(next);
        }
        out
    }

    /// What's on screen, top to bottom.
    pub fn rows(&self) -> Vec<Row> {
        let mut out = Vec::new();
        self.walk("", 0, &mut out);
        out
    }

    fn walk(&self, dir: &str, depth: usize, out: &mut Vec<Row>) {
        let Some(nodes) = self.children.get(dir) else {
            return;
        };
        for node in nodes {
            out.push(Row {
                node: node.clone(),
                depth,
            });
            if node.is_dir && self.expanded.contains(&node.path) {
                self.walk(&node.path, depth + 1, out);
            }
        }
    }
}

/// A fresh, unsorted listing that says what `shown` already does.
fn same(shown: &[Node], listed: &[Node]) -> bool {
    shown.len() == listed.len() && {
        let by_name: HashMap<&str, &Node> = shown.iter().map(|n| (n.name.as_ref(), n)).collect();
        listed.iter().all(|n| {
            by_name
                .get(n.name.as_ref())
                .is_some_and(|was| was.is_dir == n.is_dir && was.ignored == n.ignored)
        })
    }
}

/// The filter shows this many entries at most: the tree draws every row it has.
pub const MAX_MATCHES: usize = 1000;

/// The type a file's type button stands for: its ending in lower case, endings of one kind as
/// one. None: no ending (`Makefile`, `.gitignore`).
pub fn file_type(path: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let (stem, end) = name.rsplit_once('.')?;
    if stem.is_empty() || end.is_empty() {
        return None;
    }
    Some(match end.to_lowercase().as_str() {
        "md" | "markdown" | "mdx" => "md".into(),
        "jpg" | "jpeg" => "jpg".into(),
        "yml" | "yaml" => "yml".into(),
        "ts" | "tsx" => "ts".into(),
        "js" | "jsx" | "mjs" | "cjs" => "js".into(),
        other => other.into(),
    })
}

/// How many of the files have each type, the most frequent first, then by name.
pub fn type_counts(listed: &[Node]) -> Vec<(String, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for node in listed.iter().filter(|n| !n.is_dir) {
        if let Some(kind) = file_type(&node.path) {
            *counts.entry(kind).or_default() += 1;
        }
    }
    by_count(counts)
}

fn by_count(counts: HashMap<String, usize>) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = counts.into_iter().collect();
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| natural_cmp(&a.0, &b.0)));
    counts
}

/// A package type found in an ignored folder comes after this many of the most frequent types.
const BEFORE_BUILT: usize = 3;

/// The types in the order the buttons take them: `listed` and `built` (found in ignored folders)
/// together, the most frequent first. A built one may be a single file and is what's looked for:
/// it comes right after the first few rather than last under More.
pub fn type_order(listed: &[(String, usize)], built: &[(String, usize)]) -> Vec<(String, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (kind, n) in listed.iter().chain(built) {
        *counts.entry(kind.clone()).or_default() += n;
    }
    let mut counts = by_count(counts);
    let first = counts.len().min(BEFORE_BUILT);
    // Stable: by count still, among the built and among the rest.
    counts[first..].sort_by_key(|(kind, _)| !built.iter().any(|(k, _)| k == kind));
    counts
}

/// What the filter shows: the entries whose path holds `needle` (any case) and the folders down
/// to them, all open, in the tree's order; how many matched (up to MAX_MATCHES), and whether there
/// were more. A needle like `*.md` is a file's ending, exactly; `.md` is that or a file or folder
/// name starting so (`.env.local`, `.github`). With `types`, only files of one of them.
pub fn matching_rows<'a>(
    listed: impl IntoIterator<Item = &'a Node> + Clone,
    needle: &str,
    types: &[String],
) -> (Vec<Row>, usize, bool) {
    let needle = needle.to_lowercase();
    let starred = needle.strip_prefix('*');
    let ending = Some(starred.unwrap_or(&needle))
        .filter(|e| e.len() > 1 && e.starts_with('.') && !e.contains(['/', '*']));
    // What is shown inside an ignored folder is greyed with it.
    let ignored: HashSet<&str> = (listed.clone().into_iter())
        .filter(|n| n.is_dir && n.ignored)
        .map(|n| n.path.as_ref())
        .collect();
    let in_ignored = |dir: &str| {
        std::iter::successors(Some(dir), |d| Some(dirname(d)).filter(|d| !d.is_empty()))
            .any(|d| ignored.contains(d))
    };
    let mut children: HashMap<SharedString, Vec<Node>> = HashMap::new();
    let mut folders: HashSet<SharedString> = HashSet::new();
    let mut found = 0;
    let mut capped = false;
    for node in listed {
        if !types.is_empty()
            && (node.is_dir || file_type(&node.path).is_none_or(|k| !types.contains(&k)))
        {
            continue;
        }
        let path = node.path.to_lowercase();
        let fits = match ending {
            Some(end) => {
                (!node.is_dir && path.ends_with(end))
                    || (starred.is_none() && path.split('/').any(|part| part.starts_with(end)))
            }
            None => path.contains(&needle),
        };
        if !fits {
            continue;
        }
        found += 1;
        if found > MAX_MATCHES {
            capped = true;
            found = MAX_MATCHES;
            break;
        }
        children
            .entry(dirname(&node.path).to_string().into())
            .or_default()
            .push(node.clone());
        let mut dir = dirname(&node.path);
        while !dir.is_empty() && folders.insert(dir.to_string().into()) {
            let name = dir.rsplit('/').next().unwrap_or(dir);
            let folder = Node {
                name: name.to_string().into(),
                path: dir.to_string().into(),
                is_dir: true,
                ignored: in_ignored(dir),
            };
            children
                .entry(dirname(dir).to_string().into())
                .or_default()
                .push(folder);
            dir = dirname(dir);
        }
    }
    for list in children.values_mut() {
        list.sort_by(compare_nodes);
        // A matching folder (an ignored one, listed whole) and the folder added for a match in it.
        list.dedup_by(|a, b| a.path == b.path);
    }
    let mut rows = Vec::new();
    fn walk(
        dir: &str,
        depth: usize,
        children: &HashMap<SharedString, Vec<Node>>,
        rows: &mut Vec<Row>,
    ) {
        for node in children.get(dir).map(Vec::as_slice).unwrap_or_default() {
            rows.push(Row {
                node: node.clone(),
                depth,
            });
            if node.is_dir {
                walk(&node.path, depth + 1, children, rows);
            }
        }
    }
    walk("", 0, &children, &mut rows);
    (rows, found, capped)
}

/// The parent folder of a repo-relative path ("" at the root).
pub fn dirname(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// What a key does in the tree, for the tree to carry out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TreeKey {
    Move(isize),
    Open(SharedString),
    Close(SharedString),
    Select(SharedString),
    /// A file: open it; `pin` keeps the tab, `focus_code` moves to it.
    Activate {
        node: Node,
        pin: bool,
        focus_code: bool,
    },
}

/// The tree keys: ↓ ↑ move, → opens a folder (then steps into it) or a file, ← closes a folder
/// or goes to its parent, ↵ opens for good. `cur`: the keyboard's row, if any.
pub fn tree_key(
    key: &str,
    rows: &[Row],
    cur: Option<usize>,
    is_open: impl Fn(&str) -> bool,
) -> Option<TreeKey> {
    match key {
        "down" => return Some(TreeKey::Move(cur.map_or(0, |c| c as isize + 1))),
        "up" => {
            return Some(TreeKey::Move(
                cur.map_or(rows.len() as isize - 1, |c| c as isize - 1),
            ));
        }
        "home" => return Some(TreeKey::Move(0)),
        "end" => return Some(TreeKey::Move(rows.len() as isize - 1)),
        _ => {}
    }
    let at = cur?;
    let node = &rows.get(at)?.node;
    match key {
        "right" if !node.is_dir => Some(TreeKey::Activate {
            node: node.clone(),
            pin: false,
            focus_code: true,
        }),
        "right" if !is_open(&node.path) => Some(TreeKey::Open(node.path.clone())),
        "right" => Some(match rows.get(at + 1) {
            Some(next) if dirname(&next.node.path) == node.path.as_ref() => {
                TreeKey::Move(at as isize + 1)
            }
            _ => TreeKey::Select(node.path.clone()),
        }),
        "left" if node.is_dir && is_open(&node.path) => Some(TreeKey::Close(node.path.clone())),
        "left" => {
            let parent = dirname(&node.path);
            Some(TreeKey::Select(if parent.is_empty() {
                node.path.clone()
            } else {
                parent.to_string().into()
            }))
        }
        "enter" => Some(TreeKey::Activate {
            node: node.clone(),
            pin: true,
            focus_code: false,
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(path: &str, is_dir: bool) -> Node {
        Node {
            name: path.rsplit('/').next().unwrap().to_string().into(),
            path: path.to_string().into(),
            is_dir,
            ignored: false,
        }
    }

    #[test]
    fn folders_first_then_names_as_people_sort_them() {
        let mut v = [
            node("b10", false),
            node("B2", false),
            node("src", true),
            node("a", false),
        ];
        v.sort_by(compare_nodes);
        let names: Vec<&str> = v.iter().map(|n| n.name.as_ref()).collect();
        assert_eq!(names, ["src", "a", "B2", "b10"]);
    }

    #[test]
    fn listings_open_close_and_ignore_stale_answers() {
        let mut t = LazyTree::new();
        let root: SharedString = "".into();
        let id = t.begin(&root);
        assert_eq!(
            t.listed(
                &root,
                id,
                Ok(vec![node("src", true), node("README.md", false)])
            ),
            Listed::Changed
        );
        assert_eq!(t.rows().len(), 2);
        let src: SharedString = "src".into();
        assert!(t.set_open("src", true));
        let old = t.begin(&src);
        let new = t.begin(&src);
        assert_eq!(
            t.listed(&src, new, Ok(vec![node("src/lib.rs", false)])),
            Listed::Changed
        );
        assert_eq!(t.listed(&src, old, Ok(vec![])), Listed::Stale);
        let rows = t.rows();
        assert_eq!(
            (rows[1].node.path.as_ref(), rows[1].depth),
            ("src/lib.rs", 1)
        );
        // The same entries again: nothing changes.
        let id = t.begin(&src);
        assert_eq!(
            t.listed(&src, id, Ok(vec![node("src/lib.rs", false)])),
            Listed::Same
        );
        // Gone: it closes; the root's failure keeps it open.
        let id = t.begin(&src);
        assert_eq!(t.listed(&src, id, Err("gone".into())), Listed::Closed);
        assert!(!t.is_open("src"));
        let id = t.begin(&root);
        assert!(matches!(
            t.listed(&root, id, Err("x".into())),
            Listed::RootFailed(_)
        ));
        assert!(t.is_open(""));
        assert!(t.rows().is_empty(), "the old rows go under the error");
    }

    #[test]
    fn renames_keep_inner_folders_open() {
        let mut t = LazyTree::new();
        t.open_to("a/b/c.rs", false);
        assert!(t.is_open("a") && t.is_open("a/b"));
        let again = t.renamed("a", "z");
        assert!(t.is_open("z/b") && !t.is_open("a/b"));
        assert_eq!(again.len(), 2);
    }

    #[test]
    fn the_filter_shows_matches_in_their_folders() {
        let listed = [
            node("src/main.rs", false),
            node("src/lib.rs", false),
            node("docs/main.md", false),
            node("README.md", false),
        ];
        let (rows, found, capped) = matching_rows(&listed, "MAIN", &[]);
        let paths: Vec<(&str, usize)> = rows
            .iter()
            .map(|r| (r.node.path.as_ref(), r.depth))
            .collect();
        assert_eq!(
            paths,
            [
                ("docs", 0),
                ("docs/main.md", 1),
                ("src", 0),
                ("src/main.rs", 1)
            ]
        );
        assert_eq!((found, capped), (2, false));
        let many: Vec<Node> = (0..MAX_MATCHES + 5)
            .map(|i| node(&format!("f{i}.txt"), false))
            .collect();
        let (rows, found, capped) = matching_rows(&many, "f", &[]);
        assert_eq!(
            (rows.len(), found, capped),
            (MAX_MATCHES, MAX_MATCHES, true)
        );
    }

    #[test]
    fn files_from_an_ignored_folder_are_greyed_down_to_them() {
        let ignored = |path: &str, is_dir| Node {
            ignored: true,
            ..node(path, is_dir)
        };
        let listed = [
            node("app/main.dmg", false),
            ignored("target", true),
            ignored("app/.env", false),
        ];
        let built = [ignored("target/release/App.dmg", false)];
        let (rows, found, _) = matching_rows(listed.iter().chain(&built), "", &["dmg".to_string()]);
        let rows: Vec<(&str, bool)> = rows
            .iter()
            .map(|r| (r.node.path.as_ref(), r.node.ignored))
            .collect();
        assert_eq!(
            rows,
            [
                ("app", false),
                ("app/main.dmg", false),
                ("target", true),
                ("target/release", true),
                ("target/release/App.dmg", true),
            ]
        );
        assert_eq!(found, 2);
    }

    #[test]
    fn a_built_package_type_comes_after_the_most_frequent() {
        let counts = |list: &[(&str, usize)]| -> Vec<(String, usize)> {
            list.iter().map(|(k, n)| (k.to_string(), *n)).collect()
        };
        let listed = counts(&[("rs", 9), ("md", 8), ("png", 7), ("json", 6), ("zip", 1)]);
        let built = counts(&[("dmg", 1), ("zip", 2)]);
        assert_eq!(
            type_order(&listed, &built),
            counts(&[
                ("rs", 9),
                ("md", 8),
                ("png", 7),
                ("zip", 3),
                ("dmg", 1),
                ("json", 6)
            ])
        );
        assert_eq!(type_order(&listed, &[]), listed);
        assert_eq!(type_order(&[], &built), counts(&[("zip", 2), ("dmg", 1)]));
    }

    fn files(paths: &[&str]) -> Vec<Node> {
        paths.iter().map(|p| node(p, false)).collect()
    }

    fn shown(listed: &[Node], needle: &str, types: &[&str]) -> Vec<String> {
        let types: Vec<String> = types.iter().map(|t| t.to_string()).collect();
        let (rows, _, _) = matching_rows(listed, needle, &types);
        rows.iter().map(|r| r.node.path.to_string()).collect()
    }

    #[test]
    fn endings_of_one_kind_are_one_type() {
        let mut listed = files(&[
            "a.md",
            "b.MARKDOWN",
            "c.mdx",
            "d.ts",
            "e.tsx",
            "f.mjs",
            "g.yaml",
            "h.jpeg",
            "i.rs",
            ".gitignore",
            "Makefile",
            "v1.2/notes",
        ]);
        listed.push(node("out.app", true));
        let counts = type_counts(&listed);
        let counts: Vec<(&str, usize)> = counts.iter().map(|(t, n)| (t.as_str(), *n)).collect();
        assert_eq!(
            counts,
            [
                ("md", 3),
                ("ts", 2),
                ("jpg", 1),
                ("js", 1),
                ("rs", 1),
                ("yml", 1)
            ]
        );
    }

    #[test]
    fn a_dotted_needle_is_the_ending_or_how_a_name_starts() {
        let listed = files(&["a.md", "b.mdx", "c.md.bak", "docs.md/d.txt"]);
        assert_eq!(shown(&listed, ".MD", &[]), ["a.md"]);
        assert_eq!(shown(&listed, "*.md", &[]), ["a.md"]);
        // Anything else matches anywhere in the path, as before.
        assert_eq!(
            shown(&listed, "md", &[]),
            ["docs.md", "docs.md/d.txt", "a.md", "b.mdx", "c.md.bak"]
        );
        assert_eq!(shown(&listed, ".md/", &[]), ["docs.md", "docs.md/d.txt"]);

        let dotted = files(&[
            ".env",
            ".env.local",
            "app/prod.env",
            "src/env.rs",
            ".github/workflows/ci.yml",
            "site/x.github",
        ]);
        assert_eq!(
            shown(&dotted, ".env", &[]),
            ["app", "app/prod.env", ".env", ".env.local"]
        );
        assert_eq!(
            shown(&dotted, "*.env", &[]),
            ["app", "app/prod.env", ".env"]
        );
        assert_eq!(
            shown(&dotted, ".GitHub", &[]),
            [
                ".github",
                ".github/workflows",
                ".github/workflows/ci.yml",
                "site",
                "site/x.github"
            ]
        );
        assert_eq!(shown(&dotted, "*.github", &[]), ["site", "site/x.github"]);
    }

    #[test]
    fn types_and_text_both_fit_and_empty_folders_go() {
        let mut listed = files(&[
            "docs/guide.md",
            "docs/logo.png",
            "src/guide.rs",
            "notes.mdx",
        ]);
        listed.push(node("guide.md.d", true));
        assert_eq!(
            shown(&listed, "", &["md"]),
            ["docs", "docs/guide.md", "notes.mdx"]
        );
        assert_eq!(shown(&listed, "guide", &["md"]), ["docs", "docs/guide.md"]);
        assert_eq!(
            shown(&listed, "", &["md", "png"]),
            ["docs", "docs/guide.md", "docs/logo.png", "notes.mdx"]
        );
        assert!(shown(&listed, "logo", &["md"]).is_empty());
        let many = files(
            &(0..MAX_MATCHES + 5)
                .map(|i| format!("f{i}.md"))
                .collect::<Vec<_>>()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        );
        let (_, found, capped) = matching_rows(&many, "", &["md".to_string()]);
        assert_eq!((found, capped), (MAX_MATCHES, true));
    }

    #[test]
    fn keys_walk_the_tree() {
        let rows = vec![
            Row {
                node: node("src", true),
                depth: 0,
            },
            Row {
                node: node("src/a.rs", false),
                depth: 1,
            },
            Row {
                node: node("b.md", false),
                depth: 0,
            },
        ];
        let open = |p: &str| p == "src";
        assert_eq!(tree_key("down", &rows, None, open), Some(TreeKey::Move(0)));
        assert_eq!(tree_key("up", &rows, None, open), Some(TreeKey::Move(2)));
        assert_eq!(
            tree_key("right", &rows, Some(0), open),
            Some(TreeKey::Move(1))
        );
        assert_eq!(
            tree_key("right", &rows, Some(0), |_| false),
            Some(TreeKey::Open("src".into()))
        );
        assert_eq!(
            tree_key("left", &rows, Some(1), open),
            Some(TreeKey::Select("src".into()))
        );
        assert_eq!(
            tree_key("left", &rows, Some(0), open),
            Some(TreeKey::Close("src".into()))
        );
        assert!(matches!(
            tree_key("enter", &rows, Some(2), open),
            Some(TreeKey::Activate { pin: true, .. })
        ));
    }
}
