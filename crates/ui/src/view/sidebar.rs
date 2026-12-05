//! The reference sidebar, with branches, remotes, tags, worktrees and stashes.

use super::stashes::stash_menu;
use super::worktrees::{worktree_menu, WorktreeCommand};
use super::*;
use crate::workspace::OpenRecent;
use components::{ContextMenu, MenuTarget};
use gitcrab_core::presentation::display_path;
use gitcrab_core::sidebar::{section, tree_rows, RefFilter, TreeRow};
use std::rc::Rc;

/// Horizontal inset shared by every sidebar row, header and the filter box.
const INSET: f32 = 8.;
/// Extra indent per folder level.
const INDENT: f32 = 14.;
const HEADER_HEIGHT: f32 = 28.;
const ROW_HEIGHT: f32 = 26.;
const WORKING_ROW_HEIGHT: f32 = geometry::SIZE_TARGET_REGULAR;
const ICON_SIZE: f32 = 14.;
/// Indent of folder rows and of entries, which clear the folders' disclosure arrows.
const FOLDER_INDENT: f32 = 4.;
const ENTRY_INDENT: f32 = 18.;
/// The least room an open section keeps below its header. A common choice is
/// 108px, but five open sections at that would overflow the sidebar of a
/// window at its minimum height.
const MIN_SECTION_BODY: f32 = 2. * ROW_HEIGHT;

struct SidebarSection {
    key: String,
    collapsed: bool,
    body: Div,
}

type EntryClick = Rc<dyn Fn(&mut GitCrab, &ClickEvent, &mut Window, &mut Context<GitCrab>)>;
type EntryMenu = Rc<dyn Fn(&mut Window, &mut App) -> ContextMenu>;
/// Builds the entry at an index of a section's shown labels, only once its
/// row scrolls into view. `None` once the snapshot no longer has it.
type EntryBuilder = Rc<dyn Fn(&GitCrab, usize, &mut Context<GitCrab>) -> Option<TreeEntry>>;

/// A worktree's uncommitted changes as added, modified and deleted counts, each
/// only when there are some.
fn change_counts(changes: gitcrab_core::git::WorktreeChanges) -> Div {
    let count = |n: usize, sign: &str, role: Role| {
        (n > 0).then(|| div().text_role(role).child(format!("{sign}{n}")))
    };
    div()
        .flex_none()
        .flex()
        .gap_1()
        .text_size(scaled(TEXT_SIZE_SMALL))
        // Centered small text rides 1px above the label's baseline.
        .pt(scaled(2.))
        .children(count(changes.added, "+", Role::StatusSuccessFg))
        .children(count(changes.modified, "~", Role::StatusWarningFg))
        .children(count(changes.deleted, "-", Role::ActionDiscardFg))
}

/// The reference a sidebar context menu acts on.
struct MenuReference {
    kind: ReferenceKind,
    /// What Checkout, Merge and Create branch resolve, a branch name or full ref.
    target: String,
    /// The short name people see and copy.
    label: String,
    tip: String,
    checked_out: bool,
}

/// A menu entry that runs `command` on `target` through the shared command model.
fn command_item(
    menu: ContextMenu,
    view: &MenuTarget<GitCrab>,
    commands: &CommandContext,
    command: Command,
    label: impl Into<SharedString>,
    target: String,
) -> ContextMenu {
    menu.item(
        label,
        command.availability(commands).enabled(),
        view.command(MenuCommand::Run(command, target)),
    )
}

