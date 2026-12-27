//! What diffs show: binary, line endings, LFS, odd paths, symlinks, submodule bumps.

use super::*;

#[test]
fn binary_crlf_and_missing_trailing_newline() {
    let sb = Sandbox::new("content");
    let r = sb.path("r");
    init(&r);
    fs::write(r.join("bin.dat"), [0u8, 1, 2, 3, 0, 5]).unwrap();
    write_commit(&r, "crlf.txt", "a\r\nb\r\nc\r\n", "crlf");
    write_commit(&r, "nonl.txt", "x\ny", "no newline");
    stage(&r, &["bin.dat".into()]).unwrap();
    commit(&r, "bin", &CommitOptions::default(), &Net::default()).unwrap();

    fs::write(r.join("bin.dat"), [0u8, 9, 9]).unwrap();
    fs::write(r.join("crlf.txt"), "a\r\nB\r\nc\r\n").unwrap();
    fs::write(r.join("nonl.txt"), "x\ny\n").unwrap();
    let wt = |p: &str| vfs::read_file(&r, p);

    let bin = diff_pair(&r, "unstaged", "bin.dat", None, None, None, None, wt).unwrap();
    assert!(bin.modified.binary && bin.rows.is_empty());

    let crlf = diff_pair(&r, "unstaged", "crlf.txt", None, None, None, None, wt).unwrap();
    let kinds: Vec<u8> = crlf.rows.iter().map(|x| x.k).collect();
    assert_eq!(kinds, vec![0, 2, 1, 0]);
    // Emphasis must not include the \r.
    assert!(crlf.rows[2].e.iter().all(|[_, end]| *end <= 1));

    let nonl = diff_pair(&r, "unstaged", "nonl.txt", None, None, None, None, wt).unwrap();
    assert!(
        nonl.rows.iter().all(|x| x.o <= 2 && x.n <= 2),
        "line counts match the frontend's split"
    );
}

#[test]
fn autocrlf_diffs_like_git() {
    let sb = Sandbox::new("autocrlf");
    let r = sb.path("r");
    init(&r);
    run(&r, &["config", "core.autocrlf", "true"]).unwrap();
    // Stored with LF, checked out (here: written) with CRLF.
    write_commit(&r, "a.txt", "a\r\nb\r\nc\r\n", "crlf");
    assert_eq!(
        run_text(&r, &["cat-file", "blob", "HEAD:a.txt"]).unwrap(),
        "a\nb\nc\n"
    );
    fs::write(r.join("a.txt"), "a\r\nB\r\nc\r\n").unwrap();
    let wt = |p: &str| vfs::read_file(&r, p);
    for kind in ["unstaged", "worktree"] {
        let pair = diff_pair(&r, kind, "a.txt", None, None, None, None, wt).unwrap();
        let kinds: Vec<u8> = pair.rows.iter().map(|x| x.k).collect();
        assert_eq!(kinds, vec![0, 2, 1, 0], "{kind}: only the changed line");
        assert!(!pair.eol_only);
    }
    stage(&r, &["a.txt".into()]).unwrap();
    commit(&r, "B", &CommitOptions::default(), &Net::default()).unwrap();
    let head = rev(&r, "HEAD");
    let pair = diff_pair(&r, "commit", "a.txt", None, Some(&head), None, None, wt).unwrap();
    assert_eq!(pair.modified.text, "a\r\nB\r\nc\r\n");
    assert_eq!(pair.rows.iter().filter(|x| x.k != 0).count(), 2);

    // Without the setting a CRLF copy of an LF file is a real change, of line endings only.
    run(&r, &["config", "core.autocrlf", "false"]).unwrap();
    write_commit(&r, "lf.txt", "x\ny\n", "lf");
    fs::write(r.join("lf.txt"), "x\r\ny\r\n").unwrap();
    let pair = diff_pair(&r, "unstaged", "lf.txt", None, None, None, None, wt).unwrap();
    assert!(pair.eol_only && pair.rows.iter().any(|x| x.k != 0));
    // Ignoring whitespace hides it, and says so.
    let pair = diff_pair(
        &r,
        "unstaged",
        "lf.txt",
        None,
        None,
        None,
        Some("amount"),
        wt,
    )
    .unwrap();
    assert!(pair.whitespace_hidden && pair.rows.iter().all(|x| x.k == 0));
}

