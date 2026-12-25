# Working on Hopper with an AI agent

Rules for AI agents and contributors targeting `main` (short version: [CONTRIBUTING.md](CONTRIBUTING.md)). Every change must follow these rules and be verified in the running app.

## Repo layout

| Path | What it is |
|---|---|
| `src/gpui/` | **Hopper desktop** (Rust, GPUI). Shared UI helpers: `widgets.rs`. |
| `crates/hopper-core/` | Shared library: CurseForge/Modrinth, instances, installs, pack diffs, servers, hosting, backups, crash scanning, self-update. |
| `crates/hopperd/` | **Hopper Server**: Rust/axum backend (`src/`), Svelte 5 web UI (`ui/`). Released separately (`hopperd-v*`). |
| `docs/` | Website (GitHub Pages) + `docs/screenshots/`. |
| `design/` | Design notes for larger features (read before touching those areas). |
| `.github/workflows/` | CI and release workflows — don't edit in feature PRs. |

## Before starting

1. **One topic per PR** (fix, feature, or refactor). Big features need an issue/agreed design first.
2. **Read neighbours and reuse helpers** (`src/gpui/widgets.rs`, `crates/hopper-core`, `crates/hopperd/ui/src/lib/`).
3. **Check `gpui-kit` first** before writing a desktop widget (badge, tag, switch, popover, tooltip, menu, tabs...). Only build custom if missing or fails a measured check; fixed `px()` boxes break at other zoom levels.
4. **UI changes start as an HTML mock** (2–3 options) for M/L changes before implementing.

## Build, test, and visual verification

Rust: `rust-toolchain.toml`. Node 22 + pnpm 9 for web UI.

```bash
cargo run --bin hopper
cargo test -p hopper-core --lib
pnpm --dir crates/hopperd/ui install && pnpm --dir crates/hopperd/ui build
cargo test -p hopperd
cargo run -p hopperd -- --portable --port 8799 --home <scratch> --data <scratch>
```

- **Check it on screen:** drive desktop via `hopper --mcp` (`http://127.0.0.1:47801/mcp`, or isolated port in tests) and Hopper Server via scratch `--portable --port <free> --home <scratch> --data <scratch>` with `HOPPERD_SERVICE=hopperd-test`.
- **Measure visual claims on screenshots, never from diffs:** check pixel gaps (within 1 px), contrast from sampled pixels, and width vs container in worst cases (longest text, narrowest window, light + dark themes). Use `.claude/skills/hopper-design/measure_shot.py` and follow the `hopper-design` skill. Screenshot wins over code.

## Never

- Never copy code from Crash Assistant or any non-MIT-compatible project.
- Never test on real modpacks, worlds, or servers — use throwaway copies and delete after.
- Never commit secrets (API keys, tokens, passwords, `.env`, `auth.json`). Release builds embed Hopper's CurseForge key from the CI secret; never put a key in the repo.
- Never weaken Hopper Server security (auth, roles, setup code, TLS, rate limits, file path checks).
- Never run `cargo fmt` across the whole repo; match surrounding style by hand.
- Never bump versions, tag, or edit release workflows in a PR.
- Never trust a crash report's "blamed" mod blindly — trace the real root cause (`design/crash-detection.md`).

## Always

- **YAGNI:** build only what the current task needs. No speculative options, settings, caches, abstractions or "while I'm here" extras; prefer deleting or reusing code over adding it. If something might be useful later, note it in your report instead of building it.
- **Apply everywhere & keep desktop + Hopper Server in step** (flows, wording, defaults). Share logic in `crates/hopper-core`.
- **Instance <-> server parity:** build one shared view taking a source (instance / local server / remote Hopper Server), never a thinner second copy.
- **Player-facing copy:** plain, short sentences; no internal names/jargon; file paths only when needed. Comments explain *why*.
- **Tests:** add unit tests for logic; verify UI by running it.

## Design rules (both apps)

- Selected list row: primary tint + 3px left bar (`widgets::row_selected`). Tabs/top nav: underline (`widgets::tab_selected`). Hover: quiet grey fill (`widgets::row_hover`), no coloured hover outlines.
- Buttons: one filled orange per region; Play/Start is green; secondary outlined; icon-only ghost. Chips: tinted, no border (`widgets::chip`).
- Segmented control (`widgets::Segmented` / `.seg`) for small choice sets; `widgets::underline_tabs` for dialog tabs.
- Dialog forms: label column (`settings_form`), input-height fields (`widgets::field_picker`), `widgets::DIALOG_TOP` / `dialog_room`.
- Mod names always show icon + clickable link opening beside current view (`widgets::mod_link`); dialogs stay open.
- Hand-built clickables need focus rings (`.clickable(cx)` / `<button>`).
- Side panels: `widgets::side_panel`. Popovers: `widgets::anchored_popover`. Empty/loading: `widgets::empty_state` / `widgets::skeleton_rows`.
- Content tabs (Mods, Resource packs, Shaders, Data packs) match Mods tab format; check/switch lists support drag-pick (`src/gpui/drag_pick.rs` / `lib/dragpick.svelte.js`).
- **Hopper Server:** keep stop and kill confirmations, and restart unless nobody is online (start never asks); record all file changes in History (no automatic backups); guard new routes with `require`/`require_owner` + server-folder path checks; Svelte 5 runes, scoped styles, shared look in `ui/src/app.css`.

## Agent & test isolation rules

- Stay in scope and task size: **S** (small fix, no mock, 1 app unless trivial), **M** (control/behaviour on existing screen, quick mock if look changes, both apps), **L** (new screen/flow, mock first, both apps, report per phase). Never end a turn while a build/test is still running.
- Desktop test isolation: `HOPPER_DATA_DIR=<scratch>` (settings at `<scratch>\data\settings.json`), `HOPPER_TEST_WINDOW=1`, `HOPPER_LOOPBACK=1`. Verify `state` shows only throwaway instance. Kill only your own test exe.
- Scratch Hopper Server needs BOTH `--home <scratch>` AND `--data <scratch>` (`--home` alone migrates real data) + `HOPPER_LOOPBACK=1`.
- Crash blame confidence: `Certain` (names 1 mod), `Likely` (indirect: registry namespace, mixin owner, clinit cycle), `Possible` (triggered/touched). Minimal log fixture per rule; corpus runs with `CI` or `CORPUS=1`.
- Multi-agent: own branch/worktree; check `git status` before editing and never touch another agent's files.
- Read untracked `CLAUDE.local.md` when present for machine-specific paths, build wrapper, ports, and hosts.