/// Checkout, Merge, Pull and Push for a branch or tag, then Create branch and copy actions.
fn reference_menu(view: Entity<GitCrab>, reference: MenuReference) -> EntryMenu {
    Rc::new(move |w, cx| {
        let (commands, head, held, in_worktree) = view.update(cx, |v, cx| {
            let snapshot = v.state.snapshot.as_ref();
            let head = snapshot.and_then(|s| s.checked_out_branch().map(str::to_owned));
            let local = reference.kind == ReferenceKind::LocalBranch;
            let held = snapshot
                .filter(|_| local)
                .and_then(|s| gitcrab_core::worktree::holding(s, &reference.label))
                .map(|w| w.path.display().to_string());
            let in_worktree = local
                && snapshot.is_some_and(|s| {
                    s.worktrees
                        .iter()
                        .any(|w| w.branch.as_deref() == Some(reference.label.as_str()))
                });
            (v.command_context(w, cx), head, held, in_worktree)
        });
        let target_view = MenuTarget::new(w, view.downgrade());
        let MenuReference {
            kind,
            target,
            label,
            tip,
            checked_out,
        } = &reference;
        let mut menu = ContextMenu::new();
        if *checked_out {
            for command in [Command::Pull, Command::Push] {
                menu = command_item(
                    menu,
                    &target_view,
                    &commands,
                    command,
                    command.label(),
                    String::new(),
                );
            }
        } else {
            let into = head.as_deref().unwrap_or("HEAD");
            menu = match &held {
                Some(path) => menu.item(
                    format!("Open worktree from {label}"),
                    true,
                    target_view.command(MenuCommand::Worktree(WorktreeCommand::Open(path.clone()))),
                ),
                None => command_item(
                    menu,
                    &target_view,
                    &commands,
                    Command::Checkout,
                    format!("Checkout {label}"),
                    target.clone(),
                ),
            };
            menu = command_item(
                menu,
                &target_view,
                &commands,
                Command::Merge,
                format!("Merge {label} into {into}"),
                target.clone(),
            );
        }
        let noun = if *kind == ReferenceKind::Tag {
            "tag"
        } else {
            "branch"
        };
        menu = menu.separator().item(
            "Create branch here…",
            true,
            target_view.command(MenuCommand::CreateBranch(target.clone())),
        );
        if *kind != ReferenceKind::Tag && !in_worktree {
            menu = menu.item(
                format!("Create worktree from {label}"),
                true,
                target_view.command(MenuCommand::Worktree(WorktreeCommand::Create(Some(
                    label.clone(),
                )))),
            );
        }
        menu.separator()
            .copy(format!("Copy {noun} name"), label.clone())
            .copy("Copy commit SHA", tip.clone())
    })
}

/// A section header's menu, with one command such as Fetch for Remotes.
fn command_menu(view: Entity<GitCrab>, commands: &'static [Command]) -> EntryMenu {
    Rc::new(move |w, cx| {
        let context = view.update(cx, |v, cx| v.command_context(w, cx));
        let target = MenuTarget::new(w, view.downgrade());
        commands.iter().fold(ContextMenu::new(), |menu, &command| {
            command_item(
                menu,
                &target,
                &context,
                command,
                command.menu_label(),
                String::new(),
            )
        })
    })
}

/// One leaf of a slash-separated reference tree (branch, remote ref or tag).
struct TreeEntry {
    id: String,
    glyph: &'static str,
    current: bool,
    previewed: bool,
    tooltip: String,
    on_click: EntryClick,
    menu: EntryMenu,
}

impl GitCrab {
    fn toggle_collapsed(v: &mut Self, key: &str, w: &mut Window, cx: &mut Context<Self>) {
        if !v.preferences.collapsed.remove(key) {
            v.preferences.collapsed.insert(key.to_string());
        }
        v.persist_preferences(w, cx);
        cx.notify();
    }

    /// A section header, with a chevron, section icon, uppercase label and a right-aligned
    /// count.
    fn sidebar_header(
        &self,
        id: impl Into<ElementId>,
        glyph: &str,
        label: &str,
        count: String,
        collapsed: bool,
    ) -> ListRow {
        ListRow::new(id)
            .height(HEADER_HEIGHT)
            .inset(INSET)
            .tab_stop(!self.settings_open)
            .foreground(Role::TextSecondary)
            .font_weight(FontWeight::SEMIBOLD)
            .leading(disclosure(collapsed))
            .leading(icon(glyph).size(px(ICON_SIZE)))
            .label(label.to_uppercase())
            .trailing(
                div()
                    .flex_none()
                    .font_weight(FontWeight::NORMAL)
                    .text_role(Role::TextMuted)
                    .child(count),
            )
    }

