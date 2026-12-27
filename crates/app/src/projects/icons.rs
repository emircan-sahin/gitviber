use super::*;
use gpui_kit::component::{
    WindowExt as _,
    input::{Input, InputEvent, InputState},
};
use std::hash::{Hash as _, Hasher as _};
use std::io::{Cursor, Read as _};
use std::path::Path;

enum Source {
    File(PathBuf),
    Website(String),
}

/// A file of the project's or the user's, only up to what an icon can be. `rel` can't lead out
/// of `root` by a link.
fn read(root: &Path, rel: &str) -> Option<Vec<u8>> {
    let path = gitviber_core::fs::resolve(root, rel).ok()?;
    if !path.is_file() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut data = Vec::new();
    file.take(8 * 1024 * 1024 + 1).read_to_end(&mut data).ok()?;
    (data.len() <= 8 * 1024 * 1024).then_some(data)
}

/// Keeps `png` in `dir` under its own hash, which it gives back.
fn keep(dir: &Path, png: &[u8]) -> Option<u64> {
    let mut hash = std::hash::DefaultHasher::new();
    png.hash(&mut hash);
    let key = hash.finish();
    gitviber_ui::store::write_atomic_bytes(&dir.join(format!("{key}.png")), png).ok()?;
    Some(key)
}

/// Where the chosen pictures are kept.
fn chosen_dir() -> PathBuf {
    gitviber_ui::store::config_dir().join("project-icons")
}

/// Where the ones found by themselves are, apart so the unused can go.
pub(super) fn found_dir() -> PathBuf {
    chosen_dir().join("auto")
}

/// The picture at `rel` in the project at `root`, kept, if it's near enough square to stand for
/// it: a wide wordmark is unreadable on a tile.
pub(super) fn found_id(root: &Path, rel: &Path) -> Option<u64> {
    let png = thumbnail(read(root, rel.to_str()?)?)?;
    let (w, h) = image::ImageReader::with_format(Cursor::new(&png), image::ImageFormat::Png)
        .into_dimensions()
        .ok()?;
    (w * 2 <= h * 3 && h * 2 <= w * 3)
        .then(|| keep(&found_dir(), &png))
        .flatten()
}

fn image_id(source: Source) -> Option<u64> {
    let bytes = match source {
        Source::File(path) => read(path.parent()?, path.file_name()?.to_str()?)?,
        Source::Website(url) => api::app::project_favicon(&url)?,
    };
    keep(&chosen_dir(), &thumbnail(bytes)?)
}
fn thumbnail(bytes: Vec<u8>) -> Option<Vec<u8>> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    if !matches!(
        reader.format(),
        Some(
            image::ImageFormat::Png
                | image::ImageFormat::Jpeg
                | image::ImageFormat::WebP
                | image::ImageFormat::Ico
        )
    ) {
        return None;
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(80 * 1024 * 1024);
    reader.limits(limits);
    let img = reader.decode().ok()?.thumbnail(96, 96);
    let mut png = Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

#[test]
fn project_tile_converts_icons_and_rejects_unknown_data() {
    let mut ico = Cursor::new(Vec::new());
    image::DynamicImage::new_rgba8(128, 128)
        .write_to(&mut ico, image::ImageFormat::Ico)
        .unwrap();
    let bytes = thumbnail(ico.into_inner()).unwrap();
    assert_eq!(image::load_from_memory(&bytes).unwrap().width(), 96);
    assert!(thumbnail(b"<html>Not an icon</html>".to_vec()).is_none());
}

// File decoding and site fetches may finish in a different order than the user's choices.
#[derive(Default)]
struct Pending(HashMap<String, Rc<()>>);
impl Global for Pending {}
impl Pending {
    fn start(&mut self, project: &str) -> Rc<()> {
        let ticket = Rc::new(());
        self.0.insert(project.to_owned(), ticket.clone());
        ticket
    }
    fn finish(&mut self, project: &str, ticket: &Rc<()>) -> bool {
        if !self.0.get(project).is_some_and(|t| Rc::ptr_eq(ticket, t)) {
            return false;
        }
        self.0.remove(project);
        true
    }
}
pub(super) fn reset(project: &str, cx: &mut App) {
    cx.default_global::<Pending>().0.remove(project);
    UiState::update(cx, |s| {
        s.project_org.icons.remove(project);
    });
}

#[test]
fn late_icons_cannot_overwrite_newer_choices() {
    let mut pending = Pending::default();
    let first = pending.start("app");
    let second = pending.start("app");
    assert!(!pending.finish("app", &first));
    assert!(pending.finish("app", &second));
    assert!(pending.0.is_empty());
}

fn set(project: String, source: Source, cx: &mut App) {
    let ticket = cx.default_global::<Pending>().start(&project);
    let website = matches!(source, Source::Website(_));
    cx.spawn(async move |cx| {
        let id = cx.background_spawn(async move { image_id(source) }).await;
        cx.update(|cx| {
            if !cx.default_global::<Pending>().finish(&project, &ticket) {
                return;
            }
            if let Some(id) = id {
                UiState::update(cx, |s| {
                    if s.recent_projects.contains(&project) {
                        s.project_org.icons.insert(project, id);
                    }
                });
            } else {
                toast(
                    Toast::info(if website {
                        "No supported website icon found. Kept the current tile."
                    } else {
                        "Choose a PNG, JPEG, WebP or ICO up to 8 MB and 4096 × 4096."
                    }),
                    cx,
                );
            }
        });
    })
    .detach();
}

pub(super) fn choose(project: String, cx: &mut App) {
    let picked = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some("Choose Project Image".into()),
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(files))) = picked.await
            && let Some(path) = files.into_iter().next()
        {
            cx.update(|cx| set(project, Source::File(path), cx));
        }
    })
    .detach();
}
pub(super) fn website(project: String, w: &mut Window, cx: &mut App) {
    let url = cx.new(|cx| InputState::new(w, cx).placeholder("https://example.com"));
    let first = std::cell::Cell::new(true);
    let named = project.clone();
    // Enter in the field is "Use icon".
    let sub = w.subscribe(&url, cx, move |url, e: &InputEvent, w, cx| {
        let site = url.read(cx).value().trim().to_string();
        if let InputEvent::PressEnter { .. } = e
            && !site.is_empty()
        {
            w.close_dialog(cx);
            set(named.clone(), Source::Website(site), cx);
        }
    });
    w.open_dialog(cx, move |d, w, cx| {
        let _keep = &sub;
        if first.replace(false) {
            url.update(cx, |i, cx| i.focus(w, cx));
        }
        let name = project.clone();
        let weak = url.downgrade();
        d.title("Use website icon")
            .w(px(380.))
            .on_ok(gitviber_ui::widgets::form_enter)
            .child(Input::new(&url))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(cx.app_theme().muted_foreground)
                    .child("Fetch the site’s icon once over HTTPS. Only the image is saved."),
            )
            .child(
                Button::new("fetch-favicon")
                    .primary()
                    .label("Use icon")
                    .on_click(move |_, w, cx| {
                        if let Some(input) = weak.upgrade() {
                            let site = input.read(cx).value().to_string();
                            w.close_dialog(cx);
                            set(name.clone(), Source::Website(site), cx);
                        }
                    }),
            )
    });
}
