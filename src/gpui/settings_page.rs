//! The Settings page: a sidebar of categories (with a search over every
//! setting) beside one category at a time, as cards of rows: what it is on
//! the left, its control on the right.
//!
//! Switches, choices and the theme apply at once. Text and folder fields
//! save when they lose focus or on Enter, with a "Saved" tick, or say
//! inline why they didn't. Buttons are only for actions (test, install…).

use crate::widgets::Clickable as _;
use crate::java_form::JavaForm;
use crate::store::Store;
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::radio::RadioGroup;
use gpui_kit::component::scroll::ScrollableElement as _;
use crate::switch::Switch;
use gpui_kit::component::{ 
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::certpin::Subject as CertSubject;
use std::collections::{HashMap, HashSet};

mod minecraft;
mod mod_links;
mod sites;
use std::path::Path;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const SAVED_KEY: &str = "Saved. Paste a new key to replace it";
/// GitHub's page for a new fine-grained token; with no permissions ticked
/// it reads public repos only, which is all Hopper needs.
const GITHUB_NEW_TOKEN: &str = "https://github.com/settings/personal-access-tokens/new";
/// How wide the cards get.
const MAX_W: f32 = 48.;
/// How long a "Saved" tick and a search highlight stay.
const TICK: Duration = Duration::from_millis(2500);
const FLASH: Duration = Duration::from_millis(1800);

// ---- categories and the settings in them --------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Category {
    General,
    Accounts,
    Folders,
    Launchers,
    Java,
    Minecraft,
    Servers,
    Content,
    Friends,
    Discord,
    Appearance,
    Updates,
    Advanced,
}

impl Category {
    pub const ALL: [Category; 13] = [
        Category::General,
        Category::Accounts,
        Category::Folders,
        Category::Launchers,
        Category::Java,
        Category::Minecraft,
        Category::Servers,
        Category::Content,
        Category::Friends,
        Category::Discord,
        Category::Appearance,
        Category::Updates,
        Category::Advanced,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::General => "General",
            Category::Accounts => "Accounts",
            Category::Folders => "Library & folders",
            Category::Launchers => "Other launchers",
            Category::Java => "Playing & Java",
            Category::Minecraft => "Minecraft",
            Category::Servers => "Servers",
            Category::Content => "Mod sources",
            Category::Friends => "Friends",
            Category::Discord => "Discord",
            Category::Appearance => "Appearance",
            Category::Updates => "Updates & install",
            Category::Advanced => "Advanced",
        }
    }

    pub fn icon(self) -> IconName {
        match self {
            Category::General => IconName::SlidersHorizontal,
            Category::Accounts => IconName::UserRound,
            Category::Folders => IconName::FolderOpen,
            Category::Launchers => IconName::Layers,
            Category::Java => IconName::Cpu,
            Category::Minecraft => IconName::Gamepad2,
            Category::Servers => IconName::Server,
            Category::Content => IconName::Compass,
            Category::Friends => IconName::Users,
            Category::Discord => IconName::MessageCircle,
            Category::Appearance => IconName::Palette,
            Category::Updates => IconName::Download,
            Category::Advanced => IconName::Wrench,
        }
    }

    /// The line under the category's title.
    fn blurb(self) -> &'static str {
        match self {
            Category::General => "How the library behaves day to day.",
            Category::Accounts => "Who plays: your Microsoft accounts.",
            Category::Folders => "Where Hopper finds your instances and Minecraft's launcher, and how long backups stay.",
            Category::Launchers => "Instances from other launchers, managed where they are, without copying.",
            Category::Java => "How instances start, what happens while one runs, and memory and Java for instances that don't set their own.",
            Category::Minecraft => "Your usual in-game options: sound, mouse, view and keys. Hopper sets them in each instance before it starts.",
            Category::Servers => "Your server packs, servers hosted on this PC, and the panel that runs them.",
            Category::Content => "The CurseForge API key, where Browse looks first, mods from GitHub, and mod links from other apps.",
            Category::Friends => "How your packs stay the same as your friends' and groups'.",
            Category::Discord => "What your Discord profile shows friends while you use Hopper.",
            Category::Appearance => "Theme and size.",
            Category::Updates => "Hopper's version, its updates, and installing it.",
            Category::Advanced => "AI assistants (MCP), the notification-area icon, website links and Hopper's own files.",
        }
    }

    /// A category from a word ("java", "servers", "curseforge"…), for the
    /// palette and the MCP `navigate` tool.
    pub fn find(word: &str) -> Option<Category> {
        let w = word.trim().to_lowercase();
        if w.is_empty() {
            return None;
        }
        // The sites by name find the category that holds their keys.
        if ["curseforge", "modrinth", "github"].iter().any(|s| s.starts_with(&w) && w.len() >= 3) {
            return Some(Category::Content);
        }
        Category::ALL
            .into_iter()
            .find(|c| c.label().to_lowercase().starts_with(&w))
            .or_else(|| {
                Category::ALL
                    .into_iter()
                    .find(|c| c.label().to_lowercase().contains(&w))
            })
    }

    /// Every setting's name in it, for the palette's search.
    pub fn keywords(self) -> &'static str {
        static WORDS: OnceLock<Vec<String>> = OnceLock::new();
        let all = WORDS.get_or_init(|| {
            Category::ALL
                .iter()
                .map(|c| {
                    ENTRIES
                        .iter()
                        .filter(|e| e.cat == *c)
                        .map(|e| format!("{} {}", e.label, e.words))
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_lowercase()
                })
                .collect()
        });
        let ix = Category::ALL.iter().position(|c| *c == self).unwrap_or(0);
        &all[ix]
    }
}

/// One setting, as search finds it.
struct Entry {
    cat: Category,
    id: &'static str,
    label: &'static str,
    desc: &'static str,
    /// Other words it answers to.
    words: &'static str,
}

const fn e(
    cat: Category,
    id: &'static str,
    label: &'static str,
    desc: &'static str,
    words: &'static str,
) -> Entry {
    Entry { cat, id, label, desc, words }
}

use Category as C;

/// Every setting, in page order. Rows take their label and description
/// from here (some descriptions change with the state).
const ENTRIES: &[Entry] = &[
    e(C::General, "start-page", "Hopper opens on", "The page Hopper shows when it starts. Last used picks up where you left off.", "start page library browse servers sync resume continue last"),
    e(C::General, "instance-tab", "Instances open on", "The tab an instance shows first when Hopper starts. Last used opens the tab you had open.", "overview mods tab start resume continue last"),
    e(C::General, "browse-sort", "Browse sorts by", "How Browse orders results when it opens. Last used keeps the sort you picked last.", "sort order popularity downloads newest updated name featured last"),
    e(C::General, "dependents", "Mods others need", "Turning off a mod that others need, or turning on one that needs mods that are off.", "dependencies deps required library"),
    e(C::General, "translate", "Translate mod text", "Translate non-English changelogs and descriptions on this PC, nothing is sent anywhere. Each language downloads once (about 300 MB).", "translate translation language english chinese russian japanese korean changelog description offline"),
    e(C::General, "translate-langs", "Translation models", "Languages downloaded for translation. Remove one to free its space.", "translate translation language model download disk space remove"),
    e(C::Accounts, "account", "Microsoft accounts", "Switch which one starts your instances, add another, or sign one out.", "sign in login microsoft profile skin"),
    e(C::Folders, "instances-root", "Instances folder", "Where your instances live. CurseForge's Instances folder works.", "path directory library"),
    e(C::Folders, "launcher-dir", "Launcher folder", "The folder with minecraft.exe. CurseForge keeps one in Curse\\Install.", "minecraft.exe mojang path directory"),
    e(C::Folders, "keep-actions", "Keep the last", "Updates, removals and syncs keep the old files so you can undo; this many of the latest actions always stay, however old.", "backups undo hopper-backups disk space clean up retention keep"),
    e(C::Folders, "keep-days", "And anything newer than", "Actions from these last days stay, however many.", "backups undo hopper-backups disk space clean up retention days"),
    e(C::Folders, "keep-gb", "Up to", "Per instance. Past this the oldest go first; 0 is no limit. Snapshots you take and world backups stay until you delete them.", "backups undo hopper-backups disk space clean up retention size limit gb"),
    e(C::Folders, "recently-deleted", "Recently deleted", "Deleted instances, worlds, backups, servers, screenshots, mods and logs wait here for 7 days, on the drive they were on, then go for good.", "recently deleted trash recycle bin restore undo undelete delete permanent skip disk space empty"),
    e(C::Launchers, "launchers", "Other launchers", "Found on this PC, and folders you add. Each one's instances can be managed in Hopper.", "modrinth prism multimc atlauncher gdlauncher ftb import manage"),
    e(C::Java, "launch-with", "Launch with", "Hopper starts instances itself with your Microsoft sign-in, like CurseForge. Mojang's launcher opens instead and you press Play there.", "launcher native mojang direct"),
    e(C::Java, "minimize", "Minimize while playing", "Hide Hopper while an instance runs, and bring it back when it closes.", "minimize window hide"),
    e(C::Java, "record", "Record how instances run", "FPS, frame times, CPU, RAM, GPU and GC pauses of each run, to compare Java arguments. See an instance's Performance tab.", "performance fps stats gc record benchmark"),
    e(C::Java, "stuck", "Stuck start check", "When an instance or server makes no progress for this long while it starts, Hopper says so and names the mods.", "hang hung frozen freeze stuck loading deadlock thread dump jcmd"),
    e(C::Java, "window", "Window", "The window size new instances start with. An instance's own setting wins.", "size resolution width height fullscreen maximized screen"),
    e(C::Java, "memory", "Memory", "For older instances that don't set their own. Newer ones get what their pack asks for, fitted to this PC.", "ram xmx gb heap"),
    e(C::Java, "java", "Java", "The Java instances use unless they pick one.", "jdk jre runtime path"),
    e(C::Java, "java-args", "Java arguments", "Extra arguments for instances that leave theirs blank.", "jvm flags aikar g1 zgc generator presets xms xmx graalvm"),
    e(C::Java, "get-java", "Download Java", "Downloads into Hopper's own folder, for every Java list. GraalVM comes under Oracle's free terms.", "download temurin graalvm jdk"),
    e(C::Minecraft, "mc-enabled", "Use my Minecraft settings", "Writes the options you turn on below into each instance before it starts. An instance can opt out in its Settings.", "options.txt apply every game default options first launch"),
    e(C::Minecraft, "mc-import", "Copy from an instance", "Turns on the sound, mouse, view and video options and the key bindings of a pack you already set up, with its values.", "import copy keybinds controls options.txt"),
    e(C::Minecraft, "mc-soundCategory_master", "Master volume", "", "sound audio volume"),
    e(C::Minecraft, "mc-soundCategory_music", "Music", "", "sound audio volume"),
    e(C::Minecraft, "mc-soundCategory_record", "Jukebox / Note blocks", "", "sound audio volume record"),
    e(C::Minecraft, "mc-soundCategory_weather", "Weather", "", "sound audio volume rain thunder"),
    e(C::Minecraft, "mc-soundCategory_block", "Blocks", "", "sound audio volume"),
    e(C::Minecraft, "mc-soundCategory_hostile", "Hostile creatures", "", "sound audio volume mobs"),
    e(C::Minecraft, "mc-soundCategory_neutral", "Friendly creatures", "", "sound audio volume animals"),
    e(C::Minecraft, "mc-soundCategory_player", "Players", "", "sound audio volume"),
    e(C::Minecraft, "mc-soundCategory_ambient", "Ambient / Environment", "", "sound audio volume"),
    e(C::Minecraft, "mc-soundCategory_voice", "Voice / Speech", "", "sound audio volume"),
    e(C::Minecraft, "mc-mouseSensitivity", "Mouse sensitivity", "", "mouse sensitivity dpi"),
    e(C::Minecraft, "mc-rawMouseInput", "Raw input", "Minecraft 1.15 and newer.", "mouse raw input acceleration"),
    e(C::Minecraft, "mc-invertYMouse", "Invert mouse", "", "mouse invert y"),
    e(C::Minecraft, "mc-fov", "Field of view", "", "fov field of view"),
    e(C::Minecraft, "mc-guiScale", "GUI scale", "", "gui scale size interface"),
    e(C::Minecraft, "mc-renderDistance", "Render distance", "In chunks.", "render view distance chunks"),
    e(C::Minecraft, "mc-simulationDistance", "Simulation distance", "In chunks. Minecraft 1.18 and newer.", "simulation distance chunks"),
    e(C::Minecraft, "mc-maxFps", "Max framerate", "", "fps framerate frame limit"),
    e(C::Minecraft, "mc-enableVsync", "VSync", "", "vsync vertical sync tearing"),
    e(C::Minecraft, "mc-lang", "Language", "", "language lang"),
    e(C::Minecraft, "mc-tutorialStep", "Skip the tutorial hints", "No \"Use W, A, S, D to move\" hints in new worlds.", "tutorial toasts hints first start"),
    e(C::Minecraft, "mc-narrator", "Turn the narrator off", "Also skips the accessibility screen of Minecraft 1.20 and newer on the first start.", "narrator accessibility onboarding"),
    e(C::Minecraft, "mc-keys", "Key bindings", "", "keybinds keys controls bindings hotkeys"),
    e(C::Servers, "server-tools", "Show server tools", "The Servers page, server buttons on instances and Share on this network. Off hides them.", "servers host hosting panel peers opt in turn on off hide"),
    e(C::Servers, "hide-servers", "Hide Servers from the top bar", "With server tools off, the top bar shows only Library and Browse. Ctrl+K and the ⋯ menus still reach servers.", "servers top bar nav hide"),
    e(C::Servers, "servers-root", "Server packs", "The folder your server folders are in (a shared folder for a server on another PC).", "folder rig path directory"),
    e(C::Servers, "hosted-root", "Hosted servers", "Servers Hopper runs on this PC live here.", "folder host path directory"),
    e(C::Servers, "server-host", "Server host", "The server PC's name or address, for status pings.", "hostname ping address rig"),
    e(C::Servers, "auto-update", "Update paired servers", "After a pack update, update its paired server too (only while it is offline).", "rig auto update"),
    e(C::Servers, "hopper-panels", "Hopper Servers", "Panels this PC is paired with. Each one is a group in the Servers list, with everything its web page can do.", "hopper server hopperd panels paired remove"),
    e(C::Servers, "relays", "Relays", "The VPS relays your Hopper Servers use, and the servers behind each. Set one up from a server's page: More › Relay through a VPS.", "relay vps velocity players join proxy"),
    e(C::Servers, "panel-add", "Add a panel", "Crafty Controller 4, MCSS or Pterodactyl, as many as you use. Hopper starts, stops and updates servers through them.", "crafty mcss pterodactyl server panel add several multiple"),
    e(C::Servers, "other-panel", "Your panels", "Hopper starts, stops and updates servers through them. Each server is found on the panel that runs it.", "crafty mcss pterodactyl server panel remove delete none"),
    e(C::Servers, "panel-kind", "Panel", "Crafty, MCSS or Pterodactyl, for the servers folder above: start, stop, console and backups.", "crafty mcss pterodactyl server panel"),
    e(C::Servers, "panel-url", "Address", "Where the panel answers, like https://myserver:8443.", "url https server panel"),
    e(C::Servers, "panel-find", "Find on the LAN", "Hopper Servers announce themselves on your network.", "hopper server hopperd discover lan"),
    e(C::Servers, "panel-pair", "Add a Hopper Server", "Its address, then Pair: the panel shows the same code, allow it there under Access & devices. Behind a reverse proxy, a web address like https://hopper.example.com works too.", "hopper server hopperd pair code add address reverse proxy domain"),
    e(C::Servers, "panel-key", "API key", "Kept in Windows Credential Manager, not in Hopper's settings.", "token server panel"),
    e(C::Servers, "panel-cert", "Self-signed certificate", "Accept a certificate the panel makes for itself, once you trust it. Hopper then connects only while it has that one.", "https ssl tls server panel certificate fingerprint"),
    e(C::Servers, "panel-test", "Connection", "Whether the panel answers with this address and key.", "test server panel"),
    e(C::Servers, "files-sites", "Server files over the network", "Servers reached over SFTP or FTP instead of a shared folder, such as rented hosts. Sync copies mods and configs over it.", "sftp ftp ftps ssh files remote host sync"),
    e(C::Servers, "files-add", "Add server files", "SFTP, or FTP with or without TLS. Hopper keeps a copy of each server's mods and configs to compare, and changes only what differs.", "sftp ftp ftps ssh add remote"),
    e(C::Servers, "files-proto", "Connect with", "SFTP is the safe choice. Many hosts offer FTPS; plain FTP only on your own network.", "sftp ftp ftps protocol"),
    e(C::Servers, "files-host", "Address and port", "The server's name or IP. Leave the port empty for the usual one (22 for SFTP, 21 for FTP; Pterodactyl uses 2022).", "host port address ip"),
    e(C::Servers, "files-user", "User name", "Pterodactyl: your panel user name, a dot, and the server's short id (shown under SFTP details).", "user login name"),
    e(C::Servers, "files-pass", "Password", "Kept in Windows Credential Manager, not in Hopper's settings. With a key file, the key's passphrase (if any).", "password secret passphrase"),
    e(C::Servers, "files-key", "Key file", "Sign in with an SSH private key instead of a password.", "ssh key private id_ed25519 id_rsa"),
    e(C::Servers, "files-cert", "Self-signed certificate", "Accept a certificate the FTP server makes for itself, once you trust it. Hopper then connects only while it has that one.", "tls ssl certificate ftps fingerprint"),
    e(C::Servers, "files-plain", "Not encrypted", "Plain FTP has no encryption.", "ftp insecure plain"),
    e(C::Servers, "files-folder", "Folder", "A server's folder, or a folder of server folders. Empty: the folder you land in.", "folder path directory root"),
    e(C::Servers, "files-test", "Connection", "Whether the server answers with these details. SFTP remembers the server's key the first time and refuses a different one later.", "test connect host key fingerprint"),
    e(C::Content, "cf-key", "CurseForge API key", "Needed for CurseForge: browsing, installs and updates. Get one at console.curseforge.com.", "api key token console"),
    e(C::Content, "browse-source", "Browse searches", "Which site Browse opens on. Switch any time in Browse too.", "modrinth curseforge source search"),
    e(C::Content, "web-downloads", "Parallel web downloads", "How many files from the CurseForge website download at once. Fewer helps if it keeps asking you to wait.", "curseforge website download window parallel tabs pages at once speed cloudflare"),
    e(C::Content, "allow-sources", "Allow mods from GitHub and other links", "Lets the Add menu get mods from GitHub and other links. They skip CurseForge's and Modrinth's checks: add only from people you trust.", "github maven jenkins link url source release jar"),
    e(C::Content, "github-token", "GitHub token", "Optional: lifts GitHub's limit from 60 to 5,000 lookups an hour. Needs no permissions; kept in Windows Credential Manager.", "github token api rate limit"),
    e(C::Content, "files-changes", "Changes in the files", hopper::changelog_files::SETTING_HELP, "changelog compare jar files diff what changed no changelog author scan download"),
    e(C::Content, "clip-links", "Offer to open copied mod links", "Copy a CurseForge or Modrinth link anywhere, like in Discord, and Hopper asks if you want to open it here. Never while a game is fullscreen.", "clipboard copy copied link discord notification curseforge modrinth"),
    e(C::Content, "open-links", "Open mod links in Hopper", "Clicked CurseForge and Modrinth links open in Hopper. Every other link goes straight to your browser.", "browser default apps link click curseforge modrinth open"),
    e(C::Content, "open-links-browser", "Other links open in", "Your browser before Hopper.", "browser chrome firefox edge default"),
    e(C::Content, "open-links-windows", "Pick Hopper in Windows", "", "default apps windows settings browser"),
    e(C::Friends, "push-by-hand", "Share my changes", "Right away, or held until you press Push. You still get everyone else's changes.", "friends groups sync share push send changes manual right away hold"),
    e(C::Discord, "discord-account", "Discord account", "Pick your Discord friends from a list and invite them to Hopper.", "discord link account sign in unlink friends invite"),
    e(C::Discord, "discord", "Show what I'm doing on Discord", "Off until you turn it on. Your Discord friends see the pack you're playing. Needs the Discord app open on this PC.", "discord rich presence status activity profile friends playing"),
    e(C::Discord, "discord-pack", "Show the pack", "Its name and icon. Off, friends see \"Playing Minecraft\".", "discord pack name icon modpack"),
    e(C::Discord, "discord-browsing", "Show what I'm browsing", "\"Browsing modpacks on CurseForge\", or the mod you're looking at. Never what you search for.", "discord browse search mods"),
    e(C::Discord, "discord-server", "Show the server I'm on", "On the Servers page: its name and the player count. Never its address.", "discord server name players"),
    e(C::Discord, "discord-join", "Add a Join button", "Friends get a page on Hopper's site with the address below to copy.", "discord join button invite address"),
    e(C::Discord, "discord-address", "Address to share", "A host name like play.example.com. IP addresses aren't shared.", "discord join address host"),
    e(C::Discord, "discord-idle", "Clear my status when I'm idle", "Clears your status when Hopper is just open.", "discord idle hide away"),
    e(C::Appearance, "theme", "Theme", "Hopper's colors. Your own theme files go in the folder next to it.", "dark light color colour glass mica"),
    e(C::Appearance, "still-header", "Keep the header still", "On instance and server pages. Off, its colors drift slowly while you use Hopper.", "animation animated motion gradient background drift header hero"),
    e(C::Appearance, "smooth-scroll", "Smooth scrolling", "The mouse wheel glides lists and pages instead of jumping a few lines at a time. Touchpads scroll the same either way. Off with reduced motion.", "scroll scrolling wheel mouse smooth animation motion"),
    e(C::Appearance, "zoom", "Zoom", "Ctrl + and Ctrl - change it anywhere; Ctrl 0 resets it.", "scale size font bigger smaller"),
    e(C::Updates, "self-update", "Hopper updates", "Hopper checks for new releases at start and every 30 minutes, and updates itself from them.", "version upgrade release"),
    e(C::Updates, "clean-updates", "Clean modpack updates", "Pack updates replace every pack file, like the CurseForge app; your own mods and worlds stay. Off: you pick which edits to keep.", "modpack pack rollback roll back switch version downgrade compare review diff clean curseforge keep my changes"),
    e(C::Updates, "update-repo", "Update source", "The GitHub repository (owner/name) Hopper's releases come from.", "github repo repository"),
    e(C::Updates, "start-menu", "Start menu", "Adds this copy of Hopper to the Start menu without installing it, so you can pin it to Start.", "pin start menu shortcut taskbar portable"),
    e(C::Updates, "install", "Install", "Copies Hopper into your apps with Start menu and desktop shortcuts. No admin rights needed.", "shortcut start menu uninstall"),
    e(C::Updates, "setup", "Setup", "The steps Hopper shows on its first start: install, CurseForge key, instances, servers and theme.", "wizard first run onboarding welcome"),
    e(C::Advanced, "tray-icon", "Show an icon in the notification area", "Hopper's icon by the clock, with notifications for what finishes while it's in the background. From the next start.", "tray notifications background"),
    e(C::Advanced, "links", "Website links", "Open curseforge.com's Install buttons in Hopper. Turning this off gives them back to the CurseForge app.", "curseforge protocol handler url install button"),
    e(C::Advanced, "mcp", "Let AI assistants connect", "Lets AI assistants such as Claude read your instances, mods and logs. Only programs on this PC can connect.", "mcp ai claude assistant agent model context protocol chatgpt"),
    e(C::Advanced, "mcp-port", "Port", "Where assistants connect, on this PC only.", "mcp port"),
    e(C::Advanced, "mcp-changes", "Let assistants change instances", "Install mods, switch them on or off and update them. Each change runs as a task you can see.", "mcp install update enable disable"),
    e(C::Advanced, "mcp-window", "Let assistants see and use the window", "Screenshots, clicks and typing in Hopper, for debugging Hopper itself.", "mcp screenshot click debug"),
    e(C::Advanced, "mcp-connect", "Connect an assistant", "Copies what to paste into your assistant's settings.", "mcp claude desktop code config json"),
    e(C::Advanced, "pack-cache", "Downloaded packs", "Kept so comparing and installing an update doesn't download the pack again.", "cache disk space clear delete zip modpack server pack keep days"),
    e(C::Advanced, "image-cache", "Image cache size", "Mod icons and pictures, kept so they show at once. The ones used longest ago go first when it's full.", "cache disk space clear delete images icons logos pictures gallery size"),
    e(C::Advanced, "data-folder", "Hopper's folder", "Settings, accounts, downloads and caches Hopper keeps. New copies of Hopper keep them in a Hopper Data folder beside the app.", "appdata settings.json files data folder portable move drive"),
    e(C::Advanced, "hopper-log", "Hopper's log", "What Hopper did while it ran. Send it with a bug report. The last 5 runs are kept.", "log logs bug report error crash debug support copy"),
];

