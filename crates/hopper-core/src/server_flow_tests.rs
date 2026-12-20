use super::*;
use crate::packdiff::{FileChange, ModChange};

fn set(v: &[&str]) -> HashSet<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn pack(file_id: u64) -> PackRef {
    PackRef { project_id: 7, file_id, version: "8.7".into(), ..Default::default() }
}

fn on(file_id: u64) -> PackOn {
    PackOn { project_id: 7, file_id, label: "8.5".into() }
}

fn plan(files: &[(&str, FileAction)], base_known: bool) -> UpdatePlan {
    let mut p = UpdatePlan::sample(0, 0);
    p.mods.clear();
    p.files = files.iter().map(|(r, a)| FileChange { rel: r.to_string(), action: *a }).collect();
    (p.base_known, p.compared) = (base_known, true);
    p
}

fn carry(rels: &[&str]) -> Vec<CarryFile> {
    rels.iter().map(|r| CarryFile { rel: r.to_string(), text: "mine".into() }).collect()
}

fn server_at(root: &Path) -> ServerInfo {
    ServerInfo {
        name: "DG".into(),
        root: root.to_path_buf(),
        manager: crate::server::Manager::Unknown,
        properties: Default::default(),
        loader: None,
        java: None,
        max_memory: None,
        remote: None,
    }
}

