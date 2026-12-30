//! What a Mods tab says when required mods are missing: the same rows, title
//! and "Install all" list on desktop and Hopper Server. The check itself is
//! [`crate::deps::missing`].

use crate::deps::Missing;
use serde::{Deserialize, Serialize};

/// The missing mods worth a warning. Wrong versions are warned about when an
/// update causes them; packs often ship a few that run anyway.
pub fn required(list: Vec<Missing>) -> Vec<Missing> {
    list.into_iter().filter(|m| m.wrong_version.is_none()).collect()
}

/// The notice's title for `n` missing requirements. After a start that worked
/// with these mods it only reports them.
pub fn title(n: usize, loaded_fine: bool) -> String {
    if loaded_fine {
        format!("{n} mod{} list{} a requirement that isn't installed", if n == 1 { "" } else { "s" }, if n == 1 { "s" } else { "" })
    } else {
        format!("{n} required mod{} missing", if n == 1 { " is" } else { "s are" })
    }
}

/// The mod ids Install can download: those no turned-off jar provides.
pub fn installable<'a>(missing: impl IntoIterator<Item = &'a Missing>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in missing {
        if m.disabled_provider.is_none() && !out.contains(&m.needs) {
            out.push(m.needs.clone());
        }
    }
    out
}

/// One row per mod, naming everything it lacks.
pub fn by_mod<'a>(missing: impl IntoIterator<Item = &'a Missing>) -> Vec<(&'a str, Vec<&'a Missing>)> {
    let mut out: Vec<(&str, Vec<&Missing>)> = Vec::new();
    for m in missing {
        match out.iter_mut().find(|(name, _)| *name == m.mod_name) {
            Some((_, v)) => v.push(m),
            None => out.push((&m.mod_name, vec![m])),
        }
    }
    out
}

/// What Hopper Server's page shows, worked out by the panel.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub title: String,
    pub rows: Vec<Row>,
    /// The ids "Install all" downloads.
    pub install: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// The installed mod that lacks something, and its jar.
    pub name: String,
    pub file: String,
    pub needs: Vec<Missing>,
}

/// `None` when nothing required is missing.
pub fn report(missing: &[Missing], loaded_fine: bool) -> Option<Report> {
    let list = required(missing.to_vec());
    if list.is_empty() {
        return None;
    }
    Some(Report {
        title: title(list.len(), loaded_fine),
        rows: by_mod(&list)
            .into_iter()
            .map(|(name, needs)| Row { name: name.to_string(), file: needs[0].file_name.clone(), needs: needs.into_iter().cloned().collect() })
            .collect(),
        install: installable(&list),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(by: &str, needs: &str) -> Missing {
        Missing { mod_name: by.into(), file_name: format!("{by}.jar"), needs: needs.into(), versions: "*".into(), disabled_provider: None, wrong_version: None }
    }

    #[test]
    fn report_groups_by_mod_and_lists_what_install_can_get() {
        let mut off = m("A", "lib");
        off.disabled_provider = Some("lib.jar.disabled".into());
        let mut old = m("B", "core");
        old.wrong_version = Some(("core.jar".into(), "1.0".into()));
        let list = [m("A", "ui"), off, m("B", "ui"), old];
        let r = report(&list, false).unwrap();
        assert_eq!(r.title, "3 required mods are missing");
        assert_eq!(r.rows.iter().map(|x| (x.name.as_str(), x.needs.len())).collect::<Vec<_>>(), [("A", 2), ("B", 1)]);
        assert_eq!(r.install, ["ui"]);
    }

    #[test]
    fn only_a_wrong_version_is_no_report() {
        let mut old = m("B", "core");
        old.wrong_version = Some(("core.jar".into(), "1.0".into()));
        assert_eq!(report(&[old], false), None);
        assert_eq!(report(&[], false), None);
        assert_eq!(title(1, true), "1 mod lists a requirement that isn't installed");
    }
}
