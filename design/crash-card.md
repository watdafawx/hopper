# Crash card: verdict API (phase 1, engine side)

Status: engine and data built (2026-12-18). The desktop (GPUI) and Hopper
Server (Svelte) cards build on it next. Mocks: `mockups/crash-card/D.dc.html`
(the card, three cases) and `E.dc.html` (details open).

The rule the whole card follows: **it points at ONE mod only when Hopper is
sure.** A false "Sure" is the worst answer, so anything in doubt is
"Narrowed". There is no find-it-for-me loop: Hopper never turns mods off or
starts the game by itself. For Narrowed and Unsure, **Copy for AI** is the
main action.

Code: `crates/hopper-crash/src/crashverdict.rs` (rules, no app), app side in
`crates/hopper-core/src/crashapp.rs`. Everything is reachable as
`hopper_core::crashdetect::*` like the rest of crash help.

## Entry points

| Function | Where | What |
|---|---|---|
| `crashdetect::card(root, &crash) -> Card` | hopper-core | The whole card for a crash the rules already read (`detect`, `from_report`, `server`, ...). Reads the report and its start's log again; nothing is saved, so the card always uses today's rules. |
| `crashdetect::card_with(env, root, &crash)` | hopper-crash | The same with any `Env` (tests, corpus). |
| `crashdetect::changes_since(env, root, before)` | hopper-crash | Only the "since it last worked" list. |
| `crashdetect::ai_files(root, &crash, keep_names, player) -> AiFiles` | hopper-core | The two texts Copy for AI uploads. |
| `crashdetect::ai_prompt(server, report_url, log_url) -> String` | hopper-core | The text Copy for AI puts on the clipboard. |
| `crashdetect::mclogs_raw(url)` | hopper-core | `https://mclo.gs/<id>` -> `https://api.mclo.gs/1/raw/<id>`. |
| `crashdetect::good_run_before(root, t)`, `mark_good_run`, `mark_good_start`, `good_start_ended` | hopper-crash | `.hopper-good-run` keeps the last 20 good starts, one per line (old one-line files still read). A game's line is when it ended without a crash. A server's is when it started, written once it says "Done (", and then when that run ended, so a crash never counts its own start as the good one before it. |

`Card` and everything in it is `Serialize + Deserialize`: Hopper Server can
return it as JSON from a crash route as it is.

## The three cases (`Verdict`)

```rust
#[serde(tag = "case", rename_all = "snake_case")]
enum Verdict {
    Sure { suspect: Candidate },
    Narrowed { candidates: Vec<Candidate>, act_on: Option<String> },
    Unsure,
}
```

JSON: `{"case":"sure","suspect":{...}}`, `{"case":"narrowed","candidates":[...],"act_on":"x.jar"}`, `{"case":"unsure"}`.

Which suspects count: not a knock-on, not a mod that only read another mod's
value (`only_read`), not a side note (`side_note`). "Strong" = those that
count and are Certain or Likely.

1. **Family first.** Strong suspects of one family are one unit, the most
   certain first: same id family (`hephaestus` / `hephaestus_tools`), or one
   needs the other (a required dependency). Add-ons travel with their mod;
   they never count as extra candidates.
2. **Pairs.** A Certain suspect's other half joins the candidates:
   - its `partner` (a change made for another version of another mod:
     Polymorph+ -> Hephaestus), unless the partner is its own family (an
     add-on made for another version of the mod it extends: Soph Upgrade
     Addons -> Sophisticated Backpacks is still just the add-on);
   - a loader refusal in its reason ("Mod X requires Y 5.12.0 / Currently, Y
     is 5.13.0", "only supports"), when Y is installed (`refusals()`).
     Kept on the card only: `Suspect::partner` isn't set for these, because
     `lead_rollback` (the current "Roll back" button) reads it.
3. **Sure** only when there is exactly one unit, it has a Certain suspect,
   and it has no pair.
4. **Narrowed** when there are 1-3 candidates (units plus pairs) and not
   Sure. One candidate is a single Likely mod: the card says "most likely
   <mod>, but Hopper isn't sure" (amber, no red ring), never "We're sure".
5. **Unsure** otherwise: nothing Certain or Likely, more than three, or a
   crash that isn't about mods (memory, Java).

`act_on` (Narrowed): the one candidate that changed since the last good
start, when exactly one did. The card's main fix follows it (undo that
change); with none or several, Copy for AI leads.

### `Candidate`

| Field | Meaning |
|---|---|
| `file_name`, `mod_id`, `name`, `version` | the mod (flattened `ModRef`) |
| `certainty` | the rules' Certain/Likely/Possible; `None` for a pair's other half the crash names only through its partner (Kotlin for Forge) |
| `why` | the rules' plain sentence (`Suspect::why`) |
| `pair_of` | the candidate jar this one is the other half of |
| `add_ons` | its add-ons (`ModRef`s): "Turn off Hephaestus and its 2 add-ons" |
| `changed` | its `ChangeEntry` since the last good start: the "involved" tag |