    /// A small icon button at the right of a section header.
    fn header_button(&self, id: &'static str, glyph: &str, name: &'static str) -> Button {
        Button::new(id)
            .ghost()
            .icon(icon(glyph).size(px(ICON_SIZE)))
            .size(px(HEADER_HEIGHT - 6.))
            .px_0()
            .flex_none()
            .tab_stop(!self.settings_open)
            .tooltip(name)
            .set_disabled(false)
    }

    /// One reference section. An open section fills its slot from
    /// [`Self::sidebar_sections`] and scrolls on its own, so every section
    /// header stays in view.
    fn sidebar_section(&self, header: ListRow, collapsed: bool, body: impl IntoElement) -> Div {
        div()
            .flex()
            .flex_col()
            .map(|section| {
                if collapsed {
                    section.flex_none()
                } else {
                    section.flex_1().min_h_0()
                }
            })
            .child(divider())
            .child(header)
            .when(!collapsed, |section| section.child(body))
    }

    /// A section body of `count` rows of [`ROW_HEIGHT`] that builds only the
    /// rows in view, so a section costs what a screenful does however many
    /// rows it holds.
    fn virtual_rows(
        &self,
        id: &'static str,
        count: usize,
        row: impl Fn(&Self, usize, &mut Context<Self>) -> AnyElement + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let scroll = window
            .use_keyed_state(SharedString::from(format!("{id}-list")), cx, |_, _| {
                UniformListScrollHandle::new()
            })
            .read(cx)
            .clone();
        let overflowing = overflows_vertically(&scroll);
        let weak = cx.weak_entity();
        track_overflow(div(), &scroll, overflowing)
            .relative()
            .flex_1()
            .min_h_0()
            .child(
                uniform_list(id, count, move |range, _, cx| {
                    weak.update(cx, |v, cx| range.map(|i| row(v, i, cx)).collect::<Vec<_>>())
                        .unwrap_or_default()
                })
                .pb_1()
                .when(overflowing, |list| list.pr(SCROLLBAR_GUTTER))
                .track_scroll(&scroll)
                .size_full(),
            )
            .child(scrollbar_overlay(id, &scroll))
    }

    /// Holds a row's place while the snapshot it was listed from is replaced.
    fn missing_row() -> AnyElement {
        div().h(scaled(ROW_HEIGHT)).into_any_element()
    }

    /// Resizable. A collapsed section rides along under the open one above it,
    /// and the last open section takes what is left.
    fn sidebar_sections(&self, sections: Vec<SidebarSection>, cx: &mut Context<Self>) -> Div {
        let stack = div().flex_1().min_h_0().flex().flex_col();
        let Some(first_open) = sections.iter().position(|s| !s.collapsed) else {
            return stack.children(sections.into_iter().map(|s| s.body));
        };
        let mut leading = sections;
        let mut panels: Vec<(String, Vec<Div>)> = vec![];
        for section in leading.split_off(first_open) {
            match panels.last_mut() {
                Some((_, bodies)) if section.collapsed => bodies.push(section.body),
                _ => panels.push((section.key, vec![section.body])),
            }
        }
        let header = f32::from(type_size(cx, HEADER_HEIGHT)) + SEAM;
        let minimum = f32::from(type_size(cx, HEADER_HEIGHT + MIN_SECTION_BODY)) + SEAM;
        let keys: Vec<(String, f32)> = panels
            .iter()
            .map(|(key, bodies)| (key.clone(), (bodies.len() - 1) as f32 * header))
            .collect();
        let id = format!(
            "sidebar-sections-{}-{}",
            self.layout_revision,
            keys.iter()
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        );
        let last = panels.len() - 1;
        let panels = panels
            .into_iter()
            .enumerate()
            .map(|(index, (key, bodies))| {
                let riders = (bodies.len() - 1) as f32 * header;
                let saved = (index < last)
                    .then(|| self.preferences.section_heights.get(&key))
                    .flatten();
                resizable_panel()
                    .size_range(px(minimum + riders)..Pixels::MAX)
                    .flex_basis(px(saved.map_or(0., |height| height + riders)))
                    .when(saved.is_some(), |panel| panel.flex_grow_0())
                    .child(div().size_full().flex().flex_col().children(bodies))
            });
        stack.children(leading.into_iter().map(|s| s.body)).child(
            v_resizable(SharedString::from(id))
                .on_resize(cx.listener(
                    move |v, state: &Entity<gpui::component::resizable::ResizableState>, w, cx| {
                        for ((key, riders), size) in keys.iter().zip(state.read(cx).sizes()) {
                            v.preferences
                                .section_heights
                                .insert(key.clone(), f32::from(*size) - riders);
                        }
                        v.persist_preferences(w, cx);
                        cx.notify();
                    },
                ))
                .children(panels),
        )
    }

