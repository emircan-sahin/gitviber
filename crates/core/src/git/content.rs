//! File contents from the disk or the object store, as text, with Git LFS resolved.

use super::{command, read_timeout, run, run_text, MAX_MEDIA_BYTES};
use crate::lfs;
use crate::process::{exec, exec_capped};
use serde::Serialize;
use std::io::Read;
use std::path::Path;

pub(super) const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FileText {
    pub text: String,
    pub binary: bool,
    pub too_large: bool,
    /// False when the file does not exist on that side (added / deleted).
    pub exists: bool,
    /// Not the file's own UTF-8 text: invalid UTF-8 (e.g. Latin-1) decoded lossily, UTF-16, or
    /// a symlink's target. Never write it back.
    pub lossy: bool,
    /// A Git LFS file whose object isn't downloaded: says so, with its size.
    pub lfs_missing: Option<String>,
}

pub fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8000).any(|b| *b == 0)
}

/// Reads a regular file up to MAX_TEXT_BYTES. Ok(None) = too large. FIFOs, devices and
/// sockets are refused: reading /dev/zero or a pipe would hang or eat memory.
pub fn read_regular(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("not a regular file".into());
    }
    if meta.len() > MAX_TEXT_BYTES as u64 {
        return Ok(None);
    }
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_TEXT_BYTES as u64 + 1).read_to_end(&mut buf))
        .map_err(|e| e.to_string())?;
    Ok((buf.len() <= MAX_TEXT_BYTES).then_some(buf))
}

pub fn to_file_text(bytes: Vec<u8>) -> FileText {
    if bytes.len() > MAX_TEXT_BYTES {
        return FileText {
            too_large: true,
            exists: true,
            ..Default::default()
        };
    }
    // Its NULs would read as binary. Shown, never written back: that would be UTF-8.
    if let Some(text) = utf16_with_bom(&bytes) {
        return FileText {
            text,
            exists: true,
            lossy: true,
            ..Default::default()
        };
    }
    if is_binary(&bytes) {
        return FileText {
            binary: true,
            exists: true,
            ..Default::default()
        };
    }
    match String::from_utf8(bytes) {
        Ok(text) => FileText {
            text,
            exists: true,
            ..Default::default()
        },
        Err(e) => FileText {
            text: String::from_utf8_lossy(e.as_bytes()).into_owned(),
            exists: true,
            lossy: true,
            ..Default::default()
        },
    }
}

/// UTF-16 text, known by its byte order mark.
/// NULs left after decoding mean it wasn't: UTF-32LE (FF FE 00 00) or a binary file.
fn utf16_with_bom(bytes: &[u8]) -> Option<String> {
    let from: fn([u8; 2]) -> u16 = match bytes {
        [0xFF, 0xFE, ..] => u16::from_le_bytes,
        [0xFE, 0xFF, ..] => u16::from_be_bytes,
        _ => return None,
    };
    let (units, rest) = bytes[2..].as_chunks::<2>();
    let mut text: String = char::decode_utf16(units.iter().map(|&c| from(c)))
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    if !rest.is_empty() {
        text.push(char::REPLACEMENT_CHARACTER);
    }
    (!text.contains('\0')).then_some(text)
}

/// Reads `<rev>:<path>` (rev "" means the index). A path that isn't there is not an error; one
/// that is and can't be read (a timeout, an object missing from a damaged or partial clone) is:
/// shown as absent, the diff would say the whole file was added or deleted. Output is
/// capped at `MAX_TEXT_BYTES` while streaming so a huge file is stopped immediately without a
/// separate `cat-file -s` subprocess.
pub(super) fn blob(repo: &Path, rev: &str, path: &str) -> Result<FileText, String> {
    let spec = format!("{rev}:{path}");
    match smudged_capped(repo, &spec, MAX_TEXT_BYTES) {
        Ok(Some(bytes)) => Ok(to_file_text(bytes)),
        Ok(None) => Ok(FileText {
            too_large: true,
            exists: true,
            ..Default::default()
        }),
        Err(e) if e.contains("does not exist") || e.contains("exists on disk, but not in") => {
            Ok(FileText::default())
        }
        Err(e) if has_blob(repo, rev, path)? => Err(e),
        Err(_) => Ok(FileText::default()),
    }
}

/// Whether `rev` ("" the index) lists `path` as a file: no for a submodule, a folder, or a `rev`
/// that isn't there (a root commit's parent, HEAD before the first commit).
fn has_blob(repo: &Path, rev: &str, path: &str) -> Result<bool, String> {
    if rev.is_empty() {
        let out = run_text(repo, &["ls-files", "-s", "--", path])?;
        return Ok(out.starts_with("100") || out.starts_with("120"));
    }
    let commit = format!("{rev}^{{tree}}");
    if run(repo, &["rev-parse", "-q", "--verify", &commit]).is_err() {
        return Ok(false);
    }
    let out = run_text(repo, &["ls-tree", rev, "--", path])?;
    Ok(out.split(' ').nth(1) == Some("blob"))
}

