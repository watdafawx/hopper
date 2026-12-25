//! A small CurseForge pack that ships one jar loose in its own files, in the
//! two states such a jar can be in: no site named it (`Bare`), and matched
//! to a Modrinth project by its checksum (`Matched`). Each test runs both
//! through one feature: the pack's jar must read the same way in both.

use super::cc_fixture::{hashes, instance, jar, row, scratch};
use super::*;
use crate::packjar::{is_named, is_unknown, settle, ships, ships_row};

const LOOSE: &str = "gadgets-1.21.1-1.2.0.jar";
const NEWER: &str = "gadgets-1.21.1-1.3.0.jar";
const PACK: u64 = 1000002;
const LISTED: u64 = 324717;
const MR: &str = "GADGET01";

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Bare,
    Matched,
}
const BOTH: [State; 2] = [State::Bare, State::Matched];

fn loose_row(state: State) -> Addon {
    let mut a = row(LOOSE, "Gadgets", 0, 0, true);
    if state == State::Matched {
        a.project_id = crate::modrinth::num_id(MR);
        a.file_id = crate::modrinth::num_id("GADGETV2");
        a.mr_project = MR.into();
        a.mr_version = "GADGETV2".into();
    }
    a.author = "Maker".into();
    a.page = "https://modrinth.com/mod/gadgets".into();
    a.icon = "https://cdn.modrinth.com/gadgets.png".into();
    a.env = "both".into();
    a
}

/// A pack zip: `jars` in its own files, one mod listed.
fn pack_zip(at: &Path, version: &str, jars: &[(&str, &str)]) {
    let tmp = at.with_extension("jar-tmp");
    fs::create_dir_all(at.parent().unwrap()).unwrap();
    let mut z = zip::ZipWriter::new(fs::File::create(at).unwrap());
    z.start_file::<_, ()>("manifest.json", Default::default()).unwrap();
    z.write_all(manifest(version).as_bytes()).unwrap();
    for (name, v) in jars {
        jar(&tmp, "gadgets", v, "Gadgets");
        z.start_file::<_, ()>(format!("overrides/mods/{name}"), Default::default()).unwrap();
        z.write_all(&fs::read(&tmp).unwrap()).unwrap();
    }
    z.start_file::<_, ()>("overrides/config/a.toml", Default::default()).unwrap();
    z.write_all(b"a = 1\n").unwrap();
    z.finish().unwrap();
    let _ = fs::remove_file(&tmp);
}

fn manifest(version: &str) -> String {
    format!(
        r#"{{"minecraft":{{"version":"1.21.1","modLoaders":[{{"id":"neoforge-21.1.1","primary":true}}]}},"name":"P","version":"{version}","projectID":{PACK},"files":[{{"projectID":{LISTED},"fileID":3247170,"required":true}}],"overrides":"overrides"}}"#
    )
}

/// The pack installed: its loose jar, the listed mod and one of the player's.
struct Fixture {
    inst: Instance,
    root: PathBuf,
    zip: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
        let (ids, jars) = kept_lists(self);
        for p in [&self.zip, &ids, &jars] {
            let _ = fs::remove_file(p);
        }
    }
}

fn fixture(name: &str, state: State) -> Fixture {
    use std::hash::{Hash, Hasher};
    crate::actor::record_in_tests();
    let root = scratch(&format!("loose-{name}-{state:?}"));
    let mut h = std::hash::DefaultHasher::new();
    (name, state == State::Bare, std::process::id()).hash(&mut h);
    // Its own pack file, so tests side by side share no cached zip.
    let file_id = 1_000_000 + h.finish() % 1_000_000_000;
    let zip = cache_dir().join(format!("{file_id}.zip"));
    pack_zip(&zip, "1.0", &[(LOOSE, "1.2.0")]);
    fs::write(root.join("manifest.json"), manifest("1.0")).unwrap();
    let mods = root.join("mods");
    jar(&mods.join(LOOSE), "gadgets", "1.2.0", "Gadgets");
    jar(&mods.join("jade.jar"), "jade", "15.0", "Jade");
    jar(&mods.join("mine.jar"), "mine", "1", "Mine");
    let inst = instance(
        &root,
        PackRef { project_id: PACK, file_id, name: "P".into(), version: "1.0".into(), ..Default::default() },
        vec![loose_row(state), row("jade.jar", "Jade", LISTED, 3247170, true), row("mine.jar", "Mine", 77, 770, false)],
    );
    inst.save().unwrap();
    Fixture { inst, root, zip }
}

