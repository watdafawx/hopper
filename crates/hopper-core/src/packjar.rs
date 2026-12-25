//! The one answer to "does this jar ship with the pack?".
//!
//! A modpack puts jars in an instance two ways: its manifest lists files by
//! project, and its own files (overrides) can hold jars. A jar of the second
//! kind has no project in the pack: Hopper may find none at all, may match it
//! to a Modrinth project by checksum, or CurseForge may match it to a
//! stranger's re-upload. Whatever it was matched to, it is the pack's.
//!
//! Every screen and feature asks here, so the two states never read
//! differently:
//! - [`ships`] / [`ships_row`]: is this file one of the pack's own (against
//!   the pack's list, [`crate::pack_where::shipped`]);
//! - [`is_unknown`], [`is_named`]: what a row of one says about itself;
//! - [`crate::instances::ships_with_cf_pack`]: which site's tag it carries;
//! - [`settle`]: puts its record right after a look-up on a mod site;
//! - [`crate::modpack::PackMods`]: whose mod it is on a server, which has no
//!   marks of its own.

use crate::cf;
use crate::instances::{Addon, Instance, PackRef};
use crate::modpack::PackMods;
use std::collections::HashSet;
use std::path::Path;

/// Whether the jar `file` (a name in `mods/`, on or off) is one the pack
/// ships. `shipped`: the pack's files, lower case with forward slashes.
pub fn ships(shipped: &HashSet<String>, file: &str) -> bool {
    let file = file.to_lowercase();
    shipped.contains(&format!("mods/{}", file.trim_end_matches(".disabled")))
}

/// [`ships`] for a row.
pub fn ships_row(shipped: &HashSet<String>, a: &Addon) -> bool {
    a.folder() == "mods" && ships(shipped, &a.file_name)
}

/// Whether nobody can say what a row is: no site, no link, and not a jar of
/// the pack (the pack updates that one, so it needs no source either).
/// `pack` is the instance's: a loose file marked by a pack that isn't
/// published anywhere has nothing to update it.
pub fn is_unknown(pack: Option<&PackRef>, a: &Addon) -> bool {
    a.shown_project() == 0 && a.source.is_none() && !(pack.is_some() && a.from_pack)
}

/// Whether a record says which mod its jar is. A pack's own jar can say so
/// with no project: by the mod it shows as, or by the name Hopper gave it.
pub fn is_named(a: &Addon) -> bool {
    !crate::install::is_bare(a) || a.shown_as != 0 || (a.from_pack && !a.name.is_empty())
}

/// Puts the records of the pack's own jars right after a look-up named them:
/// they are the pack's ([`crate::modpack::claim_override_jars`]), and one
/// matched to a stranger's re-upload shows as the mod it is
/// ([`crate::modpack::fix_stranger_matches`]). With `add`, a jar of the
/// pack's with no record gets one. Returns whether anything changed; the
/// caller saves.
pub(crate) fn settle(inst: &mut Instance, add: bool, find: &dyn Fn(&Path, &str, &[String]) -> Option<cf::Mod>) -> bool {
    if let Some(shipped) = crate::pack_where::shipped(inst) {
        let claimed = crate::modpack::claim_override_jars(inst, &shipped, add);
        return crate::modpack::fix_stranger_matches(inst, &shipped, find) || claimed;
    }
    // A server made from a server pack: the pack's file isn't here, only its
    // list. Its rows carry no marks, and one mark alone would make every
    // other mod "yours" (see `PackMods::Marked`), so they are only lent.
    let Some(PackMods::Files { projects, jars }) = PackMods::listed(inst) else { return false };
    let marked = inst.addons.iter().any(|a| a.from_pack);
    if !marked {
        let pack = PackMods::Files { projects, jars: jars.clone() };
        inst.addons.iter_mut().for_each(|a| a.from_pack = pack.has(a));
    }
    let claimed = crate::modpack::claim_override_jars(inst, &jars, false);
    let changed = crate::modpack::fix_stranger_matches(inst, &jars, find) || claimed;
    if !marked {
        inst.addons.iter_mut().for_each(|a| a.from_pack = false);
    }
    changed
}