const LFS_OID: &str = "4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393";

fn lfs_pointer(oid: &str, size: usize) -> String {
    format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n")
}

/// Pointers committed as plain files: no git-lfs needed to read what the store has or lacks.
#[test]
fn lfs_pointers_show_the_object_or_its_size() {
    let sb = Sandbox::new("lfs-pointer");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "big.bin", &lfs_pointer(LFS_OID, 13_002_342), "pointer");
    write_commit(&r, "pic.png", &lfs_pointer(LFS_OID, 5), "pointer");
    let head = rev(&r, "HEAD");
    let none = |_: &str| FileText::default();
    let pair = diff_pair(&r, "commit", "big.bin", None, Some(&head), None, None, none).unwrap();
    assert_eq!(
        pair.modified.lfs_missing.as_deref(),
        Some("LFS object not downloaded (12.4 MB)")
    );
    assert!(pair.rows.is_empty());
    let got = media(
        &r,
        "commit",
        "pic.png",
        None,
        Some(&head),
        None,
        false,
        |_| Err("unused".into()),
    );
    assert_eq!(got.unwrap_err(), "LFS object not downloaded (5 B)");

    // Once downloaded, the object stands in for the pointer on every side.
    let dir = r.join(format!(
        ".git/lfs/objects/{}/{}",
        &LFS_OID[..2],
        &LFS_OID[2..4]
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join(LFS_OID), "hello").unwrap();
    let got = media(
        &r,
        "commit",
        "pic.png",
        None,
        Some(&head),
        None,
        false,
        |_| Err("unused".into()),
    );
    assert_eq!(got.unwrap(), b"hello");
    let wt = |p: &str| vfs::read_file(&r, p);
    let pair = diff_pair(&r, "worktree", "pic.png", None, None, None, None, wt).unwrap();
    assert_eq!(
        (pair.original.text.as_str(), pair.modified.text.as_str()),
        ("hello", "hello")
    );
}

/// The real thing, when git-lfs is installed: the stored side is the object, never a download.
#[test]
fn lfs_tracked_file_diffs_as_its_content() {
    let sb = Sandbox::new("lfs");
    let r = sb.path("r");
    init(&r);
    if run(&r, &["lfs", "install", "--local"]).is_err() {
        eprintln!("git-lfs is not installed; skipping");
        return;
    }
    write_commit(
        &r,
        ".gitattributes",
        "*.png filter=lfs diff=lfs merge=lfs -text\n",
        "lfs",
    );
    write_commit(&r, "pic.png", "\u{89}PNG old", "pic");
    let stored = run(&r, &["cat-file", "blob", "HEAD:pic.png"]).unwrap();
    assert!(
        crate::lfs::pointer(&stored).is_some(),
        "stored as a pointer"
    );
    fs::write(r.join("pic.png"), "\u{89}PNG new").unwrap();
    let wt = |p: &str| vfs::read_media(&r, p);
    let before = media(&r, "unstaged", "pic.png", None, None, None, true, wt).unwrap();
    assert_eq!(before, "\u{89}PNG old".as_bytes());

    // Gone from the store (a partial clone, say): it says so rather than fetching it.
    let oid = crate::lfs::pointer(&stored).unwrap().oid;
    let common = r.join(".git/lfs/objects");
    fs::remove_file(common.join(&oid[..2]).join(&oid[2..4]).join(&oid)).unwrap();
    let err = media(&r, "unstaged", "pic.png", None, None, None, true, wt).unwrap_err();
    assert!(err.starts_with("LFS object not downloaded"), "{err}");
}

