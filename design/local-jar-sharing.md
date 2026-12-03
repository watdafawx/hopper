# Sharing a jar that is on no mod site

Status: design (phase 1, no code), 2026-12-03. Branch `feat/local-jar-sharing`.
Mock: `design/mocks/local-jar-sharing.html` (copy of `mockups/`; published as a Design
Artifact, link in the hand-off). Desktop only; see "Desktop and Hopper Server".

## Problem

Group and friend sync share mods by reference: a CurseForge or Modrinth file
id, or a GitHub / link source pinned by release and sha256. A jar that is on
none of those (a hand-made build, a fork, a friend's custom mod, a dev build
from a mod author) has no reference. It cannot reach friends, and each
friend is told to go and hunt it by hand: "Ancient Rings isn't on any mod
site, so Hopper can't download it. Ask Mia to send it."

Goal: Mia can choose to send that jar to her group, and Noah gets it in two
clicks, without Hopper ever installing or running a stranger's code silently.

## Current behaviour

Sharing side:

- `sharecode::make` puts a file in `left_out` when it has no CurseForge or
  Modrinth id and no link source (`crates/hopper-core/src/sharecode.rs:563-567`,
  `file_entry(a)` is `None`). Jars dropped into `mods/` that Hopper does not
  track yet are added by name too (`sharecode.rs:568-577`, `install::loose_jars`
  at `install.rs:1803`). `Made.left_out` is a list of names only
  (`sharecode.rs:462-469`, returned at `:615`). No hash, no size.
- The desktop publishes that list next to the code (`store/friends.rs:2578`,
  `mailbox::publish_with`, `mailbox.rs:636-682`). The mailbox keeps up to 100
  names of 400 bytes (`relay/hopper_mailbox.py:766-774`).
- In a group copy (the new sync core), a jar with no project is keyed
  `src:<file name>` (`synccore/local.rs:357`) and "Add for everyone" turns a
  jar only this PC has into a `File` record (`local.rs:104-120`). A receiver
  can resolve that key to nothing. **Settled in phase 1 (code read, not run
  on a live group):** a `src:<file>` jar with no link goes through three
  steps today. (1) The gate marks the change `Risk::NewSource`
  (`synccore/gate.rs`; the engine test at `engine.rs:1613` pins it), so the
  receiver sees the card "Mia added a mod from a link. Allow it before it
  installs." with [Allow and install] / [Not now] (`cards.rs:292`). The
  wording is wrong for a jar that has no link. (2) After "Allow", `bridge::prepare`
  (`bridge.rs:143-147`) cannot make a download of it: `LinkRef::parse` gives
  nothing and `project_of` is `None` for a `src:` key, so the step is
  `Err("this mod's file isn't one Hopper can look up")`. (3) `apply::run`
  fails only that step (`apply.rs:5, 206`): the other steps still land, the
  jar is never placed, nothing is journalled for it, and the failure reaches
  the player as that sentence. So today the group path is **a misleading
  "from a link" card followed by a failed step**, not a clean "ask Mia".
  Phase 1 does not change this (the engine and the wire stay as they are);
  the UI phase should either hide the engine's card for a `src:` jar that has
  an offer and show the jar card instead, or reword `NewSource` for `src:`
  keys. Nothing here uploads, so the failure is also harmless.

Receiving side:

- The follow stores what the sharer said (`leftout::sharer_said`,
  `leftout.rs:124`), drops a row when the jar appears on disk
  (`leftout::drop_here`, `:139`) and words it in `no_source_line`
  (`leftout.rs:194-200`): "X isn't on any mod site, so Hopper can't download
  it. Ask Mia to send it."
- It shows as a warning line on the friend-pack row (`src/gpui/friends.rs:1361,1391`),
  in the follow dialog (`friends.rs:3534`) and in the share dialog
  (`dialogs.rs:1867`).
- There is no transfer. "Ask Mia" means Discord or a USB stick, then drag the
  jar into the mods tab.

## Constraints

**The mailbox cannot carry a jar.** `relay/hopper_mailbox.py` is a Python
`ThreadingHTTPServer` behind a Cloudflare Tunnel. Body limit 64 KB
(`MAX_BODY`), share code 20000 bytes, 1 MB of group storage per sender, 32 MB
of state for the whole service (`MAX_STATE_BYTES`), all in one `state.json`
that is rewritten on every change. A 5 MB jar is 80 times the body limit and
a handful of them fills the state file. Bytes need their own path, never
`state.json`.