fn job() -> Job {
    crate::jobs::Jobs::default().start("t")
}

fn at<'a>(inst: &'a Instance, file: &str) -> &'a Addon {
    inst.addon_by_file(file).unwrap_or_else(|| panic!("{file} has a row"))
}

/// The lists Hopper keeps of a pack file it never downloads: (projects, jars).
fn kept_lists(f: &Fixture) -> (PathBuf, PathBuf) {
    (f.zip.with_extension("mods.json"), f.zip.with_extension("jars.json"))
}

/// Turns the instance into a server made from a server pack: no marks, no
/// manifest beside it; the pack's own file is known by its list only.
fn as_server(f: &mut Fixture) {
    fs::remove_file(f.root.join("manifest.json")).unwrap();
    fs::remove_file(&f.zip).unwrap();
    let (ids, jars) = kept_lists(f);
    fs::write(ids, format!("[{LISTED}]")).unwrap();
    fs::write(jars, format!("[\"mods/{LOOSE}\"]")).unwrap();
    f.inst.addons.iter_mut().for_each(|a| a.from_pack = false);
    f.inst.save().unwrap();
}

#[test]
fn it_is_the_packs_and_known_in_both_states() {
    for s in BOTH {
        let f = fixture("known", s);
        let shipped = crate::pack_where::shipped(&f.inst).expect("the pack's file is here");
        let a = at(&f.inst, LOOSE);
        assert!(ships_row(&shipped, a) && ships(&shipped, &format!("{LOOSE}.disabled")), "{s:?}");
        assert!(!ships(&shipped, "mine.jar"));
        assert!(!is_unknown(f.inst.pack.as_ref(), a), "{s:?}: nothing asks for a source");
        assert!(is_named(a) && crate::install::unnamed_jars(&f.inst).is_empty(), "{s:?}");
        assert!(!crate::instances::modrinth_tag(f.inst.pack.as_ref(), &a.mr_project, a.from_pack), "{s:?}: got from the pack");
        assert!(crate::sources::unknown_mods(&f.inst).is_empty(), "{s:?}: Find sources doesn't offer it");
        // The same jar added by hand to an instance without the pack is unknown.
        let mine = Addon { from_pack: false, ..loose_row(State::Bare) };
        assert!(is_unknown(f.inst.pack.as_ref(), &mine));
        assert!(is_unknown(None, &loose_row(State::Bare)), "nothing would update it");
    }
}

#[test]
fn a_jar_no_site_knows_is_recorded_as_the_packs_after_an_import() {
    let mut f = fixture("import", State::Bare);
    f.inst.addons.retain(|a| a.file_name != LOOSE);
    let none = |_: &Path, _: &str, _: &[String]| None;
    assert!(settle(&mut f.inst, true, &none));
    let a = at(&f.inst, LOOSE);
    assert!(a.from_pack && a.enabled);
    assert!(!settle(&mut f.inst, true, &none), "nothing left to do");
    assert!(!at(&f.inst, "mine.jar").from_pack);
}