#[test]
fn paths_with_spaces_unicode_and_renames() {
    let sb = Sandbox::new("paths");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "dir with space/ümlaut é.txt", "1\n2\n", "odd names");
    run(
        &r,
        &[
            "mv",
            "dir with space/ümlaut é.txt",
            "dir with space/renamed ü.txt",
        ],
    )
    .unwrap();
    fs::write(r.join("dir with space/renamed ü.txt"), "1\n2\n3\n").unwrap();
    let st = status(&r).unwrap();
    let staged = st
        .staged
        .iter()
        .find(|f| f.status == "R")
        .expect("staged rename");
    assert_eq!(staged.path, "dir with space/renamed ü.txt");
    assert_eq!(
        staged.old_path.as_deref(),
        Some("dir with space/ümlaut é.txt")
    );
    let unstaged = st
        .unstaged
        .iter()
        .find(|f| f.path == "dir with space/renamed ü.txt")
        .expect("worktree edit");
    assert_eq!((unstaged.additions, unstaged.deletions), (Some(1), Some(0)));
    let listing = vfs::list_dir(&r, "dir with space").unwrap();
    assert_eq!(listing[0].name, "renamed ü.txt");
}

/// git runs in English (the app reads its messages) and UTF-8, so a translated git can't
/// break the checks, and non-ASCII names and messages still come back as written.
#[test]
fn english_git_keeps_utf8_names_and_messages() {
    use crate::process::search_path;
    use std::ffi::OsStr;
    let cmd = command(Path::new("."), &["status"]);
    let env: Vec<_> = cmd.get_envs().collect();
    let lc_all = OsStr::new("LC_ALL");
    let language = OsStr::new("LANGUAGE");
    assert!(env.contains(&(lc_all, Some(OsStr::new("en_US.UTF-8")))));
    assert!(env.contains(&(language, None)), "LANGUAGE is cleared");

    let sb = Sandbox::new("utf8");
    let r = sb.path("r");
    init(&r);
    let (path, message) = ("şehir/ağaç 🌳.txt", "Grüße, çay ve 日本語 🎉");
    write_commit(&r, path, "x\n", message);
    let head = &log(&r, None, 0, 1).unwrap()[0];
    assert_eq!(head.subject, message);
    let files = commit_files(&r, &head.sha).unwrap();
    assert_eq!(files[0].path, path);
    fs::write(r.join(path), "y\n").unwrap();
    assert_eq!(status(&r).unwrap().unstaged[0].path, path);
    let outside = sb.path("plain");
    fs::create_dir_all(&outside).unwrap();
    assert_eq!(toplevel(&outside).unwrap_err(), NOT_A_REPO);

    // A German setup (Homebrew's git ships its translations) still gets English.
    let mut german = std::process::Command::new("git");
    german
        .env("LANGUAGE", "de")
        .env("LANG", "de_DE.UTF-8")
        .env("LC_ALL", "de_DE.UTF-8")
        .env("PATH", search_path())
        .current_dir(&outside)
        .args(["rev-parse", "--show-toplevel"]);
    let out = in_english(&mut german).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("not a git repository"), "{err}");
}

#[cfg(unix)]
#[test]
fn symlinks_cannot_escape_the_repo() {
    let sb = Sandbox::new("escape");
    let r = sb.path("r");
    init(&r);
    let outside = sb.path("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("secret.txt"), "secret").unwrap();
    std::os::unix::fs::symlink(&outside, r.join("link")).unwrap();

    assert!(
        !vfs::read_file(&r, "link/secret.txt").exists,
        "read through a symlink"
    );
    assert!(
        vfs::write_file(&r, "link/secret.txt", "pwned").is_err(),
        "overwrite through a symlink"
    );
    assert!(
        vfs::write_file(&r, "link/new.txt", "pwned").is_err(),
        "create through a symlinked parent"
    );
    assert!(
        vfs::create_file(&r, "link/new/x.txt").is_err(),
        "create folders through a symlinked parent"
    );
    assert!(!outside.join("new.txt").exists() && !outside.join("new").exists());
    assert_eq!(
        fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "secret"
    );
    // Normal writes, including new files in new-ish places, still work.
    vfs::write_file(&r, "ok.txt", "fine").unwrap();
}

#[cfg(unix)]
#[test]
fn a_symlink_diffs_as_its_target_path() {
    let sb = Sandbox::new("linkdiff");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "a\n", "a");
    write_commit(&r, "b.txt", "b\n", "b");
    std::os::unix::fs::symlink("a.txt", r.join("link")).unwrap();
    stage(&r, &["link".into()]).unwrap();
    commit(&r, "link", &CommitOptions::default(), &Net::default()).unwrap();

    fs::remove_file(r.join("link")).unwrap();
    std::os::unix::fs::symlink("b.txt", r.join("link")).unwrap();
    let wt = |p: &str| vfs::read_diff_side(&r, p);
    let pair = diff_pair(&r, "unstaged", "link", None, None, None, None, wt).unwrap();
    assert_eq!(
        (pair.original.text.as_str(), pair.modified.text.as_str()),
        ("a.txt", "b.txt")
    );
    // The file view still opens what it points to.
    assert_eq!(vfs::read_file(&r, "link").text, "b\n");

    // One pointing out of the repo is a path like any other, not a deleted file.
    let outside = sb.path("outside.txt");
    fs::write(&outside, "secret").unwrap();
    std::os::unix::fs::symlink(&outside, r.join("out")).unwrap();
    let out = vfs::read_diff_side(&r, "out");
    assert!(out.exists && out.text == outside.to_string_lossy());
}