fn entry(id: &str) -> &'static Entry {
    ENTRIES
        .iter()
        .find(|e| e.id == id)
        .unwrap_or_else(|| panic!("no settings entry {id}"))
}

/// A setting's id as the page knows it (`"zoom"`, `"cf-key"`…).
pub fn entry_id(id: &str) -> Option<&'static str> {
    ENTRIES.iter().find(|e| e.id == id).map(|e| e.id)
}

/// The settings matching every word of `query` (in page order).
fn matches(query: &str) -> Vec<&'static Entry> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    ENTRIES
        .iter()
        .filter(|e| {
            let hay = format!("{} {} {} {}", e.label, e.desc, e.words, e.cat.label()).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

// ---- text fields ----------------------------------------------------------------

/// The text fields that save on their own (when they lose focus, or on Enter).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Text {
    Instances,
    Launcher,
    ServerPacks,
    Hosted,
    Host,
    PanelUrl,
    UpdateRepo,
    McpPort,
    KeepActions,
    KeepDays,
    KeepGb,
    DiscordAddress,
}

impl Text {
    const ALL: [Text; 12] = [
        Text::Instances,
        Text::Launcher,
        Text::ServerPacks,
        Text::Hosted,
        Text::Host,
        Text::PanelUrl,
        Text::UpdateRepo,
        Text::McpPort,
        Text::KeepActions,
        Text::KeepDays,
        Text::KeepGb,
        Text::DiscordAddress,
    ];

    fn saved(self, s: &hopper::settings::Settings) -> String {
        let r = &s.backup_retention;
        match self {
            Text::Instances => s.instances_root.clone(),
            Text::Launcher => s.launcher_dir.clone(),
            Text::ServerPacks => s.servers_root.clone(),
            Text::Hosted => s.hosted_root.clone(),
            Text::Host => s.server_host.clone(),
            // The form's address is saved by Save and test, per panel.
            Text::PanelUrl => String::new(),
            Text::UpdateRepo => s.update_repo.clone(),
            Text::McpPort => s.mcp_port.clone(),
            Text::KeepActions => r.keep_actions.to_string(),
            Text::KeepDays => r.keep_days.to_string(),
            // "1", "0.5", "2.5": GB with at most two decimals.
            Text::DiscordAddress => s.discord.share_address.clone(),
            Text::KeepGb => format!("{:.2}", r.max_mb as f64 / 1024.).trim_end_matches('0').trim_end_matches('.').to_string(),
        }
    }

    fn set(self, s: &mut hopper::settings::Settings, v: String) {
        match self {
            Text::Instances => s.instances_root = v,
            Text::Launcher => s.launcher_dir = v,
            Text::ServerPacks => s.servers_root = v,
            Text::Hosted => s.hosted_root = v,
            Text::Host => s.server_host = v,
            Text::PanelUrl => {}
            Text::UpdateRepo => s.update_repo = v,
            Text::McpPort => s.mcp_port = v,
            Text::KeepActions => s.backup_retention.keep_actions = v.parse().unwrap_or(s.backup_retention.keep_actions),
            Text::KeepDays => s.backup_retention.keep_days = v.parse().unwrap_or(s.backup_retention.keep_days),
            Text::DiscordAddress => s.discord.share_address = v.trim().to_string(),
            Text::KeepGb => {
                if let Ok(gb) = v.parse::<f64>() {
                    s.backup_retention.max_mb = (gb * 1024.).round() as u64;
                }
            }
        }
    }

    /// The library is read again after it changes.
    fn refreshes(self) -> bool {
        matches!(
            self,
            Text::Instances | Text::Launcher | Text::ServerPacks | Text::Hosted | Text::Host
        )
    }

    /// Why `v` can't be saved, if it can't.
    fn problem(self, v: &str) -> Option<&'static str> {
        match self {
            Text::KeepActions | Text::KeepDays => return v.parse::<u32>().is_err().then_some("Use a whole number, 0 or more."),
            Text::KeepGb => return v.parse::<f64>().map_or(true, |g| !(0. ..=100_000.).contains(&g)).then_some("Use a number of GB, 0 for no limit."),
            _ => {}
        }
        if v.is_empty() {
            return None;
        }
        match self {
            Text::Instances | Text::Launcher | Text::ServerPacks if !Path::new(v).is_dir() => {
                Some("Folder not found, so not saved.")
            }
            Text::PanelUrl if !(v.starts_with("https://") || v.starts_with("http://")) => {
                Some("Start it with https:// (or http://).")
            }
            Text::UpdateRepo if v.split('/').filter(|p| !p.trim().is_empty()).count() != 2 => {
                Some("Use owner/name, like watdafawx/hopper.")
            }
            Text::DiscordAddress if v.trim().parse::<std::net::IpAddr>().is_ok() || v.split(':').next().is_some_and(|h| h.parse::<std::net::Ipv4Addr>().is_ok()) => {
                Some("Use a host name, not an IP address.")
            }
            Text::DiscordAddress if !v.trim().chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':')) => {
                Some("Use a host name like play.example.com.")
            }
            Text::McpPort => match v.parse::<u16>() {
                Ok(47802) => Some("47802 is Hopper's link handler; pick another."),
                Ok(p) if p >= 1024 => None,
                _ => Some("Use a number from 1024 to 65535."),
            },
            _ => None,
        }
    }
}

