//! Static assets (file icons, Lucide icon bundle, app logo, and fonts) split into a leaf crate
//! so edits to `gitviber-ui` do not re-parse and re-codegen ~18k lines of static SVG tables.

extern crate gpui_kit as gpui;

pub mod assets;
pub mod avatars;
pub mod file_icon;
pub mod fonts;