/// A look-up can match the jar to a stranger's re-upload on CurseForge.
#[test]
fn a_strangers_match_is_put_right_on_an_instance_and_a_server() {
    let real = cf::Mod { id: 5150, name: "Gadgets".into(), slug: "gadgets".into(), ..Default::default() };
    for server in [false, true] {
        let mut f = fixture(if server { "stranger-server" } else { "stranger" }, State::Bare);
        let a = &mut f.inst.addons[0];
        (a.project_id, a.file_id, a.name) = (666, 6660, "Totally Other Thing".into());
        a.page = "https://www.curseforge.com/minecraft/mc-mods/totally-other-thing".into();
        a.env = "client".into();
        if server {
            as_server(&mut f);
        }
        assert!(settle(&mut f.inst, false, &|_, _, _| Some(real.clone())), "server {server}");
        let a = at(&f.inst, LOOSE);
        assert_eq!((a.project_id, a.was_project, a.shown_as, a.name.as_str()), (0, 666, 5150, "Gadgets"));
        assert_eq!(a.env, "", "not the stranger's side: servers would go without it");
        let marks = f.inst.addons.iter().filter(|a| a.from_pack).count();
        assert_eq!(marks, if server { 0 } else { 2 }, "a server gets no marks: one alone would make the rest yours");
    }
}

/// The pack lists an older version of the mod too, and the stranger's upload
/// is tagged client only: the loose jar gets the pack's entry's side and
/// author, now or on the next check of what an older Hopper saved.
#[test]
fn its_side_and_author_are_the_mods_not_the_strangers() {
    let none = |_: &Path, _: &str, _: &[String]| None;
    let mut f = fixture("side", State::Bare);
    jar(&f.root.join("mods/gadgets-1.0.0.jar"), "gadgets", "1.0.0", "Gadgets");
    let listed = Addon { author: "Maker".into(), env: "both".into(), ..row("gadgets-1.0.0.jar", "Gadgets", 5150, 51500, true) };
    f.inst.addons.push(listed);
    let a = &mut f.inst.addons[0];
    (a.project_id, a.file_id, a.name, a.author, a.env) = (666, 6660, "Totally Other Thing".into(), "Someone".into(), "client".into());
    let right = |i: &Instance| {
        let a = at(i, LOOSE);
        assert_eq!((a.project_id, a.shown_as, a.name.as_str(), a.author.as_str(), a.env.as_str()), (0, 5150, "Gadgets", "Maker", "both"));
    };
    assert!(settle(&mut f.inst, false, &none));
    right(&f.inst);
    let a = &mut f.inst.addons[0];
    (a.author, a.env) = ("Everyone, In The Credits".into(), "client".into());
    assert!(settle(&mut f.inst, false, &none));
    right(&f.inst);
    assert!(!settle(&mut f.inst, false, &none));
    // Reading the jars' own looks leaves it alone.
    crate::sources::looks::fill(&mut f.inst);
    right(&f.inst);
}

#[test]
fn a_side_an_older_hopper_kept_from_the_stranger_goes() {
    let mut f = fixture("oldside", State::Bare);
    let a = &mut f.inst.addons[0];
    (a.was_project, a.env) = (666, "client".into());
    let none = |_: &Path, _: &str, _: &[String]| None;
    assert!(settle(&mut f.inst, false, &none));
    assert_eq!(at(&f.inst, LOOSE).env, "");
    assert!(!settle(&mut f.inst, false, &none));
}

#[test]
fn a_server_made_from_a_server_pack_knows_it_is_the_packs() {
    for s in BOTH {
        let mut f = fixture("server", s);
        as_server(&mut f);
        let pack = PackMods::of(&f.inst).expect("the pack's list");
        assert!(matches!(pack, PackMods::Files { .. }));
        assert!(pack.has(at(&f.inst, LOOSE)), "{s:?}: not \"Your mod\", not in Update all");
        assert!(pack.has(at(&f.inst, "jade.jar")) && !pack.has(at(&f.inst, "mine.jar")));
        assert!(pack.ships(LOOSE) && !pack.ships("mine.jar"));
        // The Mods table's marks, and what they say.
        mark_pack_mods(&mut f.inst);
        assert!(at(&f.inst, LOOSE).from_pack && !at(&f.inst, "mine.jar").from_pack);
        assert!(crate::sources::unknown_mods(&f.inst).is_empty());
    }
}