/// What a text field says under itself after a save.
enum Note {
    Saved(Instant),
    /// Why the value wasn't saved, and that value.
    Problem(&'static str, String),
    Info(&'static str),
}

// ---- the page --------------------------------------------------------------------

pub struct SettingsPage {
    store: Entity<Store>,
    /// The category list down the side, resizable.
    nav_panel: widgets::SidePanel,
    category: Category,
    search: Entity<InputState>,
    query: String,
    scroll: ScrollHandle,
    /// The setting to bring into view at the next render.
    reveal: Option<&'static str>,
    /// The setting just jumped to, lit up for a moment, and its turn.
    flash: Option<(&'static str, usize)>,
    flashes: usize,
    texts: HashMap<Text, Entity<InputState>>,
    notes: HashMap<Text, Note>,
    /// A new panel API key; empty keeps the saved one.
    panel_token: Entity<InputState>,
    /// The edited panel's API key is saved.
    panel_key_saved: bool,
    /// Connection tests by panel id: Ok(summary) or Err(why).
    panel_tests: HashMap<String, Result<String, String>>,
    panel_testing: HashSet<String>,
    /// The add / edit form is open.
    panel_form: bool,
    /// The panel the form edits; None while it adds one (Cancel forgets it).
    panel_editing: Option<String>,
    /// The form's panel kind and certificate switch.
    panel_form_kind: String,
    panel_form_ss: bool,
    /// Remove was clicked once on this panel (asks again).
    panel_removing: Option<String>,
    /// "Trust this certificate?" for panels and server files that make their
    /// own: id -> the fingerprint it showed, asked before the API key or
    /// password is ever sent.
    cert_offers: HashMap<String, String>,
    /// Ones whose certificate changed and whose "I changed it myself" box is
    /// ticked.
    cert_ticked: HashSet<String>,
    /// Server files over SFTP / FTP: the form and its state, like the panels'.
    site_form: sites::SiteForm,
    site_form_open: bool,
    site_editing: Option<String>,
    site_proto: String,
    site_ss: bool,
    site_pass_saved: bool,
    site_tests: HashMap<String, Result<String, String>>,
    site_testing: HashSet<String>,
    site_removing: Option<String>,
    /// Hopper Servers found on the LAN (None until looked for).
    found: Option<Vec<hopper::hopperd::Found>>,
    finding: bool,
    pairing: Pairing,
    /// The address of a Hopper Server to pair with.
    new_panel: Entity<InputState>,
    /// The address and name a panel announced on the LAN, when picked
    /// from there.
    new_panel_name: Option<(String, String)>,
    /// The paired panel being paired again (by id).
    repair: Option<String>,
    /// The panel whose Remove was clicked once (asks again).
    removing: Option<String>,
    /// A new CurseForge key; empty keeps the current one.
    cf_key: Entity<InputState>,
    gh_token: Entity<InputState>,
    cf_test: Option<Result<String, String>>,
    cf_testing: bool,
    installing: bool,
    java: Entity<JavaForm>,
    window_form: Entity<crate::window_form::WindowForm>,
    launchers: Entity<crate::launchers_list::LaunchersList>,
    /// Settings › Relays: the relays of the paired Hopper Servers.
    relays: Entity<crate::relays_list::RelaysList>,
    mc: minecraft::Mc,
    /// The image cache's files and bytes, and when they were counted.
    img_usage: Option<(usize, u64, std::time::Instant)>,
    img_counting: std::rc::Rc<std::cell::Cell<bool>>,
    /// What waits in Recently deleted (with sizes), and when it was read.
    rd_list: Option<(Vec<(hopper::recently_deleted::Entry, u64)>, std::time::Instant)>,
    rd_counting: std::rc::Rc<std::cell::Cell<bool>>,
    _subscriptions: Vec<Subscription>,
}

/// Pairing with a Hopper Server.
#[derive(Clone, Debug, PartialEq)]
enum Pairing {
    Idle,
    Asking,
    /// Waiting for the owner to allow it; both sides show `code`. And the
    /// start of the certificate fingerprint.
    Waiting(String, String),
    Done(String),
    Failed(String),
}

/// What the Settings page asks of the app.
pub enum SettingsEvent {
    /// "Run setup again".
    RunSetup,
    /// Browse should search Modrinth (true) or CurseForge.
    BrowseSource(bool),
    /// Show this server on the Servers page.
    OpenServer(std::path::PathBuf),
}

impl EventEmitter<SettingsEvent> for SettingsPage {}

impl SettingsPage {
    pub fn new(store: Entity<Store>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let s = store.read(cx).settings().clone();
        let mut texts = HashMap::new();
        // The port the server really uses when the box is empty (HOPPER_MCP_PORT
        // moves it), so the hint never names a port nothing listens on.
        let mcp_default = crate::mcp::port_of(&hopper::settings::Settings { mcp_port: String::new(), ..s.clone() }).to_string();
        for t in Text::ALL {
            let value = t.saved(&s).to_string();
            let placeholder = match t {
                Text::PanelUrl => "https://myserver:8443",
                Text::UpdateRepo => hopper::settings::DEFAULT_UPDATE_REPO,
                Text::McpPort => mcp_default.as_str(),
                Text::Host => "myserver",
                Text::DiscordAddress => "play.example.com",
                _ => "",
            };
            texts.insert(
                t,
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(placeholder)
                        .default_value(value)
                }),
            );
        }
        let search = cx.new(|cx| {
            // No clean-on-Escape: Esc is how you leave Settings (and the
            // search box has focus the moment the page opens).
            InputState::new(window, cx).placeholder("Search settings")
        });
        let cf_key = cx.new(|cx| {
            InputState::new(window, cx).masked(true).placeholder(
                if hopper::cf::api_key_source().is_some_and(|(_, s)| s == hopper::cf::KeySource::Saved) {
                    SAVED_KEY
                } else {
                    "Paste your CurseForge API key"
                },
            )
        });
        let gh_token = cx.new(|cx| {
            InputState::new(window, cx).masked(true).placeholder(if hopper::sources::http::has_github_token() {
                SAVED_KEY
            } else {
                "Paste a GitHub token (optional)"
            })
        });
        let panel_key_saved = false;
        let panel_token = cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("Paste the panel's API key"));
        let new_panel = cx.new(|cx| InputState::new(window, cx).placeholder("rig, 192.168.50.3 or https://panel.example.com"));
        let java = cx.new(|cx| JavaForm::new(store.clone(), None, window, cx));
        java.update(cx, |j, cx| {
            j.set(
                s.default_memory_mb,
                &s.default_java_path,
                &s.default_java_args,
                None,
                window,
                cx,
            )
        });
        let window_form = cx.new(|cx| crate::window_form::WindowForm::new(window, cx));
        window_form.update(cx, |f, cx| f.set(s.default_window.unwrap_or_default(), window, cx));
        let site_form = sites::SiteForm::new(window, cx);
        let mut subs = vec![
            // The window default applies as it changes; showing the stock
            // window (nothing set) saves nothing.
            cx.observe(&window_form, |this, form, cx| {
                let v = form.read(cx).value(cx);
                let now = this.store.read(cx).settings().default_window.unwrap_or_default();
                if v != now {
                    this.store.update(cx, |s, cx| s.update_settings(|st| st.default_window = Some(v), cx));
                }
                cx.notify();
            }),
            // Java defaults apply as they change.
            cx.observe(&java, |this, java, cx| {
                let (mem, path, args) = java.read(cx).values();
                this.store.update(cx, |s, cx| {
                    s.update_settings(
                        |st| {
                            st.default_memory_mb = mem.max(1024);
                            st.default_java_path = path;
                            st.default_java_args = args;
                        },
                        cx,
                    )
                });
                cx.notify();
            }),
            cx.subscribe(&search, |this, state, e: &InputEvent, cx| match e {
                InputEvent::Change => {
                    this.query = state.read(cx).value().to_string();
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(hit) = matches(&this.query).first() {
                        this.jump(hit.id, cx);
                    }
                }
                _ => {}
            }),
            cx.subscribe_in(&cf_key, window, |this, _, e: &InputEvent, window, cx| match e {
                InputEvent::PressEnter { .. } => this.save_cf_key(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
            cx.subscribe_in(&panel_token, window, |this, _, e: &InputEvent, window, cx| match e {
                InputEvent::PressEnter { .. } => this.save_panel(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
            cx.subscribe_in(&new_panel, window, |this, state, e: &InputEvent, _, cx| match e {
                InputEvent::PressEnter { .. } if !state.read(cx).value().trim().is_empty() => {
                    this.repair = None;
                    this.pair_panel(cx)
                }
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
            // Settings changed elsewhere (the setup wizard): show them,
            // unless that field is being edited.
            cx.observe_in(&store, window, |this, store, window, cx| {
                let s = store.read(cx).settings().clone();
                for t in Text::ALL {
                    // The panel form's address belongs to the form, not to
                    // one setting; a save must not blank it while it's open.
                    if t == Text::PanelUrl {
                        continue;
                    }
                    let input = this.texts[&t].clone();
                    let saved = t.saved(&s).to_string();
                    let shown = input.read(cx).value().trim().to_string();
                    let editing = input.read(cx).focus_handle(cx).is_focused(window);
                    if shown != saved && !editing && !matches!(this.notes.get(&t), Some(Note::Problem(..))) {
                        input.update(cx, |i, cx| i.set_value(saved, window, cx));
                    }
                }
            }),
        ];
        for t in Text::ALL {
            subs.push(cx.subscribe(&texts[&t], move |this, _, e: &InputEvent, cx| match e {
                InputEvent::Blur | InputEvent::PressEnter { .. } => this.commit(t, cx),
                // Editing what was turned down clears why. (Enter also
                // reports a change, of nothing.)
                InputEvent::Change => {
                    let now = this.texts[&t].read(cx).value().trim().to_string();
                    if matches!(this.notes.get(&t), Some(Note::Problem(_, was)) if *was != now) {
                        this.notes.remove(&t);
                    }
                    cx.notify();
                }
                _ => {}
            }));
        }
        let launchers = cx.new(|_| crate::launchers_list::LaunchersList::new(store.clone()));
        subs.push(cx.observe(&launchers, |_, _, cx| cx.notify()));
        if let Some(social) = crate::discord_social::get(cx) {
            subs.push(cx.observe(&social, |_, _, cx| cx.notify()));
        }
        let relays = cx.new(|cx| crate::relays_list::RelaysList::new(store.clone(), cx));
        subs.push(cx.observe(&relays, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe(&relays, |_, _, e: &crate::relays_list::RelaysEvent, cx| match e {
            crate::relays_list::RelaysEvent::OpenServer(root) => cx.emit(SettingsEvent::OpenServer(root.clone())),
        }));
        for e in site_form.inputs() {
            subs.push(cx.subscribe_in(e, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify()
                }
            }));
        }
        Self {
            store,
            nav_panel: widgets::SidePanel::new(widgets::PanelSpec::new("settings.nav", 15., 12., 24.)),
            category: Category::General,
            search,
            query: String::new(),
            scroll: ScrollHandle::new(),
            reveal: None,
            flash: None,
            flashes: 0,
            texts,
            notes: HashMap::new(),
            panel_token,
            panel_key_saved,
            panel_tests: HashMap::new(),
            panel_testing: HashSet::new(),
            panel_form: false,
            panel_editing: None,
            panel_form_kind: "crafty".into(),
            panel_form_ss: true,
            panel_removing: None,
            cert_offers: HashMap::new(),
            cert_ticked: HashSet::new(),
            site_form,
            site_form_open: false,
            site_editing: None,
            site_proto: "sftp".into(),
            site_ss: false,
            site_pass_saved: false,
            site_tests: HashMap::new(),
            site_testing: HashSet::new(),
            site_removing: None,
            found: None,
            finding: false,
            pairing: Pairing::Idle,
            new_panel,
            new_panel_name: None,
            repair: None,
            removing: None,
            cf_key,
            gh_token,
            cf_test: None,
            cf_testing: false,
            installing: false,
            launchers,
            relays,
            java,
            window_form,
            mc: minecraft::Mc::new(&s, cx),
            img_usage: None,
            img_counting: Default::default(),
            rd_list: None,
            rd_counting: Default::default(),
            _subscriptions: subs,
        }
    }

    /// The category shown, for back and forward.
    pub(crate) fn category(&self) -> Category {
        self.category
    }

    /// Shows a category (from the palette, Ctrl+, or another page).
    pub fn show(&mut self, category: Category, cx: &mut Context<Self>) {
        if self.category != category {
            self.category = category;
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
        cx.notify();
    }

    /// Shows a setting and lights it up for a moment.
    pub fn jump(&mut self, id: &'static str, cx: &mut Context<Self>) {
        self.show(entry(id).cat, cx);
        // The other panel's fields only show in its add / edit form.
        // With no panel yet, they open the add form; with panels, their
        // rows (Edit) show where.
        if matches!(id, "panel-kind" | "panel-url" | "panel-key" | "panel-cert" | "panel-test")
            && !self.panel_form
            && hopper::panel::panels_all(self.store.read(cx).settings()).is_empty()
        {
            self.panel_form = true;
            self.panel_editing = None;
        }
        self.reveal = Some(id);
        self.flashes += 1;
        let turn = self.flashes;
        self.flash = Some((id, turn));
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLASH).await;
            this.update(cx, |this, cx| {
                if this.flash.is_some_and(|(_, t)| t == turn) {
                    this.flash = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.focus(window, cx));
    }

    /// Saves a text field when it changed and makes sense.
    fn commit(&mut self, t: Text, cx: &mut Context<Self>) {
        let typed = self.texts[&t].read(cx).value().trim().to_string();
        // A panel's address is only checked here; Save and test keeps it.
        if t == Text::PanelUrl {
            match t.problem(&typed).filter(|_| !typed.is_empty()) {
                Some(why) => self.notes.insert(t, Note::Problem(why, typed)),
                None => self.notes.remove(&t),
            };
            cx.notify();
            return;
        }
        let saved = t.saved(self.store.read(cx).settings()).to_string();
        if typed == saved {
            if matches!(self.notes.get(&t), Some(Note::Problem(..))) {
                self.notes.remove(&t);
                cx.notify();
            }
            return;
        }
        if let Some(why) = t.problem(&typed) {
            self.notes.insert(t, Note::Problem(why, typed));
            cx.notify();
            return;
        }
        let missing = t == Text::Hosted && !typed.is_empty() && !Path::new(&typed).is_dir();
        self.store.update(cx, |s, cx| {
            s.update_settings(|st| t.set(st, typed), cx);
            if t.refreshes() {
                s.refresh();
            }
            cx.notify();
        });
        self.notes.insert(
            t,
            if missing {
                Note::Info("Saved. The folder doesn't exist yet.")
            } else {
                Note::Saved(Instant::now())
            },
        );
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TICK + Duration::from_millis(100)).await;
            this.update(cx, |this, cx| {
                if matches!(this.notes.get(&t), Some(Note::Saved(at)) if at.elapsed() >= TICK) {
                    this.notes.remove(&t);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The "Saved" tick, or why it wasn't saved, under a text field.
    fn note(&self, t: Text, cx: &App) -> Option<AnyElement> {
        let theme = cx.theme();
        let line = |icon: IconName, text: &'static str, color: Hsla| {
            h_flex()
                .gap_1()
                .text_xs()
                .text_color(color)
                .child(Icon::new(icon).xsmall())
                .child(text)
                .into_any_element()
        };
        match self.notes.get(&t)? {
            Note::Saved(at) if at.elapsed() < TICK => {
                Some(line(IconName::Check, "Saved", theme.success))
            }
            Note::Saved(_) => None,
            Note::Problem(why, _) => Some(line(IconName::TriangleAlert, why, theme.warning)),
            Note::Info(what) => Some(line(IconName::Info, what, theme.muted_foreground)),
        }
    }

    /// A folder field with Browse…; both save at once.
    fn folder(&self, t: Text, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let input = self.texts[&t].clone();
        h_flex()
            .gap_2()
            .child(div().w(rems(20.)).child(Input::new(&input).small()))
            .child(
                Button::new(SharedString::from(format!("browse-{t:?}")))
                    .outline()
                    .small()
                    .label("Browse…")
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let rx = cx.prompt_for_paths(PathPromptOptions {
                            files: false,
                            directories: true,
                            multiple: false,
                            prompt: Some("Use this folder".into()),
                        });
                        let input = input.clone();
                        cx.spawn_in(window, async move |this, cx| {
                            if let Ok(Ok(Some(p))) = rx.await
                                && let Some(p) = p.into_iter().next()
                            {
                                let p = p.to_string_lossy().into_owned();
                                cx.update(|window, cx| {
                                    input.update(cx, |s, cx| s.set_value(p, window, cx));
                                    this.update(cx, |this, cx| this.commit(t, cx)).ok();
                                })
                                .ok();
                            }
                        })
                        .detach();
                    })),
            )
    }

    /// Opens the add / edit form: for panel `id`, or a new one.
    fn open_panel_form(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let p = id.as_ref().and_then(|id| self.store.read(cx).settings().panels.iter().find(|p| &p.id == id).cloned());
        let p = p.unwrap_or_default();
        self.panel_key_saved = id.as_ref().is_some_and(|id| hopper::panel::token_for(id).is_some());
        self.panel_editing = id;
        self.panel_form_kind = p.kind.clone();
        self.panel_form_ss = p.self_signed;
        self.panel_form = true;
        self.panel_removing = None;
        self.texts[&Text::PanelUrl].update(cx, |t, cx| t.set_value(p.url.clone(), window, cx));
        let saved = self.panel_key_saved;
        self.panel_token.update(cx, |t, cx| {
            t.set_value(String::new(), window, cx);
            t.set_placeholder(if saved { SAVED_KEY } else { "Paste the panel's API key" }, window, cx);
        });
        self.notes.remove(&Text::PanelUrl);
        cx.notify();
    }

    /// Saves the form's panel (its address, kind, certificate switch and,
    /// when typed, its API key), then tests it.
    fn save_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let url = self.texts[&Text::PanelUrl].read(cx).value().trim().to_string();
        if let Some(why) = Text::PanelUrl.problem(&url) {
            self.notes.insert(Text::PanelUrl, Note::Problem(why, url));
            cx.notify();
            return;
        }
        let key = self.panel_token.read(cx).value().trim().to_string();
        if url.is_empty() || (key.is_empty() && !self.panel_key_saved) {
            return;
        }
        let id = self.panel_editing.clone().unwrap_or_else(new_panel_id);
        if !key.is_empty() {
            if let Err(e) = hopper::panel::set_token_for(&id, &key) {
                window.push_notification(Notification::error(format!("{e:#}")), cx);
                return;
            }
            self.panel_key_saved = true;
            self.panel_token.update(cx, |s, cx| {
                s.set_value(String::new(), window, cx);
                s.set_placeholder(SAVED_KEY, window, cx);
            });
        }
        let (kind, ss, id2) = (self.panel_form_kind.clone(), self.panel_form_ss, id.clone());
        // Another address, or the certificate switch changed: the
        // certificate is trusted again from scratch, before the key is sent.
        let old = self.store.read(cx).settings().panels.iter().find(|p| p.id == id).cloned();
        let fresh = old.as_ref().is_none_or(|p| p.url.trim() != url || p.self_signed != ss);
        if fresh {
            hopper::certpin::forget(CertSubject::Panel, &id);
            self.cert_offers.remove(&id);
            self.cert_ticked.remove(&id);
        }
        self.store.update(cx, |s, cx| {
            s.update_settings(
                move |st| match st.panels.iter_mut().find(|p| p.id == id2) {
                    Some(p) => {
                        p.kind = kind;
                        p.url = url;
                        p.self_signed = ss;
                        if fresh {
                            p.cert_pin.clear();
                            p.cert_ask = ss;
                        }
                    }
                    None => st.panels.push(hopper::settings::OtherPanel {
                        id: id2,
                        kind,
                        url,
                        self_signed: ss,
                        cert_ask: ss,
                        ..Default::default()
                    }),
                },
                cx,
            );
            s.rediscover_servers();
        });
        // Saved now, so leaving the form keeps it (Done, not Cancel).
        self.panel_editing = Some(id.clone());
        self.notes.insert(Text::PanelUrl, Note::Saved(Instant::now()));
        self.test_panel(id, true, cx);
    }

    /// Asks panel `id` for its servers. `close`: shut the form when it works.
    /// A panel that makes its own certificate, with none trusted yet, first
    /// shows its certificate to trust; nothing is sent before that.
    fn test_panel(&mut self, id: String, close: bool, cx: &mut Context<Self>) {
        let s = self.store.read(cx).settings().clone();
        let Some(p) = hopper::panel::panels(&s).into_iter().find(|p| p.id == id) else {
            self.panel_tests.insert(id, Err("Add the address and an API key first.".into()));
            cx.notify();
            return;
        };
        if p.self_signed && p.cert_ask && p.cert_pin.trim().is_empty() && hopper::panel::token_for(&id).is_some() {
            self.panel_testing.insert(id.clone());
            self.panel_tests.remove(&id);
            self.cert_offers.remove(&id);
            cx.notify();
            let url = p.url.clone();
            cx.spawn(async move |this, cx| {
                let r = cx.background_spawn(async move { hopper::panel::probe_cert(&url).map_err(|e| format!("{e:#}")) }).await;
                this.update(cx, |this, cx| {
                    this.panel_testing.remove(&id);
                    match r {
                        Ok(Some(fp)) => {
                            this.cert_offers.insert(id, fp);
                        }
                        // An authority signs it: the usual check lets it in.
                        Ok(None) => this.connect_panel(id, close, cx),
                        Err(e) => {
                            this.panel_tests.insert(id, Err(e));
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
            return;
        }
        self.connect_panel(id, close, cx);
    }

    /// Trusts certificate `fp` for `id` (its first, or a new one after a
    /// change), then connects.
    fn trust_cert(&mut self, who: CertSubject, id: String, fp: String, cx: &mut Context<Self>) {
        match who {
            CertSubject::Panel => self.trust_panel_cert(id, fp, cx),
            CertSubject::Files => self.trust_site_cert(id, fp, cx),
        }
    }

    fn trust_panel_cert(&mut self, id: String, fp: String, cx: &mut Context<Self>) {
        hopper::certpin::forget(CertSubject::Panel, &id);
        self.cert_offers.remove(&id);
        self.cert_ticked.remove(&id);
        let id2 = id.clone();
        self.store.update(cx, |s, cx| {
            s.update_settings(
                move |st| {
                    if let Some(p) = st.panels.iter_mut().find(|p| p.id == id2) {
                        p.cert_pin = fp;
                        p.cert_ask = false;
                    }
                },
                cx,
            );
            s.rediscover_servers();
        });
        let close = self.panel_editing.as_deref() == Some(id.as_str());
        self.connect_panel(id, close, cx);
    }

    /// Asks panel `id` for its servers, as it's set up now.
    fn connect_panel(&mut self, id: String, close: bool, cx: &mut Context<Self>) {
        let s = self.store.read(cx).settings().clone();
        let Some(panel) = hopper::panel::panels(&s).iter().find(|p| p.id == id).and_then(hopper::panel::open) else {
            self.panel_tests.insert(id, Err("Add the address and an API key first.".into()));
            cx.notify();
            return;
        };
        self.panel_testing.insert(id.clone());
        self.panel_tests.remove(&id);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    panel
                        .servers()
                        .map(|list| {
                            let names: Vec<String> = list.iter().map(|s| s.name.clone()).collect();
                            match list.len() {
                                0 => "Connected, but this panel has no servers yet.".to_string(),
                                1 => format!("Connected: 1 server ({})", names.join(", ")),
                                n => format!("Connected: {n} servers ({})", names.join(", ")),
                            }
                        })
                        .map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update(cx, |this, cx| {
                this.panel_testing.remove(&id);
                this.store.update(cx, |s, cx| s.save_learned_pins(cx));
                if r.is_ok() && close && this.panel_editing.as_deref() == Some(id.as_str()) {
                    this.panel_form = false;
                    this.panel_editing = None;
                }
                this.panel_tests.insert(id, r);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn save_cf_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let key = self.cf_key.read(cx).value().trim().to_string();
        if key.is_empty() {
            return;
        }
        match hopper::cf::set_api_key(&key) {
            Ok(()) => {
                self.cf_key.update(cx, |s, cx| {
                    s.set_value(String::new(), window, cx);
                    s.set_placeholder(SAVED_KEY, window, cx);
                });
                self.cf_test = None;
                // Browse and updates can run now.
                self.store.update(cx, |s, cx| {
                    s.refresh();
                    cx.notify();
                });
                window.push_notification(Notification::success("CurseForge key saved."), cx);
            }
            Err(e) => window.push_notification(Notification::error(format!("{e:#}")), cx),
        }
        cx.notify();
    }

    /// Saves the typed GitHub token (or removes the saved one). The token
    /// goes to the credential store; it is never shown or logged.
    fn save_gh_token(&mut self, remove: bool, window: &mut Window, cx: &mut Context<Self>) {
        let token = if remove { String::new() } else { self.gh_token.read(cx).value().trim().to_string() };
        if !remove && token.is_empty() {
            return;
        }
        match hopper::sources::http::set_github_token(&token) {
            Ok(()) => {
                self.gh_token.update(cx, |s, cx| {
                    s.set_value(String::new(), window, cx);
                    s.set_placeholder(if remove { "Paste a GitHub token (optional)" } else { SAVED_KEY }, window, cx);
                });
                let msg = if remove { "GitHub token removed." } else { "GitHub token saved." };
                window.push_notification(Notification::success(msg), cx);
            }
            Err(e) => window.push_notification(Notification::error(format!("{e:#}")), cx),
        }
        cx.notify();
    }

    /// Asks CurseForge whether the typed key (or else the current one) works.
    fn test_cf_key(&mut self, cx: &mut Context<Self>) {
        let typed = self.cf_key.read(cx).value().trim().to_string();
        let pasted = !typed.is_empty();
        let key = Some(typed)
            .filter(|k| !k.is_empty())
            .or_else(|| hopper::cf::api_key().map(String::from));
        let Some(key) = key else {
            self.cf_test = Some(Err("Paste a key first.".into()));
            cx.notify();
            return;
        };
        self.cf_testing = true;
        self.cf_test = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let r = cx
                .background_spawn(async move {
                    hopper::cf::test_key(&key)
                        .map(|()| {
                            if pasted { "CurseForge accepts this key." } else { "CurseForge accepts the key in use." }.to_string()
                        })
                        .map_err(|e| format!("{e:#}"))
                })
                .await;
            this.update(cx, |this, cx| {
                this.cf_testing = false;
                this.cf_test = Some(r);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.installing = true;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let r = cx
                .background_spawn(async move { hopper::setup::install(true) })
                .await;
            this.update_in(cx, |this, window, cx| {
                this.installing = false;
                let n = match r {
                    Ok(_) => Notification::success(
                        "Hopper is installed. Find it in the Start menu or on the desktop.",
                    ),
                    Err(e) => Notification::error(format!("{e:#}")),
                };
                window.push_notification(n, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn switch(
        &self,
        id: &'static str,
        on: bool,
        set: fn(&mut hopper::settings::Settings, bool),
        cx: &mut Context<Self>,
    ) -> Switch {
        Switch::new(id)
            .checked(on)
            .on_click(cx.listener(move |this, v: &bool, _, cx| {
                let v = *v;
                this.store
                    .update(cx, |s, cx| s.update_settings(|st| set(st, v), cx));
            }))
    }

    /// How long a quiet, idle start waits before it counts as stuck.
    fn stuck_picker(&self, current: u64, rem: Pixels) -> impl IntoElement {
        const CHOICES: [(u64, &str); 5] = [(0, "Off"), (60, "1 minute"), (90, "90 seconds"), (120, "2 minutes"), (300, "5 minutes")];
        let ix = CHOICES.iter().position(|(v, _)| *v == current).unwrap_or(2);
        let store = self.store.clone();
        div().w(rems(15.)).child(widgets::picker(
            "stuck",
            CHOICES[ix].1.to_string(),
            CHOICES.iter().enumerate().map(|(i, (_, l))| (l.to_string(), i == ix)).collect(),
            rem,
            Rc::new(move |i, _, cx| {
                let v = CHOICES.get(i).map_or(90, |c| c.0);
                hopper::stuckstart::set_secs(v);
                store.update(cx, |s, cx| s.update_settings(|st| st.stuck_start_secs = v, cx));
            }),
        ))
    }

    /// A picker over `options` (settings key, label) with "Last used"
    /// (an empty key) first.
    fn key_picker(
        &self,
        id: &'static str,
        current: &str,
        options: Vec<(String, String)>,
        set: fn(&mut hopper::settings::Settings, String),
        rem: Pixels,
    ) -> impl IntoElement {
        let mut all = vec![(String::new(), "Last used".to_string())];
        all.extend(options);
        let ix = all.iter().position(|(k, _)| k == current).unwrap_or(0);
        let keys: Vec<String> = all.iter().map(|(k, _)| k.clone()).collect();
        let store = self.store.clone();
        div().w(rems(15.)).child(widgets::picker(
            id,
            all[ix].1.clone(),
            all.iter().enumerate().map(|(i, (_, l))| (l.clone(), i == ix)).collect(),
            rem,
            Rc::new(move |i, _, cx| {
                let v = keys.get(i).cloned().unwrap_or_default();
                store.update(cx, |s, cx| s.update_settings(|st| set(st, v), cx));
            }),
        ))
    }

    // ---- categories ----------------------------------------------------------------

    fn general(&self, s: &hopper::settings::Settings, rem: Pixels, cx: &mut Context<Self>) -> Vec<Block> {
        let mode = s.dependents.clone();
        let deps_ix = match mode.as_str() {
            "all" => 1,
            "only" => 2,
            _ => 0,
        };
        vec![Block::card(
            None,
            vec![
                Row::new("start-page").control(self.key_picker(
                    "start-page",
                    &s.start_page,
                    crate::app::Page::ALL.iter().map(|p| (p.key().to_string(), p.label().to_string())).collect(),
                    |st, v| st.start_page = v,
                    rem,
                )),
                Row::new("instance-tab").control(self.key_picker(
                    "instance-tab",
                    &s.instance_tab,
                    crate::library::InstTab::ALL.iter().map(|t| (t.key(), t.label().to_string())).collect(),
                    |st, v| st.instance_tab = v,
                    rem,
                )),
                Row::new("browse-sort").control(self.key_picker(
                    "browse-sort",
                    &s.browse_sort,
                    hopper::cf::SortField::ALL.iter().map(|f| (f.key().to_string(), f.name().to_string())).collect(),
                    |st, v| st.browse_sort = v,
                    rem,
                )),
                Row::new("dependents").control(div().w(rems(15.)).child(widgets::picker(
                    "dependents",
                    ["Ask each time", "Change them too", "Only change that mod"][deps_ix].to_string(),
                    ["Ask each time", "Change them too", "Only change that mod"]
                        .iter()
                        .enumerate()
                        .map(|(i, l)| (l.to_string(), i == deps_ix))
                        .collect(),
                    rem,
                    {
                        let store = self.store.clone();
                        Rc::new(move |ix, _, cx| {
                            let v = ["ask", "all", "only"][ix.min(2)].to_string();
                            store.update(cx, |s, cx| s.update_settings(|st| st.dependents = v, cx));
                        })
                    },
                ))),
                Row::new("translate").control(self.switch("translate", s.translate, |st, v| st.translate = v, cx)),
                Row::new("translate-langs").below(self.translate_models(cx)),
            ],
        )]
    }

    /// The downloaded translation models, each with its size and Remove.
    fn translate_models(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = hopper::translate::installed_list();
        if list.is_empty() {
            return widgets::caption("None yet. A language downloads the first time you translate from it.", cx)
                .into_any_element();
        }
        let always = self.store.read(cx).settings().translate_always.clone();
        v_flex()
            .gap_1()
            .children(list.into_iter().map(|(lang, bytes)| {
                let store = self.store.clone();
                h_flex()
                    .gap_3()
                    .child(div().text_sm().child(format!("{} to English", lang.name)))
                    .when(always.iter().any(|c| c == lang.code), |r| {
                        r.child(widgets::chip(cx.theme().info).child("Always"))
                    })
                    .child(div().flex_1())
                    .child(widgets::caption(format!("{} MB", bytes >> 20), cx))
                    .child(
                        Button::new(SharedString::from(format!("tr-remove-{}", lang.code)))
                            .label("Remove")
                            .ghost()
                            .small()
                            .on_click(cx.listener(move |_, _, _, cx| {
                                store.update(cx, |s, cx| s.tr_remove(lang, cx));
                                cx.notify();
                            })),
                    )
            }))
            .into_any_element()
    }

    fn accounts(&self, s: &hopper::settings::Settings, cx: &mut Context<Self>) -> Vec<Block> {
        let theme = cx.theme().clone();
        let store = self.store.read(cx);
        let accounts = store.accounts().clone();
        let legacy = store.legacy_login() && accounts.list.is_empty();
        let mut list = accounts.list.clone();
        // Active first, then by last use.
        let is_active = |a: &hopper::accounts::Saved| accounts.active.as_deref() == Some(a.id.as_str());
        list.sort_by(|a, b| is_active(b).cmp(&is_active(a)).then(b.last_used.cmp(&a.last_used)));
        let rows: Vec<AnyElement> = list
            .iter()
            .map(|a| {
                let active = is_active(a);
                let sub = if active {
                    "Starts your instances".to_string()
                } else {
                    a.last_used
                        .as_deref()
                        .map(|t| format!("Used {}", hopper::time::relative(t).to_lowercase()))
                        .unwrap_or_else(|| "Not used yet".into())
                };
                let (id, saved) = (a.id.clone(), a.clone());
                h_flex()
                    .gap_3()
                    .py_1()
                    .child(crate::accounts::head(store, a, rems(2.25), cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(div().font_semibold().truncate().child(a.name.clone()))
                                    .when(active, |r| r.child(widgets::pill("Active", theme.success, true))),
                            )
                            .child(widgets::caption(sub, cx).text_xs()),
                    )
                    .when(!active, |r| {
                        r.child(
                            Button::new(SharedString::from(format!("switch:{}", a.id)))
                                .small()
                                .outline()
                                .label("Switch")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    crate::accounts::switch_account(&this.store, id.clone(), window, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new(SharedString::from(format!("signout:{}", a.id)))
                            .small()
                            .ghost()
                            .icon(IconName::LogOut)
                            .tooltip("Sign out")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                crate::accounts::ask_sign_out(this.store.clone(), saved.clone(), window, cx)
                            })),
                    )
                    .into_any_element()
            })
            .collect();
        let empty = rows.is_empty() && !legacy;
        let below = v_flex()
            .gap_1()
            .children(rows)
            .when(legacy, |r| {
                r.child(
                    h_flex()
                        .gap_3()
                        .child(div().font_semibold().child(s.signed_in_as.clone().unwrap_or_else(|| "Saved sign-in".into())))
                        .child(widgets::caption("Saved sign-in", cx).text_xs()),
                )
            })
            .when(empty, |r| r.child(widgets::caption("Not signed in. Add an account to start instances directly.", cx)));
        let any = !list.is_empty() || legacy;
        let account = Row::new("account")
            .control(
                h_flex()
                    .gap_2()
                    .when(any, |r| {
                        r.child(
                            Button::new("manage-accounts")
                                .small()
                                .ghost()
                                .icon(IconName::Shirt)
                                .label("Skins & names…")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    crate::accounts::open(this.store.clone(), window, cx)
                                })),
                        )
                    })
                    .child(
                        Button::new("add-account")
                            .small()
                            .when(any, |b| b.outline())
                            .when(!any, |b| b.primary())
                            .icon(IconName::UserPlus)
                            .label(if any { "Add account" } else { "Sign in with Microsoft" })
                            .on_click(cx.listener(|this, _, window, cx| {
                                crate::accounts::add_account(&this.store, window, cx)
                            })),
                    ),
            )
            .below(below);
        vec![Block::card(None, vec![account])]
    }

    /// "Launch with": Mojang's launcher or Hopper's own start.
    fn launch_row(&self, s: &hopper::settings::Settings, cx: &mut Context<Self>) -> Row {
        Row::new("launch-with").below(
            v_flex()
                .gap_2()
                .child(
                    RadioGroup::new("launch-with")
                        .children([
                            "Mojang's launcher (opens it; press Play there)",
                            "Hopper directly, like CurseForge (Microsoft sign-in, no launcher)",
                        ])
                        .selected_index(Some(usize::from(s.launch_native)))
                        .on_change(cx.listener(|this, ix: &usize, _, cx| {
                            let native = *ix == 1;
                            this.store.update(cx, |s, cx| {
                                s.update_settings(
                                    |st| {
                                        st.launch_native = native;
                                        st.launch_picked = true;
                                    },
                                    cx,
                                )
                            });
                        })),
                )
                .when(s.launch_native && hopper::msauth::client_id().is_none(), |r| {
                    r.child(warning(
                        "This build has no Microsoft app id (releases do). Building from source: set MS_CLIENT_ID in .env.",
                        cx,
                    ))
                }),
        )
    }

    fn folders(&self, cx: &mut Context<Self>) -> Vec<Block> {
        let num = |t: Text, unit: &'static str, cx: &mut Context<Self>| {
            h_flex()
                .gap_2()
                .child(widgets::wheel_number(&self.texts[&t], Some(0.), if t == Text::KeepGb { Some(100_000.) } else { None }, 1., t != Text::KeepGb, Input::new(&self.texts[&t]).small()).w(rems(5.)))
                .child(div().w(rems(3.5)).text_sm().text_color(cx.theme().muted_foreground).child(unit))
        };
        let backups = Block::card(
            Some("Backups"),
            vec![
                Row::new("keep-actions").control(num(Text::KeepActions, "actions", cx)).note(self.note(Text::KeepActions, cx)),
                Row::new("keep-days").control(num(Text::KeepDays, "days", cx)).note(self.note(Text::KeepDays, cx)),
                Row::new("keep-gb").control(num(Text::KeepGb, "GB", cx)).note(self.note(Text::KeepGb, cx)),
            ],
        );
        vec![Block::card(
            None,
            vec![
                Row::new("instances-root")
                    .control(self.folder(Text::Instances, cx))
                    .note(self.note(Text::Instances, cx)),
                Row::new("launcher-dir")
                    .control(self.folder(Text::Launcher, cx))
                    .note(self.note(Text::Launcher, cx)),
            ],
        ), backups, Block::card(Some("Recently deleted"), vec![self.recently_deleted_row(cx)])]
    }

    /// Recently deleted: how much waits there, Empty now, and each entry
    /// with Restore and delete for good.
    fn recently_deleted_row(&self, cx: &mut Context<Self>) -> Row {
        use crate::recently_deleted_ui as rdui;
        // Read off the UI thread, again once it's half a minute old.
        let stale = self.rd_list.as_ref().is_none_or(|l| l.1.elapsed() > Duration::from_secs(30));
        if stale && !self.rd_counting.replace(true) {
            let (counting, beside) = (self.rd_counting.clone(), self.store.read(cx).deleted_beside());
            cx.spawn(async move |this, cx| {
                let list = cx.background_spawn(async move { rdui::load(&beside) }).await;
                counting.set(false);
                this.update(cx, |this, cx| {
                    this.rd_list = Some((list, std::time::Instant::now()));
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        let list: Option<Vec<(hopper::recently_deleted::Entry, u64)>> = self.rd_list.as_ref().map(|l| l.0.clone());
        let summary = rdui::summary(list.as_deref());
        let empty = list.as_ref().is_none_or(|l| l.is_empty());
        let all = list.clone().unwrap_or_default();
        let now = hopper::recently_deleted::now();
        let theme = cx.theme().clone();
        let rows: Vec<AnyElement> = list
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, (e, bytes))| {
                let (e1, e2) = (e.clone(), (e.clone(), bytes));
                h_flex()
                    .id(("rd-row", i))
                    .gap_3()
                    .px_2()
                    .py_1p5()
                    .rounded(theme.radius)
                    .hover(|s| widgets::row_hover(s, cx))
                    .child(
                        div()
                            .size_8()
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(theme.radius)
                            .bg(theme.muted)
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(rdui::icon(e.meta.kind)).small()),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_sm().font_medium().truncate().child(e.meta.name.clone()))
                            .child(widgets::caption(hopper::recently_deleted::caption(&e, now), cx).truncate()),
                    )
                    .child(widgets::caption(hopper::instance_ops::human_bytes(bytes), cx).flex_none())
                    .child(
                        Button::new(("rd-restore", i))
                            .small()
                            .outline()
                            .label("Restore")
                            .tooltip("Puts it back where it was")
                            .on_click(cx.listener(move |this, _, window, cx| this.rd_restore(e1.clone(), window, cx))),
                    )
                    .child(
                        Button::new(("rd-purge", i))
                            .small()
                            .ghost()
                            .icon(IconName::Trash)
                            .tooltip("Delete for good now")
                            .on_click(cx.listener(move |this, _, window, cx| this.rd_ask_purge(vec![e2.clone()], window, cx))),
                    )
                    .into_any_element()
            })
            .collect();
        Row::new("recently-deleted")
            .desc(format!("{} {summary}", entry("recently-deleted").desc))
            .control(
                Button::new("rd-empty")
                    .small()
                    .outline()
                    .label("Empty now")
                    .disabled(empty)
                    .tooltip("Deletes everything here for good now, to free the space")
                    .on_click(cx.listener(move |this, _, window, cx| this.rd_ask_purge(all.clone(), window, cx))),
            )
            .when(!empty, |r| r.below(v_flex().gap_0p5().children(rows)))
    }

    fn rd_restore(&mut self, e: hopper::recently_deleted::Entry, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let r = cx.background_spawn(async move { crate::recently_deleted_ui::restore(&e) }).await;
            this.update_in(cx, |this, window, cx| {
                match r {
                    Ok(done) => {
                        store.update(cx, |s, cx| match done.kind {
                            hopper::recently_deleted::Kind::Instance => {
                                // Back in its group, paired with its servers.
                                if let Some(kept) = &done.settings {
                                    s.update_settings(|st| st.restore_instance_settings(&done.to, kept), cx);
                                }
                                s.reload_instance(&done.to, cx)
                            }
                            hopper::recently_deleted::Kind::File if s.instance(&done.to).is_some() => s.reload_instance(&done.to, cx),
                            hopper::recently_deleted::Kind::Server => s.rediscover_servers(),
                            _ => {}
                        });
                        window.push_notification(Notification::success(done.notice()), cx);
                    }
                    Err(e) => window.push_notification(Notification::error(format!("{e:#}")), cx),
                }
                this.rd_list = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks, then deletes `entries` for good (one, or Empty now's all).
    fn rd_ask_purge(&mut self, entries: Vec<(hopper::recently_deleted::Entry, u64)>, window: &mut Window, cx: &mut Context<Self>) {
        let n = entries.len();
        if n == 0 {
            return;
        }
        let bytes = hopper::instance_ops::human_bytes(entries.iter().map(|(_, b)| b).sum());
        let (title, desc, ok) = if n == 1 {
            (format!("Delete {} for good?", entries[0].0.meta.name), format!("It frees {bytes} and can't be restored."), "Delete for good")
        } else {
            ("Empty Recently deleted?".to_string(), format!("All {n} items are deleted for good. It frees {bytes} and can't be undone."), "Empty now")
        };
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, entries) = (view.clone(), entries.clone());
            alert
                .title(title.clone())
                .description(desc.clone())
                .confirm()
                .ok_text(ok)
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, window, cx| {
                    let entries = entries.clone();
                    view.update(cx, |_, cx| {
                        cx.spawn_in(window, async move |this, cx| {
                            let (freed, errs) = cx
                                .background_spawn(async move {
                                    let mut freed = 0;
                                    let mut errs = Vec::new();
                                    for (e, _) in &entries {
                                        match hopper::recently_deleted::purge(e) {
                                            Ok(b) => freed += b,
                                            Err(err) => errs.push(format!("{err:#}")),
                                        }
                                    }
                                    (freed, errs)
                                })
                                .await;
                            this.update_in(cx, |this, window, cx| {
                                for e in errs {
                                    window.push_notification(Notification::error(e), cx);
                                }
                                if freed > 0 {
                                    let freed = hopper::instance_ops::human_bytes(freed);
                                    window.push_notification(Notification::success(format!("Freed {freed}")), cx);
                                }
                                this.rd_list = None;
                                cx.notify();
                            })
                            .ok();
                        })
                        .detach();
                    });
                    true
                })
        });
    }

    fn launchers(&self, cx: &mut Context<Self>) -> Vec<Block> {
        let (managed, found) = self.launchers.read(cx).counts(cx);
        vec![Block::card(
            None,
            vec![Row::new("launchers")
                .control(widgets::pill(
                    if found == 0 {
                        "None found".to_string()
                    } else {
                        format!("{managed} of {found} managed")
                    },
                    if managed > 0 { cx.theme().success } else { cx.theme().muted_foreground },
                    managed > 0,
                ))
                .below(self.launchers.clone())],
        )]
    }

    fn java(&self, s: &hopper::settings::Settings, window: &mut Window, cx: &mut Context<Self>) -> Vec<Block> {
        let rem = window.rem_size();
        let [memory, java, args] = self.java.update(cx, |j, cx| j.parts(rem, cx));
        let get_java = h_flex()
            .gap_2()
            .flex_wrap()
            .children([8u32, 17, 21, 25].into_iter().filter_map(|m| crate::java_form::java_get(m, false, false, false, cx)))
            .children(hopper::javadl::GRAALVM_MAJORS.iter().filter_map(|&m| crate::java_form::java_get(m, true, false, false, cx)));
        vec![
            Block::card(
                None,
                vec![
                    self.launch_row(s, cx),
                    Row::new("minimize").control(self.switch(
                        "minimize",
                        s.minimize_while_playing,
                        |st, v| st.minimize_while_playing = v,
                        cx,
                    )),
                    Row::new("record").control(self.switch(
                        "record",
                        s.record_sessions,
                        |st, v| st.record_sessions = v,
                        cx,
                    )),
                    Row::new("stuck").control(self.stuck_picker(s.stuck_start_secs, rem)),
                    Row::new("window").below(
                        v_flex()
                            .gap_1p5()
                            .child(self.window_form.clone())
                            .when(s.default_window.is_some(), |c| {
                                c.child(
                                    h_flex().child(
                                        Button::new("window-reset")
                                            .ghost()
                                            .xsmall()
                                            .label("Reset")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.store.update(cx, |s, cx| s.update_settings(|st| st.default_window = None, cx));
                                                this.window_form.update(cx, |f, cx| f.set(Default::default(), window, cx));
                                            })),
                                    ),
                                )
                            }),
                    ),
                ],
            ),
            Block::card(
                Some("Java defaults"),
                vec![
                    // Below, so the slider fills the row.
                    Row::new("memory").below(memory),
                    Row::new("java").below(java),
                    Row::new("java-args").below(args),
                    Row::new("get-java").below(get_java),
                ],
            ),
        ]
    }

    fn servers(&self, s: &hopper::settings::Settings, window: &mut Window, cx: &mut Context<Self>) -> Vec<Block> {
        let rem = window.rem_size();
        let theme = cx.theme().clone();
        let kind = self.panel_form_kind.clone();
        let kind_label = kind_name(&kind);
        let kind_help = match kind.as_str() {
            "mcss" => "API key: MCSS Web Panel → API keys. Its web API must be on (port 25560 by default).",
            "pterodactyl" => "API key: a client key (ptlc_…) from Account → API Credentials. Works with Pelican too.",
            _ => "API key: in Crafty, your user → API Keys, with the Commands permission.",
        };
        // Hopper Servers have their own list above.
        let kinds: Vec<(&str, &str)> = hopper::panel::KINDS.iter().copied().filter(|(k, _)| *k != "hopperd").collect();
        let kinds2 = kinds.clone();
        let view = cx.entity().downgrade();
        let picker = widgets::picker(
            "panel-kind",
            kind_label.clone(),
            kinds.iter().map(|(k, n)| (n.to_string(), *k == kind)).collect(),
            rem,
            Rc::new(move |ix, _, cx| {
                if let Some((k, _)) = kinds2.get(ix) {
                    let k = k.to_string();
                    view.update(cx, |this, cx| {
                        this.panel_form_kind = k;
                        cx.notify();
                    })
                    .ok();
                }
            }),
        );
        let form_id = self.panel_editing.clone().unwrap_or_default();
        let form_testing = self.panel_editing.is_some() && self.panel_testing.contains(&form_id);
        let key_typed = !self.panel_token.read(cx).value().trim().is_empty();
        let card = if form_testing { None } else { self.panel_editing.as_ref().and_then(|id| self.cert_card(id, CertSubject::Panel, cx)) };
        let asking = self.panel_editing.as_ref().is_some_and(|id| self.cert_offers.contains_key(id));
        // The certificate card spans the row under it; the note column is
        // too narrow for it.
        let result: Option<AnyElement> = match (&card, self.panel_editing.as_ref().and_then(|id| self.panel_tests.get(id))) {
            _ if form_testing => Some(widgets::caption("Connecting…", cx).into_any_element()),
            (Some(_), _) => None,
            (None, Some(Ok(t))) => Some(status_line(IconName::CircleCheck, t.clone(), theme.success)),
            (None, Some(Err(e))) => Some(status_line(IconName::CircleX, e.clone(), theme.danger)),
            (None, None) => Some(widgets::caption("Not tested yet.", cx).text_xs().into_any_element()),
        };
        let url_typed = !self.texts[&Text::PanelUrl].read(cx).value().trim().is_empty();
        let can_save = url_typed && (key_typed || self.panel_key_saved);
        let tools = self.store.read(cx).server_tools();
        let mut tool_rows = vec![Row::new("server-tools").control(self.switch(
            "server-tools",
            tools,
            |st, v| st.server_tools = Some(v),
            cx,
        ))];
        if !tools {
            tool_rows.push(Row::new("hide-servers").control(self.switch(
                "hide-servers",
                s.hide_servers_item,
                |st, v| st.hide_servers_item = v,
                cx,
            )));
        }
        vec![
            Block::card(None, tool_rows),
            Block::card(
                Some("Server packs and hosting"),
                vec![
                    Row::new("servers-root")
                        .control(self.folder(Text::ServerPacks, cx))
                        .note(self.note(Text::ServerPacks, cx)),
                    Row::new("hosted-root")
                        .control(self.folder(Text::Hosted, cx))
                        .note(self.note(Text::Hosted, cx)),
                    Row::new("server-host")
                        .control(div().w(rems(12.)).child(Input::new(&self.texts[&Text::Host]).small()))
                        .note(self.note(Text::Host, cx)),
                    Row::new("auto-update").control(self.switch(
                        "auto-update",
                        s.auto_update_servers,
                        |st, v| st.auto_update_servers = v,
                        cx,
                    )),
                ],
            ),
            Block::card(Some("Hopper Servers"), self.hopperd_rows(s, cx)),
            Block::card(Some("Relays"), vec![Row::new("relays").below(self.relays.clone())]),
            Block::card(Some("Other server panels"), {
                let listed: Vec<AnyElement> = hopper::panel::panels_all(s)
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| !(self.panel_form && self.panel_editing.as_deref() == Some(p.id.as_str())))
                    .map(|(i, p)| self.other_panel_row(i, p, cx))
                    .collect();
                let mut rows: Vec<Row> = Vec::new();
                if !listed.is_empty() {
                    rows.push(Row::new("other-panel").below(v_flex().gap_1().children(listed).into_any_element()));
                }
                if self.panel_form {
                    rows.push(
                        Row::new("panel-kind")
                            .desc(kind_help)
                            .control(div().w(rems(15.)).child(picker)),
                    );
                    rows.push(
                        Row::new("panel-url")
                            .control(div().w(rems(20.)).child(Input::new(&self.texts[&Text::PanelUrl]).small()))
                            .note(self.note(Text::PanelUrl, cx)),
                    );
                    rows.extend(self.key_rows(cx));
                    rows.push(
                        Row::new("panel-test").note(result).when_some_below(card).control(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("panel-cancel")
                                        .ghost()
                                        .small()
                                        .label(if self.panel_editing.is_none() { "Cancel" } else { "Done" })
                                        .on_click(cx.listener(|this, _, window, cx| this.close_panel_form(window, cx))),
                                )
                                .child(
                                    Button::new("panel-save")
                                        .small()
                                        // One filled button: "Trust and connect" while it asks.
                                        .when(!asking, |b| b.primary())
                                        .when(asking, |b| b.outline())
                                        .label("Save and test")
                                        .loading(form_testing)
                                        .disabled(form_testing || !can_save)
                                        .when(!can_save, |b| b.tooltip("Add the address and an API key first"))
                                        .on_click(cx.listener(|this, _, window, cx| this.save_panel(window, cx))),
                                ),
                        ),
                    );
                } else {
                    rows.push(Row::new("panel-add").control(
                        Button::new("panel-add")
                            .small()
                            .outline()
                            .icon(IconName::Plus)
                            .label("Add a panel")
                            .on_click(cx.listener(|this, _, window, cx| this.open_panel_form(None, window, cx))),
                    ));
                }
                rows
            }),
            Block::card(Some("Server files over SFTP or FTP"), self.site_rows(s, window, cx)),
        ]
    }

    /// The API key rows, for Crafty, MCSS and Pterodactyl.
    fn key_rows(&self, cx: &mut Context<Self>) -> Vec<Row> {
        let theme = cx.theme().clone();
        vec![
            Row::new("panel-key")
                .control(div().w(rems(17.)).child(Input::new(&self.panel_token).small().mask_toggle()))
                .note(Some(if self.panel_key_saved {
                    widgets::pill("Saved", theme.success, false).into_any_element()
                } else {
                    widgets::pill("Missing", theme.warning, false).into_any_element()
                })),
            Row::new("panel-cert").control(
                Switch::new("panel-self-signed")
                    .checked(self.panel_form_ss)
                    .on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.panel_form_ss = *on;
                        cx.notify();
                    })),
            ),
        ]
    }

    /// What to ask about `id`'s certificate (a panel's or an FTPS server's),
    /// if anything: trust it (the first connect) or trust a new one (it
    /// changed, with a tick box to confirm). Fingerprints show whole, to
    /// compare with the ones the server shows.
    pub(super) fn cert_card(&self, id: &str, who: CertSubject, cx: &mut Context<Self>) -> Option<AnyElement> {
        use gpui_kit::component::alert::Alert;
        use gpui_kit::component::checkbox::Checkbox;
        let mono = cx.theme().mono_font_family.clone();
        let fp_line = |text: String, cx: &App| widgets::caption(text, cx).text_xs().font_family(mono.clone());
        let (thing, secret) = (who.what(), who.secret());
        let prefix = if who == CertSubject::Panel { "panel" } else { "files" };
        let key = |what: &str| ElementId::Name(format!("{prefix}-cert-{what}:{id}").into());
        if let Some(fp) = self.cert_offers.get(id) {
            let (id2, fp2) = (id.to_string(), fp.clone());
            return Some(
                v_flex()
                    .gap_2()
                    .child(
                        Alert::warning(
                            key("offer"),
                            format!("The {thing} made its own certificate, so Hopper can't check it the usual way. If this matches the one your {thing} shows, trust it. Hopper then connects to this {thing} only while it has this certificate."),
                        )
                        .title(format!("Trust this {thing}'s certificate?"))
                        // Same as the changed card: readable text, the
                        // colour on the icon and the border.
                        .text_color(cx.theme().foreground)
                        .icon(Icon::new(IconName::TriangleAlert).text_color(cx.theme().warning)),
                    )
                    .child(fp_line(format!("SHA-256 {fp}"), cx))
                    .child(
                        h_flex().justify_end().child(
                            Button::new(key("trust"))
                                .small()
                                .primary()
                                .label("Trust and connect")
                                .on_click(cx.listener(move |this, _, _, cx| this.trust_cert(who, id2.clone(), fp2.clone(), cx))),
                        ),
                    )
                    .into_any_element(),
            );
        }
        let (was, now) = hopper::certpin::cert_changed(who, id)?;
        let ticked = self.cert_ticked.contains(id);
        let (id2, id3) = (id.to_string(), id.to_string());
        Some(
            v_flex()
                .gap_2()
                .child(
                    Alert::error(
                        key("changed"),
                        format!("Hopper stopped before sending the {secret}. If you didn't reinstall the {thing} or change its certificate, someone may be listening in."),
                    )
                    .title(format!("This {thing}'s certificate changed"))
                    // The kit's red text on its red tint measures under
                    // 4.5:1; the red stays on the icon and the border.
                    .text_color(cx.theme().foreground)
                    .icon(Icon::new(IconName::CircleX).text_color(cx.theme().danger)),
                )
                .child(fp_line(format!("Was {was}"), cx))
                .child(fp_line(format!("Now {now}"), cx))
                .child(
                    Checkbox::new(key("tick"))
                        .label(format!("I changed the {thing}'s certificate myself"))
                        .checked(ticked)
                        .on_click(cx.listener(move |this, on: &bool, _, cx| {
                            if *on {
                                this.cert_ticked.insert(id2.clone());
                            } else {
                                this.cert_ticked.remove(&id2);
                            }
                            cx.notify();
                        })),
                )
                .child(
                    h_flex().justify_end().child(
                        Button::new(key("trust-new"))
                            .small()
                            .outline()
                            .label("Trust the new certificate")
                            .disabled(!ticked)
                            .when(!ticked, |b| b.tooltip("Tick the box first"))
                            .on_click(cx.listener(move |this, _, _, cx| this.trust_cert(who, id3.clone(), now.clone(), cx))),
                    ),
                )
                .into_any_element(),
        )
    }

    /// One added Crafty / MCSS / Pterodactyl panel: Test, Edit, Remove.
    fn other_panel_row(&self, i: usize, p: &hopper::settings::OtherPanel, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let url = p.url.trim().to_string();
        let has_key = hopper::panel::token_for(&p.id).is_some();
        let testing = self.panel_testing.contains(&p.id);
        let test = self.panel_tests.get(&p.id);
        let found = self.store.read(cx).panel_server_count(&p.id);
        let state = match test {
            _ if p.off => widgets::pill("Off", theme.muted_foreground, false),
            _ if testing => widgets::pill("Connecting", theme.muted_foreground, false),
            // The background check can find it before any Test.
            _ if hopper::certpin::cert_changed(CertSubject::Panel, &p.id).is_some() => widgets::pill("Can't connect", theme.danger, false),
            Some(Ok(_)) => widgets::pill("Connected", theme.success, false),
            Some(Err(_)) => widgets::pill("Can't connect", theme.danger, false),
            None if !has_key => widgets::pill("No API key", theme.warning, false),
            None => widgets::pill("Not tested", theme.muted_foreground, false),
        };
        let card = if testing || p.off { None } else { self.cert_card(&p.id, CertSubject::Panel, cx) };
        let detail: Option<AnyElement> = match (card, test) {
            _ if testing => None,
            (Some(card), _) => Some(card),
            (None, Some(Ok(t))) => Some(status_line(IconName::CircleCheck, t.clone(), theme.success)),
            (None, Some(Err(e))) => Some(status_line(IconName::CircleX, e.clone(), theme.danger)),
            (None, None) => None,
        };
        let asking = self.panel_removing.as_deref() == Some(p.id.as_str());
        let (open, id, id2, id3, id4) = (url.clone(), p.id.clone(), p.id.clone(), p.id.clone(), p.id.clone());
        let sub = match found {
            _ if p.off => format!("{url} · Turned off: not checked"),
            0 => url.clone(),
            1 => format!("{url} · 1 server here"),
            n => format!("{url} · {n} servers here"),
        };
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap_2()
                    .py_1()
                    .child(Icon::new(IconName::Server).small().text_color(theme.muted_foreground))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .when(p.off, |d| d.opacity(0.6))
                            .child(div().text_sm().font_medium().truncate().child(format!("{} · {}", p.label(), kind_name(&p.kind))))
                            .child(widgets::caption(sub, cx).text_xs().truncate())
                            .when(p.self_signed && !p.cert_pin.is_empty(), |c| {
                                c.child(widgets::caption(format!("Certificate {}", p.cert_pin), cx).text_xs().truncate())
                            }),
                    )
                    .child(state)
                    .child(
                        Button::new(("other-panel-open", i))
                            .ghost()
                            .small()
                            .icon(IconName::ExternalLink)
                            .tooltip("Open its web page")
                            .on_click(move |_, _, cx| cx.open_url(&hopper::panel::base_url(&open))),
                    )
                    .child(
                        Button::new(("other-panel-test", i))
                            .outline()
                            .small()
                            .label("Test")
                            .loading(testing)
                            .disabled(testing || !has_key || p.off)
                            .when(!has_key, |b| b.tooltip("Add its API key first (Edit)"))
                            .on_click(cx.listener(move |this, _, _, cx| this.test_panel(id.clone(), false, cx))),
                    )
                    .child(
                        Button::new(("other-panel-edit", i))
                            .outline()
                            .small()
                            .label("Edit")
                            .on_click(cx.listener(move |this, _, window, cx| this.open_panel_form(Some(id2.clone()), window, cx))),
                    )
                    .child(
                        Button::new(("other-panel-remove", i))
                            .ghost()
                            .small()
                            .when(asking, |b| b.danger())
                            .label(if asking { "Remove?" } else { "Remove" })
                            .tooltip("Forget this panel and delete its API key here. Its servers keep running.")
                            .on_click(cx.listener(move |this, _, window, cx| this.remove_other_panel(id3.clone(), window, cx))),
                    )
                    .child(
                        Switch::new(("other-panel-on", i))
                            .checked(!p.off)
                            .tooltip(PANEL_SWITCH_TIP)
                            .on_click(cx.listener(move |this, on: &bool, _, cx| this.turn_panel(id4.clone(), false, *on, cx))),
                    ),
            )
            .children(detail)
            .into_any_element()
    }

    /// Turns a panel on or off (`hopperd`: a paired Hopper Server, else a
    /// Crafty / MCSS / Pterodactyl panel). Off asks it nothing and drops
    /// its servers from the lists; on lists them again at once. Its
    /// pairing or API key stays either way.
    fn turn_panel(&mut self, id: String, hopperd: bool, on: bool, cx: &mut Context<Self>) {
        if !on {
            self.panel_tests.remove(&id);
        }
        self.store.update(cx, |s, cx| {
            s.update_settings(
                |st| {
                    if hopperd {
                        if let Some(p) = st.hopper_panels.iter_mut().find(|p| p.id == id) {
                            p.off = !on;
                        }
                    } else if let Some(p) = st.panels.iter_mut().find(|p| p.id == id) {
                        p.off = !on;
                    }
                },
                cx,
            );
            s.rediscover_servers();
        });
        cx.notify();
    }

    /// Closes the add / edit form. A key is only saved by Save and test.
    fn close_panel_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.texts[&Text::PanelUrl].update(cx, |t, cx| t.set_value(String::new(), window, cx));
        self.panel_token.update(cx, |t, cx| t.set_value(String::new(), window, cx));
        self.notes.remove(&Text::PanelUrl);
        self.panel_form = false;
        if let Some(id) = self.panel_editing.take() {
            self.cert_offers.remove(&id);
        }
        cx.notify();
    }

    /// Forgets panel `id` (asks once more first): its entry here and its
    /// API key in Credential Manager. The panel itself is untouched.
    fn remove_other_panel(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.panel_removing.as_deref() != Some(id.as_str()) {
            self.panel_removing = Some(id);
            cx.notify();
            return;
        }
        self.panel_removing = None;
        if let Err(e) = hopper::panel::set_token_for(&id, "") {
            window.push_notification(Notification::error(format!("Couldn't delete the API key: {e:#}")), cx);
            return;
        }
        self.panel_tests.remove(&id);
        hopper::certpin::forget(CertSubject::Panel, &id);
        self.store.update(cx, |s, cx| {
            s.update_settings(|st| st.panels.retain(|p| p.id != id), cx);
            s.rediscover_servers();
        });
        window.push_notification(Notification::info("Removed the panel and its API key from this PC."), cx);
        cx.notify();
    }

    /// The paired Hopper Servers, and finding and pairing another.
    fn hopperd_rows(&self, s: &hopper::settings::Settings, cx: &mut Context<Self>) -> Vec<Row> {
        let theme = cx.theme().clone();
        let busy = matches!(self.pairing, Pairing::Asking | Pairing::Waiting(..));
        let paired: AnyElement = if s.hopper_panels.is_empty() {
            widgets::caption("None yet. Find one on the LAN or type its address below.", cx).text_xs().into_any_element()
        } else {
            v_flex()
                .gap_1()
                .children(s.hopper_panels.iter().enumerate().map(|(i, p)| {
                    let has_token = hopper::panel::hopperd_token_for(&p.id).is_some();
                    let store = self.store.read(cx);
                    let offline = store.panel_error(&p.id).is_some();
                    let state = match store.panel_error(&p.id) {
                        _ if p.off => widgets::pill("Off", theme.muted_foreground, false),
                        Some(e) => widgets::pill(e.to_string(), theme.danger, false),
                        None if !has_token => widgets::pill("Not paired", theme.warning, false),
                        None if store.panel_listed(&p.id) => widgets::pill(
                            servers_text(
                                store.servers().iter().filter(|x| x.remote.as_ref().is_some_and(|r| r.panel == p.id)).count(),
                            ),
                            theme.success,
                            false,
                        ),
                        None => widgets::pill("Connecting", theme.muted_foreground, false),
                    };
                    let sub = if p.off { format!("{} · Turned off: not checked, servers hidden", p.url) } else { p.url.clone() };
                    let (id, id2, id3, url) = (p.id.clone(), p.id.clone(), p.id.clone(), p.url.clone());
                    let asking = self.removing.as_deref() == Some(p.id.as_str());
                    h_flex()
                        .gap_2()
                        .py_1()
                        .child(Icon::new(IconName::Server).small().text_color(theme.muted_foreground))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .when(p.off, |d| d.opacity(0.6))
                                .child(div().text_sm().font_medium().truncate().child(p.name.clone()))
                                .child(widgets::caption(sub, cx).text_xs().truncate()),
                        )
                        .child(state)
                        .child(
                            Button::new(("panel-open", i))
                                .ghost()
                                .small()
                                .icon(IconName::ExternalLink)
                                .tooltip("Open its web page")
                                .on_click(move |_, _, cx| cx.open_url(&url)),
                        )
                        .child(
                            Button::new(("panel-repair", i))
                                .outline()
                                .small()
                                .label("Pair again")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.repair = Some(id.clone());
                                    this.pair_panel(cx)
                                })),
                        )
                        .child(
                            Button::new(("panel-remove", i))
                                .ghost()
                                .small()
                                .when(asking, |b| b.danger())
                                .label(if asking { "Remove?" } else { "Remove" })
                                .tooltip(if offline {
                                    "It can't be reached, so it will still list this PC: remove it there under Access & devices. Its servers keep running."
                                } else {
                                    "Unpair this PC in the panel and forget it here. Its servers keep running."
                                })
                                .on_click(cx.listener(move |this, _, window, cx| this.remove_panel(id2.clone(), window, cx))),
                        )
                        .child(
                            Switch::new(("panel-on", i))
                                .checked(!p.off)
                                .tooltip(PANEL_SWITCH_TIP)
                                .on_click(cx.listener(move |this, on: &bool, _, cx| this.turn_panel(id3.clone(), true, *on, cx))),
                        )
                        .into_any_element()
                }))
                .into_any_element()
        };
        let found: AnyElement = match &self.found {
            _ if self.finding => widgets::caption("Looking on the LAN…", cx).text_xs().into_any_element(),
            None => widgets::caption("Not looked yet.", cx).text_xs().into_any_element(),
            Some(list) if list.is_empty() => widgets::caption(
                "None found. Is Hopper Server running on that PC? Type its address below instead.",
                cx,
            )
            .text_xs()
            .into_any_element(),
            Some(list) => v_flex()
                .gap_1()
                .children(list.iter().enumerate().map(|(i, f)| {
                    let (url, name) = (f.url.clone(), f.name.clone());
                    let known = s.hopper_panels.iter().any(|p| hopper::hopperd::same_panel(&p.url, &f.url));
                    Button::new(("found-panel", i))
                        .small()
                        .outline()
                        .icon(IconName::Server)
                        .label(format!("{} · {} · v{}{}", f.name, f.url, f.version, if known { " · paired" } else { "" }))
                        .disabled(known)
                        .on_click(cx.listener(move |this, _, window, cx| this.use_panel_url(url.clone(), name.clone(), window, cx)))
                }))
                .into_any_element(),
        };
        let has_url = !self.new_panel.read(cx).value().trim().is_empty();
        let state: AnyElement = match &self.pairing {
            Pairing::Idle => div().into_any_element(),
            Pairing::Asking => widgets::caption("Asking the panel…", cx).text_xs().into_any_element(),
            Pairing::Waiting(code, fp) => v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().text_lg().font_weight(FontWeight::BOLD).font_family("JetBrains Mono").child(code.clone()))
                        .child(widgets::caption("Allow it in the panel: Access & devices. Check it shows this code.", cx).text_xs()),
                )
                .child(widgets::caption(format!("Certificate {fp}…"), cx).text_xs())
                .into_any_element(),
            Pairing::Done(t) => status_line(IconName::CircleCheck, t.clone(), theme.success),
            Pairing::Failed(e) => status_line(IconName::CircleX, e.clone(), theme.danger),
        };
        vec![
            Row::new("hopper-panels").below(paired),
            Row::new("panel-find")
                .control(
                    Button::new("panel-find")
                        .small()
                        .outline()
                        .icon(IconName::Search)
                        .label("Find")
                        .loading(self.finding)
                        .disabled(self.finding)
                        .on_click(cx.listener(|this, _, _, cx| this.find_panels(cx))),
                )
                .below(found),
            Row::new("panel-pair")
                .control(
                    h_flex()
                        .gap_2()
                        .child(div().w(rems(17.)).child(Input::new(&self.new_panel).small()))
                        .child(
                            Button::new("panel-pair")
                                .small()
                                .primary()
                                .label("Pair")
                                .disabled(!has_url || busy)
                                .when(!has_url, |b| b.tooltip("Find the panel or type its address first"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.repair = None;
                                    this.pair_panel(cx)
                                })),
                        ),
                )
                .below(state),
        ]
    }

