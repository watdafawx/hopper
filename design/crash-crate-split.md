# Crash engine as its own crate: dependency map

Goal: move the crash engine (~11k lines) out of `crates/hopper-core` into
`crates/hopper-crash`, with no behaviour change and no cycle (hopper-core
depends on it, never the other way). **Status: stopped after the map.** The
cut needs a wide seam and a rewrite of `crashdetect.rs`, not a move; options
below.

## What each module uses from the rest of hopper-core

| Module | Lines | Uses outside the crash set |
|---|---|---|
| crashdetect | 5276 | `deps` (own_ids x35, own_version, dependents, wants, provides), `backups` (list, Set, record, restore, exists, ORIGINS), `logs` (crash_reports, tail), `instances` (load, discover, added_dates, HOPPER_FILE), `install` (set_enabled, explain_locked), `configswitch` (Switch, value_in), `modindex`, `modconfig::files_for`, `configdiff::safe_rel`, `time` (x17), `sync::BACKUP_DIR`, `bisect::LIBRARY_MIN`, `undo::version_of`, `retention::schedule`, `hopperd::Client` |
| crashengine | 1095 | `deps` (own_ids, own_version, range_for, wants, versions_in, accepts), `modindex`, `instances::added_dates`, `backups` (list, Set) |
| crashconfig | 614 | `configswitch`, `configedit`, `configindex`, `configowner`, `configdiff`, `configcompare`, `modconfig` (the config engine, ~7k lines) |
| crashfiles | 242 | `recently_deleted` |
| crashscan | 252 | `remotefs::refresh_path`, `hopperd::locate` |
| stuckstart | 1263 | `deps::own_ids`, `modindex`, `proc::command`, `time`, `hosting::schedule` |
| runlog | 200 | `time`, `hosting::schedule` (UTC offset) |
| crashpacks | 323 | `time::wall_secs` |
| crashsigs, crashloop, crashtrace, crashgroup, stuckfile | ~1800 | crash set only (but they need `crashdetect`'s types and `crashdetect::signals`) |

Inside the set it is one knot: crashsigs -> crashengine/crashloop/crashtrace/
crashdetect::signals; crashtrace -> crashsigs; crashengine -> crashdetect.

The helpers are not small or pure: `deps` (2.2k, jar metadata with
`stampcache`, pulls `install`, `instances`, `heap`), `backups` (2.4k, pulls
almost all of hopper-core), `configswitch`/`configedit` (4.7k, pull `sync`,
`configdiff` -> `hopperd`), `time` (pulls `hosting::schedule`). The saved
card type itself (`Crash.switches: Vec<configswitch::Switch>`) lives in the
config engine.

## Who uses the crash modules

- **src/gpui**: crashdetect (18 files), crashscan (4), crashfiles, crashgroup,
  stuckfile, stuckstart (settings_page, store, stuck).
- **hopperd**: crashdetect (api, logs_api, mcp, mods_api), crashfiles,
  crashgroup, stuckstart (servers).
- **hopper-core**: hopperd.rs, hosting/process.rs, modref, revert, bisect,
  logs (stuckfile), panel, settings (stuckstart), joinfail (crashtrace).
- **tests**: crash_corpus (also uses `hopper_core::deps`), sync_crash_bench.

## Options

**A. Engine crate with a seam (the asked-for cut).** Move the types
(Certainty, Suspect, Fact, Partner, Changed, Raw, Crash, and `Switch` as a
plain data type), the text rules (crashsigs/loop/trace/group, the `signals`
half of crashdetect, crashengine) and runlog/stuckfile/crashpacks. Seam:
- a `ModFacts` trait for jar metadata (own_ids, own_version, range_for,
  wants, provides, dependents) - called ~45 times deep inside rules;
- History as plain data (a `Vec` of change sets the caller fills from
  `backups::list`), plus `added_dates`;
- the UTC offset passed in (or `time` split from `hosting::schedule`);
- config suggestions (`crashconfig::suggest`, `switches`) as a callback.
`crashdetect.rs` must be cut in two (rules vs. file/History/undo glue:
detect, reread, server, put_back, turn_off_in, LiveWatch, load/save stay in
hopper-core). Cost: a rewrite of the biggest, most tuned file plus every
rule signature; behaviour is only guarded by fixtures + corpus. **Large and
risky in one step.**

**B. Staged A (recommended if the split is still wanted).** Each step is
behaviour-neutral and checked with the corpus (`CORPUS=1`) before the next:
1. Thread a `ModFacts` param through crashengine/crashdetect rules (still in
   hopper-core; hopper-core's impl calls `deps`).
2. Pass History sets/added dates in as plain data (crashengine's `Input`
   already bundles text/log/root/mods - extend it).
3. Move the `Switch` data type and the card types to a leaf module.
4. Split crashdetect.rs into rules vs. glue.
5. Only then `git mv` the rule half into `crates/hopper-crash`, with
   `pub use` re-exports in hopper-core.

**C. Leaf-only crate.** Move just crashgroup + stuckfile (+ the card types).
~400 lines; the types still drag `Switch`. Little gain for a new crate.

**D. No crate.** Keep the engine in hopper-core; iterate with
`cargo test -p hopper-core --lib crash` and the corpus test.

## Numbers (FOX, CCD1, `cargo-ccd1 test -p hopper-core --lib --no-run`)

- Cold hopper-core test build (deps cached): 1m 45s.
- Rebuild after touching `crashgroup.rs` (mtime only): 25s. A crash crate
  would rebuild the engine alone but still relink hopper-core and its tests
  when hopper-core's tests are wanted; the win is mainly for
  `cargo test -p hopper-crash`.

## Tooling that hard-codes paths (for the master)

- `.github/workflows/ci.yml` runs `cargo test -p hopper-core --lib` (lines
  23, 102): after a move, the crash unit tests stop running in CI unless a
  `-p hopper-crash` step is added (workflow edit, master only).
- `X:\Dev\tools\cargo-test-changed.ps1` maps changed folders to packages
  ("most specific package folder wins"); a new `crates/hopper-crash` should
  map to hopper-crash + hopper-core + hopper + hopperd - check it.
- `.claude/skills/hopper-crash-engine/SKILL.md` names
  `crates/hopper-core/src/crashdetect.rs` etc.; update on move.
- Fixtures are relative to the source files (`include_str!("crashdetect_fixtures/...")`,
  `crashconfig.rs` reaches `../crashdetect_fixtures`); they move with them.
