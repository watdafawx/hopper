# Discord Social SDK and a simpler Friends panel

**Dropped 2026-12-10.** Built and tested with two real accounts (shipped
switched off in 0.104.7), then removed: Discord's Comms Access review needs
Ask to Join, a full Discord friends list and per-feature videos, too much for
what it adds over invite codes + "Copy as Discord message". The working code
is at tag `v0.104.7` (`crates/discord-social`, `src/gpui/discord_social.rs`,
`src/gpui/discord_link.rs`). The relay still accepts `discord_id` (unused).

Status: research + mock, 2026-12-09. No code changed. Mock (Design Artifact,
one artboard per option): https://claude.ai/artifact/CMpkNUM8eSdGYx4TQkV766

## Verdict

- **Feasible, but not worth building now. Size L**, and most of it is approval work, not code.
- **Blockers:** no Rust binding exists (C++ SDK over a C shared library); production use needs Discord's
  "Comms Access" approval; the SDK licence is unread (the terms page returned 403 to my tools) so redistribution
  in an MIT launcher is unconfirmed.
- **First step (YAGNI):** simplify the Friends panel (option B below), and add a "Copy as Discord message"
  button next to Copy on the invite code. No SDK, no login, no approval.

## What the Social SDK is

Sources: Discord docs, [platform compatibility](https://docs.discord.com/developers/discord-social-sdk/core-concepts/platform-compatibility),
[using C++](https://docs.discord.com/developers/discord-social-sdk/getting-started/using-c++),
[communication features](https://docs.discord.com/developers/discord-social-sdk/core-concepts/communication-features).

- Account linking (OAuth2), unified friends list (Discord friends + game friends), rich presence, game invites,
  DMs and lobbies, "provisional accounts" for players without Discord. Free to download.
- **Platforms:** Windows x64 (10+) is Generally Available; Windows ARM64, macOS, Android, iOS, consoles; Linux is
  experimental; no web.
- **Bindings:** a **C++20 header-only wrapper (`discordpp.h`) over a C API inside `discord_partner_sdk.dll`**. Unity
  and Unreal plugins wrap the C++ layer. I found **no Rust crate and no Rust guide**. The old `discord-sdk` /
  `discord_game_sdk` crates are for the retired Game SDK, not this one. The C API is not documented for outside use
  (only the C++ wrapper is), but a Rust binding would be `bindgen` on the C header, or hand-written `extern "C"` plus
  `libloading` so the DLL stays optional.
- **FFI difficulty: medium-high.** The API is callback-driven (`RunCallbacks()` must be pumped, handlers take
  closures/userdata), so a safe wrapper needs a small thread + channel layer. Needs a C++ toolchain only if we use
  the wrapper; calling the C API directly avoids it.
- **Shipping:** one DLL next to `hopper.exe` (size not stated). The download is gated behind the Developer Portal
  (create a team + app, submit a form to enable the SDK). CI and contributors would have to fetch it themselves;
  we probably cannot commit it to the repo.

## What a Discord app needs

- A Discord application (Hopper already has one for Rich Presence: `hopper::discord::APP_ID`).
- Redirect URI `http://127.0.0.1/callback` for desktop. Scopes `openid` + `sdk.social_layer_presence` (account
  linking, friends, presence); `sdk.social_layer` adds DMs and lobbies.
- Client-side PKCE token exchange needs **Public Client = on** (an open-source app has no secret to keep, so this
  is the only option; Discord's docs say most games should not ship public, so expect to explain it).
- Access token lives ~7 days with a refresh token: Hopper must store it (a secret; never log it).

## Terms, limits, approval

- **Licence (SDK Terms, effective 2025-03-17, read 2026-12-09):** free; we may distribute the SDK "as integrated
  into your Application" (2a) but not redistribute it on its own (2b ii). So the DLL never goes in this public
  repo: release builds fetch it from a private place. No reverse engineering (2b i). Discord may review and test
  the integration before launch and we must fix what they find (3a). Under-13s must not use it (3b). They may
  change or pull the SDK at any time and force updates (4b).
- **Test app:** "Hopper SDK Test" (id 1580151496673202208), Public Client on, redirect `http://127.0.0.1/callback`.
  SDK 1.11.24259 is in `X:\Dev\discord-sdk\` (outside the repo); Windows x64 files in `win-x64\`
  (`bin\release\discord_partner_sdk.dll` 9.6 MB, signed by Discord Inc.; `include\cdiscord.h` is the C API).
- **Age:** features only for users 13+. Developers moderate all content in their app.
- **Privacy:** "Games should never copy and store Discord friend information"; unlinking must remove Discord
  friends from the app. Hopper's own friends (relay) stay separate, which matches that rule.
- **Rate limits before approval, per application (all users together), per 2 hours:** 100 DMs, 100 lobby
  creates/joins, 100 lobby messages. Friends, presence and game invites are not on that list.
- **Approval ("Comms Access")** needs the full set: Account Linking, Rich Presence, Game Invites and Unified
  Friends List with full friend access, a visible link-account option, 1-5 minute video of each feature including
  error/denial paths, and age protection. That is the real cost: all four features, not just "show friends".
- **DMs must follow a user action** ("never automatically send messages").

## Can a friend get a sync offer without running Hopper?

- Game invites: yes in part. Invites arrive in the friend's Discord DMs; if they accept while the game is closed,
  Discord launches it and holds the join for 180 s. They still need Hopper installed. Sender needs rich presence
  with a party + join secret; the join secret (a string, no stated length limit) is where a share/follow code
  could ride. Plain DMs are text only.
- Friends and "same app": **not confirmed.** Docs imply Discord friends load with the relationships list for the
  linked user, but do not say whether a friend must also have authorised Hopper, and do not say whether a DM or
  invite reaches a friend who never used the app. Test with two real accounts before promising anything.
- Messages sent through the SDK show in the real Discord client for linked users.

## Today's rich presence (how it is done)

`discord-rich-presence` crate, local Discord IPC pipe, no login, `APP_ID` in
`crates/hopper-core/src/discord.rs`, UI thread in `src/gpui/discord.rs` (one update per 15 s, privacy rules in
core). The SDK has its own presence API, so a linked user would have two presence sources; if the SDK ever lands,
it should replace the crate for linked users, not run beside it.

## The Friends panel today (`src/gpui/friends.rs`, about 4,500 lines)

- **Header:** title, sync chip (7 states, worst first: Couldn't update, Needs your answer, Needs a look, Getting
  changes, In sync...), Invite button (popover: make code + countdown, "Got a code?" join field), close.
- **Left rail (52 px):** Everyone, one tile per group (alert dot, "invited" dot, drag targets), + new group,
  Nearby (LAN), Packs (alert dot).
- **Banners above the page (up to 4 kinds):** can't connect (+ unsent changes), unsent changes waiting, Push-all,
  one "gave up, Try again" per pack.
- **5 pages:** Everyone (sharing prompt "friends can't get your packs yet", invite reminder, search, sections
  Online / Offline / In your groups / Sharing with you, hint text), Friend (New / You follow / Their packs with a
  sort toggle; per pack Follow, hide, Pull, Update, Show window, Retry; More: choose packs, add to group, new group,
  remove), Group (members + status, Yours Change/Add, "Take changes from" Everyone/Only owner, Push line, "Keep my
  packs the same as the group", Packs, People, Shared settings with Manage/Stop all/Stop per mod; invitation
  Join / No thanks; menu Rename, Add friends, Delete, Leave), Packs (needs-a-look card, Your packs + Share, From
  friends, Won't change any more + Stop following), Nearby (LAN pairing).
- **Dialogs and gestures:** follow chooser, group form, confirms, drag friend onto group / out of group with undo
  toast, footer connection line.

Why it feels complex: the same state is shown in four places (rail dot, header chip, page banner, Packs card), and
four different areas (people, groups, packs, nearby) are first-level navigation although most players have one of
each.

## Proposal (UI only; relay and sync logic untouched)

1. **Cut the rail.** Groups become section headers (B) or chips (A). Nearby moves into the Invite sheet ("PCs on
   this network"). Packs becomes a second tab next to People.
2. **One "Needs you" line** instead of four banners: reuse the header chip (`syncchip::group_look` already words it),
   click opens the Packs tab at the first pack that needs a look. Push-all becomes the chip's state "3 changes to
   send" with the button in its popover. "Try again" lives on the pack row.
3. **Fold "Sharing with you" and "In your groups"** into group sections; people only reachable through a pack show
   on that pack's row.
4. **Friend page keeps one list** (New / You follow / Their packs merged, a small tag instead of three headings);
   drop the sort toggle until someone asks.
5. **Group page:** keep People and Packs; put "Take changes from", Keep in step and Shared settings under one
   collapsed "Group settings" (owner sees more).
6. **Drop the sharing prompt banner**; show its sentence as the empty state of the Packs tab.
7. Keep drag-to-group, remove it from the visible hint text.

Both apps: Hopper Server has no friend groups yet, so only the desktop panel changes.

## Mock options (artifact link above)

- **A, one list + group chips:** smallest list, Discord as its own section at the bottom (shows Discord on the main
  screen for everyone).
- **B, People / Packs tabs, Discord inside Invite (pick):** groups as section headers; Invite becomes one sheet
  with Code and Discord; nothing Discord-related shows until the player asks for it.
- **C, trimmed rail + Discord page:** keeps today's rail shape (least relearning), Discord a rail tile.

Pick **B**: Discord is only ever about "who can I invite", so it belongs in the Invite sheet; players who never link
Discord see no change, which fits opt-in and YAGNI.

## Where opt-in Discord would plug in (if it is ever built)

- Settings: "Link Discord" (account linking), next to the existing Discord presence toggle; Unlink deletes the
  token and every Discord-derived friend row.
- Invite sheet, Discord tab: list of Discord friends, Invite button per row (sends a message or game invite with
  Hopper's existing `HOP-...` invite code; only on click). Friends already on Hopper show "Already your friend".
- Receiving: Hopper registered as the launch target, join secret carries the code, Hopper's existing join flow
  (paste/redeem a `HOP-...` code) redeems it. No change to the relay, codes or group sync.
- Nothing about Discord friends is stored by Hopper beyond the session (their rule).

## Recommended order

1. Build option B (S-M, UI only, desktop). Verify on screen per `hopper-design`.
2. Add "Copy as Discord message" (S): copies a short sentence plus the code and download link.
3. Only if players ask for more: read the SDK terms, then run a spike (L): download the SDK, `libloading` the C
   API, link an account, list friends, send one invite between two real accounts, to answer the open questions
   above. Do not apply for Comms Access before the spike proves the flow.

## Open questions

1. Is the goal finding friends or delivering the invite? Copy-as-message may already be enough.
2. Willing to go through Comms Access (video demos, age protection, all four features)? Without it DMs are capped
   at 100 per 2 hours for the whole app.
3. Answered: the terms allow shipping the DLL inside Hopper, not in the repo (see Terms above).
4. Do many Hopper players count as under 13? The SDK bars them.
5. Which panel option, and should the simplification ship before any Discord work?

## Spike results (2026-12-10, SDK 1.11.24259, test app, accounts fox08690 = A, foxdevacc = B)

Spike: `X:\Dev\discord-sdk\spike` (throwaway Rust CLI, libloading + hand-written extern "C"; RUNBOOK.md there).

- **Login:** PKCE Authorize + GetToken works with the Discord desktop app closed (SDK falls back to the browser
  after RPC connect fails); token lasts 7 days. Scope `openid sdk.social_layer` (DMs included) granted to both
  tester accounts without Comms Access approval.
- **Q1 friends:** the relationships list includes Discord friends who never linked the app (`discord=Friend
  game=None`). A friendship made while connected arrives as a live "relationship created" event.
- **Q2a, unlinked friend:** rich presence with party + join secret, SendActivityInvite and SendUserMessage all
  return ok. Discord adds a system note in the chat: "Your messages will appear on Discord because you are
  chatting with a user who has connected their Discord account." So an unlinked friend gets invite + DM in the
  normal Discord client.
- **Q2b, linked friend running the app:** B gets "invite created" (valid=true) at once, the DM as a message
  event (sentFromGame=true), and accepting returns the join secret intact (`HOP-TEST-1234`). Invite turns
  valid=false when A's presence ends. RegisterLaunchCommand returns true (Join from Discord can launch Hopper;
  not clicked in this run).
- **Q3 errors:** none, apart from expected RPC connect errors (-4058) while the desktop app is closed.
- **Takeaway:** the share/follow code can ride a game invite's join secret, and an invite or DM reaches
  friends without Hopper. Remaining cost is approval work (Comms Access, video, age gate) and shipping the
  9.6 MB DLL outside the repo.

## Build plan (user go 2026-12-10: "go for the full feat")

Decisions: run under the existing Hopper Discord app (`hopper::discord::APP_ID` 1567875545579126866; user turns on
Social SDK, Public Client, redirect `http://127.0.0.1/callback` in the portal). DLL: private GitHub repo + Actions
secret; release build embeds it in hopper.exe and unpacks it next to Hopper's data on first link. Never in this repo.

Scope = the four features Comms Access asks for, nothing more:
1. **Account linking:** Settings > Discord: Link Discord (opt-in, says 13+), shows linked name, Unlink (drops token
   from the credential store and forgets Discord friends). Token + refresh in the keyring, never logged.
2. **Rich presence:** linked players get presence from the SDK (party + join secret) instead of the
   `discord-rich-presence` crate; same privacy rules (`hopper::discord`). Unlinked players keep today's path.
3. **Game invites:** Invite sheet > Discord: friends list with Invite per friend; the invite's join secret is a
   fresh Hopper friend code (`HOP-...`). Receiving: live "invite created" -> Needs-you line / toast with Accept;
   Accept (or Join in Discord, which launches Hopper via RegisterLaunchCommand) -> join secret -> existing
   `redeem` flow. DM only on a click (YAGNI: no DM at first unless approval asks for it).
4. **Unified friends list:** People tab shows Discord friends not yet on Hopper in their own section with Invite;
   Discord friends already Hopper friends show once (no duplicate rows). Nothing about Discord friends stored.

Phases: (0) mock, (1) `crates/discord-social` (libloading FFI from the spike + worker thread + channel API,
no GPUI), (2) desktop wiring + UI, (3) release workflow embeds DLL, (4) user: demo videos + Comms Access form.

Mock (2026-12-10): https://claude.ai/artifact/L1fB5qjqUxBuBDjVJR2CD8. Picked (master, full auto):
- Settings 1A: one Discord section, account row (Link / linked name + Unlink) on top, presence toggle under it.
- Invite sheet: Code | Discord switch always visible; Discord list online first, Invite per row, "Already your
  friend", row turns "Invited"; not-linked state shows Link Discord.
- People 3A: bottom section "On Discord, not on Hopper yet" with Invite + Show all, only when linked; a friend on
  both shows once with a small Discord badge.
- Receiving 4C: toast + Needs-you chip + top row; Accept -> friend added ("New friend" tag).
- Linked players get presence through the SDK (Discord app need not be open); unlinked keep today's path.
- Buttons use the app's real button styles (mock used dark text on orange/green for contrast; ignore that).