#[test]
fn git_internals_are_off_limits() {
    let sb = Sandbox::new("dotgit");
    let r = sb.path("r");
    init(&r);
    for p in [
        ".git/config",
        ".GIT/config",
        "sub/.git/hooks/pre-commit",
        ".git/hooks/pre-commit",
    ] {
        assert!(vfs::write_file(&r, p, "x").is_err(), "{p}");
    }
    assert!(!vfs::read_file(&r, ".git/config").exists);
    assert_ne!(fs::read_to_string(r.join(".git/config")).unwrap(), "x");
}

#[test]
fn special_and_non_utf8_files_are_safe() {
    let sb = Sandbox::new("special");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "x.txt", "x\n", "base");
    // An untracked FIFO would block a naive read forever.
    assert!(std::process::Command::new("mkfifo")
        .arg(r.join("pipe"))
        .status()
        .unwrap()
        .success());
    // git skips non-regular files; what matters is that nothing blocks on the pipe.
    status(&r).unwrap();
    assert!(!vfs::read_file(&r, "pipe").exists);

    fs::write(r.join("latin1.txt"), [b'c', b'a', b'f', 0xE9, b'\n']).unwrap();
    let f = vfs::read_file(&r, "latin1.txt");
    assert!(f.exists && f.lossy);
    assert!(!vfs::read_file(&r, "x.txt").lossy);

    // UTF-16 with its byte order mark, either way round: text, read-only.
    let le: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain("hé\n".encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let be: Vec<u8> = [0xFE, 0xFF]
        .into_iter()
        .chain("hé\n".encode_utf16().flat_map(u16::to_be_bytes))
        .collect();
    for bytes in [le, be] {
        fs::write(r.join("utf16.txt"), bytes).unwrap();
        let f = vfs::read_file(&r, "utf16.txt");
        assert!(!f.binary && f.lossy && f.text == "hé\n");
    }
    // UTF-32LE starts the same way; so can any binary file.
    fs::write(r.join("utf32.txt"), [0xFF, 0xFE, 0, 0, b'h', 0, 0, 0]).unwrap();
    assert!(vfs::read_file(&r, "utf32.txt").binary);
}

