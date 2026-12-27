use super::*;
use std::io::Write;

fn temp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("hopper-worldcheck-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("world/region")).unwrap();
    fs::write(d.join("server.properties"), "level-name=world\n").unwrap();
    d
}

/// A chunk's NBT naming its position, with a marker to tell versions apart.
fn nbt(x: i32, z: i32, mark: u8) -> Vec<u8> {
    let mut b = vec![10, 0, 0];
    for (name, v) in [("xPos", x), ("zPos", z)] {
        b.extend([3, 0, 4]);
        b.extend(name.as_bytes());
        b.extend(v.to_be_bytes());
    }
    b.extend([1, 0, 1, b'm', mark, 0]);
    b
}

/// A region r.0.0 with one sector per chunk.
fn region(chunks: &[(i32, i32, u8)]) -> Vec<u8> {
    let mut out = vec![0u8; 2 * SECTOR];
    for &(x, z, mark) in chunks {
        let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        e.write_all(&nbt(x, z, mark)).unwrap();
        let body = e.finish().unwrap();
        let at = out.len() / SECTOR;
        let i = slot((x, z)) * 4;
        out[i..i + 4].copy_from_slice(&(((at as u32) << 8) | 1).to_be_bytes());
        out.extend((body.len() as u32 + 1).to_be_bytes());
        out.push(2);
        out.extend(body);
        out.resize((at + 1) * SECTOR, 0);
    }
    out
}

fn mark_of(data: &[u8], pos: (i32, i32)) -> u8 {
    let (raw, _) = record(data, Path::new("r.0.0.mca"), pos).expect("a sound chunk");
    let mut nbt = Vec::new();
    flate2::read::ZlibDecoder::new(&raw[5..]).read_to_end(&mut nbt).unwrap();
    nbt[nbt.len() - 2]
}

const REGION: &str = "world/region/r.0.0.mca";

fn backup(root: &Path) {
    crate::hosting::backup::make(root, crate::hosting::backup::Scope::Worlds, crate::hosting::backup::Kind::Manual, "", None, &crate::jobs::Jobs::default().start_quiet("t")).unwrap();
}

/// Zeroes the sector holding `pos`, as a cut mid-write does.
fn damage(root: &Path, pos: (i32, i32)) {
    let path = root.join(REGION);
    let mut data = fs::read(&path).unwrap();
    let (off, _) = entry(&data, slot(pos));
    data[off * SECTOR..(off + 1) * SECTOR].fill(0);
    fs::write(path, data).unwrap();
}

#[test]
fn a_sound_world_leaves_nothing_behind() {
    let d = temp("sound");
    fs::write(d.join(REGION), region(&[(1, 1, 1)])).unwrap();
    interrupted(&d, 1);
    assert!(pending(&d));
    assert_eq!(before_start(&d), None);
    assert!(!d.join(MARK).exists());
    let _ = fs::remove_dir_all(d);
}

#[test]
fn damage_waits_for_the_player_then_only_that_chunk_is_repaired() {
    let d = temp("fix");
    fs::write(d.join(REGION), region(&[(1, 1, 1), (2, 2, 1)])).unwrap();
    backup(&d);
    // Play after the backup: chunk 2,2 moved on, chunk 1,1 was cut off.
    fs::write(d.join(REGION), region(&[(1, 1, 2), (2, 2, 2)])).unwrap();
    damage(&d, (1, 1));
    interrupted(&d, 1);
    assert!(before_start(&d).is_some());
    let s = status(&d).unwrap();
    assert_eq!(s.damaged, ["Overworld, x 16, z 16"]);
    assert!(s.backup_at.is_some() && s.fixed.is_empty());

    assert_eq!(fix(&d).unwrap(), 1);
    let data = fs::read(d.join(REGION)).unwrap();
    assert_eq!(mark_of(&data, (1, 1)), 1, "from the backup");
    assert_eq!(mark_of(&data, (2, 2)), 2, "newer play kept");
    assert!(scan_file(&d, REGION).is_empty());
    assert!(status(&d).unwrap().can_undo);

    // Undo puts the damaged file back, and it asks again.
    undo(&d).unwrap();
    assert_eq!(scan_file(&d, REGION).len(), 1);
    assert!(before_start(&d).is_some());
    let _ = fs::remove_dir_all(d);
}