/// `<rev>:<path>` the way a checkout writes it (line endings, smudge filters), capped at
/// `max_bytes` (`Ok(None)` when larger). Falls back to `cat-file blob` only when `--filters`
/// failed on a filter (not when the object itself is missing or not a blob).
fn smudged_capped(repo: &Path, spec: &str, max_bytes: usize) -> Result<Option<Vec<u8>>, String> {
    let mut cmd = command(repo, &["cat-file", "--filters", spec]);
    cmd.env("GIT_LFS_SKIP_SMUDGE", "1");
    match exec_capped(cmd, "git cat-file", max_bytes, read_timeout()) {
        Ok(res) => Ok(res),
        Err(err) if is_missing_object(&err) => Err(err),
        Err(_) => exec_capped(
            command(repo, &["cat-file", "blob", spec]),
            "git cat-file",
            max_bytes,
            read_timeout(),
        ),
    }
}

fn is_missing_object(err: &str) -> bool {
    err.contains("does not exist in")
        || err.contains("exists on disk, but not in")
        || err.contains("Not a valid object name")
        || err.contains("invalid object name")
        || err.contains("cannot use --filters")
        || err.contains("is a directory")
}

/// `<rev>:<path>` the way a checkout writes it (line endings, smudge filters), so it compares
/// with the file on disk. git-lfs is told not to download: its files come out as pointers.
pub(super) fn smudged(repo: &Path, spec: &str) -> Result<Vec<u8>, String> {
    let mut cmd = command(repo, &["cat-file", "--filters", spec]);
    cmd.env("GIT_LFS_SKIP_SMUDGE", "1");
    // A filter that fails (git-lfs configured but not installed) still leaves the stored form.
    exec(cmd, "git cat-file", &[], None, None).or_else(|_| run(repo, &["cat-file", "blob", spec]))
}

/// An LFS pointer read as text stands for its object: the object's text when it's downloaded.
pub(super) fn lfs_text(repo: &Path, f: FileText) -> FileText {
    let Some(p) = f.exists.then(|| lfs::pointer(f.text.as_bytes())).flatten() else {
        return f;
    };
    match lfs::object(repo, &p).map(|o| read_regular(&o)) {
        Some(Ok(Some(bytes))) => to_file_text(bytes),
        Some(Ok(None)) => FileText {
            too_large: true,
            exists: true,
            ..Default::default()
        },
        _ => FileText {
            lfs_missing: Some(lfs::not_downloaded(&p)),
            exists: true,
            ..Default::default()
        },
    }
}

/// Media bytes, with an LFS pointer swapped for its object.
pub(super) fn lfs_media(repo: &Path, bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    let Some(p) = lfs::pointer(&bytes) else {
        return Ok(bytes);
    };
    let object = lfs::object(repo, &p).ok_or_else(|| lfs::not_downloaded(&p))?;
    if p.size > MAX_MEDIA_BYTES {
        return Err("File is too large to preview".into());
    }
    std::fs::read(object).map_err(|e| e.to_string())
}

/// A submodule on one side of a diff. Git stores only its commit (mode 160000), which
/// `cat-file blob` can't read, so it's shown the way `git diff` does: "Subproject commit <sha>".
/// `rev` "" is the index, None the worktree.
pub(super) fn gitlink(repo: &Path, rev: Option<&str>, path: &str) -> Option<FileText> {
    // "<mode> <oid> <stage>\t<path>"; also confirms `path` is a submodule of this repo
    // before the worktree side runs git inside it.
    let staged = || -> Option<String> {
        let out = run_text(repo, &["ls-files", "-s", "--", path]).ok()?;
        let mut f = out.split_whitespace();
        (f.next()? == "160000").then(|| f.next().map(str::to_string))?
    };
    let sha = match rev {
        Some("") => staged()?,
        Some(rev) => {
            // "<mode> <type> <oid>\t<path>"
            let out = run_text(repo, &["ls-tree", rev, "--", path]).ok()?;
            let mut f = out.split_whitespace();
            (f.next()? == "160000").then(|| f.nth(1).map(str::to_string))??
        }
        None => {
            staged()?;
            let dir = repo.join(path);
            // Not checked out (no `.git`): git would walk up and report this repo's HEAD.
            if !dir.join(".git").exists() {
                return None;
            }
            let head = run_text(&dir, &["rev-parse", "HEAD"]).ok()?;
            let dirty = run(&dir, &["status", "--porcelain", "--untracked-files=no"])
                .is_ok_and(|o| !o.is_empty());
            format!("{}{}", head.trim(), if dirty { "-dirty" } else { "" })
        }
    };
    Some(FileText {
        text: format!("Subproject commit {sha}\n"),
        exists: true,
        ..Default::default()
    })
}