    fn use_panel_url(&mut self, url: String, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.new_panel.update(cx, |t, cx| t.set_value(url.clone(), window, cx));
        self.new_panel_name = Some((url, name));
        cx.notify();
    }

    /// Unpairs from a panel (asks once more first): the panel forgets this
    /// PC when it can be reached, and this PC forgets the panel and its token.
    fn remove_panel(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.removing.as_deref() != Some(id.as_str()) {
            self.removing = Some(id);
            cx.notify();
            return;
        }
        self.removing = None;
        self.pairing = Pairing::Idle;
        let panel = self.store.read(cx).settings().hopper_panels.iter().find(|p| p.id == id).cloned();
        // Made before the token goes, so it can still sign in to unpair.
        let client = panel.as_ref().and_then(hopper::hopperd::Client::for_panel);
        if let Err(e) = hopper::panel::set_hopperd_token_for(&id, "") {
            log::warn!("forgetting the panel's token: {e:#}");
        }
        self.store.update(cx, |s, cx| {
            s.update_settings(|st| st.hopper_panels.retain(|p| p.id != id), cx);
            s.rediscover_servers();
        });
        cx.notify();
        let (Some(panel), Some(client)) = (panel, client) else { return };
        cx.spawn_in(window, async move |_, cx| {
            let r = cx.background_spawn(async move { client.unpair() }).await;
            cx.update(|window, cx| {
                let note = match r {
                    Ok(()) => Notification::success(format!("Unpaired from {}.", panel.name)),
                    Err(e) => {
                        log::warn!("unpairing from {}: {e:#}", panel.url);
                        Notification::warning(format!(
                            "Removed here, but {} couldn't be told, so it still lists this PC. Remove it there under Access & devices.",
                            panel.name
                        ))
                    }
                };
                window.push_notification(note, cx);
            })
            .ok();
        })
        .detach();
    }