**hopperd's relay is the wrong tool.** `crates/hopperd/src/relay.rs` and the
VPS relay (`design/vps-relay.md`) relay *Minecraft game traffic and panel
requests* for a server a player runs. It needs the player's own VPS and has
no concept of friends or groups. Not reusable for "Mia to Noah".

**The direct peer link exists but is LAN / Tailscale / address only**
(`peer.rs`, UDP broadcast, Tailscale probe, "Pair by address"). It already
moves files with hashes (`Hub::pull`, `peer.rs:1025`) but it is a separate
pairing from mailbox friends, and two friends on home internet cannot reach
each other behind NAT.

**Mailbox friends are not on a LAN.** The mailbox is how nearly every group
member talks, so the answer has to work through it.

**Legal.** Most mods are "All Rights Reserved" or have licenses that limit
redistribution; CurseForge's terms bar re-hosting. Hopper must not become a
mod host, and must not nudge people into sharing what they have no right to.
Jars that are on no site are mostly the sender's own work, a private fork, or
a dev build from the author to testers: the cases where sharing is fine. Two
guards follow: (1) a jar whose hash a mod site knows is never uploaded; Hopper
sends the site reference instead; (2) the sender is told, per jar, what the
jar's own license says.

**Security.** A jar is code that runs with the player's rights the moment the
game starts. The existing rules already say what Hopper does with an unknown
source: the "New source" risk waits for the player (`design/sync-rewrite.md`
§4, `gate.rs`) and a source is never trusted because a pack says so
(`sources/carry.rs:1-7`). A jar from a friend is the same trust problem with
no site to vouch for it, so it gets the strictest rule: always asks.

## Transport options

### A. Direct, sender to receiver (peer link)

The receiver pulls the jar from the sender's PC over the existing hub.

- Pro: nothing hosted; no custody, no storage cost, no relay change.
- Pro: reuses `peer.rs` hashing and backups.
- Con: only works on a LAN, Tailscale or a port the sender opened. Friends in
  different homes, the normal case, cannot connect.
- Con: both PCs online at once; leaks each other's IP address; the hub is a
  different pairing and wording from "friends".

### B. Drop box on the sync service (store and forward, short-lived)

The sender uploads the jar to a new blob area on the mailbox host. The
group's members download it, then it is deleted.

- Pro: works through NAT, works when the sender goes offline right after
  sending, same trust model as everything else on the mailbox (token + group
  membership), one place to enforce limits and to take a file down.
- Pro: receiver and sender never learn each other's IP.
- Con: the maintainer's server briefly holds a copy of someone's jar:
  redistribution exposure and a takedown duty. Mitigated below, not removed.
- Con: needs a relay change (new endpoints, a streaming body path, a blob
  directory) that is deployed by hand, and some disk and bandwidth.
- Con: the service can read the file. A blob key sent next to the offer does
  not help because the same service stores both; real end-to-end privacy needs
  a group key, which does not exist and is a project of its own.

### C. Live hand-off through the service (no storage)

The service pipes bytes between two online PCs and keeps nothing.

- Pro: no custody at all, no storage cost.
- Con: both PCs must be online at the same moment; most friends play at
  different times. A new streaming relay is the hardest piece to build on a
  Python stdlib server, and it still carries the bytes (bandwidth).

(Also considered and rejected: "the sender uploads to a file host and pastes
a link". It already works today through link sources with a sha256 pin, so a
player who can host a file can use it. It is no help for the player who just
has a jar on disk, which is who this is for. It stays a fallback: the sender
may add a link to a jar and then nothing needs a transfer.)

### Pick: B, with guards, if the maintainer accepts hosting (open question 1)

B is the only one that works for friends in separate homes at different
times, which is the case that hurts today. The exposure is real, so it ships
with the limits below and a kill switch; if the maintainer would rather not
host, the fallback is A for LAN / Tailscale groups plus the existing link
route, and the left-out row stays as it is for everyone else.

B guards (all enforced by the service, not only the desktop):

