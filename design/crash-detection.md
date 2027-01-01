# Crash detection: draft

Status: phases 1 to 3 built (phase 1 in Hopper 0.8.74, phases 2 and 3 in 0.8.75), plus live watching in 0.8.76 (2026-10-22). Tested end to end on a real NeoForge launch failure.

**Live watching (0.8.76).** Every 3 seconds while a game runs (the same loop that finds running games), Hopper looks at its `crash-reports/` and the new lines of `logs/latest.log`:
- a crash report written while the game is still open (NeoForge stays on its error screen until closed) is caught at once: notification, the card (now with **Close game**), and Logs & crashes opens on Crash help. When the game then closes, it isn't told twice;
- mixin failures logged while you play show as a "While you play" card (no notification): the game may run on, but those mods may misbehave or crash later. They clear when the instance's next game starts.

Phase 1 as built differs from the draft in three places:
- the last crash is kept in `.hopper-crash.json` in the instance folder, not
  in `hopper.json`;
- the exit code isn't used yet (Hopper finds games by process, so it doesn't
  get one); a new crash report or `hs_err_pid*.log` is what counts;
- the Mods tab tag goes when the crash is dismissed, a game ends normally or
  the mod's file changes (updated); turning a mod off keeps it.
- "Turn off the likely ones and play" is two steps: **Turn off the likely
  ones**, then **Play without them** (or **Turn them back on**), so nothing
  launches by surprise.
- Fabric: nested jars (`META-INF/jars`) aren't in the package index yet, and
  a package shipped in two jars (a shaded library) names neither.

## Root cause first (2026-10-26: built; logic in `crashdetect.rs`, card is option D of `mockups/features/crash-root-cause.html`, in `src/gpui/logs/crash_story.rs`)

The card: "<mod> stopped the game from loading", a fix box (**Roll back to <old>**
swaps the jar with its copy in backups, the newer one goes to Backups; plus
**Turn off <mod>**), then "What happened" in order: the update, the mod's
error, mods skipped because of it (`debug.log`'s "Skipping … task for mod
x"), and the report's own error as a knock-on effect.

Case: TNP Limitless 8 crashed with `Mod 'architectury' is not available!`
from OmegaConfig's mixin. Hopper said "Likely: OmegaConfig". The real cause
was Mekanism Magic: its constructor stopped loading on purpose because
Forbidden & Arcanus had been updated (2.6.1 → 2.6.2, with 2.6.1 still in
`.hopper-backups`). Every later error was a knock-on effect.

A person found it in four generic steps; Hopper does the same, with no mod
named in code:

1. **Was loading already broken?** `latest.log` says so in the loader's own
   words: `Failed to wait for future <phase>, N errors found`,
   `Cowardly refusing to send event … to a broken mod state`. Then the crash
   report's exception is a knock-on error, not the cause.
2. **Who broke it?** The loader names the mod: `Failed to create mod
   instance. ModID: <id>`, `Caught exception during event <e> dispatch for
   modid <id>`, `Failed to register automatic subscribers. ModID: <id>`,
   `Failed to apply mixin. Mixin Class: …, ModID: <id>`. Certain. The reason
   is the exception's first line (mods often write a plain sentence there).
3. **Demote the symptom.** When 1 and 2 hold, what the crash report's trace
   names drops to Possible: "It crashed after <mod> had already stopped
   loading, so this error follows from that one."
4. **What changed?** If the reason names another installed mod (its id or
   display name) and that mod has an older copy in `.hopper-backups`, or its
   jar changed after the last good start (`deps::loaded_fine`), the suspect
   carries a hint: "Forbidden & Arcanus was updated on Oct 24 (2.6.1 →
   2.6.2)", with a way to roll back to the old one.

Also: these lines sit early in the log (1.2 MB into a 3.2 MB one here), so
step 1–2 scan the whole `latest.log` line by line for these markers instead
of the last 2 MB.

