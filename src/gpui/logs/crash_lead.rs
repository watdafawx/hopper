//! The top of a crash card, in plain words: what happened, the mod it most
//! likely was with how sure Hopper is, and what to do about it in one click
//! (turn it off, look for an update, open Mods). Everything the engine knows
//! beyond that (the list of mods, the story, raw file names) sits behind
//! "Show details". The same card shows a stuck start. See
//! design/crash-detection.md.

use super::LogsView;
use super::crash_story::{mod_link_of, mod_ref};
use crate::crash_view::{self, tag};
use crate::widgets;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::crashdetect::{Certainty, Crash};
use std::path::Path;

/// What the "Check for update" button found, in a sentence.
enum Found {
    /// Not asked yet, or no answer.
    Nothing,
    Checking,
    Said(String),
    /// The lead mod has a newer file: the button changes to update it.
    Update(hopper::install::Update),
}

impl LogsView {
    /// The lead of the crash card, or `None` when the crash names no mod to
    /// act on (then the card keeps its plain note).
    pub(super) fn crash_lead(&mut self, root: &Path, c: &Crash, latest: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lead = hopper::crashdetect::lead(c)?;
        let theme = cx.theme().clone();
        let store = self.store.read(cx);
        let inst = store.instance(root);
        let on = |f: &str| inst.is_some_and(|i| i.addons.iter().any(|a| a.enabled && a.file_name.eq_ignore_ascii_case(f.trim_end_matches(".disabled"))));
        let addon = |f: &str| inst.and_then(|i| i.addons.iter().find(|a| a.file_name.eq_ignore_ascii_case(f.trim_end_matches(".disabled"))));
        let name_of = |f: &str| {
            addon(f)
                .map(|a| a.name.clone())
                .filter(|n| !n.is_empty())
                .or_else(|| hopper::crashdetect::jar_known_name(&root.join("mods"), f))
        };
        let known = name_of(&lead.file_name);
        let what = crash_view::what(c);
        let headline = hopper::crashdetect::plain_headline(c, Some(known.as_deref().unwrap_or("An unknown mod")));
        // The reason, with mod ids as names. A stuck start says how long it
        // was quiet instead; an update that broke the mod says just that.
        let named: Vec<(String, String)> = c.suspects.iter().filter(|s| !s.mod_id.is_empty()).filter_map(|s| Some((s.mod_id.clone(), name_of(&s.file_name)?))).collect();
        let why = named.iter().fold(lead.why.clone(), |w, (id, n)| w.replace(&format!(" {id},"), &format!(" {n},")).replace(&format!(" {id} "), &format!(" {n} ")));
        let reason = if c.stuck { hopper::crashdetect::stuck_line(&c.headline, what) } else { hopper::crashdetect::plain_explain(c).unwrap_or(why) };
        // The lead's own update broke it: rolling it back is the main fix.
        let mods = root.join("mods");
        let rollback = hopper::crashdetect::lead_rollback(c).cloned();
        // Put back already: the older copy left History for the mods folder.
        let rolled = rollback.as_ref().is_some_and(|ch| {
            !hopper::backups::exists(&ch.backup) && ch.backup.file_name().is_some_and(|n| mods.join(n).exists())
        });
        let roll = rollback.is_some();

        let waiting = c.suspects.iter().filter(|s| s.knock_on).count();
        let offer: Vec<&hopper::crashdetect::Suspect> = hopper::crashdetect::turn_off_offer(c).into_iter().filter(|s| latest && on(&s.file_name)).collect();
        let files: Vec<String> = offer.iter().map(|s| s.file_name.clone()).collect();
        let turned = c.turned_off.len();
        let playing = store.running(root).is_some();
        let guess = lead.certainty == Certainty::Possible;
        let project = addon(&lead.file_name).map_or(0, |a| a.project_id);
        let found = {
            let state = store.updates(root);
            if !self.update_asked {
                Found::Nothing
            } else if state.is_some_and(|u| u.checking) {
                Found::Checking
            } else if let Some(e) = state.and_then(|u| u.error.clone()) {
                Found::Said(e)
            } else if guess || offer.len() > 1 {
                match state.and_then(|u| u.ready()).map(Vec::len) {
                    Some(0) => Found::Said("Everything in this instance is up to date.".into()),
                    Some(n) => Found::Said(format!("{n} update{} found. Open Mods to see {}.", if n == 1 { "" } else { "s" }, if n == 1 { "it" } else { "them" })),
                    None => Found::Nothing,
                }
            } else if project == 0 {
                Found::Said(format!("{} didn't come from CurseForge or Modrinth, so Hopper can't look for a newer version.", known.clone().unwrap_or_else(|| "This mod".into())))
            } else {
                match state.and_then(|u| u.ready()).map(|l| l.iter().find(|u| u.project_id == project).cloned()) {
                    Some(Some(u)) => Found::Update(u),
                    Some(None) => Found::Said(format!("No newer version of {} was found.", known.clone().unwrap_or_else(|| "this mod".into()))),
                    None => Found::Nothing,
                }
            }
        };

        // The cause line: the mod with its icon and how sure Hopper is.
        let store_e = self.store.clone();
        let link = if known.is_some() || addon(&lead.file_name).is_some() {
            mod_link_of(&store_e, root, &lead.file_name, "lead", cx).min_w_0().font_semibold().into_any_element()
        } else {
            div().font_semibold().child("Unknown mod").into_any_element()
        };
        let cause = h_flex()
            .gap_3()
            .flex_wrap()
            .items_center()
            .px_3p5()
            .py_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(widgets::caption(if guess { "Best guess" } else { "Most likely cause" }, cx))
            .child(link)
            .child(tag(lead.certainty, cx))
            .when(c.stuck && waiting > 0, |d| {
                d.child(widgets::caption(
                    format!("It is busy, and {} other mod{} {} waiting for it.", waiting, if waiting == 1 { "" } else { "s" }, if waiting == 1 { "is" } else { "are" }),
                    cx,
                ))
            });

        // What to do.
        let said = match &found {
            Found::Said(s) if turned == 0 => Some(s.clone()),
            _ => None,
        };
        let (r1, r2, r3, r4) = (root.to_path_buf(), root.to_path_buf(), root.to_path_buf(), root.to_path_buf());
        let label = hopper::crashdetect::turn_off_label(known.as_deref().unwrap_or("this mod"), lead.certainty, offer.len());
        let all = offer.len() > 1 || guess;
        let one_file = files.first().cloned();
        let many = files.clone();
        let buttons = if turned > 0 {
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(
                    Button::new("crash-play")
                        .success()
                        .icon(IconName::Play)
                        .label(if turned == 1 { "Play without it" } else { "Play without them" })
                        .disabled(playing)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let native = this.store.read(cx).settings().launch_native;
                            if native && !hopper::msauth::has_saved_login() {
                                crate::dialogs::open_sign_in(this.store.clone(), window, cx);
                                return;
                            }
                            if let Err(e) = this.store.update(cx, |s, _| s.play(&r2)) {
                                window.push_notification(Notification::warning(e), cx);
                            }
                        })),
                )
                .child(
                    Button::new("crash-turn-on")
                        .outline()
                        .icon(IconName::Undo2)
                        .label(if turned == 1 { "Turn it back on".to_string() } else { format!("Turn {turned} back on") })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let r = this.store.update(cx, |s, cx| {
                                let r = s.crash_turn_back_on(&r3);
                                cx.notify();
                                r
                            });
                            if let Err(e) = r {
                                window.push_notification(Notification::warning(e), cx);
                            }
                        })),
                )
                .into_any_element()
        } else if rolled {
            let from = rollback.as_ref().map(|ch| ch.from.clone()).filter(|f| !f.is_empty()).unwrap_or_else(|| "The older version".into());
            h_flex()
                .gap_2()
                .child(widgets::done_mark("crash-put-back-done", format!("{from} is back"), true, cx))
                .child(widgets::caption("Play to try again. Undo from History.", cx).text_xs())
                .into_any_element()
        } else {
            let r5 = root.to_path_buf();
            h_flex()
                .gap_2p5()
                .flex_wrap()
                .when_some(rollback.clone(), |r, ch| {
                    let label = if ch.from.is_empty() { "Roll back to the older version".to_string() } else { format!("Roll back to {}", ch.from) };
                    r.child(
                        Button::new("crash-put-back")
                            .primary()
                            .icon(IconName::Undo2)
                            .label(label)
                            .tooltip("Swaps in the copy Hopper kept. The newer one goes to History, so you can undo this there.")
                            .disabled(playing)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let store = this.store.clone();
                                crate::crash_help::put_back_changed(&store, &r5, &ch, window, cx);
                                cx.notify();
                            })),
                    )
                })
                .when(!offer.is_empty(), |r| {
                    r.child(
                        Button::new("crash-turn-off")
                            .when(roll, |b| b.outline())
                            .when(!roll, |b| b.primary())
                            .icon(IconName::PowerOff)
                            .label(label)
                            .tooltip("You can turn it back on in Mods, and History can undo it.")
                            .disabled(self.turn_off_pick.is_some() || playing)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // One mod: one click. Several: a list to tick first.
                                if let Some(f) = one_file.clone().filter(|_| many.len() == 1) {
                                    let r = this.store.update(cx, |s, cx| {
                                        let r = s.crash_turn_off(&r1, std::slice::from_ref(&f));
                                        cx.notify();
                                        r
                                    });
                                    log::info!("crash card: turn off {f}: {r:?}");
                                    match r {
                                        Err(e) => window.push_notification(Notification::warning(e), cx),
                                        // Never a silent no-op: say so when the mod isn't switched on in Mods any more.
                                        Ok(done) if done.is_empty() => {
                                            window.push_notification(Notification::warning("That mod is already off or no longer in Mods."), cx)
                                        }
                                        Ok(_) => {}
                                    }
                                } else {
                                    this.turn_off_pick = Some(many.iter().cloned().collect());
                                    cx.notify();
                                }
                            })),
                    )
                })
                // The update broke it: a newer one isn't the fix.
                .when(!roll, |r| r.child(match found {
                    Found::Update(u) => {
                        let (root_u, text) = (r4.clone(), format!("Update {}", known.clone().unwrap_or_else(|| "it".into())));
                        Button::new("crash-update")
                            .outline()
                            .icon(IconName::Download)
                            .label(text)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.store.update(cx, |s, _| s.run_updates(&root_u, vec![u.clone()]));
                                cx.notify();
                            }))
                            .into_any_element()
                    }
                    f => Button::new("crash-check-update")
                        .outline()
                        .icon(IconName::RefreshCw)
                        .label(if matches!(f, Found::Checking) {
                            "Checking…"
                        } else if all {
                            "Check all for updates"
                        } else {
                            "Check for update"
                        })
                        .disabled(matches!(f, Found::Checking))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.update_asked = true;
                            this.store.update(cx, |s, _| s.check_updates(&r4, true));
                            cx.notify();
                        }))
                        .into_any_element(),
                }))
                .child(
                    Button::new("crash-open-mods")
                        .ghost()
                        .label("Open Mods")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(super::LogsEvent::OpenMods))),
                )
                .into_any_element()
        };
        let line = if turned > 0 {
            "Turned off. Play to see if it fixed the crash. You can turn it back on any time, and History can undo it.".to_string()
        } else if c.stuck {
            "If it is not stuck, just wait. Turning a mod off is safe, and History can undo it.".to_string()
        } else if roll && !rolled {
            "Rolling back is safe. The newer version goes to History, so you can undo it there.".to_string()
        } else if rolled {
            String::new()
        } else if offer.is_empty() {
            String::new()
        } else {
            "Turning it off is safe. You can turn it back on in Mods, and History can undo it.".to_string()
        };

        // "Turn off…" with several mods: the list to tick.
        let picker = self.turn_off_picker_for(root, c, &offer, cx);
        Some(
            v_flex()
                .gap_3()
                .child(div().text_xl().font_semibold().child(headline))
                .child(div().text_base().text_color(theme.muted_foreground).whitespace_normal().child(reason))
                .child(cause)
                .child(buttons)
                .children(picker)
                .children(said.map(|s| widgets::caption(s, cx)))
                .when(!line.is_empty(), |d| d.child(widgets::caption(line, cx)))
                .into_any_element(),
        )
    }

    /// The list "Turn off N mods" opens: each mod ticked with why; its confirm
    /// turns off only the ticked ones.
    fn turn_off_picker_for(&mut self, root: &Path, c: &Crash, offer: &[&hopper::crashdetect::Suspect], cx: &mut Context<Self>) -> Option<AnyElement> {
        let picked = self.turn_off_pick.as_ref().filter(|_| !offer.is_empty())?;
        let named: Vec<(String, String)> = c
            .suspects
            .iter()
            .filter(|s| !s.mod_id.is_empty())
            .map(|s| (s.mod_id.clone(), hopper::crashdetect::jar_name(&root.join("mods"), &s.file_name)))
            .collect();
        let readable = move |t: &str| {
            named.iter().fold(t.to_string(), |w, (id, n)| w.replace(&format!(" {id},"), &format!(" {n},")).replace(&format!(" {id} "), &format!(" {n} ")))
        };
        let store3 = self.store.clone();
        let root3 = root.to_path_buf();
        let link_of = move |file: &str, key: &str, cx: &App| mod_ref(&store3, &root3, file, key, cx);
        let view = cx.entity().downgrade();
        let toggle: std::rc::Rc<dyn Fn(String, bool, &mut Window, &mut App)> = std::rc::Rc::new(move |file, on, _, cx| {
            view.update(cx, |this, cx| {
                if let Some(p) = this.turn_off_pick.as_mut() {
                    if on {
                        p.insert(file);
                    } else {
                        p.remove(&file);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        let r1 = root.to_path_buf();
        let confirm = cx.listener(move |this, _, window, cx| {
            let Some(picked) = this.turn_off_pick.take() else { return };
            let files: Vec<String> = picked.into_iter().collect();
            let r = this.store.update(cx, |s, cx| {
                let r = s.crash_turn_off(&r1, &files);
                cx.notify();
                r
            });
            if let Err(e) = r {
                window.push_notification(Notification::warning(e), cx);
            }
        });
        let cancel = cx.listener(|this, _, _, cx| {
            this.turn_off_pick = None;
            cx.notify();
        });
        let playing = self.store.read(cx).running(root).is_some();
        Some(crash_view::turn_off_picker("crash", offer, picked, &link_of, &readable, toggle, confirm, cancel, playing, "instance", cx))
    }
}