- Content-addressed: the blob id is the jar's sha256. Same jar to two groups
  is one copy.
- Caps (tunable constants at the top of `hopper_mailbox.py`): 25 MB per jar
  (under Cloudflare's 100 MB request limit), 100 MB outstanding per sender,
  2 GB for the whole service, 10 uploads per hour per account, 7 days of life.
- Deleted when every named recipient has fetched or declined it, when the
  sender withdraws it, leaves the group or stops sharing, or when the 7 days
  pass.
- Only members of the group the offer names, only while still joined, can
  fetch it (404 otherwise, same as groups today). The id alone is no key.
- A hash blocklist on the host: a takedown is one line, and the upload of a
  blocked hash is refused.
- Never uploaded: a jar that CurseForge or Modrinth knows by fingerprint
  (`cf::match_fingerprints`, as `backups.rs:1569` does). Hopper offers the
  site reference instead, and the card says "This mod is on CurseForge. Mia
  can share it as a link." (This also catches the common mistake of a jar
  that was only never matched.)
- Never uploaded: something that is not a jar (zip check, first bytes) or
  that has no mod metadata (`META-INF/neoforge.mods.toml`, `mods.toml`,
  `fabric.mod.json`, `quilt.mod.json`, `mcmod.info`).

## What the player sees

Words are for players: no relay, mailbox, hash, blob, offer, publish.

**Sender.** On a mod row (and the Left out warning, and the row menu) of a
jar with no site: **Share with Survival crew**. A small dialog says what will
happen: the file's name and size, who will be asked, the license the jar
declares (read from its own metadata), and one line: "Only share mods you
made or are allowed to share." For a jar whose license is All Rights Reserved
or missing, the Share button needs a tick box, "I'm allowed to share this
file." No typed confirmation. Choice is per jar, per group, remembered by the
jar's hash; **Stop sharing** takes it back and deletes the held copy.

**Receiver.** One card in the existing "Needs you" place, never auto-applied
whatever the member's trust mode: "Mia wants to send you Ancient Rings
(1.2 MB). It isn't on CurseForge or Modrinth, so only Mia has it. Mods can
run anything on your PC; only accept it from someone you trust." **Get it**
and **Not now**. Not now is remembered for that jar and Mia is not nagged
again; "Not now" can be undone from the card's history line. The card shows
who, the name, the size, the license text and the first 8 characters of the
fingerprint in a "Details" fold (a power user can compare it with Mia out of
band; players never need to).

**After Get it**: the card turns into a progress line, then "Checked: it's
the file Mia sent", then the jar is in the mods list with a "From Mia" chip
and a History row in Mia's name. Undo removes it. On failure ("The file
didn't match what Mia sent, so Hopper threw it away") nothing lands.

**Left-out row, today and after.** Today: warning line, "Ask Mia to send it."
After: the same line becomes a status with a button. If Mia shares it:
"Mia can send you Ancient Rings. [Get it]". If Mia has not: "Ancient Rings
isn't on any mod site. Mia hasn't shared it yet. [Ask Mia]" where Ask Mia
sends her a small nudge she sees as a card (**Share with Survival crew** /
**Not now**). Hopper never uploads without the sender's own click.

## Security model

1. **Opt-in per jar and per group by the sender.** No default sharing, no
   "share all my loose jars", no automatic upload on adding a mod.
2. **Always ask on the receiver.** A jar offer is a gate risk that no trust
   mode skips (`Trust::Auto` too). Added to `gate.rs` beside "New source".
   An optional later "Always get Mia's jars" tick on the card is deliberately
   not in v1.
3. **Hash checked end to end.** The sender's sha256 and size are in the
   offer, which travels in the group's signed-in channel; the receiver
   downloads to `.hopper-sync/stage/`, checks size then sha256 and discards
   on a mismatch before anything is placed. The service's copy is addressed by
   that hash, so a swapped file cannot sit under the same id.
4. **Shape checks before placement.** Zip structure reads, the entry list has
   mod metadata, no path tricks (nothing is extracted by Hopper; the file is
   placed whole into `mods/` under a sanitised name, `.jar` only, no path
   separators, existing-file collisions handled by the same journalled swap
   as any apply).