Tests: a cut-down copy of this crash (report + log excerpt) as a unit test,
expecting Mekanism Magic Certain, OmegaConfig and Architectury Possible, and
the hint naming Forbidden & Arcanus; plus `detect_live` on the real
instance (read only).

## Servers (2026-10-28: built; `crashdetect::server`)

A dedicated server's crash gets the same reading and the same card, in
Hopper Server (`ServerCrash.svelte`) and on desktop's server banner
(`rigsync.rs`, shared parts in `src/gpui/crash_view.rs`).

- **Which crash:** the newest `crash-reports/*.txt` (`-server.txt`,
  `-fml.txt`) or `hs_err_pid*.log` in the server folder, when it is from the
  run `logs/latest.log` holds: the log names the report ("This crash report
  has been saved to"), or ended within a minute of it. A server that
  started again since hasn't crashed.
- **Stop at the crash.** Logs are read up to the line where the crash report
  is written. After it the server shuts down, and mods can fail there too.
  Case: TNP-LL8's server, 2026-10-28. Mystical Agriculture Plus failed while
  the server started; on the way down Small Ships' config failed to unload.
  Stuck threads kept the log going for minutes, so the old scan skipped the
  report and blamed Small Ships from the log's last lines.
- **Not a knock-on when the report names it.** When the report's own loader
  list names the mod that failed first, the crash is that failure: no "what
  happened" story, and the mods in the trace "set off the step where it
  failed" (Possible).
- **A timing problem inside a library** (`loading_race`). Mods start in
  parallel; Moonlight's `DynamicResourcesInternals.registerProvider` reads a
  list other mods change at the same moment (`ConcurrentModificationException`,
  Guava `validateIterator`). The loader names whichever mod was loading
  (Snowy Spirit one day, Supplementaries the next). When a loader-named mod's
  stack throws that error from another mod's code, that mod is Likely, marked
  `timing` (no Turn off offered; steps: start again, then update it), and the
  named mods are Possible ("the error came from X's code, not its own").
  Thrown in the named mod's own frames, it is still that mod's.
  Fixtures: `server-fml-1105-1727-race`, `-1106-2115-race`, `-race-own-code`.
- **Client-only mods** (crashscan's signatures: a client class loaded on the
  server, a client mixin, a missing client class; and a report whose own
  error is a client class, which names the first mod in its trace) are
  Certain, marked `client_only`, and offered **Remove from server** instead
  of Turn off.
- **Fixes on the server:** Roll back (`POST /servers/{id}/crash/put-back`,
  read again on the server so only a change the crash names can be rolled
  back; the newer jar goes to `.hopper-backups`), Turn off (the Mods tab's
  toggle), Remove from server (to backups, with Undo).
- **Configs that differ from the pack** (`crashdetect::config_differs`,
  desktop only: it has both folders). The setting for the item the crash
  names (configswitch) is compared with the paired instance's, then the
  crash's mods' whole config files. TNP-LL8: `fe_seed` is false in the pack
  (turned off for this crash) and true on the server. The server banner says
  so and offers **Send config to server** (a sync copy; the server's file
  goes to backups). Hopper Server can't see the pack, so its card offers the
  setting itself, as the game card does: "Keep <mod> and turn off only the
  item that broke" (`POST /servers/{id}/crash/switch-off`).
- Wording says "server" where the game card says "game": "stopped the
  server from starting", "Then the server crashed in".

## Errors inside a library's event (2026-10-31: built; `crashtrace.rs`)

Case: a NeoForge 1.21.1 pack crashed opening the creative inventory. The
report said "Architectury encountered an error while dispatching the
BuildCreativeModeTabContentsEvent event: Itemstack 0 minecraft:air does not
exist in tab's list", and its trace had only the game, the loader and two
mixins. Hopper said "Certain: Architectury". The real cause was in
`latest.log`: the same error with the frames inside Architectury's
listener, where Litematica Tool's `lambda$init$1` put its item after one
that isn't in the game. MineColonies only rebuilt the tabs.

- **Read the full trace.** When the loader names a library that runs other
  mods' code (`crashtrace::is_pass_through`: Architectury, Balm, Kotlin for
  Forge, Cloth Config, ModernFix, MixinExtras, Puzzles Lib, the Fabric API
  parts, …) or the report's trace names no mod of its own, the game log (then
  `debug.log`) is searched for the same error line; its last copy with a
  mod's frame is the trace. Frames without a jar count there (NeoForge's
  first copy prints only `TRANSFORMER/<id>@<ver>/`).
