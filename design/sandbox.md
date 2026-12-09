# Sandboxed game launches (Modrinth sandbox)

Status: plan only, not started (written 2026-12-07).

Source: <https://github.com/modrinth/code/tree/main/packages/modrinth-sandbox>
(crate `modrinth-sandbox`, MIT OR Apache-2.0, merged upstream 2026-12-02 as
v0.1.0). Pin one commit; it is very new.

## What the crate does

- Runs the game JVM in an OS sandbox: Windows AppContainer, macOS Seatbelt,
  Linux bubblewrap / Flatpak portal. On Windows the game only sees folders
  that the crate grants by adding the AppContainer's SID to their ACLs.
- `minecraft::setup_minecraft_command(MinecraftCommand)` builds the command
  (JRE, classpath, natives, assets, instance dir, persistent home, extra
  read-only / read-write paths, JVM args, env). `SandboxEnv::spawn` runs it
  and returns a `SandboxChild`.
- Hard-blocked paths (browsers, Discord, `Microsoft/Credentials`, `.ssh`,
  vanilla launcher account files, ...) in `default_path_rules.rs`; the
  launcher can't grant those.
- Java agent (`SandboxAgent.jar`, built by Gradle in `build.rs`) redirects
  open-URL, file dialogs, drag-drop and auth URLs to a localhost
  `SandboxApiService`.
- Auth: the game gets a dummy access token; the localhost proxy swaps in the
  real one on Mojang/services calls. The real token is no longer on the
  game's command line (today it is: `launch_native.rs` `${auth_access_token}`).

## Plan (size L)

1. **Spike.** Add the crate as a git dependency pinned to a commit (or
   vendor it into `crates/` with both license files). Build on rig. Its
   `build.rs` runs Gradle, so a JDK is needed at build time, CI included.
2. **Startup hook.** Call `modrinth_sandbox::helper::run_default()` first
   thing in `main`; the crate relaunches `hopper.exe` as an elevated helper
   when it has to grant access to folders the user can't change.
3. **Core wrapper.** New `crates/hopper-core/src/sandbox.rs` that maps
   `launch_native::prepare()` output into a `MinecraftCommand`:
   - `jre_path` (folder above `bin`), classpath, natives, assets, instance root.
   - `persistent_dir` = `<data>/sandbox-home`; `launcher_files_dir` =
     `<data>/launcher-jars` (must not overlap any instance).
   - Read-write extras: Live-link junction targets (`folderrules.rs`).
   - JVM args: user custom args + `-Xlog` GC logging.
   - stdout/stderr to `logs/hopper-launch.log` as today.
4. **Auth.** Implement `SandboxApiLauncher::login` with
   `msauth::session_from_saved()`; start `SandboxApiService`; pass the dummy
   token to the game.
5. **Process lifetime.** Keep the `SandboxChild` in `Store` (today the
   `Child` is dropped right away and games are found by polling in
   `game::watch`). Route stop, log capture and window maximize through it.
6. **Settings + fallback.** Per-instance toggle "Run in sandbox", default
   off, mock first (`hopper-design`). Fall back to `SandboxEnv::noop()`.
   Mojang-launcher mode stays unsandboxed. Add "Remove sandbox access" that
   revokes the granted ACLs (the crate keeps a ledger).
7. **Test on rig** with a throwaway instance holding Simple Voice Chat, a
   Discord presence mod, JourneyMap, Iris and Essential.
8. **Hopper Server later.** Servers start via `hosting/process.rs`;
   `MinecraftCommand` is client-only. A server sandbox is its own
   `SandboxCommand` (stdin pipe, no window): phase 2.

## What it would break (ranked)

1. **Game dies with Hopper.** The Windows backend puts the game in a job
   with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` and `die_with_parent: true`.
   Closing or self-updating Hopper kills the game; today it survives. Check
   in the spike whether `die_with_parent = false` lifts this.
2. **Stuck-start thread dumps.** `jcmd`/`jstack` attach (`stuckstart.rs`)
   probably fails: the game's `TEMP` moves into the AppContainer folder and
   attach doesn't cross the boundary. Fix: run `jcmd` inside the same
   container, or lose that evidence.
3. **ACL edits on real folders.** Instance folders, `launcher_dir`, Java and
   Live-link targets get AppContainer ACEs. Drives without ACLs (exFAT,
   FAT32, some network shares) can't be granted; folders the user can't
   write trigger a UAC prompt; ACEs stay after uninstall unless revoked.
4. **Localhost.** AppContainer blocks loopback unless an exemption is added
   (`NetworkIsolationSetAppContainerConfig`, needs admin / UAC). Without it a
   server on the same PC (scratch hopperd, local `runServer`) is unreachable.
   LAN is fine (`privateNetworkClientServer`).
5. **Mods.**
   - Mods calling Mojang/Xbox APIs with their own HTTP client get the dummy
     token: skin changers, ReAuth / "auth me", maybe Essential. authlib
     calls are proxied and work.
   - Discord Rich Presence mods likely can't open Discord's IPC pipe.
   - Anything reading outside the instance: global packs/configs, absolute
     `-javaagent` in custom args, `%APPDATA%\.minecraft`.
   - Voice chat mic: upstream says not restricted; verify.
6. **Mojang-launcher mode** can't be sandboxed: `minecraft.exe` starts the
   JVM, not Hopper.
7. **Build/CI cost.** Gradle + JDK in CI (Windows and Linux), Modrinth
   monorepo fetch incl. a 44 MB `mappings.tar.zst`, possible second
   `windows` crate version. Linux needs `bwrap` (desktop is Windows-only, so
   noop there).

Should keep working: `game::watch` (`--gameDir` / cwd scan), kill by PID,
crash/log watchers (instance files), relative `-Xlog` path, hard-linked
snapshot jars (read only).

## First step when we pick this up

Spike on rig: build the crate, launch one throwaway instance sandboxed, and
answer breakage points 1, 2 and 4 before any UI work.