/// The pack's list kept by an older Hopper has no jars in it: it still
/// tells the listed mods.
#[test]
fn an_older_kept_list_still_tells_the_listed_mods() {
    let mut f = fixture("oldlist", State::Bare);
    as_server(&mut f);
    fs::write(kept_lists(&f).1, "[]").unwrap();
    assert_eq!(PackMods::of(&f.inst), Some(PackMods::Listed(HashSet::from([LISTED]))));
}

#[test]
fn a_newer_copy_beside_it_is_in_twice_and_only_yours_can_go() {
    for s in BOTH {
        let mut f = fixture("twice", s);
        jar(&f.root.join("mods").join(NEWER), "gadgets", "1.3.0", "Gadgets");
        f.inst.addons.push(Addon { file_name: NEWER.into(), from_pack: false, ..loose_row(s) });
        let d = crate::install::duplicates(&f.inst);
        assert_eq!(d.len(), 1, "{s:?}");
        assert_eq!(d[0].pack_files, [LOOSE], "{s:?}");
        assert!(!d[0].removable().contains(&LOOSE.to_string()), "{s:?}");
    }
}

#[test]
fn a_server_gets_its_name_icon_author_and_page() {
    for s in BOTH {
        let f = fixture("carry", s);
        let server = scratch(&format!("loose-carry-to-{s:?}"));
        fs::copy(f.root.join("mods").join(LOOSE), server.join("mods").join(LOOSE)).unwrap();
        instance(&server, PackRef::default(), Vec::new()).save().unwrap();
        assert_eq!(crate::sources::carry::carry_ids(&f.root, &server, &[LOOSE.into()]), 1, "{s:?}");
        let there = crate::instances::load(&server).unwrap();
        let (a, b) = (at(&there, LOOSE), at(&f.inst, LOOSE));
        assert_eq!((&a.name, &a.icon, &a.author, &a.page, &a.env), (&b.name, &b.icon, &b.author, &b.page, &b.env), "{s:?}");
        assert_eq!((a.project_id, &a.mr_project), (b.project_id, &b.mr_project), "{s:?}");
        assert_eq!(crate::sources::carry::carry_ids(&f.root, &server, &[LOOSE.into()]), 0, "{s:?}: known now");
        let _ = fs::remove_dir_all(&server);
    }
}

#[test]
fn repair_puts_it_back_with_its_record() {
    for s in BOTH {
        let mut f = fixture("repair", s);
        let shipped = crate::pack_where::shipped(&f.inst).unwrap();
        fs::remove_file(f.root.join("mods").join(LOOSE)).unwrap();
        assert_eq!(restore_jars_from(&mut f.inst, &f.zip, &shipped).unwrap(), 1, "{s:?}");
        let a = at(&f.inst, LOOSE);
        assert_eq!((a.name.as_str(), a.author.as_str(), a.from_pack), ("Gadgets", "Maker", true), "{s:?}");
        assert!(f.root.join("mods").join(LOOSE).is_file());
    }
}

#[test]
fn repair_leaves_your_update_of_it_alone() {
    let mut f = fixture("repair-updated", State::Matched);
    let shipped = crate::pack_where::shipped(&f.inst).unwrap();
    let mods = f.root.join("mods");
    fs::remove_file(mods.join(LOOSE)).unwrap();
    jar(&mods.join(NEWER), "gadgets", "1.3.0", "Gadgets");
    f.inst.addons[0].file_name = NEWER.into();
    let before = hashes(&f.root);
    assert_eq!(restore_jars_from(&mut f.inst, &f.zip, &shipped).unwrap(), 0);
    assert_eq!(hashes(&f.root), before, "not in twice");
}