- **Libraries pass the blame on.** In any trace, a library's frames don't
  take "first" from a mod further down: the first other mod is where it
  happened, the library is possible. A library is still the likely one when
  no other mod is in the trace. `$$Lambda` frames count as their class.
- **Add-ons don't make a library.** A mod 3+ others need counts as a library,
  except when the error names its own id (`twilightforest:knightmetal_shield`
  thrown in Twilight Forest's code, with four Twilight add-ons installed): it
  failed on its own content, not while working for another mod.
- **The loader's word isn't final.** A library the loader named drops to
  possible ("it only passed the game's event on"); the mod inside is certain.
  Mods further down (callers) stay possible.
- **Known errors, said plainly** (`crashtrace::explain`): "does not exist in
  tab's list" tells the player the mod puts its items next to an item that
  isn't there, and to update or remove it, or add (or turn back on) the
  missing item.

Test: `a_mod_inside_a_library_s_event_is_the_cause`, with a cut-down,
anonymized copy of the report and log (`litematicatool-tab-*`).

## A loop the report can't show (2026-11-03: built; `crashloop.rs`)

Case: a NeoForge 1.21.1 client crashed with `StackOverflowError` on the
Render thread. The report's trace was `DataResult$Error.lambda$ap$2`
(DataFixerUpper) 1,024 times: Java keeps only the last 1,024 frames, so no
mod frame survives. Hopper named nothing. In `latest.log`, the fraction of a
second before, the Render thread logged hundreds of EMI "Exception
serializing stack …: Can't access registry …" errors, each one longer: Collapsible
Groups (a beta) had EMI serialize every item without the game's registries,
and each failure chained another error. The last ones were Silent Gear
swords, whose nested gear data made the chain deep enough to overflow.

- **Spot the loop** (`crashloop::truncated`): a `StackOverflowError` or a
  trace at the 1,024-frame cap, mostly one repeating frame, with no mod's
  frame (game libraries, recipe viewers and `is_pass_through` don't count).
  Said plainly: the game got stuck in a loop inside <library> and ran out of
  stack, so the report can't show which mod started it.
- **Read the seconds before** (`crashloop::initiator`): ERROR/WARN entries
  with traces in `latest.log` (then `debug.log`), on the report's thread,
  up to 20 s before the report's time. Each is grouped by its first mod
  that isn't a library (EMI, DataFixerUpper and Mixin pass the work on);
  the biggest group is the mod that started it: likely with 3 or more
  errors, else possible. Mods with their own frames under it are possible
  callers; mixins that only wrap a game step (every tick runs through
  them) aren't.
- **The trigger isn't the cause.** When most of the last 5 errors are about
  one mod's items (`silentgear:sword`), that mod is possible: "the trigger,
  not the cause".
- **What to do:** a beta/alpha version (from the frame's version) is said
  so, with "update it, or turn it off". A mod added in the last two weeks
  (Hopper's `date_added`) gets "You added it today / 2 days ago".
- With no such errors in the log, no mod is named; the advice line says
  what happened and to turn off the mods added or updated last.
- The log's generic first-trace reading is skipped for a loop: it is just
  some earlier error. Old cards that named nothing are read again.

Tests: `crashloop::tests`, `a_loop_the_report_cannot_name_is_read_from_the_log`
(`emi-loop-*`).

## A resource pack turned on just before (2026-11-10: built; `crashpacks.rs`)

Case: All the Mods 10 crashed three times "building chunk meshes" with
`"modelData" is null` thrown in FramedBlocks, reached through Fusion's
model wrapper (`model.modifiers.block.BlockModelModifierBakedModel`) on a
framed block. Hopper said "Likely: FramedBlocks". Each time, 37–40 seconds
earlier, the player had turned on an overlay resource pack in game (Deep
Origins Overlays, then Matcha Block Overlays); the third start had Matcha on
from the beginning; the start after removing it ran fine. Many other enabled
packs also carry Fusion model modifiers, so the pack's contents can't single
it out; the timing does.

- **Which packs were on, and when:** the game logs every resource reload
  (`Reloading ResourceManager: vanilla, …, file/Some Pack.zip`). The
  player's own packs are the `file/` entries. A reload that adds some is
  "turned on in game" at that line's time.
- **Only a crash while drawing:** the report's description (`building chunk
  meshes`, `Tesselating block`, `Rendering item`, …) or a model frame
  (`BakedModel`, `ModelBakery`, `ModelManager`) in its first trace.
- **Certainty from timing** (the report never names a pack): Likely when
  exactly one pack came on in game up to 2 minutes before, or the start
  before crashed the same way (same description) right after turning it on
  and this start had it on from the beginning; Possible for more packs (up
  to 3), up to 10 minutes, or only "on since the last start" (this start's
  first reload against the previous start's first). A pack on for longer
  names nothing: the game drew fine since.
- **What the card says:** the advice line ("You turned on the resource pack
  "X" 40 seconds before this crash, and the game crashed while drawing
  blocks. Turn that pack off (Resource packs tab) and play again: the mods
  below only drew what it changed."). When the pack is Likely, the mods'
  Likely suspects drop to Possible (fact `resource_pack`), so the card
  doesn't offer to turn them off. Another advice (wrong Java, …) wins.
- Clients only (a server draws nothing). Shader packs (Iris logs `Using
  shaderpack: X`) aren't covered yet: no crash to test it on.

Tests: `crashpacks::tests`,
`a_resource_pack_turned_on_before_a_drawing_crash_is_the_trigger`
(`atm10-pack-overlay-*`).

## A mixin into a mod that changed (2026-11-12: built; `crashdetect::mixin_target`)

Case: Vista: Advanced Player has a mixin with `@Shadow projectorID` into
Vista's `WebUrlVideoSource`. Vista was updated 5.6.5 → 5.6.8, and the game
crashed in the world (a block entity loaded the class), not at start. Put
back to 5.6.5, it crashed the same way: the addon was made for an older Vista.

- `crashengine::mixin_misses` reads the missing piece ("@Shadow field X was
  not located in the target class C", an injector that "could not find any
  targets matching 'm' in C") and the mod it's from. The target class's jar
  (mod index) is the mod B it changes.
- The mod with the mixin (A) stays Certain, with B as its partner ("A
  doesn't match B"). B is Possible: "Changed by an update: B 5.6.8 doesn't
  have X, which A looks for. Nothing is wrong with B itself."
- B updated within 14 days (History in `mods/`): the story names the update;
  steps lead with "Turn off A. B can stay."; "Or undo the B update" is the
  second, "may help" step, and a secondary button on the card.
- The same miss in an earlier crash report (14 days) with another B version:
  "A doesn't work with this B (tried 5.6.8 and 5.6.5). Turn it off until
  it's updated." No undo.
- A report with "-- Affected level --" adds "The game started fine: ... here
  in the world."
- `steps_shown`: an "Update A" step shows only when the last update check
  has a newer A (no network in the engine; unknown keeps it).
- "While you play" (`LiveWatch`) counts only real mixin apply failures
  (`MIXIN_FAILED` / `ERROR` / `ATTACH`), not a refmap warning, a "@Mixin
  target ... was not found", or a mixin frame in a later stack trace (that
  flagged Connectivity here).

Tests: `a_mixin_into_an_updated_mod_names_the_update`,
`the_same_mixin_failing_after_a_rollback_drops_the_rollback`,
`only_real_mixin_failures_are_warned_about`,
`update_steps_go_when_no_newer_version_is_out` (`atm10-vista-mixin-*`);
corpus `atm10-vista-1112-0632` / `-0650`.

## The engine: weighing evidence (2026-11-03: built; `crashengine.rs`, `modindex.rs`)

The rules above each decided a mod's certainty and wrote its sentence, and
later rules rewrote earlier ones. Now they are **hints**: what they found
gets a weight (Certain 100, Likely 40, Possible 10), and general rules add
or take weight from facts in the report. No rule names a mod or one mod's
message. Each leaves a plain-words fact on the mod: the card's "Why?" list.

| Rule | Weight |
|---|---|
| A namespaced id in the error (`mythsandlegends:graveyard`) whose mod has no code in the trace | +35 (+15 when no mod's own code is there at all) |
| …whose mod is in the trace | +35; the mod that threw: +10 |
| A mod's folder in the error (`libraries-<id>`, `config/<id>`) | +25 |
| A mod there only as a mixin that wraps a game call (`wrapOperation$`, `redirect$`, `modify…$`), when the error names a mod that wasn't running | down to 3 |
| "Too early" message (`No model for layer`, `not initialized`, `Registry is already frozen`…), the thrower reached through an event, and below it, above the game's startup frame (`Minecraft.<init>`…), another mod's own code or injected handler | that mod +45, the thrower −20 |
| Same message, set off by the window changing size (`Window.onFramebufferResize`) while the first load hadn't finished (report's "Last reload": `initial`, `Finished: No`), and no mod's code below it changed the window (`crashengine::resized_too_early`) | the thrower +15; mods only below the resize (Ixeris replaying the event): "only passed it on"; advice: leave the window alone until the title screen |
| A file another program holds, a full disk, access denied (`crashsigs::environment`) | every mod down to 20 (Possible), the card's advice says what to do |
| Added or updated after the last game that worked (`.hopper-good-run`, written when a game ends without a crash or a server finishes starting) | +15 |

Certainty from the total: 90+ Certain; 40+ and at least 1.5× the next one
Likely; else Possible. A mod no general rule weighed keeps the older rule's
certainty and sentence, so cards only change where a rule had something to
say. Its sentence is the strongest rule's fact (with the older sentence
when that rule was a small one).

**Mod index** (`modindex.rs`): each jar's class packages, `assets/`/`data/`
namespaces and root mixin configs, from the zip's file list only. Built when
a crash is read, cached in `.hopper-modindex.json` keyed by each jar's size
and modified time, so a changed jar is read again and the rest come from the
file. A namespace with two owners (an addon in its parent's) belongs to
none; a mod id equal to the namespace wins first. `PackageIndex` reads it.

**Corpus** (`crates/hopper-crash/tests/crash_corpus/`, see its README): 20 real
crashes (13 problems), anonymised, replayed through `from_report` / `server`
with fake jars made from each mod list. It prints the older rules alone next
to the engine and fails if a case either got right goes wrong. Add every new
crash there first. Run it with
`CORPUS=1 cargo test -p hopper-crash --test crash_corpus`.

`hopper --crash-explain <folder> > out.txt` prints a folder's newest crash
with every fact weighed.

## Goal

When a game started from Hopper crashes, Hopper tells the player which mods
are involved, highlights them in the Mods tab, and offers a quick way to try
again without them.

Everything comes from what Minecraft, the mod loader and Java write
themselves:

- the crash report in `crash-reports/`,
- `logs/latest.log` and `logs/debug.log`,
- a JVM crash file (`hs_err_pid*.log`) in the instance folder,
- the game process's exit code.

Hopper reads no other mod's files or output.

## When it runs

Hopper already knows when an instance's game is running (`game.rs`, the
`Running` entry with its start time). When that entry goes away, the game has
ended. It counts as a crash when any of these is true:

1. a crash report in `crash-reports/` was written after the game started;
2. an `hs_err_pid*.log` in the instance folder was written after it started;
3. the process ended with a non-zero exit code (only known when Hopper
   launched the game itself);
4. `latest.log` ends with a loader start-up failure (see Signals) instead of a
   normal shutdown line.

The scan runs once, in the background, on that crash. It reads at most the
last 2 MB of each log.

## Signals

Each signal names one or more mods, with how sure Hopper is.

| Signal | Where | Names | Certainty |
|---|---|---|---|
| Loader start-up error list ("Loading errors encountered" on NeoForge; Fabric's "Incompatible mods found") | latest.log, crash report | the mod the loader names, and what it needs | Certain |
| Missing or wrong-version dependency in that list | same | the mod that needs it; the missing mod id and version | Certain |
| Stack frame in the exception's own trace from a mod jar. NeoForge and Forge print the jar on each frame: `~[somemod-1.2.jar%23215!/:?]` | crash report, latest.log | the first non-library jar in the first exception's trace | Likely |
| Frames further down, or in "Caused by:" | same | each further mod jar, once | Possible |
| Mixins applied to the crashing class (`{re:mixin,pl:mixin:APP:somemod.mixins.json:…}` on the frame) | same | mods whose mixin config is listed | Possible |
| "Mixin apply failed" lines naming a `*.mixins.json` | latest.log | the mod that owns that mixin config | Likely |
| `OutOfMemoryError` | crash report, log | no mod; a memory issue | Note only |
| Native crash (`hs_err_pid*.log`) | instance folder | the problem library, if it's a mod's native lib; otherwise a driver or Java issue | Note only |

**Library frames are skipped:** `java.`, `jdk.`, `sun.`, `net.minecraft.`,
`com.mojang.`, `net.neoforged.`, `net.minecraftforge.`, `cpw.mods.`,
`net.fabricmc.`, `org.spongepowered.`, `io.netty.`, `com.google.`,
`org.apache.`, `it.unimi.`, `org.lwjgl.`. So are frames from Hopper's own
launch wrapper.

**Matching a name to a mod in the instance:**

1. jar file name, against `Instance::addons` file names (also as `.disabled`);
2. mod id, from the jar's `META-INF/neoforge.mods.toml`, `mods.toml` or
   `fabric.mod.json` (Hopper already reads these for dependencies in
   `deps.rs`);
3. mixin config name, from the jar's own manifest or mod metadata (one read
   per jar, cached by jar size and time like `scan-cache.json`).

Fabric doesn't print the jar on stack frames. For Fabric, Hopper can map a
frame's package to a jar from each jar's file list (the zip's central
directory, cached). That comes in phase 2.

## Result

```rust
pub struct Crash {
    pub when: i64,                  // when the game ended
    pub source: PathBuf,            // the file the main finding came from
    pub headline: String,           // the report's "Description:" and exception line
    pub kind: CrashKind,            // Mods, Memory, Native, Unknown
    pub suspects: Vec<Suspect>,     // most certain first
}

pub struct Suspect {
    pub file_name: String,          // the jar in the instance
    pub project_id: u64,            // 0 when not from a site
    pub certainty: Certainty,       // Certain, Likely, Possible
    pub why: String,                // one plain sentence
    pub needs: Option<(String, String)>, // missing mod id and versions, if that's the cause
}
```

Only the latest crash per instance is kept, in `hopper.json`, and it's
cleared after the next normal game exit.

## What the player sees

1. **Notification** when the game ends in a crash: "Pack Name crashed. Hopper
   thinks Some Mod caused it." It has **Show** (opens the Logs & crashes tab)
   and **Dismiss** buttons.
2. **Logs & crashes › Crash** card at the top:
   - the headline, and when it happened;
   - suspects as mod rows (icon, name, opens its page), each with its
     certainty as a tag and the reason under it;
   - missing dependencies with an **Install** chip (the same banner logic the
     Mods tab has);
   - **Turn off the likely ones and play** (turns off Certain + Likely
     suspects, launches, and can be undone with **Turn them back on**);
   - **Open crash report** and **Share log** (mclo.gs, as now).
3. **Mods tab:** suspects get a red **Crashed** tag with the reason as its
   tooltip, until the next normal game exit or until the mod is updated or
   turned off.
4. **Memory and native crashes** say what they mean and point to the
   setting: "Out of memory: give it more in Settings › Memory," "Java itself
   crashed: try another Java (Settings › Java) or update your graphics
   driver."
5. **Unknown:** "Hopper couldn't tell which mod. The crash report is below."
   It shows the report's summary lines (`logs::crash_summary`).

Wording follows the rest of the app: "Off," "turned off," the mod's own name,
not its id.

## Out of scope for this version

- Remembering past crashes, or comparing mod lists between runs.
- Lists of known problem mods or known fixes.
- Checking jars or config files for damage.
- Graphics-driver or hardware detection.

## Code

- `crates/hopper-crash/src/crashdetect.rs`: the rules, no UI and no ties to
  the rest of Hopper (see `design/crash-crate-split.md`); the app's side is
  `crates/hopper-core/src/crashapp.rs`. `detect(inst, started) -> Option<Crash>`,
  plus `signals(text) -> Vec<RawHit>` with pure string parsing for tests.
- `src/gpui/crash_card.rs`: the card on the Logs tab.
- Store: when a running instance disappears, spawn `detect` in the
  background and send `Msg::Crashed(root, Crash)`. That notifies, saves to
  `hopper.json` and redraws the Mods tab.
- Mods table: a `crashed` flag in the row tags (`widgets::ModTags`).

## Tests

- Unit tests over short, hand-written log and crash-report excerpts, one per
  signal: NeoForge loading errors, a frame with `~[x.jar%23…]`, a mixin
  apply failure, OutOfMemoryError, a library-only trace that yields no
  suspect.
- An `#[ignore]` test over the real `crash-reports/` of the user's instances
  that prints what it finds, to check wording against real crashes.
- In the app: a throwaway instance with a deliberately broken setup (a mod
  without its required library) to check the notification, the card, the
  Mods tab tag and "Turn off and play".

## Phases

1. NeoForge and Forge: loader errors, stack frames with jar names, mixin
   failures, memory and native notes. Card, notification and Mods tag.
2. Fabric and Quilt: frame-to-jar mapping from jar file lists.
3. "Turn off and play" with undo, and the Install chip for missing
   dependencies on the card.

Rough size: phase 1 is about a day with tests; phases 2 and 3 are about half
a day each.

## A stuck start that ran out of memory (2027-01-01: built; `stuckstart.rs`)

Case: a NeoForge 1.21.1 server making a new world ran out of heap in
DataFixerUpper. `Type.rewrite` never completes its shared future when it
throws, so four other world workers waited in it forever, and the Server
thread waited for the chunk. Hopper said "a mod Hopper can't name", stage
"Mod loader".

- **The log decides, not the threads.** The watch notes `OutOfMemoryError`
  in the lines of this launch (heap only: Metaspace, direct buffers and "no
  more threads" aren't fixed by a bigger heap). Threads waiting in
  `Type.rewrite` alone prove nothing.
- **No mod is named.** The dump's header says "Out of memory: ...", which
  `stuckfile` reads as `CrashKind::Memory`. The card's and the notice's
  main button is Change memory (a restart alone runs out again).
- **A hung start's log ends before its dump**, so the lookup for crash reports
  (a log written at or after the report) never found it, and every stuck
  server's stage read "Mod loader". `runlog::for_stuck` takes latest.log then.

Tests: `out_of_memory_while_making_the_world_is_the_cause`
(`neoforge-worldgen-oom.*`).