    fn find_panels(&mut self, cx: &mut Context<Self>) {
        self.finding = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { hopper::hopperd::discover(std::time::Duration::from_secs(3)) })
                .await;
            this.update(cx, |this, cx| {
                this.finding = false;
                this.found = Some(found);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks the panel to pair, then waits (up to five minutes) for the
    /// owner to allow it there.
    fn pair_panel(&mut self, cx: &mut Context<Self>) {
        let url = match &self.repair {
            Some(id) => self.store.read(cx).settings().hopper_panels.iter().find(|p| &p.id == id).map(|p| p.url.clone()),
            None => Some(self.new_panel.read(cx).value().trim().to_string()),
        }
        .unwrap_or_default();
        // An address already paired is paired again, not added twice.
        let repair = self.repair.clone().or_else(|| {
            self.store.read(cx).settings().hopper_panels.iter().find(|p| hopper::hopperd::same_panel(&p.url, &url)).map(|p| p.id.clone())
        });
        let mut announced = self.new_panel_name.clone().filter(|(u, _)| *u == url).map(|(_, n)| n);
        // Each new panel gets its own token name (only one paired before
        // several panels were possible keeps the old one, id "").
        let id = repair.clone().unwrap_or_else(|| {
            let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
            format!("p{n:x}")
        });
        let id2 = id.clone();
        self.pairing = Pairing::Asking;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let req = cx
                .background_spawn(async move { hopper::hopperd::pair_request(&url, &hopper::hopperd::device_name()) })
                .await;
            let req = match req {
                Ok(r) => r,
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.pairing = Pairing::Failed(format!("{e:#}"));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let code = req.code.clone();
            let fp: String = req.fingerprint.chars().take(23).collect();
            if this
                .update(cx, |this, cx| {
                    this.pairing = Pairing::Waiting(code, fp);
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            // Polls that get lost on the way are tried again; this only
            // fails when the panel stays out of reach.
            let r = req.clone();
            let st = cx.background_spawn(async move { hopper::hopperd::wait_for_answer(&r) }).await;
            let outcome = {
                match st {
                    Ok(hopper::hopperd::PairState::Approved(token)) => {
                        // The name the panel gives itself ("rig").
                        if announced.is_none() {
                            let base = req.base.clone();
                            announced = cx
                                .background_spawn(async move { hopper::hopperd::hello(&base).ok().map(|h| h.name) })
                                .await
                                .filter(|n| !n.trim().is_empty());
                        }
                        match hopper::panel::set_hopperd_token_for(&id2, &token) {
                            Ok(()) => Ok("Paired over an encrypted connection. Hopper now syncs with this panel over the network.".to_string()),
                            Err(e) => Err(format!("Paired, but the token couldn't be saved: {e:#}")),
                        }
                    }
                    Ok(hopper::hopperd::PairState::Denied) => Err("The panel refused this PC.".into()),
                    Ok(_) => Err("The request expired. Pair again and allow it in the panel within 5 minutes.".into()),
                    Err(e) => Err(format!("{e:#}")),
                }
            };
            this.update(cx, |this, cx| {
                match outcome {
                    Ok(t) => {
                        this.pairing = Pairing::Done(t);
                        this.repair = None;
                        this.new_panel_name = None;
                        // Keep the pinned certificate and the HTTPS address.
                        let (ca, base) = (req.ca.clone(), req.base.clone());
                        let name = announced.clone().unwrap_or_else(|| hopper::hopperd::host_name(&base));
                        this.store.update(cx, |s, cx| {
                            s.update_settings(
                                |st| match st.hopper_panels.iter_mut().find(|p| p.id == id) {
                                    Some(p) => {
                                        p.ca = ca;
                                        p.url = base;
                                    }
                                    None => {
                                        // Two panels on one PC both call themselves by its name.
                                        let name = if st.hopper_panels.iter().any(|p| p.name == name) {
                                            let port = base.rsplit_once(':').map(|(_, p)| p.trim_end_matches('/')).unwrap_or("");
                                            format!("{name} ({port})")
                                        } else {
                                            name
                                        };
                                        st.hopper_panels.push(hopper::settings::HopperPanel { id: id.clone(), name, url: base, ca, off: false })
                                    }
                                },
                                cx,
                            );
                            s.rediscover_servers();
                        });
                    }
                    Err(e) => this.pairing = Pairing::Failed(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn content(&self, s: &hopper::settings::Settings, rem: Pixels, cx: &mut Context<Self>) -> Vec<Block> {
        use hopper::cf::KeySource;
        let theme = cx.theme().clone();
        let source = hopper::cf::api_key_source().map(|(_, s)| s);
        let (pill, desc) = match source {
            Some(KeySource::Saved) => (
                widgets::pill("Your key", theme.success, true),
                if hopper::cf::env_key_ignored() {
                    "Using your saved key. CF_API_KEY in .env holds a different key, which Hopper ignores while one is saved."
                } else {
                    "Using your saved key, kept in Windows Credential Manager. Paste another to replace it."
                },
            ),
            Some(KeySource::Env) => (
                widgets::pill("From .env", theme.info, true),
                "Using CF_API_KEY from .env. A key you save here takes its place.",
            ),
            Some(KeySource::Session) => (
                widgets::pill("This run", theme.info, true),
                "Using a key given for this run only.",
            ),
            Some(KeySource::BuiltIn) => (
                widgets::pill("Built in", theme.muted_foreground, true),
                "Using Hopper's built-in key. Paste your own to use it instead; it keeps working if Hopper's key is ever revoked.",
            ),
            None => (
                widgets::pill("Missing", theme.danger, true),
                "Needed for CurseForge: browsing, installs and updates. Get one at console.curseforge.com.",
            ),
        };
        let typed = !self.cf_key.read(cx).value().trim().is_empty();
        let result: Option<AnyElement> = match &self.cf_test {
            _ if self.cf_testing => Some(widgets::caption("Asking CurseForge…", cx).text_xs().into_any_element()),
            Some(Ok(t)) => Some(status_line(IconName::CircleCheck, t.clone(), theme.success)),
            Some(Err(e)) => Some(status_line(IconName::CircleX, e.clone(), theme.danger)),
            None => None,
        };
        let key = Row::new("cf-key")
            .desc(desc)
            .control(pill)
            .note(result)
            .below(
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(div().w(rems(22.)).child(Input::new(&self.cf_key).small().mask_toggle()))
                    .child(
                        Button::new("cf-key-save")
                            .small()
                            .primary()
                            .label("Save")
                            .disabled(!typed)
                            .on_click(cx.listener(|this, _, window, cx| this.save_cf_key(window, cx))),
                    )
                    .child(
                        Button::new("cf-key-test")
                            .small()
                            .outline()
                            .icon(IconName::Activity)
                            .label("Test")
                            .tooltip(if typed { "Tests the key you pasted, without saving it" } else { "Tests the key in use" })
                            .loading(self.cf_testing)
                            .disabled(self.cf_testing || (!typed && source.is_none()))
                            .on_click(cx.listener(|this, _, _, cx| this.test_cf_key(cx))),
                    )
                    .child(
                        // Where the key comes from: the CurseForge console, in the browser.
                        Button::new("cf-key-get")
                            .small()
                            .outline()
                            .icon(IconName::ExternalLink)
                            .label("Get a key")
                            .tooltip("Opens console.curseforge.com: sign in, open API keys and copy your key")
                            .on_click(|_, _, cx| cx.open_url(super::setup_wizard::CF_CONSOLE)),
                    )
                    .when(source == Some(KeySource::Saved), |r| {
                        r.child(
                            Button::new("cf-key-remove")
                                .small()
                                .ghost()
                                .label("Remove")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Err(e) = hopper::cf::set_api_key("") {
                                        window.push_notification(Notification::error(format!("{e:#}")), cx);
                                    }
                                    this.cf_key.update(cx, |s, cx| {
                                        s.set_placeholder("Paste your CurseForge API key", window, cx)
                                    });
                                    this.cf_test = None;
                                    cx.notify();
                                })),
                        )
                    }),
            );
        let browse = Row::new("browse-source").control(
            widgets::Segmented::new("browse-source")
                .selected_index(usize::from(s.browse_modrinth))
                .child(widgets::SegItem::new().label("CurseForge"))
                .child(widgets::SegItem::new().label("Modrinth"))
                .on_click(cx.listener(|_, ix: &usize, _, cx| {
                    cx.emit(SettingsEvent::BrowseSource(*ix == 1))
                })),
        );
        let allow = Row::new("allow-sources").control(self.switch(
            "allow-sources",
            s.allow_sources,
            |st, v| st.allow_sources = v,
            cx,
        ));
        let web = {
            let label = |n: usize| if n == 1 { "1 at a time".to_string() } else { format!("{n} at once") };
            let now = s.web_downloads();
            let store = self.store.clone();
            Row::new("web-downloads").control(
                div().w(rems(10.)).child(widgets::picker(
                    "web-downloads",
                    label(now),
                    (1..=8).map(|n| (label(n), n == now)).collect(),
                    rem,
                    Rc::new(move |ix, _, cx| {
                        let n = (ix + 1).min(8) as u8;
                        store.update(cx, |s, cx| s.update_settings(|st| st.web_downloads = n, cx));
                    }),
                )),
            )
        };
        let files = Row::new("files-changes").control(self.switch("files-changes", s.files_changes, |st, v| st.files_changes = v, cx));
        let mut rows = vec![key, browse, web, allow];
        // Shown whether or not adding from links is on: group packs and
        // mod pages read GitHub too, and the rate-limit notice points here.
        {
            let saved = hopper::sources::http::has_github_token();
            let typed = !self.gh_token.read(cx).value().trim().is_empty();
            rows.push(
                Row::new("github-token")
                    .control(if saved {
                        widgets::pill("Saved", theme.success, true)
                    } else {
                        widgets::pill("None", theme.muted_foreground, true)
                    })
                    .below(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(div().w(rems(22.)).child(Input::new(&self.gh_token).small().mask_toggle()))
                            // Same order as the CurseForge key's row: Save, then the link.
                            .child(
                                Button::new("gh-token-save")
                                    .small()
                                    .outline()
                                    .label("Save")
                                    .disabled(!typed)
                                    .on_click(cx.listener(|this, _, window, cx| this.save_gh_token(false, window, cx))),
                            )
                            .child(
                                Button::new("gh-token-get")
                                    .small()
                                    .outline()
                                    .icon(IconName::ExternalLink)
                                    .label("Get a token")
                                    .tooltip("Opens GitHub's new token page: name it, leave every permission off, and copy the token")
                                    .on_click(|_, _, cx| cx.open_url(GITHUB_NEW_TOKEN)),
                            )
                            .when(saved, |r| {
                                r.child(
                                    Button::new("gh-token-remove")
                                        .small()
                                        .ghost()
                                        .label("Remove")
                                        .on_click(cx.listener(|this, _, window, cx| this.save_gh_token(true, window, cx))),
                                )
                            }),
                    ),
            );
        }
        rows.push(files);
        vec![Block::card(None, rows), self.mod_links(s, rem, cx)]
    }

    fn friends(&self, s: &hopper::settings::Settings, _cx: &mut Context<Self>) -> Vec<Block> {
        let store = self.store.clone();
        let push = Row::new("push-by-hand").control(
            widgets::Segmented::new("push-by-hand")
                .selected_index(usize::from(s.push_by_hand))
                .child(widgets::SegItem::new().label("Right away"))
                .child(widgets::SegItem::new().label("When I press Push"))
                .on_click(move |ix: &usize, _, cx| {
                    let on = *ix == 1;
                    store.update(cx, |s, cx| s.set_push_by_hand(on, cx));
                }),
        );
        vec![Block::card(None, vec![push])]
    }

    fn discord(&self, s: &hopper::settings::Settings, cx: &mut Context<Self>) -> Vec<Block> {
        let d = &s.discord;
        let off = !d.enabled;
        let account = self.discord_account(s, cx);
        // Linked, the status goes through the account: no Discord app needed.
        let sdk = crate::discord_social::sdk_presence(cx);
        let main = Row::new("discord").control(self.switch("discord", d.enabled, |st, v| st.discord.enabled = v, cx));
        let main = match crate::discord::status(d.enabled) {
            _ if sdk && d.enabled => main.desc("Your Discord friends see the pack you're playing."),
            _ if sdk => main.desc("Off until you turn it on. Your Discord friends see the pack you're playing."),
            Some(line) => main.desc(line),
            None => main,
        };
        vec![Block::card(
            None,
            vec![
                account,
                main,
                Row::new("discord-pack").muted(off).control(self.switch("discord-pack", d.show_pack, |st, v| st.discord.show_pack = v, cx)),
                Row::new("discord-browsing")
                    .muted(off)
                    .control(self.switch("discord-browsing", d.show_browsing, |st, v| st.discord.show_browsing = v, cx)),
                Row::new("discord-server").muted(off).control(self.switch("discord-server", d.show_server, |st, v| st.discord.show_server = v, cx)),
                Row::new("discord-join").muted(off || !d.show_server).control(self.switch("discord-join", d.join_button, |st, v| st.discord.join_button = v, cx)),
                Row::new("discord-address")
                    .muted(off || !d.join_button)
                    .control(div().w(rems(14.)).child(Input::new(&self.texts[&Text::DiscordAddress]).small()))
                    .note(self.note(Text::DiscordAddress, cx)),
                Row::new("discord-idle").muted(off).control(self.switch("discord-idle", d.hide_idle, |st, v| st.discord.hide_idle = v, cx)),
            ],
        )]
    }

    /// The Discord account row: Link Discord (13+), linking, or the linked
    /// name with Unlink. A build without Discord linking says so.
    fn discord_account(&self, s: &hopper::settings::Settings, cx: &mut Context<Self>) -> Row {
        use crate::discord_link::{self as dl, Conn};
        let theme = cx.theme().clone();
        let row = Row::new("discord-account");
        let Some(social) = crate::discord_social::get(cx).filter(|x| x.read(cx).available()) else {
            return row.desc("Discord linking isn't in this build.");
        };
        let conn = social.read(cx).state.conn.clone();
        let link = {
            let social = social.clone();
            Button::new("discord-link").primary().label("Link Discord").on_click(move |_, _, cx| social.update(cx, |x, cx| x.link(cx)))
        };
        match conn {
            Conn::Ready(me) => {
                let name = dl::shown(&me.display, &me.username);
                let face = crate::friends::face(&self.store, "", &name, rems(2.25), cx);
                row.lead(face)
                    .title(
                        h_flex()
                            .gap_2()
                            .child(div().min_w_0().truncate().child(name))
                            .child(widgets::chip(theme.success).xsmall().child("Linked")),
                    )
                    .desc(format!("{} on Discord. Unlink and Hopper forgets your Discord friends.", me.username))
                    .control(unlink_button(&social))
            }
            // Linked before: signing in again with what Discord gave us.
            Conn::Connecting if s.discord_linked => row.desc("Connecting to Discord…").control(unlink_button(&social)),
            Conn::Reconnecting => row.desc(dl::RECONNECTING).control(unlink_button(&social)),
            Conn::Linking | Conn::Connecting => {
                let social = social.clone();
                row.desc("Finish linking in Discord or your browser.").control(
                    h_flex()
                        .gap_2()
                        .child(Button::new("discord-linking").primary().label("Linking…").disabled(true))
                        .child(Button::new("discord-cancel").ghost().label("Cancel").on_click(move |_, _, cx| social.update(cx, |x, cx| x.unlink(cx)))),
                )
            }
            Conn::Error(e) => row
                .control(link)
                .note(Some(status_line(IconName::TriangleAlert, e, theme.warning))),
            Conn::Off => row.control(link).note(Some(widgets::fine_print("You need to be 13 or older to link Discord.", cx).into_any_element())),
        }
    }

    fn appearance(&self, s: &hopper::settings::Settings, window: &mut Window, cx: &mut Context<Self>) -> Vec<Block> {
        let rem = window.rem_size();
        let theme = h_flex()
            .gap_1()
            .child(div().w(rems(15.)).child(self.theme_picker(s, rem)))
            .child(
                Button::new("theme-folder")
                    .ghost()
                    .small()
                    .icon(IconName::FolderOpen)
                    .tooltip("Your own themes: gpui-component theme .json files go here")
                    .on_click(|_, _, _| {
                        if let Some(d) = crate::theme::custom_dir() {
                            let _ = std::fs::create_dir_all(&d);
                            crate::store::open_path(&d);
                        }
                    }),
            )
            .child(
                Button::new("theme-reload")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .tooltip("Read the theme folder again")
                    .on_click(cx.listener(|_, _, window, cx| {
                        let n = crate::theme::reload_custom();
                        window.push_notification(Notification::info(crate::theme::own_themes_text(n)), cx);
                        cx.notify();
                    })),
            );
        let zoom = s.zoom;
        let zooms = crate::app::AppView::ZOOMS;
        let store = self.store.clone();
        let zoom_picker = widgets::picker(
            "zoom",
            format!("{zoom}%"),
            zooms
                .iter()
                .map(|z| (if *z == 100 { "100% (default)".to_string() } else { format!("{z}%") }, *z == zoom))
                .collect(),
            rem,
            Rc::new(move |ix, _, cx| {
                if let Some(z) = zooms.get(ix).copied() {
                    crate::theme::set_zoom(z, cx);
                    store.update(cx, |s, cx| s.update_settings(|st| st.zoom = z, cx));
                }
            }),
        );
        vec![Block::card(
            None,
            vec![
                Row::new("theme").control(theme),
                Row::new("zoom").control(div().w(rems(9.)).child(zoom_picker)),
                Row::new("still-header").control(self.switch("still-header", s.still_header, |st, v| st.still_header = v, cx)),
                Row::new("smooth-scroll").control(self.switch("smooth-scroll", s.smooth_scroll, |st, v| st.smooth_scroll = v, cx)),
            ],
        )]
    }

    fn updates(&self, cx: &mut Context<Self>) -> Vec<Block> {
        use crate::store::SelfUpdate;
        let theme = cx.theme().clone();
        let state = self.store.read(cx).self_update().cloned();
        let check = Button::new("self-check")
            .small()
            .outline()
            .icon(IconName::RefreshCw)
            .label("Check now")
            .disabled(matches!(state, Some(SelfUpdate::Checking | SelfUpdate::Installing(_))))
            .on_click(cx.listener(|this, _, _, cx| {
                this.commit(Text::UpdateRepo, cx);
                this.store.update(cx, |s, cx| {
                    s.check_self_update();
                    cx.notify();
                });
            }));
        let (pill, line, action): (Div, Option<SharedString>, Option<AnyElement>) = match state {
            None => (widgets::pill("Not checked", theme.muted_foreground, false), None, Some(check.into_any_element())),
            Some(SelfUpdate::Checking) => (widgets::pill("Checking…", theme.info, true), None, None),
            Some(SelfUpdate::UpToDate) => (
                widgets::pill("Up to date", theme.success, true),
                Some("This is the latest release.".into()),
                Some(check.into_any_element()),
            ),
            Some(SelfUpdate::Available(r)) => (
                widgets::pill(format!("{} is out", r.version), theme.primary, true),
                None,
                Some({
                    let store = self.store.clone();
                    widgets::split(
                        widgets::split_lead(
                            Button::new("self-update")
                                .small()
                                .primary()
                                .icon(IconName::Download)
                                .label(format!("Update to {}", r.version))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.store.update(cx, |s, cx| {
                                        s.install_self_update();
                                        cx.notify();
                                    })
                                })),
                        ),
                        "self-update-notes",
                        widgets::Tint::Primary,
                        gpui_kit::component::Size::Small,
                        format!("What's new in {}", r.version),
                        move |_, window, cx| crate::hopper_versions::open(store.clone(), window, cx),
                        cx,
                    )
                    .into_any_element()
                }),
            ),
            Some(SelfUpdate::Installing(v)) => (widgets::pill(format!("Installing {v}…"), theme.info, true), None, None),
            Some(SelfUpdate::Ready(v)) => (
                widgets::pill(format!("{v} installed"), theme.success, true),
                Some("It runs from the next start.".into()),
                Some(
                    Button::new("self-restart")
                        .small()
                        .primary()
                        .label("Restart now")
                        .on_click(|_, _, cx| restart(cx))
                        .into_any_element(),
                ),
            ),
            Some(SelfUpdate::Failed(e)) => (
                widgets::pill("Check failed", theme.danger, true),
                Some(e.into()),
                Some(check.into_any_element()),
            ),
        };
        let whats_new = Button::new("whats-new")
            .small()
            .ghost()
            .icon(IconName::Info)
            .label("What's new")
            .on_click(cx.listener(|this, _, window, cx| {
                let repo = this.store.read(cx).settings().update_repo.clone();
                crate::whats_new::open_recent(repo, window, cx);
            }));
        // Wraps so "Other versions" stays inside the card at a narrow window or a big zoom.
        let version = h_flex()
            .gap_3()
            .flex_wrap()
            .child(widgets::stat_tile(hopper::selfupdate::CURRENT, "Version", cx))
            .child(
                v_flex()
                    .gap_1()
                    .child(pill)
                    .when_some(line, |c, l| c.child(widgets::caption(l, cx).text_xs())),
            )
            .child(whats_new)
            .child(
                Button::new("hopper-versions")
                    .small()
                    .ghost()
                    .icon(IconName::RotateCcw)
                    .label("Other versions")
                    .tooltip("Pick any release, including older ones to roll back to")
                    .on_click(cx.listener(|this, _, window, cx| {
                        crate::hopper_versions::open(this.store.clone(), window, cx)
                    })),
            );

        // Install: here, or where it is.
        let install = if hopper::setup::running_installed() {
            let dir = hopper::setup::install_dir()
                .map(|d| d.display().to_string())
                .unwrap_or_default();
            Row::new("install")
                .desc(format!("Installed in {dir}. Remove it from Windows Settings → Apps."))
                .control(widgets::pill("Installed", theme.success, true))
        } else {
            let other = hopper::setup::installed_exe();
            let busy = self.installing;
            Row::new("install")
                .when(other.is_some(), |r| {
                    r.desc("A copy is already installed. Installing replaces it with this one.")
                })
                .control(
                    h_flex()
                        .gap_2()
                        .when_some(other, |r, exe| {
                            r.child(
                                Button::new("open-installed")
                                    .small()
                                    .ghost()
                                    .label("Open the installed Hopper")
                                    .on_click(move |_, _, cx| {
                                        let _ = hopper::settings::flush();
                                        if std::process::Command::new(&exe).spawn().is_ok() {
                                            cx.quit();
                                        }
                                    }),
                            )
                        })
                        .child(
                            Button::new("install-hopper")
                                .small()
                                .outline()
                                .icon(IconName::Download)
                                .label(if hopper::setup::installed_exe().is_some() {
                                    "Install this version"
                                } else {
                                    "Install Hopper"
                                })
                                .loading(busy)
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, window, cx| this.install(window, cx))),
                        ),
                )
        };
        // Start menu shortcut for a copy that isn't installed.
        let start_menu = (!hopper::setup::running_installed()).then(|| {
            let added = hopper::setup::in_start_menu();
            Row::new("start-menu").control(
                Button::new("start-menu")
                    .small()
                    .outline()
                    .icon(if added { IconName::Close } else { IconName::Plus })
                    .label(if added { "Remove from Start menu" } else { "Add to Start menu" })
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let (r, ok) = if added {
                            (hopper::setup::remove_from_start_menu(), "Removed Hopper from the Start menu.")
                        } else {
                            (
                                hopper::setup::add_to_start_menu(),
                                "Hopper is in the Start menu. To pin it, right-click it there and pick Pin to Start.",
                            )
                        };
                        let n = match r {
                            Ok(()) => Notification::success(ok),
                            Err(e) => Notification::error(format!("{e:#}")),
                        };
                        window.push_notification(n, cx);
                        cx.notify();
                    })),
            )
        });
        vec![
            Block::card(
                None,
                vec![
                    Row::new("self-update").control_any(action).below(version),
                    Row::new("clean-updates").control(self.switch(
                        "clean-updates",
                        self.store.read(cx).settings().clean_pack_updates,
                        |st, v| st.clean_pack_updates = v,
                        cx,
                    )),
                    Row::new("update-repo")
                        .control(div().w(rems(16.)).child(Input::new(&self.texts[&Text::UpdateRepo]).small()))
                        .note(self.note(Text::UpdateRepo, cx)),
                ],
            ),
            Block::card(
                None,
                std::iter::once(install)
                    .chain(start_menu)
                    .chain([Row::new("setup").control(
                        Button::new("run-setup")
                            .small()
                            .outline()
                            .icon(IconName::Sparkles)
                            .label("Run setup again")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::RunSetup))),
                    )])
                    .collect(),
            ),
        ]
    }

    fn advanced(&self, s: &hopper::settings::Settings, rem: Pixels, cx: &mut Context<Self>) -> Vec<Block> {
        let links = Switch::new("links")
            .checked(s.links_enabled)
            .on_click(cx.listener(|this, v: &bool, window, cx| {
                let on = *v;
                let prev = this.store.read(cx).settings().links_prev_handler.clone();
                let r = if on {
                    hopper::links::take_over().map(Some)
                } else {
                    hopper::links::give_back(prev.as_deref()).map(|()| None)
                };
                match r {
                    Ok(prev) => this.store.update(cx, |s, cx| {
                        s.update_settings(
                            |st| {
                                if let Some(p) = prev {
                                    st.links_prev_handler = p;
                                }
                                st.links_enabled = on;
                            },
                            cx,
                        )
                    }),
                    Err(e) => window.push_notification(Notification::error(format!("{e:#}")), cx),
                }
            }));
        let data = hopper::paths::dirs().map(|d| d.root().unwrap_or(d.data_dir()).to_path_buf());
        // "Next to hopper.exe" while the files are somewhere else.
        let beside = hopper::paths::beside_exe()
            .filter(|b| hopper::paths::dirs().is_some_and(|d| d.root() != Some(b.as_path())))
            .filter(|_| !hopper::paths::dev_build());
        let (store_mv, store_pick) = (self.store.clone(), self.store.clone());
        let port = crate::mcp::port_of(s);
        let url = format!("http://127.0.0.1:{port}/mcp");
        // Started with --mcp while the switch is off: it still answers, so show it on (and fixed).
        let mcp_forced = crate::mcp::forced_on();
        let mcp_on = s.mcp_enabled || mcp_forced;
        let status: Option<AnyElement> = mcp_on.then(|| {
            let theme = cx.theme();
            match crate::mcp::status() {
                Some(Ok(p)) => status_line(IconName::CircleCheck, format!("Running on http://127.0.0.1:{p}/mcp"), theme.success),
                Some(Err(e)) => status_line(IconName::CircleX, format!("Couldn't start: {e}"), theme.danger),
                None => status_line(IconName::Clock, "Starting…".to_string(), theme.muted_foreground),
            }
        });
        let json_cfg = format!(
            "{{\n  \"mcpServers\": {{\n    \"hopper\": {{ \"type\": \"http\", \"url\": \"{url}\" }}\n  }}\n}}"
        );
        let claude_code = format!("claude mcp add --transport http hopper {url}");
        let mut mcp_rows = vec![Row::new("mcp")
            .control(self.switch("mcp", mcp_on, |st, v| st.mcp_enabled = v, cx).disabled(mcp_forced))
            .note(status)];
        if mcp_on {
            mcp_rows.push(
                Row::new("mcp-port")
                    .control(widgets::wheel_number(&self.texts[&Text::McpPort], Some(1.), Some(65535.), 1., true, Input::new(&self.texts[&Text::McpPort]).small()).w(rems(8.)))
                    .note(self.note(Text::McpPort, cx)),
            );
            mcp_rows.push(Row::new("mcp-changes").control(self.switch(
                "mcp-changes",
                s.mcp_changes,
                |st, v| st.mcp_changes = v,
                cx,
            )));
            mcp_rows.push(Row::new("mcp-window").control(
                self.switch("mcp-window", s.mcp_window || mcp_forced, |st, v| st.mcp_window = v, cx).disabled(mcp_forced),
            ));
            mcp_rows.push(
                Row::new("mcp-connect").control(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("mcp-copy-json")
                                .small()
                                .outline()
                                .icon(IconName::Copy)
                                .label("Copy JSON")
                                .tooltip("For Claude Desktop's claude_desktop_config.json, Cursor, and most MCP clients")
                                .on_click(move |_, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(json_cfg.clone()));
                                    window.push_notification(Notification::success("Copied the MCP settings"), cx);
                                }),
                        )
                        .child(
                            Button::new("mcp-copy-claude")
                                .small()
                                .outline()
                                .icon(IconName::SquareTerminal)
                                .label("Copy Claude Code command")
                                .tooltip(claude_code.clone())
                                .on_click(move |_, window, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(claude_code.clone()));
                                    window.push_notification(Notification::success("Copied: run it in a terminal"), cx);
                                }),
                        ),
                ),
            );
        }
        vec![Block::card(Some("AI assistants"), mcp_rows), Block::card(
            None,
            vec![
                Row::new("tray-icon").control(self.switch("tray-icon", s.tray_icon, |st, v| st.tray_icon = v, cx)),
                Row::new("links").control(links),
                Row::new("data-folder")
                    .when_some(data.clone(), |r, d| r.desc(d.display().to_string()))
                    .control(
                      h_flex().gap_2().when_some(beside, |r, b| r.child(
                        Button::new("data-move")
                            .small()
                            .outline()
                            .label("Move next to the app")
                            .tooltip(b.display().to_string())
                            .on_click(move |_, window, cx| crate::data_move::confirm(store_mv.clone(), b.clone(), window, cx)),
                      )).child(
                        Button::new("data-move-to")
                            .small()
                            .outline()
                            .icon(IconName::FolderOpen)
                            .label("Move to…")
                            .on_click(move |_, window, cx| crate::data_move::pick(store_pick.clone(), window, cx)),
                      ).child(
                        Button::new("data-folder")
                            .small()
                            .outline()
                            .icon(IconName::FolderOpen)
                            .label("Open")
                            .disabled(data.is_none())
                            .on_click(move |_, _, _| {
                                if let Some(d) = &data {
                                    crate::store::open_path(d);
                                }
                            }),
                      )),
                Row::new("hopper-log").control(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("log-folder")
                                .small()
                                .outline()
                                .icon(IconName::FolderOpen)
                                .label("Open logs folder")
                                .on_click(|_, window, cx| match hopper::applog::dir() {
                                    Some(d) => crate::store::open_folder(&d),
                                    None => window.push_notification(Notification::error("Couldn't find Hopper's folder"), cx),
                                }),
                        )
                        .child(
                            Button::new("log-copy")
                                .small()
                                .outline()
                                .icon(IconName::Copy)
                                .label("Copy log")
                                .tooltip("Copies this run's log, to paste into a bug report. Long logs copy their last 2,000 lines.")
                                .on_click(|_, window, cx| {
                                    let text = hopper::applog::path()
                                        .ok_or_else(|| "Couldn't find Hopper's folder".to_string())
                                        .and_then(|p| {
                                            hopper::applog::tail_text(&p, hopper::applog::COPY_BYTES, hopper::applog::COPY_LINES)
                                                .map_err(|e| format!("Couldn't read the log: {e}"))
                                        });
                                    match text {
                                        Ok(t) => {
                                            cx.write_to_clipboard(ClipboardItem::new_string(t));
                                            window.push_notification(Notification::success("Log copied"), cx);
                                        }
                                        Err(e) => window.push_notification(Notification::error(e), cx),
                                    }
                                }),
                        ),
                ),
                self.pack_cache_row(s, rem, cx),
                self.image_cache_row(s, rem, cx),
            ],
        )]
    }

    /// Downloaded packs: what they take, how long they stay, and Clear.
    fn pack_cache_row(&self, s: &hopper::settings::Settings, rem: Pixels, cx: &mut Context<Self>) -> Row {
        const DAYS: [(u32, &str); 4] = [(7, "Keep 1 week"), (30, "Keep 30 days"), (90, "Keep 90 days"), (0, "Keep forever")];
        let (n, bytes) = hopper::modpack::pack_cache_stats();
        let used = match n {
            0 => "None kept now.".to_string(),
            1 => format!("1 pack, {}.", hopper::instance_ops::human_bytes(bytes)),
            n => format!("{n} packs, {}.", hopper::instance_ops::human_bytes(bytes)),
        };
        let label = DAYS
            .iter()
            .find(|(d, _)| *d == s.pack_keep_days)
            .map_or_else(|| format!("Keep {} days", s.pack_keep_days), |(_, l)| l.to_string());
        let store = self.store.clone();
        let picker = widgets::picker(
            "pack-cache",
            label,
            DAYS.iter().map(|(d, l)| (l.to_string(), *d == s.pack_keep_days)).collect(),
            rem,
            Rc::new(move |ix, _, cx| {
                let days = DAYS[ix.min(DAYS.len() - 1)].0;
                store.update(cx, |s, cx| s.update_settings(|st| st.pack_keep_days = days, cx));
                // A shorter time applies now, not at the next start.
                std::thread::spawn(move || hopper::modpack::prune_packs_older_than(days));
            }),
        );
        Row::new("pack-cache")
            .desc(format!("{} {used}", entry("pack-cache").desc))
            .control(
                h_flex()
                    .gap_2()
                    .child(div().w(rems(10.)).child(picker))
                    .child(
                        Button::new("pack-cache-clear")
                            .small()
                            .outline()
                            .label("Clear")
                            .disabled(n == 0)
                            .tooltip("Removes every downloaded pack now. The next update downloads its pack again.")
                            .on_click(cx.listener(|_, _, window, cx| {
                                let n = match hopper::modpack::prune_pack_cache(0, None) {
                                    Ok(n) => Notification::success(format!(
                                        "Freed {}",
                                        hopper::instance_ops::human_bytes(n)
                                    )),
                                    Err(e) => Notification::error(format!("{e:#}")),
                                };
                                window.push_notification(n, cx);
                                cx.notify();
                            })),
                    ),
            )
    }

    /// The image cache: its size limit, what it holds now, and Clear.
    fn image_cache_row(&self, s: &hopper::settings::Settings, rem: Pixels, cx: &mut Context<Self>) -> Row {
        const SIZES: [(u32, &str); 6] =
            [(1, "1 GB"), (2, "2 GB"), (4, "4 GB"), (8, "8 GB"), (16, "16 GB"), (0, "No limit")];
        // Counted off the UI thread (thousands of files), again once it's
        // half a minute old.
        let stale = self.img_usage.is_none_or(|u| u.2.elapsed() > Duration::from_secs(30));
        if stale && !self.img_counting.replace(true) {
            let counting = self.img_counting.clone();
            cx.spawn(async move |this, cx| {
                let (n, bytes) = cx.background_spawn(async { hopper::imgcache::usage() }).await;
                counting.set(false);
                this.update(cx, |this, cx| {
                    this.img_usage = Some((n, bytes, std::time::Instant::now()));
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        let used = match self.img_usage {
            None => "Counting…".to_string(),
            Some((0, ..)) => "Empty now.".to_string(),
            Some((_, bytes, _)) => format!("Using {} now.", hopper::instance_ops::human_bytes(bytes)),
        };
        let label = SIZES
            .iter()
            .find(|(g, _)| *g == s.image_cache_gb)
            .map_or_else(|| format!("{} GB", s.image_cache_gb), |(_, l)| l.to_string());
        let store = self.store.clone();
        let picker = widgets::picker(
            "image-cache",
            label,
            SIZES.iter().map(|(g, l)| (l.to_string(), *g == s.image_cache_gb)).collect(),
            rem,
            Rc::new(move |ix, _, cx| {
                let gb = SIZES[ix.min(SIZES.len() - 1)].0;
                store.update(cx, |s, cx| {
                    s.update_settings(|st| st.image_cache_gb = gb, cx);
                    // A smaller size applies now, not at the next start.
                    s.prune_images(Duration::ZERO);
                });
            }),
        );
        let store = self.store.clone();
        Row::new("image-cache")
            .desc(format!("{} {used}", entry("image-cache").desc))
            .control(
                h_flex()
                    .gap_2()
                    .child(div().w(rems(10.)).child(picker))
                    .child(
                        Button::new("image-cache-clear")
                            .small()
                            .outline()
                            .label("Clear")
                            .disabled(matches!(self.img_usage, Some((0, ..))))
                            .tooltip("Removes every cached icon and picture now. They download again when shown.")
                            .on_click(cx.listener(move |_, _, window, cx| {
                                let store = store.clone();
                                cx.spawn_in(window, async move |this, cx| {
                                    let freed = cx.background_spawn(async { hopper::imgcache::clear() }).await;
                                    // Shown again, they download anew.
                                    store.update(cx, |s, cx| {
                                        s.forget_images(cx);
                                        cx.notify();
                                    });
                                    this.update_in(cx, |this, window, cx| {
                                        this.img_usage = None;
                                        let freed = hopper::instance_ops::human_bytes(freed);
                                        window.push_notification(Notification::success(format!("Freed {freed}")), cx);
                                        cx.notify();
                                    })
                                    .ok();
                                })
                                .detach();
                            })),
                    ),
            )
    }

    /// The theme menu: each with a strip of its colors.
    fn theme_picker(&self, s: &hopper::settings::Settings, rem: Pixels) -> impl IntoElement + use<> {
        use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
        let current = crate::appearance::current_name(s);
        let label = if current.is_empty() { "Follow Windows".to_string() } else { current.clone() };
        let store = self.store.clone();
        Button::new("theme")
            .outline()
            .small()
            .w_full()
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu(move |menu: PopupMenu, _, _| {
                let mut menu = menu
                    .min_w(rems(17.).to_pixels(rem))
                    .max_h(rems(28.).to_pixels(rem))
                    .scrollable(true);
                for name in std::iter::once(String::new()).chain(crate::theme::names()) {
                    let checked = name == current;
                    let (n2, store) = (name.clone(), store.clone());
                    menu = menu.item(
                        PopupMenuItem::element(move |_, cx| theme_row(&name, cx))
                            .checked(checked)
                            .on_click(move |_, _, cx| {
                                let name = n2.clone();
                                store.update(cx, |s, cx| {
                                    s.update_settings(
                                        |st| {
                                            st.theme_name = name.clone();
                                            st.theme = 0;
                                        },
                                        cx,
                                    )
                                });
                                let zoom = store.read(cx).settings().zoom;
                                crate::theme::apply(&name, 0, zoom, cx);
                            }),
                    );
                }
                menu
            })
    }

    /// The status pill beside a category's title.
    fn header_status(&self, cx: &App) -> Option<Div> {
        let theme = cx.theme();
        match self.category {
            Category::Servers => {
                let s = self.store.read(cx).settings();
                let others = hopper::panel::panels(s);
                let n = others.len() + s.hopper_panels_on().count();
                Some(match (n, others.first()) {
                    (0, _) => widgets::pill("No panel", theme.muted_foreground, false),
                    (1, Some(p)) => widgets::pill(kind_name(&p.kind), theme.primary, true),
                    (1, None) => widgets::pill("Hopper Server", theme.primary, true),
                    _ => widgets::pill(format!("{n} panels"), theme.primary, true),
                })
            }
            _ => None,
        }
    }

    fn sidebar(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let hits = matches(&self.query);
        let searching = !self.query.trim().is_empty();
        let item = |id: ElementId, icon: IconName, label: SharedString, active: bool, cx: &App| {
            h_flex()
                .id(id)
                .h(rems(2.))
                .px_2p5()
                .gap_2p5()
                .rounded(theme.radius)
                .text_sm()
                .clickable(cx)
                .when(active, |r| widgets::row_selected(r, cx).font_medium())
                .when(!active, |r| r.hover(|s| widgets::row_hover(s, cx)))
                .child(
                    Icon::new(icon)
                        .small()
                        .text_color(if active { theme.primary } else { theme.muted_foreground }),
                )
                .child(div().flex_1().min_w_0().truncate().child(label))
        };
        let body: AnyElement = if searching {
            v_flex()
                .gap_0p5()
                .child(
                    div()
                        .px_2p5()
                        .pb_1()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.muted_foreground)
                        .child(match hits.len() {
                            0 => "NO MATCHES".to_string(),
                            1 => "1 MATCH".to_string(),
                            n => format!("{n} MATCHES"),
                        }),
                )
                .children(hits.into_iter().enumerate().map(|(i, e)| {
                    let id = e.id;
                    v_flex()
                        .id(("settings-hit", i))
                        .px_2p5()
                        .py_1p5()
                        .rounded(theme.radius)
                        .clickable(cx)
                        .hover(|s| widgets::row_hover(s, cx))
                        .when(i == 0, |r| widgets::row_hover(r, cx))
                        .child(div().text_sm().truncate().child(e.label))
                        .child(
                            h_flex()
                                .gap_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(Icon::new(e.cat.icon()).xsmall())
                                .child(e.cat.label()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.jump(id, cx)))
                }))
                .into_any_element()
        } else {
            v_flex()
                .gap_0p5()
                .children(Category::ALL.into_iter().map(|c| {
                    item(
                        ElementId::Name(format!("settings-cat:{}", c.label()).into()),
                        c.icon(),
                        c.label().into(),
                        c == self.category,
                        cx,
                    )

                    .on_click(cx.listener(move |this, _, _, cx| this.show(c, cx)))
                }))
                .into_any_element()
        };
        let content = v_flex()
            .id("settings-sidebar")
            .size_full()
            .child(
                v_flex()
                    .px_3()
                    .pt_4()
                    .pb_3()
                    .gap_3()
                    .child(div().px_1().text_lg().font_semibold().child("Settings"))
                    .child(
                        widgets::search_input(&self.search)
                            .small()
                            .prefix(Icon::new(IconName::Search).small())
                            .cleanable(true),
                    ),
            )
            .child(
                div()
                    .id("settings-nav")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .pb_3()
                    .child(body),
            )
            .child(
                h_flex()
                    .px_4()
                    .py_2p5()
                    .border_t_1()
                    .border_color(theme.sidebar_border)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if searching { "Enter opens the first match · Esc clears" } else { "Ctrl+, opens Settings · Ctrl+F searches" }),
            );
        widgets::side_panel("settings-nav-resize", &self.nav_panel, |p| &mut p.nav_panel, &self.store, content, window, cx)
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.store.read(cx).settings().clone();
        let cat = self.category;
        let blocks = match cat {
            Category::General => self.general(&s, window.rem_size(), cx),
            Category::Accounts => self.accounts(&s, cx),
            Category::Folders => self.folders(cx),
            Category::Launchers => self.launchers(cx),
            Category::Java => self.java(&s, window, cx),
            Category::Minecraft => self.minecraft(&s, window, cx),
            Category::Servers => self.servers(&s, window, cx),
            Category::Content => self.content(&s, window.rem_size(), cx),
            Category::Friends => self.friends(&s, cx),
            Category::Discord => self.discord(&s, cx),
            Category::Appearance => self.appearance(&s, window, cx),
            Category::Updates => self.updates(cx),
            Category::Advanced => self.advanced(&s, window.rem_size(), cx),
        };
        let theme = cx.theme().clone();
        let header = h_flex()
            .w_full()
            .max_w(rems(MAX_W))
            .gap_4()
            .pb_2()
            .child(
                div()
                    .flex_none()
                    .size(rems(2.75))
                    .rounded(theme.radius_lg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme.primary.opacity(0.12))
                    .border_1()
                    .border_color(theme.primary.opacity(0.25))
                    .text_color(theme.primary)
                    .child(Icon::new(cat.icon())),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_2xl().font_semibold().child(cat.label()))
                    .child(div().text_sm().text_color(theme.muted_foreground).child(cat.blurb())),
            )
            .children(self.header_status(cx));

        // Every row is a child of the scrolled column, so search can scroll
        // to it.
        let mut children: Vec<AnyElement> = vec![header.into_any_element()];
        let mut index: HashMap<&'static str, usize> = HashMap::new();
        for block in blocks {
            let Block::Card(title, rows) = block;
            if let Some(t) = title {
                children.push(
                    div()
                        .w_full()
                        .max_w(rems(MAX_W))
                        .pt_4()
                        .pb_2()
                        .px_1()
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.muted_foreground)
                        .child(t.to_uppercase())
                        .into_any_element(),
                );
            } else {
                children.push(div().h_4().into_any_element());
            }
            let n = rows.len();
            for (i, row) in rows.into_iter().enumerate() {
                index.insert(row.id, children.len());
                let flash = self.flash.filter(|(id, _)| *id == row.id).map(|(_, t)| t);
                children.push(row.render(i == 0, i + 1 == n, flash, cx));
            }
        }
        if let Some(id) = self.reveal.take()
            && let Some(ix) = index.get(id)
        {
            // The one before it shows at the top, for context.
            self.scroll.scroll_to_top_of_item(ix.saturating_sub(1));
        }

        h_flex()
            .id("settings-page")
            .size_full()
            .child(self.sidebar(window, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .relative()
                    .child(
                        div()
                            .id("settings-pane")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px_8()
                            .pt_6()
                            .pb_12()
                            .flex()
                            .flex_col()
                            .items_center()
                            .children(children),
                    )
                    .vertical_scrollbar(&self.scroll),
            )
    }
}

// ---- rows and cards ----------------------------------------------------------------

/// A titled card of rows.
enum Block {
    Card(Option<&'static str>, Vec<Row>),
}

impl Block {
    fn card(title: Option<&'static str>, rows: Vec<Row>) -> Self {
        Block::Card(title, rows)
    }
}

/// One setting: its label and description on the left, its control on the
/// right, and maybe more under both.
struct Row {
    id: &'static str,
    /// Instead of the entry's label (a linked account's name).
    title: Option<AnyElement>,
    /// Before the label (the switch that turns a Minecraft option on).
    lead: Option<AnyElement>,
    /// The label greyed out (an option that's off).
    muted: bool,
    desc: Option<SharedString>,
    control: Option<AnyElement>,
    note: Option<AnyElement>,
    below: Option<AnyElement>,
}

impl Row {
    fn new(id: &'static str) -> Self {
        Self {
            id,
            title: None,
            lead: None,
            muted: false,
            desc: None,
            control: None,
            note: None,
            below: None,
        }
    }

    /// A description other than the usual one.
    fn desc(mut self, d: impl Into<SharedString>) -> Self {
        self.desc = Some(d.into());
        self
    }

    fn title(mut self, t: impl IntoElement) -> Self {
        self.title = Some(t.into_any_element());
        self
    }

    fn lead(mut self, l: impl IntoElement) -> Self {
        self.lead = Some(l.into_any_element());
        self
    }

    fn muted(mut self, m: bool) -> Self {
        self.muted = m;
        self
    }

    fn control(mut self, c: impl IntoElement) -> Self {
        self.control = Some(c.into_any_element());
        self
    }

    fn control_any(mut self, c: Option<AnyElement>) -> Self {
        self.control = c;
        self
    }

    /// A status line under the description.
    fn note(mut self, n: Option<AnyElement>) -> Self {
        self.note = n;
        self
    }

    fn below(mut self, b: impl IntoElement) -> Self {
        self.below = Some(b.into_any_element());
        self
    }

    fn when_some_below(mut self, b: Option<AnyElement>) -> Self {
        if b.is_some() {
            self.below = b;
        }
        self
    }

    fn when(self, cond: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if cond { f(self) } else { self }
    }

    fn when_some<T>(self, v: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match v {
            Some(v) => f(self, v),
            None => self,
        }
    }

    fn render(self, first: bool, last: bool, flash: Option<usize>, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let e = entry(self.id);
        let desc = self.desc.unwrap_or_else(|| e.desc.into());
        let radius = theme.radius_lg;
        let border = theme.foreground.opacity(0.09);
        let text = v_flex()
            .flex_1()
            .min_w(rems(14.))
            .gap_0p5()
            .child(
                div()
                    .text_sm()
                    .font_medium()
                    .when(self.muted, |d| d.text_color(theme.muted_foreground))
                    .map(|d| match self.title {
                        Some(t) => d.child(t),
                        None => d.child(e.label),
                    }),
            )
            .when(!desc.is_empty(), |c| {
                c.child(
                    div()
                        .text_xs()
                        .line_height(rems(1.1))
                        .text_color(theme.muted_foreground)
                        .child(desc),
                )
            })
            .children(self.note.map(|n| h_flex().pt_1().child(n)));
        let head = h_flex()
            .w_full()
            .flex_wrap()
            .gap_x_6()
            .gap_y_2()
            .child(match self.lead {
                Some(l) => h_flex().flex_1().min_w(rems(14.)).gap_3().child(div().flex_none().child(l)).child(text).into_any_element(),
                None => text.into_any_element(),
            })
            .children(self.control.map(|c| h_flex().flex_none().child(c)));
        v_flex()
            .id(self.id)
            .relative()
            .w_full()
            .max_w(rems(MAX_W))
            .px_4()
            .py_3()
            .gap_3()
            .bg(theme.foreground.opacity(0.025))
            .border_color(border)
            .border_l_1()
            .border_r_1()
            .border_t_1()
            .when(first, |d| d.rounded_tl(radius).rounded_tr(radius))
            .when(last, |d| d.border_b_1().rounded_bl(radius).rounded_br(radius))
            .child(head)
            .children(self.below.map(|b| div().w_full().child(b)))
            .when_some(flash, |d, turn| {
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .when(first, |d| d.rounded_tl(radius).rounded_tr(radius))
                        .when(last, |d| d.rounded_bl(radius).rounded_br(radius))
                        .bg(theme.primary.opacity(0.14))
                        .border_1()
                        .border_color(theme.primary.opacity(0.7))
                        .with_animation(
                            ("settings-flash", turn),
                            Animation::new(FLASH).with_easing(ease_in_out),
                            |el, t| el.opacity(if t < 0.4 { 1.0 } else { 1.0 - (t - 0.4) / 0.6 }),
                        ),
                )
            })
            .into_any_element()
    }
}

fn warning(text: &'static str, cx: &App) -> impl IntoElement {
    h_flex()
        .gap_1p5()
        .text_sm()
        .text_color(cx.theme().warning)
        .child(Icon::new(IconName::TriangleAlert).small())
        .child(text)
}

/// A colored line with an icon: a test result.
/// The panel rows' On switch (the web UI's says the same).
const PANEL_SWITCH_TIP: &str = "On: this panel is checked and its servers are listed. Off: nothing asks it anything and its servers are hidden. It stays set up, so turning it on again needs nothing else.";

/// "1 server", "8 servers".
fn servers_text(n: usize) -> String {
    if n == 1 { "1 server".into() } else { format!("{n} servers") }
}

/// Unlink Discord, after a confirm.
fn unlink_button(social: &Entity<crate::discord_social::Social>) -> Button {
    let social = social.clone();
    Button::new("discord-unlink").outline().label("Unlink").on_click(move |_, window, cx| {
        let social = social.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let social = social.clone();
            alert
                .title("Unlink Discord?")
                .description("Hopper forgets your Discord friends.")
                .confirm()
                .ok_text("Unlink")
                .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                .on_ok(move |_, _, cx| {
                    social.update(cx, |x, cx| x.unlink(cx));
                    true
                })
        });
    })
}

