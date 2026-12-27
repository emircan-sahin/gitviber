//! The order files are listed in, everywhere a list goes by path: the Explorer's, folders
//! before the files beside them, names with their numbers read by value. git lists by bytes
//! ("file-10" before "file-2"), so `api` puts what it hands the app in this order; `git` keeps
//! git's own, which a patch's files are paired by.

use std::cmp::Ordering;

use crate::git::FileChange;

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

/// Two repo-relative paths as the Explorer's tree has them, top to bottom.
pub fn path_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.split('/'), b.split('/'));
    loop {
        match (a.next(), b.next()) {
            (Some(x), Some(y)) => {
                // A part with more after it is a folder.
                let (dir_a, dir_b) = (a.clone().next().is_some(), b.clone().next().is_some());
                let ord = dir_b
                    .cmp(&dir_a)
                    .then_with(|| natural_cmp(x, y))
                    .then_with(|| x.cmp(y));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (x, y) => return x.is_some().cmp(&y.is_some()),
        }
    }
}

pub(crate) fn sort_files(files: &mut [FileChange]) {
    files.sort_by(|a, b| path_cmp(&a.path, &b.path));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_go_as_the_explorers_tree_does() {
        let mut paths = [
            "README.md",
            "big/file-10.txt",
            "a.rs",
            "big/file-2.txt",
            "Big.txt",
            "big/sub/z.txt",
            "src/main.rs",
            "big/file-1.txt",
        ];
        paths.sort_by(|a, b| path_cmp(a, b));
        assert_eq!(
            paths,
            [
                "big/sub/z.txt",
                "big/file-1.txt",
                "big/file-2.txt",
                "big/file-10.txt",
                "src/main.rs",
                "a.rs",
                "Big.txt",
                "README.md",
            ]
        );
    }
}