#[test]
fn fixes_by_itself_only_when_turned_on_and_start_ends_undo() {
    let d = temp("auto");
    fs::write(d.join(REGION), region(&[(1, 1, 1)])).unwrap();
    backup(&d);
    damage(&d, (1, 1));
    set_auto_fix(&d, true).unwrap();
    interrupted(&d, 1);
    check(&d);
    let s = status(&d).unwrap();
    assert!(s.damaged.is_empty() && s.fixed.len() == 1 && s.can_undo && s.auto);
    assert_eq!(before_start(&d), None);
    assert!(!status(&d).unwrap().can_undo);
    assert!(undo(&d).is_err());
    dismiss(&d);
    assert_eq!(status(&d), None);
    let _ = fs::remove_dir_all(d);
}

#[test]
fn without_a_backup_only_start_anyway_is_left() {
    let d = temp("nobackup");
    fs::write(d.join(REGION), region(&[(1, 1, 1)])).unwrap();
    damage(&d, (1, 1));
    set_auto_fix(&d, true).unwrap();
    interrupted(&d, 1);
    assert!(before_start(&d).is_some());
    assert_eq!(status(&d).unwrap().backup_at, None);
    assert!(fix(&d).is_err());
    start_anyway(&d);
    assert_eq!(before_start(&d), None);
    let _ = fs::remove_dir_all(d);
}

#[test]
fn what_counts_as_damage() {
    let d = temp("kinds");
    let put = |name: &str, data: &[u8]| {
        let rel = format!("world/region/{name}");
        fs::write(d.join(&rel), data).unwrap();
        scan_file(&d, &rel)
    };
    assert!(put("r.0.0.mca", &[]).is_empty(), "an empty region is normal");
    assert_eq!(put("r.0.0.mca", &[1; 100])[0].chunk, None, "shorter than its header");
    // A chunk holding another chunk's data.
    let mut data = region(&[(1, 1, 1)]);
    let e: [u8; 4] = data[slot((1, 1)) * 4..][..4].try_into().unwrap();
    data[slot((1, 1)) * 4..][..4].fill(0);
    data[slot((3, 3)) * 4..][..4].copy_from_slice(&e);
    assert_eq!(put("r.0.0.mca", &data)[0].chunk, Some((3, 3)));
    fs::write(d.join("world/level.dat"), [0u8; 64]).unwrap();
    assert_eq!(scan_file(&d, "world/level.dat").len(), 1);
    fs::write(d.join("world/level.dat"), [0x1f, 0x8b, 8, 0, 1]).unwrap();
    assert_eq!(scan_file(&d, "world/level.dat").len(), 1);
    let _ = fs::remove_dir_all(d);
}

#[test]
fn a_game_cut_off_by_a_restart_is_marked() {
    let d = temp("game");
    game_started(&d, sysinfo::System::boot_time() + 10);
    game_not_running(&d);
    assert!(!pending(&d), "started since the PC did: it just ended");
    game_started(&d, 1);
    game_not_running(&d);
    assert!(pending(&d) && !d.join(GAME_RUN).exists());
    let _ = fs::remove_dir_all(d);
}

#[test]
fn a_backup_mods_zip_repairs_a_single_player_world() {
    let d = std::env::temp_dir().join(format!("hopper-worldcheck-zip-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("saves/My World/region")).unwrap();
    fs::create_dir_all(d.join("simplebackups/My World")).unwrap();
    let rel = "saves/My World/region/r.0.0.mca";
    let zip = d.join("simplebackups/My World/My World_2026-10-09_16-30-12.zip");
    let mut z = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    z.start_file("My World/level.dat", options).unwrap();
    z.start_file("My World/region/r.0.0.mca", options).unwrap();
    z.write_all(&region(&[(1, 1, 1)])).unwrap();
    z.finish().unwrap();
    let before = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    fs::File::options().write(true).open(&zip).unwrap().set_modified(before).unwrap();
    fs::write(d.join(rel), region(&[(1, 1, 2)])).unwrap();
    let mut data = fs::read(d.join(rel)).unwrap();
    data[2 * SECTOR..3 * SECTOR].fill(0);
    fs::write(d.join(rel), data).unwrap();
    interrupted(&d, 1);
    check(&d);
    assert_eq!(fix(&d).err().map(|e| e.to_string()), None);
    assert_eq!(mark_of(&fs::read(d.join(rel)).unwrap(), (1, 1)), 1);
    let _ = fs::remove_dir_all(d);
}