fn status_line(icon: IconName, text: String, color: Hsla) -> AnyElement {
    h_flex()
        .gap_1()
        .text_xs()
        .text_color(color)
        .child(Icon::new(icon).xsmall().flex_none())
        .child(div().min_w_0().child(text))
        .into_any_element()
}

/// Set by [`restart`]: quitting to come right back, so hosted servers keep
/// running for the new Hopper to pick up instead of being stopped.
pub static RESTARTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Starts Hopper again (the updated exe) and quits this one.
pub fn restart(cx: &mut App) {
    // The new Hopper reads the settings as soon as it starts.
    if let Err(e) = hopper::settings::flush() {
        log::warn!("saving settings: {e:#}");
    }
    match std::env::current_exe() {
        Ok(exe) => {
            if let Err(e) = std::process::Command::new(exe).spawn() {
                log::error!("restarting: {e}");
                return;
            }
            RESTARTING.store(true, std::sync::atomic::Ordering::SeqCst);
            cx.quit();
        }
        Err(e) => log::error!("restarting: {e}"),
    }
}

/// One theme in the menu: its colors, its name, and whether it's glass.
pub(crate) fn theme_row(name: &str, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let swatch: AnyElement = if name.is_empty() {
        // Follow Windows: Hopper Dark beside Hopper Light.
        let [d, ..] = crate::theme::swatch(crate::theme::HOPPER_DARK);
        let [l, ..] = crate::theme::swatch(crate::theme::HOPPER_LIGHT);
        h_flex()
            .child(div().w_5().h_4().bg(d))
            .child(div().w_5().h_4().bg(l))
            .into_any_element()
    } else {
        let [bg, panel, accent, fg] = crate::theme::swatch(name);
        h_flex()
            .child(div().w_2p5().h_4().bg(panel))
            .child(
                h_flex()
                    .w_8()
                    .h_4()
                    .bg(bg)
                    .items_center()
                    .justify_center()
                    .gap_0p5()
                    .child(div().size_1p5().rounded_full().bg(accent))
                    .child(div().w_2().h_0p5().rounded_full().bg(fg)),
            )
            .into_any_element()
    };
    h_flex()
        .gap_2p5()
        .child(
            div()
                .flex_none()
                .rounded(crate::theme::radius_sm())
                .overflow_hidden()
                .border_1()
                .border_color(theme.border)
                .child(swatch),
        )
        .child(div().flex_1().child(if name.is_empty() {
            "Follow Windows".to_string()
        } else {
            name.to_string()
        }))
        .when(crate::theme::is_glass(name), |r| {
            r.child(div().text_xs().text_color(theme.muted_foreground).child("glass"))
        })
        .into_any_element()
}