#[test]
fn submodule_bump_diffs_as_subproject_commits() {
    let sb = Sandbox::new("subdiff");
    let r = repo_with_submodule(&sb);
    let sub = r.join("sub");
    identity(&sub);
    let old = run(&sub, &["rev-parse", "HEAD"]).unwrap();
    let old = String::from_utf8_lossy(&old).trim().to_string();
    write_commit(&sub, "l.txt", "l2\n", "bump");
    let new = run(&sub, &["rev-parse", "HEAD"]).unwrap();
    let new = String::from_utf8_lossy(&new).trim().to_string();
    let read = |p: &str| vfs::read_file(&r, p);

    let pair = diff_pair(&r, "unstaged", "sub", None, None, None, None, read).unwrap();
    assert_eq!(pair.original.text, format!("Subproject commit {old}\n"));
    assert_eq!(pair.modified.text, format!("Subproject commit {new}\n"));
    assert!(pair.rows.iter().any(|row| row.k != 0));

    fs::write(sub.join("l.txt"), "dirty\n").unwrap();
    let pair = diff_pair(&r, "unstaged", "sub", None, None, None, None, read).unwrap();
    assert_eq!(
        pair.modified.text,
        format!("Subproject commit {new}-dirty\n")
    );

    stage(&r, &["sub".into()]).unwrap();
    commit(&r, "bump sub", &CommitOptions::default(), &Net::default()).unwrap();
    let head = log(&r, None, 0, 1).unwrap().remove(0).sha;
    let pair = diff_pair(&r, "commit", "sub", None, Some(&head), None, None, read).unwrap();
    assert_eq!(pair.original.text, format!("Subproject commit {old}\n"));
    assert_eq!(pair.modified.text, format!("Subproject commit {new}\n"));
    // A plain directory is still not a submodule.
    assert!(
        !diff_pair(&r, "unstaged", "nope", None, None, None, None, read)
            .unwrap()
            .modified
            .exists
    );
}

#[test]
fn two_files_of_the_working_tree_diff_against_each_other() {
    let sb = Sandbox::new("files-diff");
    let r = sb.path("r");
    init(&r);
    fs::write(r.join("a.txt"), "1\n2\n").unwrap();
    fs::write(r.join("b.txt"), "1\nB\n").unwrap();
    let pair = diff_pair(&r, "files", "b.txt", Some("a.txt"), None, None, None, |p| {
        vfs::read_diff_side(&r, p)
    })
    .unwrap();
    assert_eq!(
        (pair.original.text.as_str(), pair.modified.text.as_str()),
        ("1\n2\n", "1\nB\n")
    );
    let outside = diff_pair(&r, "files", "b.txt", Some("../x"), None, None, None, |p| {
        vfs::read_diff_side(&r, p)
    })
    .unwrap();
    assert!(!outside.original.exists);
}

/// A plain folder has no HEAD: an image's before is the file itself, as its text diff's is, so
/// it doesn't show as added.
#[test]
fn concurrent_plain_folder_reads_share_a_cold_cache() {
    let sb = Sandbox::new("plaincache");
    let dir = sb.path("empty.git");
    let start = std::sync::Barrier::new(3);
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                start.wait();
                crate::git::ensure_empty_repo(&dir).unwrap();
                let bare =
                    crate::git::run_text(&dir, &["rev-parse", "--is-bare-repository"]).unwrap();
                assert_eq!(bare.trim(), "true");
            });
        }
    });
}

#[test]
fn a_plain_folders_image_is_its_own_before() {
    use std::sync::Arc;
    let sb = Sandbox::new("plainmedia");
    let dir = sb.path("plain");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("pic.png"), b"\x89PNG").unwrap();
    let core = crate::Core::new(Arc::new(|_| {}));
    *core.repo.lock().unwrap() = Some(dir.canonicalize().unwrap());
    let side = |original| {
        crate::api::files::media(
            &core,
            "worktree".into(),
            "pic.png".into(),
            None,
            None,
            None,
            original,
        )
    };
    assert_eq!(side(true).unwrap(), b"\x89PNG");
    assert_eq!(side(false).unwrap(), b"\x89PNG");
}

