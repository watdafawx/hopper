//! A row's menu, and putting mods in another instance.

use super::{AddonsView, AddonsEvent};
use crate::store::Store;
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use hopper::install::Update;
use hopper::instances::Instance;
use std::path::PathBuf;
use std::rc::Rc;

impl AddonsView {
    /// The row menu's source items: "Follow a source…", or for a mod that
    /// follows one, open it, change it or stop following.
    fn src_items(menu: PopupMenu, view: &Entity<Self>, file: &str, s: SrcMenu) -> PopupMenu {
        let open = {
            let (v, f, name) = (view.clone(), file.to_string(), s.name.clone());
            move |link: String, window: &mut Window, cx: &mut App| {
                let (store, root) = {
                    let this = v.read(cx);
                    (this.store.clone(), this.root.clone())
                };
                if let Some(root) = root {
                    crate::source_dialog::open_follow(store, root, f.clone(), name.clone(), link, window, cx);
                }
            }
        };
        let menu = menu.separator();
        match s.source {
            None => menu.item(
                PopupMenuItem::new("Follow a source…")
                    .icon(IconName::Link)
                    .on_click(move |_, window, cx| open(String::new(), window, cx)),
            ),
            Some((label, page)) => {
                let (v, f) = (view.clone(), file.to_string());
                let p2 = page.clone();
                menu.item(
                    PopupMenuItem::new(format!("Open on {label}"))
                        .icon(IconName::ExternalLink)
                        .on_click(move |_, _, cx| cx.open_url(&p2)),
                )
                .item(
                    PopupMenuItem::new("Change source…")
                        .icon(IconName::Link)
                        .on_click(move |_, window, cx| open(String::new(), window, cx)),
                )
                .item(PopupMenuItem::new("Stop following").icon(IconName::Unlink).on_click(move |_, _, cx| {
                    let (store, root) = {
                        let this = v.read(cx);
                        (this.store.clone(), this.root.clone())
                    };
                    if let Some(root) = root {
                        crate::source_dialog::unfollow(store, root, f.clone(), cx);
                    }
                }))
            }
        }
    }

