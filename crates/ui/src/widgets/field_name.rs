//! What a text field is called where only the field itself is at hand (dictation's "→ Summary"),
//! for one whose placeholder is no name for it.

use std::collections::HashMap;

use gpui_kit::{App, Entity, EntityId, Global, SharedString};

#[derive(Default)]
struct FieldNames(HashMap<EntityId, SharedString>);

impl Global for FieldNames {}

/// Calls `field` (an input's state) `name` for as long as it lives. Once per field.
pub fn name_field<T: 'static>(field: &Entity<T>, name: impl Into<SharedString>, cx: &mut App) {
    let id = field.entity_id();
    cx.default_global::<FieldNames>().0.insert(id, name.into());
    cx.observe_release(field, move |_, cx| {
        cx.default_global::<FieldNames>().0.remove(&id);
    })
    .detach();
}

pub fn field_name(field: EntityId, cx: &App) -> Option<SharedString> {
    cx.try_global::<FieldNames>()?.0.get(&field).cloned()
}