/// The player updated the matched jar; the pack's new version ships 1.2.5.
#[test]
fn a_pack_update_keeps_your_update_of_it_unless_you_take_the_packs() {
    use crate::packdiff::*;
    for take in [false, true] {
        let mut f = fixture(if take { "update-take" } else { "update-keep" }, State::Matched);
        let mods_dir = f.root.join("mods");
        fs::remove_file(mods_dir.join(LOOSE)).unwrap();
        jar(&mods_dir.join(NEWER), "gadgets", "1.3.0", "Gadgets");
        f.inst.addons[0].file_name = NEWER.into();
        let new_zip = f.root.join("new.zip");
        let theirs = "gadgets-1.21.1-1.2.5.jar";
        pack_zip(&new_zip, "2.0", &[(theirs, "1.2.5")]);
        let prefixes = ["overrides".to_string()];
        let (old, new) = (zip_overrides(&f.zip, &prefixes).unwrap(), zip_overrides(&new_zip, &prefixes).unwrap());
        let gone = ModChange { name: "Gadgets".into(), from: NEWER.into(), action: ModAction::Remove, project: f.inst.addons[0].project_id, ..Default::default() };
        let mut mods = vec![gone.clone()];
        let (mut files, _) = plan_files(Some(&old), &new, &f.root);
        let yours = updated_jars(&f.inst, &mut mods, &mut files, Some(&old), true);
        assert_eq!(yours.len(), 1);
        let y = &yours[0];
        assert_eq!((y.from.as_str(), y.to.as_str(), y.pack_newer), (NEWER, theirs, false));
        assert_eq!(y.key, format!("uf:mods/{theirs}"));
        assert!(mods.is_empty() && !files.iter().any(|c| c.rel.starts_with("mods/")), "listed once, as yours");
        // Without the old version to compare, a file newer than the pack's is yours.
        let (mut m, (mut fl, _)) = (vec![gone.clone()], plan_files(None, &new, &f.root));
        assert_eq!(updated_jars(&f.inst, &mut m, &mut fl, None, true).len(), 1);
        // A reinstall puts the pack's back.
        let (mut m, (mut fl, _)) = (vec![gone], plan_files(None, &new, &f.root));
        assert!(updated_jars(&f.inst, &mut m, &mut fl, None, false).is_empty());

        let mut o = Overrides::default();
        if !take {
            o.keep_mine.insert(y.project);
            o.skip.insert(format!("mods/{theirs}"));
        }
        let m = read_manifest(&new_zip).unwrap();
        apply_pack(&mut f.inst, None, &new_zip, &m, Some(&o), &job()).unwrap();
        let has = |n: &str| mods_dir.join(n).is_file();
        assert_eq!((has(NEWER), has(theirs)), (!take, take), "one copy, take {take}");
        assert_eq!(f.inst.addons.iter().filter(|a| a.file_name.starts_with("gadgets")).count(), 1);
    }
}

/// An update to a version that still ships the same jar leaves it in place.
#[test]
fn a_pack_update_that_ships_the_same_jar_keeps_it_and_its_record() {
    for s in BOTH {
        let mut f = fixture("update-same", s);
        let new_zip = f.root.join("new.zip");
        pack_zip(&new_zip, "2.0", &[(LOOSE, "1.2.0")]);
        let m = read_manifest(&new_zip).unwrap();
        apply_pack(&mut f.inst, None, &new_zip, &m, None, &job()).unwrap();
        assert!(f.root.join("mods").join(LOOSE).is_file(), "{s:?}");
        let a = at(&f.inst, LOOSE);
        assert_eq!((a.name.as_str(), a.author.as_str(), a.from_pack, a.enabled), ("Gadgets", "Maker", true, true), "{s:?}");
    }
}

#[test]
fn a_share_code_says_nothing_of_it_unless_it_is_off() {
    use crate::sharecode::{Entry, Target, make};
    for s in BOTH {
        let mut f = fixture("share", s);
        let ours = |e: &Entry| !matches!(e, Entry::CurseFile { file: 770, .. });
        let made = make(&f.inst, &job()).unwrap();
        assert!(made.left_out.is_empty(), "{s:?}: {:?}", made.left_out);
        assert!(!made.share.entries.iter().any(ours), "{s:?}: {:?}", made.share.entries);
        // Off here: friends' copy of the pack's jar goes off too.
        crate::install::set_enabled_later(&mut f.inst, 0, false).unwrap();
        let made = make(&f.inst, &job()).unwrap();
        let off: Vec<&Entry> = made.share.entries.iter().filter(|e| ours(e)).collect();
        assert_eq!(off, [&Entry::Off(Target::Named(LOOSE.into()))], "{s:?}");
        // One with no record isn't something friends have to ask for.
        f.inst.addons.retain(|a| a.file_name != LOOSE);
        assert!(make(&f.inst, &job()).unwrap().left_out.is_empty(), "{s:?}");
    }
}