## Since it last worked (`Changes`)

`changes.since`: when the last good start before the crash ended
(`.hopper-good-run`); `None` when Hopper never saw one, and then `entries`
cover the two weeks before the crash (the old `RECENT` window, now only a
fallback). The rules' own "changed lately" checks (a mixin's target mod
updated, a reader updated) use the same window now (`changes_from`).

`entries` (oldest first), each a `ChangeEntry`:

| Field | Meaning |
|---|---|
| `kind` | `added`, `updated`, `rolled_back`, `removed`, `turned_on`, `turned_off` |
| `file_name` | the jar in the mods folder now (the one that went, for `removed`) |
| `name` | its name for people |
| `from`, `to` | versions (updated / rolled back; either may be empty) |
| `when` | seconds since the epoch |
| `backup` | History's kept copy: undoing an update or removal puts it back (`crashdetect::put_back` with a `Changed { file_name, name, from, to, when, backup }`). `None` for added (undo = turn it off) and turned on/off (undo = switch back). |
| `involved` | it is one of the verdict's mods or their add-ons |

"See what changed" lists `entries`; "Undo those changes" undoes each entry as
above. Comes from History (`crashengine::HistoryFile::change`, mapped from
`backups::Change`) plus the instance's added dates.

## How far it got (`Stage`)

`java`, `loader`, `mods`, `menu`, `world` (`Stage::index()` 0-4 is the
place on the bar). Labels: `Stage::labels(server)` = Java · Mod loader ·
Loading mods · Main menu · World, or for a server Java · Mod loader ·
Loading mods · Preparing the world · Running.

From the report and log (`stage_of`), first match wins: "-- Affected
level --", tick errors, or a world join / server "Done (" in the log is
`world`; a loader refusal (missing or wrong-version mod) is `loader`;
"Initializing game" and the loader's own failure descriptions are `mods`; a
server's "Preparing level" is `menu`; any other client report is `menu`; a
log that reached mod loading is `mods`; one that only started the loader (or
any report) is `loader`; nothing at all is `java`.
The mod count on the bar ("Loading 1,136 mods") is the UI's (it knows the
turned-on jars).

## The error, from the log (`Excerpt`)

`excerpt.file`: relative path with `/` (`logs/2026-12-17-6.log.gz`,
`logs/latest.log`, or the crash report when the log has nothing).
`excerpt.lines`: `LogLine { number (1-based, real), text (cut at 240 chars),
first_error, names_mod }`, in file order; numbers can jump (show a gap).

The first error is the first ERROR/FATAL entry in the log whose line or
trace names one of the verdict's mods (harmless early errors from other mods
are skipped); one line before it and two after, plus the line naming the
lead mod with one line around it (at most 10). Without such an entry: the
report's first loading issue (header to exception message), else its
exception and first "Caused by" lines.

## Why Hopper is sure / isn't (`Evidence`)

`evidence`: `Evidence { check, yes, title, text }`, in this order:

| `check` | Sure | Narrowed | Unsure |
|---|---|---|---|
| `first_to_fail` | ✓ "It failed first": "X's error came first (19:31:02). The 17 mods that failed after it only followed." | ✓ same, for the first candidate | ✕ "No mod's error came first" |
| `names_one` | ✓ "The error names only X": the rules' reason | ✕ "The error involves 2 mods": a pair says why ("X needs Y 5.12.0, and you have 5.13.0. Changing either one can fix it." / "X changes Y's code and was made for another version of it."), else "The log points at A, B and C, and doesn't say which one." | ✕ "The error names no single mod" |
| `changed` | ✓ "It changed since the last good start: Updated 19 Nov (1.0.20 → 1.0.21). The start before that worked." / ✕ "Not changed since the last good start" / ✕ "Hopper hasn't seen this game start fine" | same, naming the candidate that changed "The game last worked on 9 Nov": ✓ with how many mods changed since, ✕ "No mods changed since then." / ✕ "Hopper hasn't seen this game start fine" |
| `loader_guess` | ✕ "Not the loader's guess": "The game blamed Y because its code was running at the time. Hopper checked and set that aside." / ✓ "The loader names it too" | same | (left out) |

`yes` is the mark (✓/✕); the title is written to read with it. Wording says
"server" for a server.

## What it took down (`KnockOns`)

`because_of`: the lead `ModRef` (`None` when nothing followed). `failed`:
"Failed because X failed (N)": knock-on suspects, mods that only read X's
value, and mods the loader skipped because they need it. `nearby`: "Were only
running nearby (N)": the other Possible suspects. Neither list ever holds a
candidate or an add-on.