5. **Placement through the normal apply.** `apply::run` with its journal and
   crash recovery; the old file, if any, goes to `.hopper-backups`; a History
   row in the sender's name; Undo. No automatic backups of packs
   (AGENTS.md).
6. **Hopper never runs the jar.** The game does, on its next start, only
   after the player pressed Get it. A mod being turned on the instant it
   lands is intended; the consent step is the card.
7. **Already here, already known.** If the receiver already has a file with
   that sha256, nothing downloads. If the file turns out to be on a mod site
   by fingerprint at the receiver, the receiver takes it from the site
   instead.
8. **Privacy.** The service learns: the file name, size, hash, the sender,
   the group, who fetched. Not the rest of the instance, not IP addresses
   between friends. The jar contents are readable by the host (see option B's
   Con); the note on the share dialog does not claim "private".
9. **Abuse.** Caps and quotas above, group-membership gate, hash blocklist,
   and the sender can withdraw. An invited-but-not-joined member gets nothing
   (same as group packs today). A removed member's pending offers vanish.

## Desktop and Hopper Server

- **Desktop**: all of it. The mailbox, friends and groups are desktop-only
  (`design/group-sync-status.md`: nothing in `crates/hopperd` touches the
  mailbox). The sender and receiver UI live in `src/gpui/friends.rs`,
  `group_pack.rs` and the mod row menu; the Left out line is
  `leftout::no_source_line`.