/// A view's handle keeps to its own repo once the window opens another: the same path means
/// another file there. It's confined to its repo as the open one is.
#[test]
fn a_handle_at_a_repo_stays_on_it() {
    use crate::api::{changes, files, repo};
    let sb = Sandbox::new("core-at");
    let (a, b) = (sb.path("a"), sb.path("b"));
    for r in [&a, &b] {
        init(r);
        write_commit(r, "README.md", "same\n", "one");
    }
    let core = crate::Core::new(std::sync::Arc::new(|_| {}));
    let open = |r: &std::path::Path| {
        repo::open_repo(&core, r.to_string_lossy().into_owned()).unwrap();
    };
    open(&a);
    let (here, following) = (core.here(), core.at(core.repo().unwrap()));
    open(&b);
    files::write_file(&here, "README.md".into(), "typed in a\n".into()).unwrap();
    files::write_file(&following, "new/only-a.txt".into(), "a\n".into()).unwrap();
    assert_eq!(
        fs::read_to_string(a.join("README.md")).unwrap(),
        "typed in a\n"
    );
    assert_eq!(fs::read_to_string(b.join("README.md")).unwrap(), "same\n");
    assert!(!b.join("new").exists());
    // Git too: the index written is its own repo's.
    changes::stage(&here, vec!["README.md".into()], false).unwrap();
    let staged = |core: &crate::Core| changes::status(core).unwrap().staged.len();
    assert_eq!((staged(&here), staged(&core)), (1, 0));
    // The app's own handle follows the open one, and no handle leaves its repo.
    assert_eq!(core.repo().unwrap(), b.canonicalize().unwrap());
    assert!(files::write_file(&here, "../b/README.md".into(), "x".into()).is_err());
    assert!(files::write_file(&here, ".git/config".into(), "x".into()).is_err());
    // With none open it follows whatever opens next.
    let none = crate::Core::new(std::sync::Arc::new(|_| {}));
    let follows = none.here();
    assert!(follows.repo().is_err());
    repo::open_repo(&none, a.to_string_lossy().into_owned()).unwrap();
    assert_eq!(follows.repo().unwrap(), a.canonicalize().unwrap());
}

/// A save keeps what the file is besides its text: its mode, its other names, the link to it and
/// its attributes.
#[cfg(unix)]
#[test]
fn a_save_keeps_the_file_itself() {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let sb = Sandbox::new("save-keeps");
    let r = sb.path("r");
    init(&r);
    let file = r.join("run.sh");
    fs::write(&file, "a longer text than the next\n").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o750)).unwrap();
    fs::hard_link(&file, r.join("twin.sh")).unwrap();
    std::os::unix::fs::symlink("run.sh", r.join("link.sh")).unwrap();
    let before = fs::metadata(&file).unwrap();
    #[cfg(target_os = "macos")]
    let tag = |write: bool| {
        let mut c = std::process::Command::new("/usr/bin/xattr");
        if write {
            c.args(["-w", "com.example.tag", "red"]);
        } else {
            c.args(["-p", "com.example.tag"]);
        }
        String::from_utf8(c.arg(&file).output().unwrap().stdout).unwrap()
    };
    #[cfg(target_os = "macos")]
    tag(true);
    vfs::write_file(&r, "link.sh", "short\n").unwrap();
    for name in ["run.sh", "twin.sh", "link.sh"] {
        assert_eq!(
            fs::read_to_string(r.join(name)).unwrap(),
            "short\n",
            "{name}"
        );
    }
    let after = fs::metadata(&file).unwrap();
    assert_eq!(
        (after.ino(), after.mode(), after.nlink()),
        (before.ino(), before.mode(), 2)
    );
    assert!(fs::symlink_metadata(r.join("link.sh"))
        .unwrap()
        .is_symlink());
    #[cfg(target_os = "macos")]
    assert_eq!(tag(false).trim(), "red");
}

/// A write cut short (here by a size limit, as by a full disk) leaves the old text, and no
/// half of a new file.
#[cfg(unix)]
#[test]
fn a_save_that_fails_leaves_the_file_as_it_was() {
    let sb = Sandbox::new("save-fails");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "notes.md", "mine\n", "one");
    // Each test is a process of its own: the limit goes with it.
    unsafe {
        libc::signal(libc::SIGXFSZ, libc::SIG_IGN);
        let limit = libc::rlimit {
            rlim_cur: 4096,
            rlim_max: libc::RLIM_INFINITY,
        };
        assert_eq!(libc::setrlimit(libc::RLIMIT_FSIZE, &limit), 0);
    }
    let long = "x".repeat(100_000);
    assert!(vfs::write_file(&r, "notes.md", &long).is_err());
    assert_eq!(fs::read_to_string(r.join("notes.md")).unwrap(), "mine\n");
    assert!(vfs::write_file(&r, "new.md", &long).is_err());
    assert!(!r.join("new.md").exists());
}