    /// The row's menu, for right-click and its ⋯ button.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn row_menu(
        view: Entity<Self>,
        f_menu: String,
        places: Vec<(String, PathBuf)>,
        page: String,
        update_file: Option<hopper::cf::File>,
        reset_cfg: Option<(Entity<Store>, PathBuf, u64, String, Option<(bool, String)>)>,
        (pid_menu, browse, locked, mr, has_project, global, on, elsewhere): (u64, u64, bool, bool, bool, bool, bool, bool),
        // The offered update's (versions, file name, locked out).
        vlock: Option<((String, String), String, bool)>,
        src_menu: Option<SrcMenu>,
        // In a pack friends keep the same: whether this mod is kept only
        // on this PC.
        keep: Option<bool>,
        // The update to offer here while the Update column is folded away
        // (`Cols::action`).
        update_now: Option<Update>,
        // "Update for me only", when this mod's update can be kept off
        // friends (`Self::update_for_me`).
        for_me: Option<Update>,
    ) -> Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu> {
            // A source-tracked mod isn't on either site.
            let followed = src_menu.as_ref().is_some_and(|s| s.source.is_some());
            let has_site = browse != 0 && !followed;
            Rc::new(move |menu, window, cx| {
                let f = f_menu.clone();
                let (v1, v2, v3, v4, v5) = (
                    view.clone(),
                    view.clone(),
                    view.clone(),
                    view.clone(),
                    view.clone(),
                );
                let (f1, f2, f3, f4, f5) = (f.clone(), f.clone(), f.clone(), f.clone(), f.clone());
                let page = page.clone();
                let (v6, v7) = (view.clone(), view.clone());
                let upd = update_file.clone();
                // "Share with <group>" for a jar that is on no mod site.
                let jar_item = reset_cfg.as_ref().and_then(|(store, root, _, file, _)| {
                    let s = store.read(cx);
                    let a = s.instance(root)?.addon_by_file(file)?;
                    if !s.jar_can_share(a) {
                        return None;
                    }
                    let groups = s.jar_groups_open();
                    let label = match (s.jar_shared_with(a).is_empty(), groups.as_slice()) {
                        (false, _) => "Sharing with friends…".to_string(),
                        (true, [g]) => format!("Share with {}", g.name),
                        (true, _) => "Share with friends…".to_string(),
                    };
                    Some((store.clone(), root.clone(), file.clone(), label))
                });
                // The sync service can't take files: say so instead of
                // leaving the entry out (the friends' service may be older).
                let jar_off = reset_cfg.as_ref().and_then(|(store, root, _, file, _)| {
                    let s = store.read(cx);
                    let a = s.instance(root)?.addon_by_file(file)?;
                    s.jar_unavailable(a)
                });
                let menu = menu.when_some(update_now.clone(), |m, u| {
                    let v = view.clone();
                    m.item(
                        PopupMenuItem::new(format!("Update to {}", u.versions().1))
                            .icon(IconName::Download)
                            .on_click(move |_, window, cx| {
                                v.update(cx, |this, cx| {
                                    this.settle.clicked();
                                    this.run_updates_toasted(vec![u.clone()], window, cx);
                                })
                            }),
                    )
                });
                // Beside "Update to ..." when that is shown, else alone.
                let menu = menu.when_some(for_me.clone(), |m, u| {
                    let v = view.clone();
                    m.item(
                        PopupMenuItem::new(format!("Update to {} for me only", u.versions().1))
                            .icon(IconName::Monitor)
                            .on_click(move |_, window, cx| {
                                v.update(cx, |this, cx| {
                                    this.settle.clicked();
                                    this.run_updates_as(vec![u.clone()], true, window, cx);
                                })
                            }),
                    )
                });
                let menu = menu.when(update_now.is_some() || for_me.is_some(), |m| m.separator());
                let menu = menu.when(has_site, |m| {
                    m.item(
                        PopupMenuItem::new("Open in Browse")
                            .icon(IconName::Search)
                            .on_click(move |_, _, cx| {
                                v7.update(cx, |this, cx| {
                                    if let Some(root) = this.root.clone() {
                                        cx.emit(AddonsEvent::OpenProject { root, project: browse });
                                    }
                                })
                            }),
                    )
                })
                .when(has_project, |m| {
                    m.item(
                        PopupMenuItem::new("Versions and changelogs")
                            .icon(IconName::Clock)
                            .on_click(move |_, window, cx| {
                                v6.update(cx, |this, cx| this.versions(pid_menu, upd.clone(), window, cx))
                            }),
                    )
                })
                .item(
                    PopupMenuItem::new("Show in folder")
                        .icon(IconName::FolderOpen)
                        .on_click(move |_, _, cx| {
                            v1.update(cx, |this, cx| this.show_in_folder(&f1, cx))
                        }),
                )
                .when_some(jar_item, |m, (store, root, file, label)| {
                    // A jar on no mod site: send the file itself to the group
                    // (design/local-jar-sharing.md).
                    m.item(PopupMenuItem::new(label).icon(IconName::Share2).on_click(move |_, window, cx| {
                        crate::jar_share_ui::open_share(store.clone(), root.clone(), file.clone(), window, cx)
                    }))
                })
                .when_some(jar_off, |m, why| m.item(PopupMenuItem::new(why).icon(IconName::Share2).disabled(true)))
                .when_some(reset_cfg.clone().and_then(|(s, r, _, f, share)| share.map(|sh| (s, r, f, sh))), |m, (store, root, file, (shared, group))| {
                    let v = view.clone();
                    m.item(
                        PopupMenuItem::new(if shared { "Stop sharing settings".to_string() } else { format!("Share settings with {group}") })
                            .icon(IconName::Users)
                            .on_click(move |_, _, cx| {
                                if shared {
                                    let key = store.read(cx).instance(&root).and_then(|i| i.addons.iter().find(|a| a.file_name == file)).map(hopper::groupkey::addon_key);
                                    if let Some(k) = key {
                                        store.update(cx, |s, cx| s.set_settings_shared(&root, &k, false, cx));
                                    }
                                } else {
                                    // The switch and what it sends are in the mod's config panel.
                                    let (root, file) = (root.clone(), file.clone());
                                    v.update(cx, |_, cx| cx.emit(AddonsEvent::Config { root, file }));
                                }
                            }),
                    )
                })
                .when_some(reset_cfg.clone(), |m, (store, root, pid, file, _)| {
                    let (s2, r2, f2) = (store.clone(), root.clone(), file.clone());
                    // On a Hopper Server the dialog reads and saves through its panel.
                    m.item(
                        PopupMenuItem::new("Edit config…")
                            .icon(IconName::Pencil)
                            .on_click(move |_, window, cx| {
                                crate::config_editor::open_for_mod(s2.clone(), r2.clone(), pid, f2.clone(), window, cx)
                            }),
                    )
                    .item(
                        PopupMenuItem::new("Reset config…")
                            .icon(IconName::Settings2)
                            .on_click(move |_, window, cx| {
                                crate::versions::open_reset_config(store.clone(), root.clone(), pid, file.clone(), window, cx)
                            }),
                    )
                })
                .when(!page.is_empty() && !followed, |m| {
                    m.item(
                        PopupMenuItem::new(if mr { "Open on Modrinth" } else { "Open on CurseForge" })
                            .icon(IconName::ExternalLink)
                            .on_click(move |_, _, cx| cx.open_url(&page)),
                    )
                })
                .when_some(src_menu.clone(), |m, s| Self::src_items(m, &view, &f_menu, s))
                .when(has_site && !global, |m| {
                    m.item(
                        PopupMenuItem::new(if mr {
                            "Switch to CurseForge"
                        } else {
                            "Switch to Modrinth"
                        })
                        .icon(IconName::Shuffle)
                        .on_click(move |_, _, cx| {
                            v2.update(cx, |this, cx| {
                                if let Some(r) = &this.root {
                                    this.store.read(cx).switch_source(r, f2.clone());
                                }
                            })
                        }),
                    )
                })
                .when_some(vlock.clone().filter(|_| !global), |m, ((old, new), file, is_locked)| {
                    let (v, f) = (view.clone(), f_menu.clone());
                    m.item(
                        PopupMenuItem::new(if is_locked {
                            format!("Unlock {new}")
                        } else {
                            format!("Lock {new} (keep {old})")
                        })
                        .icon(if is_locked { IconName::LockOpen } else { IconName::Lock })
                        .on_click(move |_, window, cx| {
                            let lock = (!is_locked).then(|| file.clone());
                            v.update(cx, |this, cx| this.lock_version(f.clone(), lock, window, cx))
                        }),
                    )
                })
                .when(!global, |m| m.item(
                    PopupMenuItem::new(if locked {
                        "Allow updates"
                    } else {
                        "Ignore updates"
                    })
                    .icon(if locked {
                        IconName::LockOpen
                    } else {
                        IconName::Lock
                    })
                    .on_click(move |_, window, cx| {
                        v3.update(cx, |this, cx| {
                            this.set_locks(vec![f3.clone()], !locked, window, cx)
                        })
                    }),
                ))
                .when_some(keep, |m, kept| {
                    let (v, f) = (view.clone(), f_menu.clone());
                    // Kept here: send this PC's version to friends, the
                    // way back for "Install for me only".
                    let m = m.when(kept, |m| {
                        let (v, f) = (view.clone(), f_menu.clone());
                        m.item(PopupMenuItem::new("Share with friends").icon(IconName::Share2).on_click(move |_, window, cx| {
                            v.update(cx, |this, cx| this.share_kept(vec![f.clone()], window, cx))
                        }))
                    });
                    m.item(
                        PopupMenuItem::new(if kept { "Sync with friends again" } else { "Only on this PC" })
                            .icon(if kept { IconName::RefreshCw } else { IconName::Monitor })
                            .on_click(move |_, window, cx| {
                                v.update(cx, |this, cx| {
                                    if kept {
                                        this.ask_sync_again(vec![f.clone()], window, cx)
                                    } else {
                                        this.keep_only_here(vec![f.clone()], window, cx);
                                    }
                                })
                            }),
                    )
                })
                .item(
                    PopupMenuItem::new(if on { "Disable" } else { "Enable" }).on_click(
                        move |_, window, cx| {
                            v4.update(cx, |this, cx| {
                                this.toggle(vec![f4.clone()], !on, window, cx)
                            })
                        },
                    ),
                );
                // The same mod in another instance, from its source first.
                let menu = if elsewhere { Self::elsewhere_items(menu, &view, &f, window, cx) } else { menu };
                // Copy to / Move to the other places this kind of pack loads from.
                crate::datapacks::copy_move_items(menu, &view, &f, &places)
                .separator()
                .item(PopupMenuItem::new("Remove").icon(IconName::Trash).on_click(
                    move |_, window, cx| {
                        v5.update(cx, |this, cx| this.remove_picked(vec![f5.clone()], window, cx))
                    },
                ))
            })
    }

    /// "Install in another instance ▸": the mods this menu is for, the
    /// picked ones when this row is among them (see [`Self::elsewhere_list`]).
    fn elsewhere_items(
        menu: PopupMenu,
        view: &Entity<Self>,
        file: &str,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let files = {
            let this = view.read(cx);
            if this.selected.len() > 1 && this.selected.contains(file) { this.picked_in_order() } else { vec![file.to_string()] }
        };
        if Self::elsewhere_targets(view, cx).is_none() {
            return menu;
        }
        let view = view.clone();
        menu.separator().submenu("Install in another instance", window, cx, move |sub, window, cx| {
            Self::elsewhere_list(sub, &view, &files, window, cx)
        })
    }

    /// This instance and the others it can hand mods to; `None` for a
    /// server (not in the instance list) or when there is no other one.
    fn elsewhere_targets(view: &Entity<Self>, cx: &App) -> Option<(Instance, Vec<Instance>)> {
        let this = view.read(cx);
        let store = this.store.read(cx);
        let from = this.root.as_ref().and_then(|r| store.instance(r)).cloned()?;
        let others: Vec<Instance> = store
            .instances()
            .iter()
            .filter(|i| Some(&i.root) != this.root.as_ref() && i.unreadable.is_none())
            .cloned()
            .collect();
        (!others.is_empty()).then_some((from, others))
    }

    /// The other instances, those every picked mod (or at least one) has a
    /// file for first. The rest stay in the list, greyed, with the reason.
    /// Shared by the row menu and the selection bar's button.
    pub(super) fn elsewhere_list(sub: PopupMenu, view: &Entity<Self>, files: &[String], window: &mut Window, cx: &mut Context<PopupMenu>) -> PopupMenu {
        let Some((from, others)) = Self::elsewhere_targets(view, cx) else { return sub };
        // Many instances: the list scrolls (up to half the window) instead of running off screen.
        let sub = sub.scrollable(true);
        let names: Vec<String> = files.iter().map(|f| from.addon_by_file(f).map_or(f.clone(), |a| a.name.clone())).collect();
        let (from, others, files) = (std::sync::Arc::new(from), std::sync::Arc::new(others), std::sync::Arc::new(files.to_vec()));
        let known = hopper::browse::fits_many(&from, &files, &others, false);
        if known.iter().flatten().all(Option::is_some) {
            return Self::fit_rows(sub, view, &files, &names, &others, &known);
        }
        // The sites are asked off the UI thread; the rows say "Checking…"
        // until the answer swaps them in.
        let (v, fl, nm, fr, ot) = (view.clone(), files.clone(), names.clone(), from.clone(), others.clone());
        cx.spawn_in(window, async move |menu, cx| {
            let (fr2, ot2, fl2) = (fr.clone(), ot.clone(), fl.clone());
            let got = cx.background_executor().spawn(async move { hopper::browse::fits_many(&fr2, &fl2, &ot2, true) }).await;
            menu.update_in(cx, |menu, window, cx| {
                menu.rebuild(window, cx, |m, _, _| Self::fit_rows(m, &v, &fl, &nm, &ot, &got));
            })
            .ok();
        })
        .detach();
        Self::fit_rows(sub, view, &files, &names, &others, &known)
    }

    /// The rows of the "Install in another instance" list. `fits[file][game]`
    /// is one answer per mod and instance, `None` while it's being looked up.
    fn fit_rows(
        mut sub: PopupMenu,
        view: &Entity<Self>,
        files: &[String],
        names: &[String],
        games: &[Instance],
        fits: &[Vec<Option<hopper::browse::Fit>>],
    ) -> PopupMenu {
        use hopper::browse::{Fit, Plan};
        let many = files.len() > 1;
        // Per game: still looking, and what the batch would do there.
        let state: Vec<(bool, Plan)> = (0..games.len())
            .map(|g| {
                let col: Vec<Option<Fit>> = fits.iter().map(|row| row[g].clone()).collect();
                let items: Vec<(String, Fit)> = names.iter().cloned().zip(col.iter().flatten().cloned()).collect();
                (col.iter().any(Option::is_none), Plan::of(&items))
            })
            .collect();
        let can = |g: usize| !state[g].0 && !state[g].1.go.is_empty();
        let checking = state.iter().any(|(c, _)| *c);
        // Offered first; the rest keep their order after them.
        let mut order: Vec<usize> = (0..games.len()).filter(|&g| can(g)).collect();
        let none_fit = order.is_empty() && !checking;
        order.extend((0..games.len()).filter(|&g| !can(g)));
        if none_fit {
            sub = sub.label(if many { "No other instance fits these mods" } else { "No other instance fits this mod" });
        }
        for g in order {
            let game = &games[g];
            let name = game.name.clone();
            // The line under the name: why not, or how many fit.
            let note = if state[g].0 {
                "Checking…".to_string()
            } else if many {
                state[g].1.note(files.len(), game)
            } else {
                fits[0][g].as_ref().and_then(|f| f.reason(game)).unwrap_or_default()
            };
            let ok = can(g);
            let item = PopupMenuItem::element(move |_, cx| {
                v_flex()
                    .py_0p5()
                    .max_w(rems(20.))
                    .child(div().text_sm().truncate().child(name.clone()))
                    .when(!note.is_empty(), |d| {
                        d.child(div().text_xs().truncate().text_color(cx.theme().muted_foreground).child(note.clone()))
                    })
            })
            .icon(IconName::Download);
            sub = if ok {
                let (v, f, r) = (view.clone(), files.to_vec(), game.root.clone());
                sub.item(item.on_click(move |_, window, cx| {
                    v.update(cx, |this, cx| this.install_elsewhere(f.clone(), r.clone(), window, cx))
                }))
            } else {
                sub.item(item.disabled(true))
            };
        }
        sub
    }

    /// Gets the same mods into instance `to`: each from its source as the
    /// file made for `to`'s Minecraft and loader, else (same Minecraft and
    /// loader) a copy of the file. See `browse::install_same`. A mod that
    /// doesn't fit is left out, and the one result line says which.
    fn install_elsewhere(&mut self, files: Vec<String>, to: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let store = self.store.read(cx);
        let (Some(from), Some(into)) = (store.instance(&root).cloned(), store.instance(&to).cloned()) else { return };
        let what = match files.as_slice() {
            [f] => from.addon_by_file(f).map_or(f.clone(), |a| a.name.clone()),
            many => format!("{} mods", many.len()),
        };
        let allow = store.settings().allow_sources;
        let title = format!("Adding {what} to {}", into.name);
        store.spawn_instance_job(&to, title.clone(), move |job| {
            let mut into = into;
            crate::store::fresh(&mut into);
            let before = crate::store::Before::at(&into.root);
            let line = match files.as_slice() {
                [f] => hopper::browse::install_same(&from, f, &into, allow, job)?,
                _ => {
                    // One History row for the whole batch (the mods they needed
                    // included), so Undo there takes it back in one step too.
                    let _one = hopper::actor::batch(&into.root, hopper::actor::Who::you());
                    hopper::browse::install_many(&from, &files, &into, allow, job)?
                }
            };
            job.detail(line);
            job.show();
            Ok(crate::store::Msg::added(into.root.clone(), &before, None))
        });
        window.push_notification(Notification::info(title), cx);
    }
}

/// What a mod row's menu needs for its source items.
#[derive(Clone)]
pub(super) struct SrcMenu {
    pub(super) name: String,
    /// The source's chip label and page, when it follows one.
    pub(super) source: Option<(&'static str, String)>,
}