/// A friend turned their removal of it back: the jar comes out of the pack's
/// own file, on, named and the pack's.
#[test]
fn group_sync_puts_a_removed_one_back() {
    for s in BOTH {
        let mut f = fixture("group", s);
        let crate::synccore::model::Key::Mod(id) = crate::synccore::local::key_of(at(&f.inst, LOOSE)) else { panic!("a mod") };
        crate::install::remove(&mut f.inst, 0).unwrap();
        assert!(!f.root.join("mods").join(LOOSE).exists());
        let shipped = crate::pack_where::shipped(&f.inst).unwrap();
        let missing = missing_shipped_jars(&f.inst, &shipped);
        // Modrinth's answer for the pack's jar; anything else isn't it.
        let versions = |h: &[String]| -> anyhow::Result<HashMap<String, crate::modrinth::Version>> {
            Ok(h.iter().map(|h| (h.clone(), crate::modrinth::Version { project_id: MR.into(), ..Default::default() })).collect())
        };
        assert!(!put_back_shipped_from(&mut f.inst, "mr:OTHER", &f.zip, &missing, &job(), &versions).unwrap());
        assert!(!put_back_shipped_from(&mut f.inst, "src:other.jar", &f.zip, &missing, &job(), &versions).unwrap());
        assert!(put_back_shipped_from(&mut f.inst, &id, &f.zip, &missing, &job(), &versions).unwrap(), "{s:?} as {id}");
        assert!(f.root.join("mods").join(LOOSE).is_file(), "{s:?}");
        let back = crate::instances::load(&f.root).unwrap();
        let a = at(&back, LOOSE);
        assert!(a.from_pack && a.enabled && is_named(a), "{s:?}: {a:?}");
    }
}

#[test]
fn undo_of_a_removal_brings_its_record_back() {
    for s in BOTH {
        let mut f = fixture("undo", s);
        let was = at(&f.inst, LOOSE).clone();
        crate::install::remove(&mut f.inst, 0).unwrap();
        let sets = crate::backups::history(&f.root);
        let entry = sets.iter().flat_map(|s| &s.files).find(|x| x.name == LOOSE).expect("in History").clone();
        // Only the one a site knows can be downloaded again.
        assert_eq!(entry.site(), if s == State::Matched { "Modrinth" } else { "" });
        assert!(!entry.download);
        crate::undo::undo(&mut f.inst, &entry).unwrap();
        let a = at(&f.inst, LOOSE);
        assert_eq!(
            (&a.name, &a.icon, &a.author, &a.page, a.project_id, a.from_pack),
            (&was.name, &was.icon, &was.author, &was.page, was.project_id, true),
            "{s:?}"
        );
    }
}

/// The CurseForge app changed its record: a jar it doesn't know keeps ours.
#[test]
fn a_re_import_from_the_curseforge_app_keeps_its_record() {
    for s in BOTH {
        let mut f = fixture("reimport", s);
        f.inst.imported_from_cf = 0;
        f.inst.save().unwrap();
        fs::write(
            f.root.join("minecraftinstance.json"),
            format!(r#"{{"name":"P","gameVersion":"1.21.1","installedAddons":[],"modpackOverrides":["mods\\{LOOSE}"]}}"#),
        )
        .unwrap();
        let back = crate::instances::load(&f.root).unwrap();
        let (a, b) = (at(&back, LOOSE), loose_row(s));
        assert_eq!((&a.name, &a.author, &a.icon, &a.mr_project, a.from_pack), (&b.name, &b.author, &b.icon, &b.mr_project, true), "{s:?}");
    }
}
