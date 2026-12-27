//! Static assets (file icons, Lucide icon bundle, app logo, and fonts) split into a leaf crate
//! so edits to `gitviber-ui` do not re-parse and re-codegen ~18k lines of static SVG tables.

// Not used: Cargo.toml names them for their features, so that every `-p` choice shares one build. This keeps
// cargo's unused_dependencies lint, which has no list of exceptions, on for all other dependencies.
use base64 as _;
use httparse as _;

extern crate gpui_kit as gpui;

pub mod assets;
pub mod avatars;
pub mod file_icon;
pub mod fonts;