fn scratch(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("hopper-flow-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn behind_is_told_from_file_ids() {
    assert_eq!(standing(Some(&pack(870)), Some(&on(850))), Standing::Behind);
    assert_eq!(standing(Some(&pack(870)), Some(&on(870))), Standing::Same);
    // A server ahead is never offered a downgrade as an update.
    assert_eq!(standing(Some(&pack(870)), Some(&on(890))), Standing::Ahead);
    assert_eq!(standing(Some(&pack(870)), None), Standing::Unknown);
    assert_eq!(standing(None, Some(&on(850))), Standing::Unknown);
    let other = PackOn { project_id: 9, ..on(850) };
    assert_eq!(standing(Some(&pack(870)), Some(&other)), Standing::Unknown);
    // Modrinth's ids have no order and it has no server packs.
    let mr = PackRef { project_id: crate::modrinth::num_id("abc"), ..pack(870) };
    assert_eq!(standing(Some(&mr), Some(&PackOn { project_id: mr.project_id, ..on(850) })), Standing::Unknown);
}

#[test]
fn the_servers_folder_says_its_version() {
    let dir = scratch("on");
    let server = server_at(&dir);
    assert!(pack_on(&server).is_err(), "a folder that can't be reached is not a server without a record");
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(pack_on(&server).unwrap(), None);
    std::fs::write(dir.join("hopper.json"), r#"{"pack":{"project_id":7,"file_id":840,"version":"8.4"}}"#).unwrap();
    assert_eq!(pack_on(&server).unwrap().unwrap().label, "8.4");
    let m = spu::Marker { project_id: 7, pack_file_id: 850, server_pack_file_id: 1, server_pack: "ServerFiles-8.5.zip".into() };
    spu::record(&dir, &m).unwrap();
    assert_eq!(pack_on(&server).unwrap(), Some(on(850)), "the server pack record wins");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mods_go_by_themselves_only_on_the_same_version() {
    assert!(auto_sync(870, 870));
    assert!(!auto_sync(850, 870));
    assert!(!auto_sync(870, 850), "a roll back is another version too");
    assert!(!auto_sync(0, 870));
}

#[test]
fn the_versions_line_fits_where_the_server_stands() {
    let l = |on, s| versions_line("DG", "8.7", on, s);
    assert_eq!(l("8.5", Standing::Behind), "Your pack is on 8.7. DG is still on 8.5.");
    assert_eq!(l("", Standing::Behind), "Your pack is on 8.7. DG is on an older version.");
    assert_eq!(l("8.9", Standing::Ahead), "Your pack is on 8.7. DG is already on 8.9.");
    assert_eq!(l("8.7", Standing::Same), "Your pack and DG are both on 8.7.");
    assert_eq!(l("", Standing::Unknown), "Your pack is on 8.7. Hopper doesn't know which version DG is on.");
}

const SETTING: &str = "config/astralsorcery.toml";
const QUEST: &str = "config/ftbquests/quests/a.snbt";

#[test]
fn mine_is_offered_only_where_the_player_changed_it_too() {
    let mut p = plan(
        &[
            (SETTING, FileAction::Conflict),
            ("config/bcc.toml", FileAction::Conflict),
            ("config/both.toml", FileAction::KeepYours),
            ("config/admin.toml", FileAction::KeepYours),
            ("config/resaved.toml", FileAction::KeepYours),
            ("config/pack.toml", FileAction::Update),
            (QUEST, FileAction::Conflict),
        ],
        true,
    );
    p.your_edits = vec!["config/both.toml".into(), "config/admin.toml".into()];
    let mine = set(&[SETTING, "config/both.toml", "config/resaved.toml", "config/pack.toml"]);
    assert_eq!(sides(&p, SETTING, &mine), [Side::Server, Side::Mine, Side::Pack]);
    assert_eq!(sides(&p, "config/bcc.toml", &mine), [Side::Server, Side::Pack]);
    assert_eq!(sides(&p, "config/both.toml", &mine), [Side::Server, Side::Mine]);
    for quiet in ["config/admin.toml", "config/resaved.toml", "config/pack.toml", "config/none.toml"] {
        assert!(sides(&p, quiet, &mine).is_empty(), "{quiet}");
    }
    let a = asks(&p, &mine);
    assert_eq!(a.settings, [SETTING, "config/bcc.toml", "config/both.toml"]);
    assert_eq!(a.content.len(), 1);
    assert_eq!(quiet_edits(&p, &mine), ["config/admin.toml"]);
}

#[test]
fn an_unknown_origin_leaves_everything_the_servers() {
    let files = [(SETTING, FileAction::Conflict), (QUEST, FileAction::Conflict)];
    // Known: the merge settled quests already, and what's left is the server's.
    assert!(suggested(&plan(&files, true)).is_empty());
    assert!(suggested(&plan(&files, false)).is_empty());
}

/// Server's, Mine and Pack's each end as that copy on the server.
#[test]
fn each_pick_sends_its_own_copy() {
    let p = plan(&[(SETTING, FileAction::Conflict)], true);
    let (none, it, c) = (set(&[]), set(&[SETTING]), carry(&[SETTING, "config/ae2-common.toml"]));
    let on = HashMap::new();
    // Server's: not taken, and the player's copy doesn't replace it.
    let s = picks(&none, &none, true, &c);
    assert!(s.take.is_empty());
    assert!(goes_along(&p, &s, &on).is_empty(), "ae2 isn't in the pack: the server's own copy stays");
    // Mine: the pack's copy is taken, then the player's goes over it.
    let m = picks(&none, &it, true, &c);
    assert!(m.take.contains(SETTING));
    assert_eq!(goes_along(&p, &m, &on), [SETTING]);
    // It goes without the others too.
    let only = picks(&none, &it, false, &c);
    assert_eq!(only.carry.len(), 1);
    assert_eq!(goes_along(&p, &only, &on), [SETTING]);
    // Pack's: the player's copy isn't sent at all, or it would win.
    let k = picks(&it, &none, true, &c);
    assert!(k.take.contains(SETTING));
    assert!(k.carry.iter().all(|c| c.rel != SETTING));
}

#[test]
fn mine_replaces_an_edit_the_pack_left_alone() {
    let mut p = plan(&[(SETTING, FileAction::KeepYours)], true);
    p.your_edits = vec![SETTING.into()];
    let (none, c) = (set(&[]), carry(&[SETTING]));
    assert!(goes_along(&p, &picks(&none, &none, true, &c), &HashMap::new()).is_empty());
    assert_eq!(goes_along(&p, &picks(&none, &set(&[SETTING]), true, &c), &HashMap::new()), [SETTING]);
}

/// The server's edit and the pack's fit together, and the player has a copy
/// of their own: that one must not stay behind without a word.
#[test]
fn a_merged_file_the_player_kept_asks_too() {
    let p = plan(&[(SETTING, FileAction::Merge), ("config/m.toml", FileAction::Merge)], true);
    let (none, it, c) = (set(&[]), set(&[SETTING]), carry(&[SETTING]));
    assert_eq!(sides(&p, SETTING, &it), [Side::Server, Side::Mine, Side::Pack]);
    assert_eq!(asks(&p, &it).settings, [SETTING]);
    assert_eq!(merged(&p, &it), ["config/m.toml"]);
    assert!(suggested(&p).is_empty());
    let on = HashMap::new();
    assert!(goes_along(&p, &picks(&none, &none, true, &c), &on).is_empty());
    assert_eq!(goes_along(&p, &picks(&none, &it, true, &c), &on), [SETTING]);
    let pack = picks(&it, &none, true, &c);
    assert!(pack.take.contains(SETTING) && pack.carry.is_empty());
}

#[test]
fn lines_show_the_packs_copy_and_the_players() {
    let dir = scratch("lines");
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(dir.join(SETTING), "a = 1\n").unwrap();
    let s = server_at(&dir);
    let pack = Some("--- yours\n+++ pack\n@@ -1 +1 @@\n-a = 1\n+a = 2\n".to_string());
    let both = lines(&s, SETTING, pack.clone(), Some("a = 3\n")).unwrap().unwrap();
    assert!(both.starts_with("--- server's\n+++ pack's\n"), "{both}");
    assert!(both.contains("--- server's\n+++ mine\n") && both.contains("+a = 3"), "{both}");
    assert!(!lines(&s, SETTING, pack, None).unwrap().unwrap().contains("mine"));
    assert_eq!(lines(&s, SETTING, None, Some("a = 1\n")).unwrap(), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn what_goes_along_skips_what_is_there_already() {
    let mut p = plan(&[("config/updated.toml", FileAction::Update)], true);
    p.same = vec!["config/a.toml".into(), "config/b.toml".into()];
    let c = carry(&["config/a.toml", "config/b.toml", "config/new.toml", "config/admin.toml", "config/updated.toml"]);
    let on: HashMap<String, OnServer> = [
        ("config/a.toml", OnServer::Differs),
        ("config/b.toml", OnServer::Same),
        ("config/new.toml", OnServer::Missing),
        ("config/admin.toml", OnServer::Differs),
        ("config/updated.toml", OnServer::Differs),
    ]
    .map(|(k, v)| (k.to_string(), v))
    .into();
    let none = set(&[]);
    assert_eq!(goes_along(&p, &picks(&none, &none, true, &c), &on), ["config/a.toml", "config/new.toml", "config/updated.toml"]);
    assert!(picks(&none, &none, false, &c).carry.is_empty(), "unticked: none go");
}

/// A clean update replaces the server's edits too, so each kept file that
/// still differs is offered afterwards.
#[test]
fn a_clean_update_leaves_every_kept_file_to_offer() {
    let mut p = plan(
        &[(SETTING, FileAction::KeepYours), ("config/m.toml", FileAction::Merge), ("config/d.toml", FileAction::KeepDropped)],
        true,
    );
    p.your_edits = vec![SETTING.into()];
    let take = p.clean_take();
    assert_eq!(p.replaced_edits(&take).len(), 3);
    for rel in [SETTING, "config/m.toml", "config/d.toml"] {
        assert_eq!(spu::forecast(&p, &take, rel, OnServer::Differs), Carry::Write, "{rel}");
        // Even the same now: the update writes over it.
        assert_eq!(spu::forecast(&p, &take, rel, OnServer::Same), Carry::Write, "{rel}");
        assert_eq!(spu::forecast(&p, &set(&[]), rel, OnServer::Differs), Carry::KeepServer, "{rel}");
    }
}

#[test]
fn after_lines() {
    assert_eq!(after_line(2, 12), "2 the server's · 12 yours · the rest the pack's");
    assert_eq!(after_line(0, 1), "1 yours · the rest the pack's");
    assert_eq!(after_line(0, 0), "all the pack's · undo from History");
}

fn jar(id: &str, file: &str, version: &str) -> ModInfo {
    ModInfo { mod_id: id.into(), mod_name: id.into(), file_name: file.into(), version: version.into(), side: "both".into(), ..Default::default() }
}

#[test]
fn the_mods_left_to_sync_are_worked_out_before_the_update() {
    let client = [jar("jei", "jei-3.jar", "3"), jar("jade", "jade-2.jar", "2"), jar("mine", "mine-1.jar", "1")];
    let server = [jar("jei", "jei-1.jar", "1"), jar("old", "old-1.jar", "1"), jar("pcf", "proxy-compatible-forge-1.jar", "1"), jar("extra", "extra-1.jar", "1")];
    let ch = |from: &str, to: &str, action| ModChange { name: "x".into(), from: from.into(), to: to.into(), action, ..Default::default() };
    let mut p = plan(&[], true);
    p.mods = vec![ch("jei-1.jar", "jei-2.jar", ModAction::Update), ch("", "jade-2.jar", ModAction::Add), ch("old-1.jar", "", ModAction::Remove)];
    let after = mods_after(&p, &server, &client);
    let diff = crate::server_update::sync_diff(&client, &after, &HashSet::new());
    let t = ModTally::of(&diff);
    // jei 2 to 3 and mine go, extra goes away; the proxy mod stays.
    assert_eq!(t, ModTally { added: 1, updated: 1, removed: 1, switched: 0, older: 1 });
    assert_eq!(t.line(), "2 sent, 1 removed");
    // Hidden ("Never sync") mods are left alone.
    let hidden: HashSet<String> = crate::rigsync::blacklist_key(diff.iter().find(|d| d.mod_name == "extra").unwrap()).into_iter().collect();
    assert_eq!(ModTally::of(&crate::server_update::sync_diff(&client, &after, &hidden)).removed, 0);
}

#[test]
fn a_mod_turned_off_on_the_server_stays_off_in_the_forecast() {
    let mut p = plan(&[], true);
    p.mods = vec![ModChange { name: "x".into(), from: "x-1.jar.disabled".into(), to: "x-2.jar".into(), action: ModAction::Update, ..Default::default() }];
    let after = mods_after(&p, &[ModInfo { off: true, ..jar("x", "x-1.jar", "1") }], &[]);
    assert_eq!((after[0].file_name.as_str(), after[0].off), ("x-2.jar", true));
}

#[test]
fn a_failed_mod_sync_is_never_called_a_full_success() {
    use crate::server_update::Report;
    let o = |mods| Outcome { to: "8.7".into(), mods, ..Default::default() };
    assert_eq!(o(None).headline("DG"), "DG is on 8.7");
    assert_eq!(o(Some(Ok(Report::default()))).headline("DG"), "DG is on 8.7 with your changes");
    assert_eq!(o(Some(Err("offline".into()))).headline("DG"), "DG is on 8.7, but your mods didn't sync");
    let some = Report { failed: vec!["a".into(), "b".into()], ..Default::default() };
    assert_eq!(o(Some(Ok(some))).headline("DG"), "DG is on 8.7, but 2 mods didn't sync");
    let files = Outcome { files_failed: vec!["config/a.toml: no".into()], ..o(Some(Ok(Report::default()))) };
    assert_eq!(files.headline("DG"), "DG is on 8.7, but 1 of your settings files didn't go");
}

/// Sending itself writes Hopper's own History, so only the comparison that
/// decides it is tested here.
#[test]
fn files_already_the_same_are_told_apart() {
    let dir = scratch("same");
    std::fs::create_dir_all(dir.join("config")).unwrap();
    std::fs::write(dir.join("config/a.toml"), "mine").unwrap();
    std::fs::write(dir.join("config/b.toml"), "pack").unwrap();
    let on = spu::on_server(&server_at(&dir), &carry(&["config/a.toml", "config/b.toml", "config/c.toml"])).unwrap();
    assert_eq!(on["config/a.toml"], OnServer::Same);
    assert_eq!(on["config/b.toml"], OnServer::Differs);
    assert_eq!(on["config/c.toml"], OnServer::Missing);
    let _ = std::fs::remove_dir_all(&dir);
}