## Copy for AI

The copied text is a short neutral prompt plus links to the raw files. It
says nothing of Hopper's verdict, so it doesn't steer the AI.

1. `ai_files(root, &crash, keep_names, player)` gives `AiFiles { report,
   log }`: the crash report and the whole log of its start (a packed
   `.log.gz` is unpacked), each through `hosting::logshare::for_share` (IPs
   and secrets always hidden; the user folder and player name unless
   `keep_names`, the existing share setting).
2. The UI uploads each with `mclogs::upload` (as the existing Share does).
3. `ai_prompt(server, Some(report_url), Some(log_url))` builds the text:

```
My modded Minecraft game crashed. Please read the crash report and the game log below and tell me which mod most likely caused it and how to fix it. Keep it simple.
Crash report: https://api.mclo.gs/1/raw/<id>
Game log: https://api.mclo.gs/1/raw/<id>
```

A server says "server" and "server log". A file that wasn't uploaded leaves
its line out. No local paths.

## Mock D/E -> fields

| Card part | Field |
|---|---|
| Header "The game crashed while starting · Today 19:31" | `Crash::when`, `card.stage` (`world` = "while playing") |
| Load bar + its five labels, the red dot | `card.stage`, `Stage::labels(card.server)` |
| Ticker "Stopped: Hephaestus" / "One of 3 mods" / "A mod Hopper can't name" | `card.verdict` |
| **Sure**: icon, "X stopped the game here.", "We're sure" chip | `Verdict::Sure.suspect` (`name`, `file_name` for the icon) |
| Chip line "Its own error came first and names only this mod." | `evidence` `first_to_fail` + `names_one` both ✓ |
| "Turn off X and its 2 add-ons" | `suspect.file_name` + `suspect.add_ons` |
| "Check for an update" | existing update check for `suspect` |
| "17 other mods failed only because of it." | `knock_ons.failed.len()` |
| **Narrowed**: "It stopped in one of these N mods.", the tiles | `Verdict::Narrowed.candidates` (tile: `name`, icon by `file_name`; `pair_of` to draw the pair) |
| Narrowed main fix | `act_on` (undo that candidate's `changed`), else Copy for AI |
| **Unsure**: "Hopper can't tell which mod this was." | `Verdict::Unsure` |
| "See what changed" / "Undo those changes" | `card.changes.entries` (`backup` / `kind`, see above) |
| Details 1 "Why Hopper is sure" | `card.evidence` |
| Details 2 "What it took down (17 mods, leave them on)" | `card.knock_ons` (`failed`, `nearby`, `because_of`) |
| Details 3 "Since it last worked" (+ "involved" tag) | `card.changes` (`since` = "Last start that worked" row; `involved`) |
| Details 4 "The error, from the log" | `card.excerpt` (highlight `first_error` strong, `names_mod` light; "Open <file> at this line" = `excerpt.file` + `number`) |
| Details 5 "Files" | `card.report` (absolute), `root.join(card.log_file)` |
| "Copy for AI" | `ai_files` -> `mclogs::upload` -> `ai_prompt` |

## Tests

`crashverdict::tests` (the rule on hand-made suspects, stages, excerpt) and
`crashverdict::tnp` (the 17 Dec 2026 TNP Limitless 8 crashes end to end,
cut-down fixtures `crashdetect_fixtures/tnp-1217-*` and the earlier
`tnp-injection-*`, `tnp-registry-cascade-*`). The corpus prints each case's
card and fails on a Sure that names the wrong mod; six cases pin their case
(`verdict = ...`).

| Crash (17 Dec 2026) | Card |
|---|---|
| 19:16:35 fml: Villager Guard Gunners wants Kotlin for Forge 5.12.0, has 5.13.0 | Narrowed: Villager Guard Gunners + Kotlin for Forge (act on KFF when its update is in History after the last good start) |
| 19:19:50: Cull Particles' change found nothing; Async Particles rewrote the class | Narrowed: Cull Particles, Soph Upgrade Addons, AsyncParticles |
| 19:21:42: the same with Re:Animal | Narrowed: Re:Animal, Soph Upgrade Addons, AsyncParticles |
| 19:25:57: Soph Upgrade Addons' change to Sophisticated Backpacks | Sure: Soph Upgrade Addons |
| 19:28:56, 19:31:33, 19:34:29: Polymorph+'s change to Hephaestus | Narrowed: Polymorph+ + Hephaestus (with Hephaestus Tools and Hephaestus: Silent Gear) |

Soph Upgrade Addons is in the 19:19 and 19:21 cards because its own change
failed in those same starts (log, 5 s after the first failure), not as a
knock-on; it is what crashed alone at 19:25 once the other two were gone.
