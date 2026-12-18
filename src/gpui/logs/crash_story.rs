//! A mod named on a crash card or a notice: its icon and name, opening the
//! mod peek. The card itself is crash_card.rs.

use crate::store::{Store, StoreEvent};
use crate::widgets;
use gpui_kit::component::StyledExt as _;
use gpui_kit::*;
use std::path::Path;

/// A mod by its jar: icon and name, opening the mod peek on click.
pub(crate) fn mod_ref(store: &Entity<Store>, root: &Path, file: &str, key: &str, cx: &App) -> AnyElement {
    mod_link_of(store, root, file, key, cx).font_semibold().into_any_element()
}

/// [`mod_ref`] that may shrink (name ends in an ellipsis) when the line is narrow.
pub(super) fn mod_link_of(store: &Entity<Store>, root: &Path, file: &str, key: &str, cx: &App) -> Stateful<Div> {
    let s = store.read(cx);
    let bare = file.trim_end_matches(".disabled");
    let a = s.instance(root).and_then(|i| i.addons.iter().find(|a| a.file_name.eq_ignore_ascii_case(bare)));
    let name = a
        .map(|a| a.name.clone())
        .filter(|n| !n.is_empty())
        .or_else(|| hopper::crashdetect::jar_known_name(&root.join("mods"), file))
        .unwrap_or_else(|| format!("Unknown mod · file {bare}"));
    let icon = a.and_then(|a| s.image(&a.icon)).map(Path::to_path_buf);
    let pid = a.map_or(0, |a| a.project_id);
    let (store2, root2) = (store.clone(), root.to_path_buf());
    widgets::mod_link(
        ElementId::Name(format!("crash-story:{key}").into()),
        name,
        icon.as_deref(),
        pid,
        move |project, _, cx| {
            let root = root2.clone();
            store2.update(cx, |_, cx| cx.emit(StoreEvent::Peek { root, project }));
        },
        cx,
    )
}

pub(super) use crate::crash_view::{sentence, words};