/// "Crafty Controller 4" for "crafty", without MCSS's long name.
fn kind_name(kind: &str) -> String {
    let name = hopper::panel::KINDS.iter().find(|(k, _)| *k == kind).map_or("Crafty Controller 4", |(_, n)| n);
    name.split(" (").next().unwrap_or(name).to_string()
}

/// A short random id for a new panel ("p3f9a1c").
fn new_panel_id() -> String {
    let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    format!("p{:x}", (n ^ (n >> 29)) as u32)
}

#[cfg(test)]
mod tests {
    use super::{Category, ENTRIES, Text, matches};

    #[test]
    fn entries_are_unique_and_in_page_order() {
        let mut seen = std::collections::HashSet::new();
        let mut last = 0;
        for e in ENTRIES {
            assert!(seen.insert(e.id), "duplicate {}", e.id);
            let ix = Category::ALL.iter().position(|c| *c == e.cat).unwrap();
            assert!(ix >= last, "{} is out of order", e.id);
            last = ix;
        }
        // Every category has something in it.
        for c in Category::ALL {
            assert!(ENTRIES.iter().any(|e| e.cat == c), "{c:?} is empty");
        }
    }

    #[test]
    fn recently_deleted_says_its_time() {
        let days = format!("{} days", hopper::recently_deleted::KEEP_DAYS);
        assert!(super::entry("recently-deleted").desc.contains(&days));
        let ids = |q: &str| matches(q).iter().map(|e| e.id).collect::<Vec<_>>();
        assert!(ids("recycle bin").contains(&"recently-deleted"));
    }