    /// Folder rows and leaf rows for one reference kind, indented per depth.
    ///
    /// `labels` are slash-separated names. Every segment but the last becomes
    /// a folder row. Only rows in view are built, so a section of tens of
    /// thousands of references costs what a screenful does.
    #[allow(clippy::too_many_arguments)]
    fn sidebar_tree<'a>(
        &self,
        id: &'static str,
        scope: &str,
        labels: impl IntoIterator<Item = &'a str>,
        filtering: bool,
        entry: EntryBuilder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let rows = tree_rows(
            &self.state.path,
            scope,
            labels,
            &self.preferences.collapsed,
            filtering,
        );
        self.virtual_rows(
            id,
            rows.len(),
            move |v, i, cx| v.sidebar_tree_row(&rows[i], &entry, cx),
            window,
            cx,
        )
    }

    fn sidebar_tree_row(
        &self,
        row: &TreeRow,
        entry: &EntryBuilder,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (index, depth, leaf) = match row {
            TreeRow::Folder {
                key,
                depth,
                name,
                path: _,
                collapsed,
            } => {
                let key = key.clone();
                return ListRow::new(SharedString::from(format!("folder-{key}")))
                    .height(ROW_HEIGHT)
                    .inset(INSET)
                    .indent(FOLDER_INDENT + (depth - 1) as f32 * INDENT)
                    .tab_stop(!self.settings_open)
                    .foreground(Role::TextSecondary)
                    .leading(disclosure(*collapsed))
                    .leading(
                        icon("folder")
                            .size(px(ICON_SIZE))
                            .text_role(Role::TextMuted),
                    )
                    .label(format!("{name}/"))
                    .on_click(
                        cx.listener(move |v, _, w, cx| Self::toggle_collapsed(v, &key, w, cx)),
                    )
                    .into_any_element();
            }
            TreeRow::Leaf { index, depth, name } => (*index, *depth, name.clone()),
        };
        let Some(TreeEntry {
            id,
            glyph,
            current,
            previewed,
            tooltip,
            on_click,
            menu,
        }) = entry(self, index, cx)
        else {
            return Self::missing_row();
        };
        let lead = if previewed { "eye" } else { glyph };
        ListRow::new(SharedString::from(id))
            .height(ROW_HEIGHT)
            .inset(INSET)
            .indent(ENTRY_INDENT + depth as f32 * INDENT)
            .tab_stop(!self.settings_open)
            .foreground(if current || previewed {
                Role::TextDefault
            } else {
                Role::TextMuted
            })
            .leading(icon(lead).size(px(ICON_SIZE)).text_role(if previewed {
                Role::ActionPrimary
            } else {
                Role::TextMuted
            }))
            .label(leaf)
            .when(current, |row| {
                row.trailing(
                    icon("check")
                        .size(px(ICON_SIZE))
                        .text_role(Role::StatusSuccessFg),
                )
                .font_weight(FontWeight::SEMIBOLD)
            })
            .when(current && !previewed, |row| {
                row.background(Role::StatusSuccessBg)
            })
            .when(previewed, |row| row.font_weight(FontWeight::SEMIBOLD))
            .highlighted(previewed)
            .tooltip(tooltip)
            .on_click(cx.listener(move |v, e: &ClickEvent, w, cx| on_click(v, e, w, cx)))
            .context_menu(move |w, cx| menu(w, cx))
            .into_any_element()
    }

    fn worktree_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(worktree) = self
            .state
            .snapshot
            .as_ref()
            .and_then(|s| s.worktrees.get(index))
        else {
            return Self::missing_row();
        };
        let path = worktree.path.display().to_string();
        let can_open = !worktree.current && !worktree.prunable;
        let mut tooltip = display_path(&path);
        if worktree.prunable {
            tooltip.push_str(" (missing)");
        }
        let row = ListRow::new(SharedString::from(format!("worktree-{path}")))
            .height(ROW_HEIGHT)
            .inset(INSET)
            .indent(ENTRY_INDENT)
            .tab_stop(!self.settings_open)
            .foreground(if worktree.current {
                Role::TextDefault
            } else {
                Role::TextMuted
            })
            .leading(
                icon("folder-git-2")
                    .size(px(ICON_SIZE))
                    .text_role(Role::TextMuted),
            )
            .content(
                div()
                    .flex()
                    .gap_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w_full()
                            .truncate()
                            .child(worktree.label()),
                    )
                    .when_some(
                        if worktree.prunable {
                            Some("missing".to_owned())
                        } else {
                            worktree.detail()
                        },
                        |content, folder| {
                            content.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::NORMAL)
                                    .text_role(Role::TextMuted)
                                    .child(folder),
                            )
                        },
                    ),
            )
            .when_some(
                worktree.changes.filter(|c| !c.is_empty()),
                |row, changes| row.trailing(change_counts(changes)),
            )
            .when(worktree.locked, |row| {
                row.trailing(icon("lock").size(px(ICON_SIZE)).text_role(Role::TextMuted))
            })
            .when(worktree.current, |row| {
                row.trailing(
                    icon("check")
                        .size(px(ICON_SIZE))
                        .text_role(Role::StatusSuccessFg),
                )
                .font_weight(FontWeight::SEMIBOLD)
                .background(Role::StatusSuccessBg)
            })
            .tooltip(tooltip)
            .context_menu({
                // Reads the snapshot as the menu opens, so no row holds a copy.
                let view = cx.weak_entity();
                let worktree = worktree.clone();
                move |w, cx| {
                    let Some(entity) = view.upgrade() else {
                        return ContextMenu::new();
                    };
                    match &entity.read(cx).state.snapshot {
                        Some(snapshot) => worktree_menu(view.clone(), &worktree, snapshot, w),
                        None => ContextMenu::new(),
                    }
                }
            });
        if can_open {
            row.on_click(move |e: &ClickEvent, w, cx| {
                if e.click_count() == 2 {
                    w.dispatch_action(Box::new(OpenRecent(path.clone())), cx);
                }
            })
            .into_any_element()
        } else {
            row.into_any_element()
        }
    }

    fn stash_row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(stash) = self
            .state
            .snapshot
            .as_ref()
            .and_then(|s| s.stashes.get(index))
        else {
            return Self::missing_row();
        };
        let id = stash.id.clone();
        let selected = self.state.selected.as_ref() == Some(&stash.id);
        let (own, branch) = stash.parts();
        let tooltip = match (own, branch) {
            (_, None) => own.to_owned(),
            ("", Some(branch)) => format!("On: {branch}"),
            (_, Some(branch)) => format!("{own} on: {branch}"),
        };
        let name = div()
            .flex()
            .gap_1()
            .min_w_0()
            .when(!own.is_empty(), |name| {
                name.child(
                    div()
                        .flex_shrink_0()
                        .max_w_full()
                        .truncate()
                        .child(own.to_owned()),
                )
            })
            .when_some(branch, |name, branch| {
                name.child(div().flex_none().child("on:")).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::NORMAL)
                        .text_size(scaled(TEXT_SIZE_SMALL))
                        .text_role(Role::TextMuted)
                        // The dark theme's disabled grey equals muted.
                        .opacity(0.7)
                        .child(branch.to_owned()),
                )
            });
        ListRow::new(SharedString::from(format!("stash-{id}")))
            .height(ROW_HEIGHT)
            .inset(INSET)
            .indent(ENTRY_INDENT)
            .tab_stop(!self.settings_open)
            .foreground(Role::TextMuted)
            .leading(icon("stash").size(px(ICON_SIZE)).text_role(Role::TextMuted))
            .content(name)
            .highlighted(selected)
            .tooltip(tooltip)
            .on_click(cx.listener(move |v, _, w, cx| v.activate_commit(id.clone(), w, cx)))
            .context_menu({
                let view = cx.weak_entity();
                let stash = stash.clone();
                move |w, _| stash_menu(view.clone(), &stash, w)
            })
            .into_any_element()
    }

    pub(super) fn sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.state.snapshot.is_none() {
            return div()
                .size_full()
                .bg_role(Role::SurfaceNav)
                .into_any_element();
        }
        let changes = self
            .state
            .snapshot
            .as_ref()
            .map(|s| s.status.len())
            .unwrap_or(0);
        let filter = RefFilter::new(&self.reference_search.read(cx).value());
        let view = cx.entity();
        let nav = div();
        #[cfg(feature = "native-evidence")]
        let nav = nav.on_children_prepainted(|bounds, _, _| {
            if let Some(path) = std::env::var_os("GITCRAB_SIDEBAR_LAYOUT_PROBE") {
                if let [filter, working, local, ..] = bounds.as_slice() {
                    let data = serde_json::json!({
                        "above": f32::from(working.top() - filter.bottom()),
                        "below": f32::from(local.top() - working.bottom()),
                        "row_height": f32::from(working.size.height),
                        "units": "logical pixels"
                    });
                    let _ = std::fs::write(path, serde_json::to_vec(&data).unwrap());
                }
            }
        });
        let mut nav = nav
            .id("navigation")
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div().flex_none().px(scaled(INSET)).py(scaled(INSET)).child(
                    Input::new(&self.reference_search)
                        .h(scaled(CONTROL_HEIGHT))
                        .disabled(self.settings_open),
                ),
            )
            .child(
                ListRow::new("working")
                    .height(WORKING_ROW_HEIGHT)
                    .inset(INSET)
                    .tab_stop(!self.settings_open)
                    .leading(icon("changes").size(px(ICON_SIZE)))
                    .label("Working changes")
                    .trailing(Badge::role(
                        changes.to_string(),
                        if changes > 0 {
                            Role::ActionPrimary
                        } else {
                            Role::TextMuted
                        },
                    ))
                    .highlighted(self.state.selected.is_none())
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.select(None, w, cx);
                        v.close_references(w, cx);
                    }))
                    .context_menu({
                        let menu = command_menu(view.clone(), &[Command::Stash, Command::PopStash]);
                        move |w, cx| menu(w, cx)
                    }),
            );
        if let Some(s) = &self.state.snapshot {
            let filtering = filter.is_active();

            // Local branches.
            let local = section(
                &self.state.path,
                "",
                s.branches.iter().map(|b| b.name.as_str()),
                &self.preferences.collapsed,
                &filter,
            );
            let shown_branches = Rc::new(local.visible.clone());
            let local_entry: EntryBuilder = Rc::new(move |v, i, cx| {
                let s = v.state.snapshot.as_ref()?;
                let branch = s.branches.get(*shown_branches.get(i)?)?;
                let name = branch.name.clone();
                let current = s.checked_out_branch() == Some(name.as_str());
                let previewed = v.state.is_previewing(ReferenceKind::LocalBranch, &name);
                let menu = reference_menu(
                    cx.entity(),
                    MenuReference {
                        kind: ReferenceKind::LocalBranch,
                        target: name.clone(),
                        label: name.clone(),
                        tip: branch.tip.clone(),
                        checked_out: current,
                    },
                );
                Some(TreeEntry {
                    menu,
                    id: format!("local-branch-{name}"),
                    glyph: "branch",
                    current,
                    previewed,
                    tooltip: name.clone(),
                    on_click: Rc::new(move |v, e, w, cx| {
                        let held = v.state.snapshot.as_ref().and_then(|s| {
                            gitcrab_core::worktree::holding(s, &name)
                                .map(|w| w.path.display().to_string())
                        });
                        match (e.click_count(), held) {
                            (2, Some(path)) => w.dispatch_action(Box::new(OpenRecent(path)), cx),
                            (2, None) => v.run_operation(Operation::Checkout, name.clone(), w, cx),
                            _ => v.preview_ref(ReferenceKind::LocalBranch, &name, w, cx),
                        }
                    }),
                })
            });
            let local_key = local.key.clone();
            let header = self
                .sidebar_header(
                    "local-branches",
                    "local",
                    "Local",
                    local.count,
                    local.collapsed,
                )
                .on_click(
                    cx.listener(move |v, _, w, cx| Self::toggle_collapsed(v, &local_key, w, cx)),
                )
                .context_menu({
                    let menu = command_menu(view.clone(), &[Command::CreateBranch]);
                    move |w, cx| menu(w, cx)
                });
            let tree = self.sidebar_tree(
                "sidebar-local",
                "",
                local.visible.iter().map(|&i| s.branches[i].name.as_str()),
                filtering,
                local_entry,
                window,
                cx,
            );
            let mut sections = vec![SidebarSection {
                body: self.sidebar_section(header, local.collapsed, tree),
                key: local.key,
                collapsed: local.collapsed,
            }];

            // Remotes and tags.
            let header_menus: [&'static [Command]; 2] = [&[Command::Fetch], &[]];
            for ((kind, scroll_id, glyph, ref_kind, refs), header_commands) in [
                (
                    "Remotes",
                    "sidebar-remotes",
                    "remote",
                    ReferenceKind::Remote,
                    &s.remote_refs,
                ),
                ("Tags", "sidebar-tags", "tag", ReferenceKind::Tag, &s.tags),
            ]
            .into_iter()
            .zip(header_menus)
            {
                let shown = section(
                    &self.state.path,
                    kind,
                    refs.iter().map(|r| r.label.as_str()),
                    &self.preferences.collapsed,
                    &filter,
                );
                let shown_refs = Rc::new(shown.visible.clone());
                let entry: EntryBuilder = Rc::new(move |v, i, cx| {
                    let s = v.state.snapshot.as_ref()?;
                    let refs = match ref_kind {
                        ReferenceKind::Remote => &s.remote_refs,
                        _ => &s.tags,
                    };
                    let reference = refs.get(*shown_refs.get(i)?)?;
                    let name = reference.full_name.clone();
                    let menu = reference_menu(
                        cx.entity(),
                        MenuReference {
                            kind: ref_kind,
                            target: name.clone(),
                            label: reference.label.clone(),
                            tip: reference.tip.clone(),
                            checked_out: false,
                        },
                    );
                    Some(TreeEntry {
                        menu,
                        id: format!("{kind}-{name}"),
                        glyph,
                        current: false,
                        previewed: v.state.is_previewing(ref_kind, &name),
                        tooltip: name.clone(),
                        on_click: Rc::new(move |v, e, w, cx| {
                            if ref_kind == ReferenceKind::Remote && e.click_count() == 2 {
                                v.run_operation(Operation::Checkout, name.clone(), w, cx);
                            } else {
                                v.preview_ref(ref_kind, &name, w, cx);
                            }
                        }),
                    })
                });
                let key = shown.key.clone();
                let header = self
                    .sidebar_header(
                        SharedString::from(format!("ref-heading-{kind}")),
                        glyph,
                        kind,
                        shown.count,
                        shown.collapsed,
                    )
                    .on_click(
                        cx.listener(move |v, _, w, cx| Self::toggle_collapsed(v, &key, w, cx)),
                    )
                    .when(!header_commands.is_empty(), |header| {
                        let menu = command_menu(view.clone(), header_commands);
                        header.context_menu(move |w, cx| menu(w, cx))
                    });
                let tree = self.sidebar_tree(
                    scroll_id,
                    kind,
                    shown.visible.iter().map(|&i| refs[i].label.as_str()),
                    filtering,
                    entry,
                    window,
                    cx,
                );
                sections.push(SidebarSection {
                    body: self.sidebar_section(header, shown.collapsed, tree),
                    key: shown.key,
                    collapsed: shown.collapsed,
                });
            }

            // Worktrees.
            // The filter box is one line, so a newline keeps a query from
            // matching across the branch and folder names.
            let searchable: Vec<String> = s
                .worktrees
                .iter()
                .map(|w| format!("{}\n{}", w.label(), w.folder()))
                .collect();
            let shown = section(
                &self.state.path,
                "Worktrees",
                searchable.iter().map(String::as_str),
                &self.preferences.collapsed,
                &filter,
            );
            let shown_worktrees = Rc::new(shown.visible.clone());
            let rows = self.virtual_rows(
                "sidebar-worktrees",
                shown_worktrees.len(),
                move |v, i, cx| v.worktree_row(shown_worktrees[i], cx),
                window,
                cx,
            );
            let key = shown.key.clone();
            let header_focus = window
                .use_keyed_state("worktrees-header-focus", cx, |_, cx| cx.focus_handle())
                .read(cx)
                .clone();
            // Collapsing moves the header to another container, where its hover
            // tracking starts over; keying by that keeps this flag from going stale.
            let header_hovered = window.use_keyed_state(
                SharedString::from(format!("worktrees-header-hovered-{}", shown.collapsed)),
                cx,
                |_, _| false,
            );
            let show_actions = *header_hovered.read(cx)
                || (window.last_input_was_keyboard() && header_focus.contains_focused(window, cx));
            let header = self
                .sidebar_header(
                    "ref-heading-Worktrees",
                    "folder-git-2",
                    "Worktrees",
                    shown.count,
                    shown.collapsed,
                )
                .on_click(cx.listener(move |v, _, w, cx| Self::toggle_collapsed(v, &key, w, cx)))
                .track_focus(&header_focus)
                .on_hover(move |hovered, _, cx| {
                    header_hovered.update(cx, |state, cx| {
                        *state = *hovered;
                        cx.notify();
                    })
                })
                .when(show_actions, |header| {
                    header.end(
                        div()
                            .flex()
                            .items_center()
                            .gap_0p5()
                            // Text sits below its line box's center, so drop the
                            // centered icons 1px to line up with the label and count.
                            .pt(scaled(2.))
                            .child(
                                self.header_button("worktree-add", "plus", "Add a new worktree")
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        cx.stop_propagation();
                                        v.create_worktree(None, w, cx)
                                    })),
                            )
                            .child(
                                self.header_button("worktree-refresh", "refresh", "Refresh WIPs")
                                    .set_disabled(s.worktrees.len() <= 1)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        cx.stop_propagation();
                                        v.refresh(&Refresh, w, cx)
                                    })),
                            ),
                    )
                });
            sections.push(SidebarSection {
                body: self.sidebar_section(header, shown.collapsed, rows),
                key: shown.key,
                collapsed: shown.collapsed,
            });

            // Stashes. The section hides when there are none.
            if !s.stashes.is_empty() {
                let shown = section(
                    &self.state.path,
                    "Stashes",
                    s.stashes.iter().map(|stash| stash.message.as_str()),
                    &self.preferences.collapsed,
                    &filter,
                );
                let shown_stashes = Rc::new(shown.visible.clone());
                let rows = self.virtual_rows(
                    "sidebar-stashes",
                    shown_stashes.len(),
                    move |v, i, cx| v.stash_row(shown_stashes[i], cx),
                    window,
                    cx,
                );
                let key = shown.key.clone();
                let header = self
                    .sidebar_header(
                        "ref-heading-Stashes",
                        "stash",
                        "Stashes",
                        shown.count,
                        shown.collapsed,
                    )
                    .on_click(
                        cx.listener(move |v, _, w, cx| Self::toggle_collapsed(v, &key, w, cx)),
                    )
                    .context_menu({
                        let menu = command_menu(view.clone(), &[Command::Stash, Command::PopStash]);
                        move |w, cx| menu(w, cx)
                    });
                sections.push(SidebarSection {
                    body: self.sidebar_section(header, shown.collapsed, rows),
                    key: shown.key,
                    collapsed: shown.collapsed,
                });
            }
            nav = nav.child(self.sidebar_sections(sections, cx));
        }
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg_role(Role::SurfaceNav)
            .overflow_hidden()
            .child(nav)
            .into_any_element()
    }
}