/// Quick open's list holds only files there are to open: no worktree or repository inside, no
/// link to a folder, and nothing a sparse checkout left out.
#[cfg(unix)]
#[test]
fn the_file_list_holds_only_files() {
    use std::os::unix::fs::symlink;
    let sb = Sandbox::new("only-files");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "kept/a.txt", "a\n", "a");
    write_commit(&r, "left/b.txt", "b\n", "b");
    write_commit(&r, "left/c.txt", "c\n", "c");
    symlink("kept", r.join("folder-link")).unwrap();
    symlink("kept/a.txt", r.join("file-link")).unwrap();
    stage(&r, &["folder-link".into(), "file-link".into()]).unwrap();
    commit(&r, "links", &CommitOptions::default(), &Net::default()).unwrap();
    symlink("kept", r.join("new-link")).unwrap();
    init(&r.join("nested"));
    run(&r, &["worktree", "add", "-q", "wt"]).unwrap();
    fs::write(r.join("new.txt"), "n\n").unwrap();
    let list = || {
        let mut files = vfs::list_files(&r).unwrap();
        files.sort();
        files
    };
    let kept = [
        "file-link",
        "kept/a.txt",
        "left/b.txt",
        "left/c.txt",
        "new.txt",
    ];
    assert_eq!(list(), kept);

    let cone = ["file-link", "folder-link", "kept/*"];
    let set = ["sparse-checkout", "set", "--no-cone"];
    run(&r, &[&set[..], &cone].concat()).unwrap();
    assert!(!r.join("left").exists());
    assert_eq!(list(), ["file-link", "kept/a.txt", "new.txt"]);
    // One of those made again by hand is there to open.
    fs::create_dir(r.join("left")).unwrap();
    fs::write(r.join("left/b.txt"), "again\n").unwrap();
    assert_eq!(list(), ["file-link", "kept/a.txt", "left/b.txt", "new.txt"]);
}

/// A side that can't be read is an error, not a file added or deleted whole: an object missing
/// from a damaged or partial clone, a file without read permission. One that isn't there is absent.
#[test]
fn a_side_that_cant_be_read_is_an_error() {
    let sb = Sandbox::new("unreadable");
    let r = sb.path("r");
    init(&r);
    write_commit(&r, "a.txt", "one\n", "base");
    fs::write(r.join("a.txt"), "two\n").unwrap();
    fs::write(r.join("new.txt"), "new\n").unwrap();
    let pair = |kind: &str, path: &str, sha: Option<&str>| {
        diff_pair(&r, kind, path, None, sha, None, None, |p| {
            vfs::read_diff_side(&r, p)
        })
    };
    let head = rev(&r, "HEAD");
    // Absent, in every way a side can be.
    for (kind, path, sha) in [
        ("unstaged", "new.txt", None),
        ("worktree", "new.txt", None),
        ("staged", "never.txt", None),
        ("commit", "a.txt", Some(head.as_str())),
    ] {
        let p = pair(kind, path, sha).unwrap();
        assert!(!p.original.exists, "{kind} {path}");
    }

    #[cfg(unix)]
    if unsafe { libc::geteuid() } != 0 {
        use std::os::unix::fs::PermissionsExt;
        let mode = |m| fs::set_permissions(r.join("a.txt"), fs::Permissions::from_mode(m)).unwrap();
        mode(0o000);
        let err = pair("unstaged", "a.txt", None).err();
        mode(0o644);
        assert!(err.unwrap().contains("a.txt can't be read"));
    }

    let oid = rev(&r, "HEAD:a.txt");
    fs::remove_file(r.join(".git/objects").join(&oid[..2]).join(&oid[2..])).unwrap();
    for kind in ["unstaged", "staged", "worktree"] {
        assert!(pair(kind, "a.txt", None).is_err(), "{kind}");
    }
    assert!(text_at(&r, &head, "a.txt").is_err());
}