    #[test]
    fn search_matches_every_word() {
        let ids = |q: &str| matches(q).iter().map(|e| e.id).collect::<Vec<_>>();
        assert!(ids("zoom").contains(&"zoom"));
        assert!(ids("panel key").contains(&"panel-key"));
        assert!(!ids("panel key").contains(&"cf-key"));
        assert!(ids("crafty").contains(&"panel-kind"));
        assert!(ids("").is_empty());
        assert!(ids("nothing-like-this").is_empty());
    }

    #[test]
    fn categories_by_word() {
        assert_eq!(Category::find("java"), Some(Category::Java));
        assert_eq!(Category::find("Servers"), Some(Category::Servers));
        assert_eq!(Category::find("curseforge"), Some(Category::Content));
        assert_eq!(Category::find("modrinth"), Some(Category::Content));
        assert_eq!(Category::find(""), None);
    }

    #[test]
    fn text_checks() {
        assert!(Text::PanelUrl.problem("rig:8443").is_some());
        assert!(Text::PanelUrl.problem("https://rig:8443").is_none());
        assert!(Text::UpdateRepo.problem("watdafawx/hopper").is_none());
        assert!(Text::UpdateRepo.problem("hopper").is_some());
        assert!(Text::Instances.problem("").is_none());
        assert!(Text::Instances.problem("Z:\\surely\\not\\here").is_some());
        assert!(Text::Host.problem("anything").is_none());
    }
}