- **Hopper Server**: nothing in this change. Parity rule ("keep both apps in
  step") does not apply because hopperd has no friends or groups. A local jar
  already reaches a server by Sync to server / "Add to server"; say so in the
  PR. If server groups come later, a server is a receiver through
  `apply::run`.
- **hopper-core**: offer record, blob client, hash and shape checks live
  here, so a later server receiver can use them.
- **Relay** (`relay/hopper_mailbox.py`, deployed by hand): new blob routes,
  streaming body path, blob dir, caps, TTL sweep, blocklist, `/v1/health`
  `jars: true`. An old relay answers without it and the desktop hides the
  Share button with "The sync service needs an update."

## Wire sketch (details are for phase 1)

An offer is a new record kind in the group engine, not a new side channel, so
the register, the gate, the review cards, undo and the "Needs you" chip all
apply for free:

```text
Value::Jar { file, sha256, size, license, blob }   // blob = sha256, the service's id
Why::JarShare                                       // sender chose to share
Risk::JarFromFriend                                 // gate: always a card
```

`WIRE_VERSION` bumps (the rewrite already allows breaking: older Hopper is
refused with "Mia's Hopper is out of date"). Follows that are not group
copies get the same offer as a direct `jar_offer` event (phase 3).

```text
POST /v1/jars            sender uploads the bytes (streamed), id = sha256, groups[]
GET  /v1/jars/<sha256>   joined member of a named group, streamed
POST /v1/jars/<sha256>/done      {state: got | declined}
POST /v1/jars/<sha256>/withdraw  sender only
```

## Size and phases

Overall **L**, in four reviewable pieces. Each ends with the app run and
checked on screen on a throwaway instance and a scratch relay (never
`sync.kyuubi.dev`, never a real instance, `HOPPER_LOOPBACK=1`).

1. **Core (M).** `hopper-core`: jar shape check, license read, fingerprint
   pre-check, `Value::Jar` + gate risk + register behaviour, wire bump, tests
   with `sim` scenarios (offer, accept, decline, withdraw, sender leaves,
   hash mismatch, jar already here). First task: settle the unverified
   `src:` behaviour above.
2. **Relay (M, plus the deploy).** Blob routes, caps, TTL sweep, blocklist,
   tests in `relay/test_hopper_mailbox.py`, README limits, a rollback note.
   The maintainer deploys it.
3. **Desktop send and receive (L).** Upload client, staged download,
   `apply::run` placement, History row, share dialog, review card, mod row
   chip, Left out row (after state), "Ask Mia".
4. **Follow (one-way friend pack) and polish (S to M).** The same offer for
   non-group follows, withdraw on unshare, notices wording review.

Each phase needs the mock-checked screens measured on screenshots as the
design checklist says.

### Phase 1 as built (`crates/hopper-core/src/jarshare/`)

Built as a **separate module**, not as `Value::Jar` in the sync engine. The
group engine, the wire and the gate are untouched, so nothing here can change
what an existing group does. The offer travels beside the sync events; the
UI phase decides which channel carries it (a relay blob route plus an offer
message), against the `host::BlobHost` interface below.

| File | What it holds |
|---|---|
| `shape.rs` | `inspect(bytes)`: a zip with mod metadata (`META-INF/neoforge.mods.toml`, `mods.toml`, `fabric.mod.json`, `quilt.mod.json`, old `mcmod.info`), no `..` or absolute entry names; reads mod id, name, version, license (and the player's reading of it: open / reserved / unknown). Never unpacks to disk, never runs anything. |
| `host.rs` | `BlobHost` trait (put, get, ack/done, withdraw, quota) and `MemoryHost`, a fake with the relay's rules (blob id = sha256, host re-hashes, 25 MB per jar, 100 MB per sender, 7 days, group-only, 10 uploads an hour, takedown list, whole-service cap, "old relay" answer). The real client is phase 2. |
| `offer.rs` | `prepare_bytes` (shape check, then the site fingerprint check), `share` (per jar, per group; the licence tick; caps), `stop_sharing`, the `Outbox`, the `Offer` that travels. |
| `inbox.rs` | The receiver's cards and their consent state: `Asking` -> `Getting` -> `Got` / `OnSite` / `Failed`, `Declined` (remembered for the jar, not only the offer; undoable while the offer lives), withdrawn, expired, replay list (bounded). `begin_get` is the only way to a download. |
| `install.rs` | `get_it`: stage, check size and sha256 and jar shape, then place through `synccore::apply::run`, claimed under the sender (`actor::begin` + `claim`) so History says "Mia added ..." and Undo removes it. A name clash gets a number; the other file stays. A failed swap leaves the folder as it was. |

Decisions kept:

- A jar a site knows (CurseForge fingerprint, Modrinth sha1) is never
  uploaded; the offer is a reference and the receiver gets it from the site.
- The jar's own licence decides whether the tick is needed, not the offer's
  claim; an offer that says "open" for a reserved jar is refused on arrival
  and again before install.
- Always ask: there is no setting that skips the card.
- Offers older than the hold time, withdrawn ones and replays make no card.

Left-out rows: `leftout::jar_rows` / `jar_line` / `lines_with_jars` word the
new states ("Mia can send you X (2 KB).", "X isn't on any mod site. Mia
hasn't shared it yet.", the old line when sharing is unavailable). The old
`lines`, `lines_for` and `no_source_line` are unchanged for the UI that
exists.

Not done in phase 1 (for later phases): the relay route and real client,
persisting the inbox/outbox to disk, the cards and buttons, the "Ask Mia"
nudge, a persisted "From Mia" marker on the mod row, the engine card for a
`src:` jar (see "Current behaviour"), Hopper Server parity.

## Risks

- Hosting a copy of a friend's jar. Mitigations above; the maintainer owns
  the decision (question 1).
- A malicious member sends a harmful jar. Mitigated by always-ask, the
  sender's name on the card, hash and shape checks; not eliminated. The card
  says plainly that mods run code.
- Disk and bandwidth on the VM. Caps and TTL; watch `state_used()` style
  accounting extended to the blob dir.
- Two sources of truth if the same mod later appears on CurseForge: the jar
  is replaced by a site file at the next sync because the key changes from
  `src:` to `cf:` (check this in phase 1, the rename case in `design/sync-rewrite.md`).

## Open questions for the user

1. Do you accept the sync host briefly holding friends' jars (25 MB cap, 7
   days, group-only, takedown list)? If not, the fallback is direct transfer
   for LAN / Tailscale groups plus the existing link route.
2. A jar whose own license says All Rights Reserved: allow with a tick box
   (recommended), or refuse outright?
3. Size cap 25 MB per jar OK? (Most small mods are under 5 MB; a few worldgen
   mods are 15 to 30 MB.)
4. Should a receiver ever be able to say "always accept Mia's jars"? The
   recommended answer for v1 is no.
5. Is "Ask Mia" (a nudge card to the sharer) wanted, or is it enough that the
   sender can share on their own?
6. Do you want the group's server (Sync to server) to offer the same jar to a
   server automatically? Not recommended; it already has its own flow.
