//! The list of a project's versions in "Versions and changelogs": which
//! files are in it and in what order, what each is called, and how far
//! behind the installed one is. Shared by Hopper desktop and Hopper Server.

use crate::cf;
use crate::file_age::Age;
use crate::instances::Instance;

/// `all` (newest first, as the source lists it) with the files of `extra`
/// it doesn't have, each put in by its date: the installed file or an offer
/// can be one the source doesn't list for this Minecraft version. Server
/// packs are separate downloads, not versions.
pub fn with_missing(all: Vec<cf::File>, extra: impl IntoIterator<Item = cf::File>) -> Vec<cf::File> {
    let mut out: Vec<cf::File> = all.into_iter().filter(|f| f.is_server_pack != Some(true)).collect();
    for f in extra {
        if f.id == 0 || f.is_server_pack == Some(true) || out.iter().any(|o| o.id == f.id) {
            continue;
        }
        let at = out.iter().position(|o| !o.newer_than(&f)).unwrap_or(out.len());
        out.insert(at, f);
    }
    out
}

/// A file's version from its file name, else its title.
pub fn label(f: &cf::File) -> String {
    let v = crate::instance_ops::pack_version_label(&f.file_name);
    if v.is_empty() { f.display_name.clone() } else { v }
}

/// What each file is called in the list: its version, or its whole title
/// where two files share a version (a 32x and a 64x of one resource pack).
pub fn titles(files: &[cf::File]) -> Vec<String> {
    let labels: Vec<String> = files.iter().map(label).collect();
    let mut seen = std::collections::HashMap::<&str, usize>::new();
    for l in &labels {
        *seen.entry(l).or_default() += 1;
    }
    labels
        .iter()
        .zip(files)
        .map(|(l, f)| if seen[l.as_str()] > 1 && !f.display_name.is_empty() { f.display_name.clone() } else { l.clone() })
        .collect()
}

/// How many versions after the installed one the instance takes: a beta
/// doesn't count while the mod (or pack) is on releases only.
pub fn behind(inst: &Instance, project_id: u64, installed_file: u64, is_pack: bool, files: &[cf::File]) -> usize {
    let have = Age::installed(inst, project_id, installed_file, files);
    let channel = inst.settings.release_channel.max(1);
    let max = match inst.addons.iter().find(|a| a.project_id == project_id) {
        Some(a) if !is_pack => crate::install::update_max(channel, a.release_type, files.iter().any(|f| f.release_type <= channel)),
        _ => channel,
    };
    files.iter().filter(|f| f.release_type <= max && f.age().newer_than(&have)).count()
}

/// "2 releases behind" / "up to date", after "Installed 1.2.3".
pub fn behind_text(n: usize) -> String {
    match n {
        0 => "up to date".into(),
        n => format!("{} behind", crate::words::count(n, "release")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instances::Addon;

    fn file(id: u64, version: &str, release_type: u32) -> cf::File {
        cf::File {
            id,
            display_name: format!("Example {version}"),
            file_name: format!("example-{version}.jar"),
            file_date: format!("2026-01-{id:02}T10:00:00Z"),
            release_type,
            ..Default::default()
        }
    }

    fn ids(files: &[cf::File]) -> Vec<u64> {
        files.iter().map(|f| f.id).collect()
    }

    #[test]
    fn missing_files_go_in_by_age_and_server_packs_stay_out() {
        let mut server = file(8, "1.8", 1);
        server.is_server_pack = Some(true);
        let all = vec![file(9, "1.9", 1), server.clone(), file(5, "1.5", 1), file(3, "1.3", 1)];
        let out = with_missing(all, [file(7, "1.7", 2), file(1, "1.1", 1), file(5, "1.5", 1), server]);
        assert_eq!(ids(&out), [9, 7, 5, 3, 1]);
        assert_eq!(ids(&with_missing(Vec::new(), [file(4, "1.4", 1)])), [4]);
    }

    #[test]
    fn files_sharing_a_version_go_by_their_title() {
        let mut a = file(1, "1.2", 1);
        a.display_name = "Example 1.2 [32x]".into();
        let mut b = file(2, "1.2", 1);
        b.display_name = "Example 1.2 [64x]".into();
        assert_eq!(titles(&[a, b, file(3, "1.3", 1)]), ["Example 1.2 [32x]", "Example 1.2 [64x]", "1.3"]);
    }

    #[test]
    fn behind_counts_what_the_channel_takes() {
        let files = vec![file(9, "1.9", 2), file(8, "1.8", 1), file(7, "1.7", 1), file(5, "1.5", 1)];
        let mut inst = Instance { addons: vec![Addon { project_id: 1, file_id: 7, release_type: 1, ..Default::default() }], ..Default::default() };
        inst.settings.release_channel = 1;
        // The beta isn't one of them on releases only.
        assert_eq!(behind(&inst, 1, 7, false, &files), 1);
        inst.settings.release_channel = 2;
        assert_eq!(behind(&inst, 1, 7, false, &files), 2);
        // A mod with nothing but betas counts them.
        inst.settings.release_channel = 1;
        inst.addons[0].release_type = 2;
        assert_eq!(behind(&inst, 1, 7, false, &[file(9, "1.9", 2), file(7, "1.7", 2)]), 1);
        assert_eq!((behind_text(0), behind_text(1), behind_text(3)), ("up to date".into(), "1 release behind".into(), "3 releases behind".into()));
    }
}
