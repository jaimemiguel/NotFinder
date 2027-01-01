//! File-operation commands (spec 20, 21, 22): the keyboard and menu-bar
//! actions act on the active pane's selection (else its focused item);
//! context-menu commands carry their targets. Copies and moves are in
//! `file_ops_transfer.rs`, the Trash and deleting in `file_ops_trash.rs`,
//! tags in `file_ops_tags.rs`, the context menus in `file_ops_menu.rs`.

use std::path::{Path, PathBuf};

use gpui::{prelude::*, App, AppContext, Context, Div, Stateful, Window};
use nf_core::ops::create::{self, NewKind};
use nf_core::ops::journal::{items, new_label, rename_label};
use nf_core::ops::undo::Direction;
use nf_core::ops::{Mode, Record, Step};
use nf_i18n::tf;

use super::overlays::Placement;
use super::Workspace;
use crate::actions::file_ops::{self as fa, Command, DropFiles, FileCommand, TagPlace, TrashFiles};
use crate::dialogs::batch_rename::BatchRenameDialog;
use crate::ops::open::{open_now, Opened};
use crate::ops::{history, messages, run_job};
use crate::pane::TabLocation;

pub(super) fn register(element: Stateful<Div>, cx: &mut Context<Workspace>) -> Stateful<Div> {
    element
        .on_action(cx.listener(|ws, _: &fa::CopyFiles, _, cx| {
            let targets = ws.targets(cx);
            ws.put_on_pasteboard(targets, false, cx)
        }))
        .on_action(cx.listener(|ws, _: &fa::CutFiles, _, cx| {
            let targets = ws.targets(cx);
            ws.put_on_pasteboard(targets, true, cx)
        }))
        .on_action(
            cx.listener(|ws, _: &fa::PasteFiles, window, cx| ws.paste(None, false, window, cx)),
        )
        .on_action(cx.listener(|ws, _: &fa::MovePastedFilesHere, window, cx| {
            ws.paste(None, true, window, cx)
        }))
        .on_action(cx.listener(|ws, _: &fa::CopyPath, _, cx| {
            let target = ws.focused_target(cx).into_iter().collect();
            ws.copy_paths(target, cx)
        }))
        .on_action(cx.listener(|ws, _: &fa::Duplicate, _, cx| {
            let targets = ws.targets(cx);
            ws.duplicate(targets, cx)
        }))
        .on_action(cx.listener(|ws, _: &fa::NewFolder, _, cx| ws.create_new(NewKind::Folder, cx)))
        .on_action(cx.listener(|ws, _: &fa::NewFile, _, cx| ws.create_new(NewKind::File, cx)))
        .on_action(cx.listener(|ws, _: &fa::Rename, _, cx| {
            ws.with_active_listing(cx, |l, cx| l.start_rename_focused(cx))
        }))
        .on_action(cx.listener(|ws, _: &fa::BatchRename, window, cx| {
            let targets = ws.targets(cx);
            ws.batch_rename(targets, window, cx)
        }))
        .on_action(cx.listener(|ws, _: &fa::MakeAlias, _, cx| {
            if let Some(target) = ws.focused_target(cx) {
                ws.make_alias(target, cx)
            }
        }))
        .on_action(cx.listener(|ws, _: &fa::MakeSymlink, _, cx| {
            let targets = ws.targets(cx);
            ws.make_symlinks(targets, cx)
        }))
        .on_action(cx.listener(|ws, _: &fa::Compress, _, cx| {
            let target = ws.focused_target(cx).into_iter().collect();
            ws.compress(target, cx)
        }))
        .on_action(cx.listener(|ws, _: &fa::EditTags, window, cx| {
            let targets = ws.targets(cx);
            let focused = ws.focused_target(cx).filter(|path| targets.contains(path));
            if let Some(at) = focused.or_else(|| targets.first().cloned()) {
                ws.edit_tags(targets, TagPlace::Item(at), window, cx)
            }
        }))
        .on_action(cx.listener(|ws, _: &fa::MoveToTrash, window, cx| {
            let targets = ws.targets(cx);
            ws.request_trash(targets, window, cx)
        }))
        .on_action(cx.listener(|ws, _: &fa::DeleteImmediately, window, cx| {
            let targets = ws.targets(cx);
            ws.confirm_delete(targets, window, cx)
        }))
        .on_action(cx.listener(|ws, _: &fa::EmptyTrash, window, cx| ws.empty_trash(window, cx)))
        .on_action(cx.listener(|ws, action: &TrashFiles, window, cx| {
            ws.trash_dropped(action.paths.clone(), window, cx)
        }))
        .on_action(cx.listener(|ws, _: &fa::Undo, _, cx| ws.undo_redo(Direction::Undo, cx)))
        .on_action(cx.listener(|ws, _: &fa::Redo, _, cx| ws.undo_redo(Direction::Redo, cx)))
        .on_action(cx.listener(|ws, _: &fa::RevealInFinder, _, cx| {
            if let Some(target) = ws.focused_target(cx) {
                reveal(vec![target], cx)
            }
        }))
        .on_action(cx.listener(|ws, _: &fa::Share, window, cx| {
            let targets = ws.targets(cx);
            let at = window.mouse_position();
            share(&targets, (f32::from(at.x), f32::from(at.y)), window)
        }))
        .on_action(cx.listener(|ws, _: &fa::ShowContextMenu, window, cx| {
            let pane = ws.active_pane().clone();
            let item = ws
                .active_listing(cx)
                .and_then(|l| l.read(cx).context_focus());
            let disk_usage = ws.active_tab(cx).read(cx).disk_usage().cloned();
            let duplicates = ws.active_tab(cx).read(cx).duplicates().cloned();
            let at = pointer_position(window);
            match (disk_usage, duplicates) {
                (Some(view), _) => view.update(cx, |v, cx| v.show_selection_menu(at, cx)),
                (None, Some(view)) => view.update(cx, |v, cx| v.show_selection_menu(at, cx)),
                (None, None) => ws.show_file_menu(&pane, at, item, window, cx),
            }
        }))
        .on_action(cx.listener(|ws, action: &FileCommand, window, cx| {
            ws.run_command(action.clone(), window, cx)
        }))
        .on_action(cx.listener(|ws, action: &DropFiles, window, cx| {
            let force = if action.force_copy {
                Some(Mode::Copy)
            } else if action.force_move {
                Some(Mode::Move)
            } else {
                None
            };
            if ws.deliver_dropped(&action.dest, force, window, cx) {
                return;
            }
            ws.drop_files(action.paths.clone(), action.dest.clone(), force, window, cx)
        }))
}

/// Where a menu opened from the keyboard goes: at the pointer, or near the
/// top left when that is outside the window.
pub(super) fn pointer_position(window: &Window) -> gpui::Point<gpui::Pixels> {
    let size = window.viewport_size();
    let at = window.mouse_position();
    let inside =
        at.x > gpui::px(0.) && at.y > gpui::px(0.) && at.x < size.width && at.y < size.height;
    if inside {
        at
    } else {
        gpui::point(gpui::px(260.), gpui::px(160.))
    }
}

/// Locations whose items are files on this Mac: local folders (flat view
/// included), search results, Recents and the Trash.
fn shows_local_items(location: &TabLocation) -> bool {
    location.has_mac_items()
}

fn reveal(paths: Vec<PathBuf>, cx: &mut App) {
    cx.background_executor()
        .spawn(async move { nf_macos::reveal_in_finder(&paths) })
        .detach();
}

fn share(paths: &[PathBuf], at: (f32, f32), window: &Window) {
    if paths.is_empty() {
        return;
    }
    if let Some(view) = crate::ops::ns_view(window) {
        // SAFETY: the window's own content view, on the main thread.
        unsafe { nf_macos::open_with::show_share_picker(view, paths, (at.0 as f64, at.1 as f64)) };
    }
}

/// Remembered left-side item for the two-step "Select Left for Compare" workflow.
#[derive(Default)]
struct CompareLeft(Option<PathBuf>);

impl gpui::Global for CompareLeft {}

pub(super) fn compare_left(cx: &App) -> Option<PathBuf> {
    cx.try_global::<CompareLeft>().and_then(|c| c.0.clone())
}
impl Workspace {
    pub(super) fn with_active_listing(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut crate::listing::Listing, &mut Context<crate::listing::Listing>),
    ) {
        if let Some(listing) = self.active_listing(cx) {
            listing.update(cx, f);
        }
    }

    /// The active tab's folder, if it is a local folder.
    pub(super) fn active_folder(&self, cx: &App) -> Option<PathBuf> {
        self.active_tab(cx)
            .read(cx)
            .location()
            .local_path()
            .map(Path::to_path_buf)
    }

    /// Where new items and pastes go: the active tab's folder, in Column
    /// view the focused column's folder (spec 12).
    pub(super) fn target_folder(&self, cx: &App) -> Option<PathBuf> {
        self.active_listing(cx)
            .and_then(|l| l.read(cx).target_folder())
            .or_else(|| self.active_folder(cx))
    }

    /// Keyboard targets: the selection of the active pane, else its
    /// focused item, sorted by path (local folders, search results, Recents
    /// and the Trash, whose items are files on this Mac).
    pub(super) fn targets(&self, cx: &App) -> Vec<PathBuf> {
        if let Some(view) = self.active_tab(cx).read(cx).disk_usage() {
            return view.read(cx).selected_paths();
        }
        if let Some(view) = self.active_tab(cx).read(cx).duplicates() {
            return view.read(cx).selected_paths();
        }
        let Some(listing) = self.active_listing(cx) else {
            return Vec::new();
        };
        let listing = listing.read(cx);
        if !shows_local_items(listing.location()) {
            return Vec::new();
        }
        let mut paths: Vec<PathBuf> = listing
            .selected_entries()
            .iter()
            .map(|e| e.path.clone())
            .collect();
        if paths.is_empty() {
            paths.extend(listing.focused_entry().map(|e| e.path.clone()));
        }
        paths.sort();
        paths
    }

    /// How many duplicate sets of the active duplicates tab `targets` would
    /// leave without a copy, and the set's name when it is one (spec 40
    /// F29). `(0, None)` in any other tab.
    pub(super) fn whole_duplicate_sets(
        &self,
        targets: &[PathBuf],
        cx: &App,
    ) -> (usize, Option<String>) {
        match self.active_tab(cx).read(cx).duplicates() {
            Some(view) => view.read(cx).whole_sets(targets),
            None => (0, None),
        }
    }

    /// The focused item of the active pane (single-item keyboard actions).
    pub(super) fn focused_target(&self, cx: &App) -> Option<PathBuf> {
        if let Some(view) = self.active_tab(cx).read(cx).disk_usage() {
            return view.read(cx).selected_paths().into_iter().next();
        }
        if let Some(view) = self.active_tab(cx).read(cx).duplicates() {
            let view = view.read(cx);
            return view
                .selected_entry()
                .map(|e| e.path)
                .or_else(|| view.selected_paths().into_iter().next());
        }
        let listing = self.active_listing(cx)?;
        let listing = listing.read(cx);
        if !shows_local_items(listing.location()) {
            return None;
        }
        listing
            .focused_entry()
            .or_else(|| listing.selected_entries().first().copied())
            .map(|e| e.path.clone())
    }

    /// In split view: the other pane's folder, when it is a local folder
    /// other than this pane's.
    pub(super) fn other_pane_folder(&self, cx: &App) -> Option<PathBuf> {
        if self.panes.len() < 2 {
            return None;
        }
        let other = (self.active_pane + 1) % self.panes.len();
        let folder = self.panes[other]
            .read(cx)
            .active_tab()
            .read(cx)
            .location()
            .local_path()?
            .to_path_buf();
        (Some(&folder) != self.active_folder(cx).as_ref()).then_some(folder)
    }

    /// Re-list the visible folder of every pane.
    pub(super) fn refresh_panes(&mut self, cx: &mut Context<Self>) {
        for pane in self.panes.clone() {
            if let Some(listing) = pane.read(cx).active_listing(cx) {
                listing.update(cx, |l, cx| l.reload(cx));
            }
        }
        self.inspector.update(cx, |i, cx| i.read_tags_again(cx));
    }

    /// Select `placed` in every pane whose folder holds them (F09).
    pub(super) fn select_in_panes(&mut self, placed: &[PathBuf], cx: &mut Context<Self>) {
        for pane in self.panes.clone() {
            let Some(listing) = pane.read(cx).active_listing(cx) else {
                continue;
            };
            let Some(folder) = listing
                .read(cx)
                .location()
                .local_path()
                .map(Path::to_path_buf)
            else {
                continue;
            };
            let names: Vec<String> = placed
                .iter()
                .filter(|p| p.parent() == Some(folder.as_path()))
                .map(|p| nf_core::entry::display_name(p))
                .collect();
            // Not only some of them while two folders are compared with their
            // subfolders.
            let some = names.len() < placed.len() && listing.read(cx).lists_subfolders();
            if !names.is_empty() && !some {
                listing.update(cx, |l, cx| l.select_names(names, cx));
            }
        }
    }

    fn put_on_pasteboard(&mut self, targets: Vec<PathBuf>, cut: bool, cx: &mut Context<Self>) {
        if targets.is_empty() {
            return;
        }
        let n = targets.len();
        crate::ops::ops(cx).update(cx, |ops, cx| ops.put_files(targets, cut, cx));
        crate::notices::show(cx, messages::clipboard_notice(cut, n));
    }

    fn copy_filenames(&mut self, targets: Vec<PathBuf>, cx: &mut Context<Self>) {
        if targets.is_empty() {
            return;
        }
        let text: Vec<String> = targets
            .iter()
            .map(|p| nf_core::entry::display_name(p))
            .collect();
        nf_macos::pasteboard::write_text(&text.join("\n"));
        let msg = if targets.len() == 1 {
            "Filename copied".to_string()
        } else {
            format!("{} filenames copied", targets.len())
        };
        crate::notices::show(cx, msg);
    }

    fn open_in_terminal_app(
        &mut self,
        targets: Vec<PathBuf>,
        app: &'static str,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = targets.into_iter().next() else {
            return;
        };
        let folder = if target.is_dir() {
            target
        } else {
            target
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or(target)
        };
        cx.spawn(async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    std::process::Command::new("/usr/bin/open")
                        .arg("-a")
                        .arg(app)
                        .arg(&folder)
                        .output()
                })
                .await;
            if let Ok(output) = result {
                if !output.status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let detail = stderr.trim();
                    let msg = if detail.is_empty() {
                        format!("Couldn't open {app}")
                    } else {
                        format!("Couldn't open {app}: {detail}")
                    };
                    cx.update(|cx| crate::notices::show_error(cx, msg)).ok();
                }
            } else if let Err(e) = result {
                cx.update(|cx| crate::notices::show_error(cx, format!("Couldn't open {app}: {e}")))
                    .ok();
            }
        })
        .detach();
    }

    fn copy_parent_paths(&mut self, targets: Vec<PathBuf>, cx: &mut Context<Self>) {
        if targets.is_empty() {
            return;
        }
        let mut seen = Vec::new();
        for p in &targets {
            if let Some(parent) = p.parent() {
                let s = parent.display().to_string();
                if !seen.contains(&s) {
                    seen.push(s);
                }
            }
        }
        if seen.is_empty() {
            return;
        }
        nf_macos::pasteboard::write_text(&seen.join("\n"));
        let msg = if seen.len() == 1 {
            "Parent folder path copied".to_string()
        } else {
            format!("{} parent folder paths copied", seen.len())
        };
        crate::notices::show(cx, msg);
    }

    fn pick_and_transfer(
        &mut self,
        targets: Vec<PathBuf>,
        mode: Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        let start = targets
            .first()
            .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
            .or_else(|| self.target_folder(cx))
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/"));
        let title = match mode {
            Mode::Copy => "Copy to…",
            Mode::Move => "Move to…",
        };
        let ws = cx.entity().downgrade();
        let picker = cx.new(|cx| {
            crate::dialogs::folder_picker::FolderPicker::new(
                title,
                crate::dialogs::folder_picker::Pick::Folder,
                start,
                move |dest, window, cx| {
                    ws.update(cx, |ws, cx| {
                        ws.transfer_into(
                            vec![(mode, targets.clone())],
                            dest,
                            crate::ops::on_request::Contents::OnDisk,
                            window,
                            cx,
                        );
                    })
                    .ok();
                },
                cx,
            )
        });
        self.show_overlay(
            picker,
            crate::workspace::overlays::Placement::Modal,
            window,
            cx,
        );
    }

    fn compare_folders_tab(
        &mut self,
        targets: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if targets.len() != 2 {
            return;
        }
        let location = TabLocation::Compare {
            left: targets[0].clone(),
            right: targets[1].clone(),
        };
        let pane = self.active_pane().clone();
        pane.update(cx, |pane, cx| {
            let index = pane.tab_count();
            pane.insert_tab(index, location, window, cx)
        });
    }

    fn compare_selected(&mut self, targets: Vec<PathBuf>, cx: &mut Context<Self>) {
        if targets.len() != 2 {
            return;
        }
        let (a, b) = (targets[0].clone(), targets[1].clone());
        let bcomp = super::file_ops_menu::beyond_compare_bin();
        let (cmd, args, label): (PathBuf, Vec<std::ffi::OsString>, &'static str) =
            if let Some(bin) = bcomp {
                (bin, vec![a.into(), b.into()], "Beyond Compare")
            } else {
                let code = PathBuf::from(
                    "/Applications/Visual Studio Code.app/Contents/Resources/app/bin/code",
                );
                let code_bin = if code.is_file() {
                    code
                } else {
                    PathBuf::from("code")
                };
                (
                    code_bin,
                    vec!["--diff".into(), a.into(), b.into()],
                    "VS Code",
                )
            };
        cx.spawn(async move |_, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { std::process::Command::new(&cmd).args(&args).spawn() })
                .await;
            if let Err(e) = result {
                cx.update(|cx| {
                    crate::notices::show_error(cx, format!("Couldn't open {label}: {e}"))
                })
                .ok();
            }
        })
        .detach();
    }

    fn paste_text_as_new_file(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        let Some(text) = nf_macos::pasteboard::read_text() else {
            crate::notices::show(cx, "Clipboard has no text");
            return;
        };
        let ws = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let created = cx
                .background_executor()
                .spawn(async move {
                    use std::io::Write;
                    for name in nf_core::ops::naming::candidates("Pasted text.txt", false) {
                        let candidate = folder.join(&name);
                        match std::fs::OpenOptions::new()
                            .write(true)
                            .create_new(true)
                            .open(&candidate)
                        {
                            Ok(mut file) => {
                                file.write_all(text.as_bytes())?;
                                return Ok::<PathBuf, std::io::Error>(candidate);
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                            Err(e) => return Err(e),
                        }
                    }
                    Err(std::io::Error::new(
                        std::io::ErrorKind::AlreadyExists,
                        "couldn't pick a free filename",
                    ))
                })
                .await;
            cx.update(|cx| match created {
                Ok(path) => {
                    let name = nf_core::entry::display_name(&path);
                    crate::notices::show(cx, format!("Created “{name}”"));
                    ws.update(cx, |ws, cx| {
                        ws.refresh_panes(cx);
                        ws.select_in_panes(std::slice::from_ref(&path), cx);
                        ws.with_active_listing(cx, |l, cx| l.start_rename_path(&path, cx));
                    })
                    .ok();
                }
                Err(e) => crate::notices::show_error(
                    cx,
                    format!("Couldn't create file: {}", nf_core::ops::sys::reason(&e)),
                ),
            })
            .ok();
        })
        .detach();
    }

    fn copy_shell_paths(&mut self, targets: Vec<PathBuf>, cx: &mut Context<Self>) {
        if targets.is_empty() {
            return;
        }
        let text: Vec<String> = targets
            .iter()
            .map(|p| shell_quote(&p.to_string_lossy()))
            .collect();
        nf_macos::pasteboard::write_text(&text.join(" "));
        let msg = if targets.len() == 1 {
            "Shell-escaped path copied".to_string()
        } else {
            format!("{} shell-escaped paths copied", targets.len())
        };
        crate::notices::show(cx, msg);
    }

    fn copy_relative_paths(
        &mut self,
        targets: Vec<PathBuf>,
        base: &Path,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        let text: Vec<String> = targets
            .iter()
            .map(|p| {
                p.strip_prefix(base)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        nf_macos::pasteboard::write_text(&text.join("\n"));
        let msg = if targets.len() == 1 {
            "Relative path copied".to_string()
        } else {
            format!("{} relative paths copied", targets.len())
        };
        crate::notices::show(cx, msg);
    }

    fn show_original(&mut self, targets: Vec<PathBuf>, cx: &mut Context<Self>) {
        let Some(link) = targets.into_iter().next() else {
            return;
        };
        let raw_target = std::fs::read_link(&link).ok();
        let resolved = match std::fs::canonicalize(&link) {
            Ok(path) => path,
            Err(_) => {
                let msg = match raw_target {
                    Some(t) => format!(
                        "Original item is missing (link points to “{}”)",
                        t.display()
                    ),
                    None => "Original item is missing".to_string(),
                };
                crate::notices::show_error(cx, msg);
                return;
            }
        };
        let Some(parent) = resolved.parent().map(Path::to_path_buf) else {
            return;
        };
        let reveal = Some(nf_core::entry::display_name(&resolved));
        let location = TabLocation::Local(parent);
        self.active_tab(cx)
            .update(cx, |tab, cx| tab.navigate(location, reveal, cx));
    }

    fn browse_archive(
        &mut self,
        targets: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(archive) = targets.into_iter().next() else {
            return;
        };
        let vfs = std::sync::Arc::new(nf_core::archive_vfs::ArchiveVfs::new(archive));
        let location = TabLocation::Remote(crate::pane::location::RemoteLocation {
            vfs,
            path: "/".to_string(),
        });
        let pane = self.active_pane().clone();
        pane.update(cx, |pane, cx| {
            let index = pane.tab_count();
            pane.insert_tab(index, location, window, cx)
        });
    }

    fn copy_paths(&mut self, targets: Vec<PathBuf>, cx: &mut Context<Self>) {
        if targets.is_empty() {
            return;
        }
        let text: Vec<String> = targets.iter().map(|p| p.display().to_string()).collect();
        nf_macos::pasteboard::write_text(&text.join("\n"));
        crate::notices::show(cx, messages::copy_path_notice(targets.len()));
    }

    fn undo_redo(&mut self, direction: Direction, cx: &mut Context<Self>) {
        let ws = cx.entity().downgrade();
        history::step(direction, cx, move |cx| {
            ws.update(cx, |ws, cx| ws.refresh_panes(cx)).ok();
        });
    }

    /// New Folder / New File in the active folder, then rename it.
    fn create_new(&mut self, kind: NewKind, cx: &mut Context<Self>) {
        let location = self.active_tab(cx).read(cx).location().clone();
        if crate::listing::refuse_in_results(&location, cx) {
            return;
        }
        let Some(dir) = self.target_folder(cx) else {
            crate::notices::show(cx, kind.refusal());
            return;
        };
        self.create_new_in(kind, dir, cx);
    }

    pub(super) fn create_new_in(&mut self, kind: NewKind, dir: PathBuf, cx: &mut Context<Self>) {
        let display = if dir == Path::new("/") {
            crate::sidebar::boot_volume_name(cx)
        } else {
            folder_display(&dir)
        };
        let listing = self.active_listing(cx);
        let task = cx.background_executor().spawn(async move {
            match create::create_new(&dir, kind) {
                Ok(path) => {
                    let name = nf_core::entry::display_name(&path);
                    let record = Record::new(new_label(std::slice::from_ref(&name))).created(&path);
                    Ok((path, record))
                }
                Err(e) => Err(create::explain_failure(
                    kind,
                    &create::folder_facts(&dir, &display),
                    &e,
                )),
            }
        });
        cx.spawn(async move |_, cx| {
            let result = task.await;
            cx.update(|cx| match result {
                Ok((path, record)) => {
                    history::record(cx, record);
                    if let Some(listing) = listing {
                        // In the listing, or in Column view in the column
                        // that lists the folder (it re-lists by itself).
                        listing.update(cx, |l, cx| {
                            l.rename_path_when_listed(path, cx);
                            l.reload(cx);
                        });
                    }
                }
                // F03: a notice saying what, where and why.
                Err(text) => crate::notices::show(cx, text),
            })
            .ok();
        })
        .detach();
    }

    fn batch_rename(&mut self, targets: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if targets.len() < 2 {
            self.with_active_listing(cx, |l, cx| l.start_rename_focused(cx));
            return;
        }
        let Some(listing) = self.active_listing(cx) else {
            return;
        };
        // In listing order, with the folder's other names.
        let (items, others) = {
            let l = listing.read(cx);
            let items: Vec<(PathBuf, bool)> = l
                .selected_entries()
                .iter()
                .map(|e| (e.path.clone(), e.is_dir && !e.is_package))
                .collect();
            let chosen: Vec<String> = items
                .iter()
                .map(|(p, _)| nf_core::entry::display_name(p))
                .collect();
            let others: Vec<String> = l
                .all_names()
                .into_iter()
                .filter(|n| !chosen.contains(n))
                .collect();
            (items, others)
        };
        if items.len() < 2 {
            return;
        }
        let ws = cx.entity().downgrade();
        let dialog = cx.new(|cx| {
            BatchRenameDialog::new(
                items,
                others,
                move |renames, cx| {
                    ws.update(cx, |ws, cx| ws.apply_renames(renames, cx)).ok();
                },
                window,
                cx,
            )
        });
        self.show_overlay(dialog, Placement::Modal, window, cx);
    }

    fn apply_renames(&mut self, renames: Vec<(PathBuf, String)>, cx: &mut Context<Self>) {
        let names: Vec<String> = renames.iter().map(|(_, n)| n.clone()).collect();
        let ws = cx.entity().downgrade();
        run_job(
            cx,
            tf!("Renaming {}", items(renames.len())),
            move |_, _| nf_core::ops::rename::rename_batch(&renames),
            move |outcome, cx| {
                let mut record = Record::new(rename_label(&names));
                let placed: Vec<PathBuf> =
                    outcome.renamed.iter().map(|(_, to)| to.clone()).collect();
                for (from, to) in outcome.renamed {
                    record.steps.push(Step::Renamed { from, to });
                }
                let done = record.steps.len();
                history::record(cx, record);
                match messages::problems_text(&outcome.failures) {
                    Some(text) => crate::notices::show_error(cx, text),
                    None => crate::notices::show(cx, tf!("Renamed {}", items(done))),
                }
                ws.update(cx, |ws, cx| {
                    ws.select_in_panes(&placed, cx);
                    ws.refresh_panes(cx);
                })
                .ok();
            },
        );
    }

    /// A context-menu command with its own targets.
    fn run_command(&mut self, action: FileCommand, window: &mut Window, cx: &mut Context<Self>) {
        let targets = action.targets;
        match action.command {
            Command::Open => self.open_targets(targets, window, cx),
            Command::OpenWith(app) => {
                cx.background_executor()
                    .spawn(async move { nf_macos::open_with::open_with(&targets, &app) })
                    .detach();
            }
            Command::Copy => self.put_on_pasteboard(targets, false, cx),
            Command::Cut => self.put_on_pasteboard(targets, true, cx),
            Command::CopyFilename => self.copy_filenames(targets, cx),
            Command::CopyPath => self.copy_paths(targets, cx),
            Command::CopyParentPath => self.copy_parent_paths(targets, cx),
            Command::CopyShellPath => self.copy_shell_paths(targets, cx),
            Command::CopyRelativePath(base) => self.copy_relative_paths(targets, &base, cx),
            Command::PasteInto(folder) => self.paste(Some(folder), false, window, cx),
            Command::PasteTextAsNewFile(folder) => self.paste_text_as_new_file(folder, cx),
            Command::CompareSelected => self.compare_selected(targets, cx),
            Command::SelectLeftForCompare => {
                if let Some(path) = targets.into_iter().next() {
                    let name = nf_core::entry::display_name(&path);
                    cx.set_global(CompareLeft(Some(path)));
                    crate::notices::show(cx, format!("Selected “{name}” for compare"));
                }
            }
            Command::CompareWithLeft => {
                let left = cx
                    .try_global::<CompareLeft>()
                    .and_then(|c| c.0.clone());
                if let (Some(left), Some(right)) = (left, targets.into_iter().next()) {
                    cx.set_global(CompareLeft(None));
                    if super::file_ops_menu::beyond_compare_bin().is_some()
                        || (!left.is_dir() && !right.is_dir())
                    {
                        self.compare_selected(vec![left, right], cx);
                    } else if left.is_dir() && right.is_dir() {
                        self.compare_folders_tab(vec![left, right], window, cx);
                    } else {
                        crate::notices::show_error(
                            cx,
                            "Install Beyond Compare to compare a file with a folder".to_string(),
                        );
                    }
                }
            }
            Command::CompareFoldersTab => self.compare_folders_tab(targets, window, cx),
            Command::Rename => {
                if let Some(path) = targets.first().cloned() {
                    self.with_active_listing(cx, |l, cx| l.start_rename_path(&path, cx));
                }
            }
            Command::Duplicate => self.duplicate(targets, cx),
            Command::MakeAlias => {
                if let Some(target) = targets.into_iter().next() {
                    self.make_alias(target, cx)
                }
            }
            Command::MakeSymlinks => self.make_symlinks(targets, cx),
            Command::ShowOriginal => self.show_original(targets, cx),
            Command::Compress => self.compress(targets, cx),
            Command::ExtractHere => {
                if let Some(target) = targets.into_iter().next() {
                    self.extract(target, cx)
                }
            }
            Command::BrowseArchive => self.browse_archive(targets, window, cx),
            Command::Share => {
                let at = action.anchor.unwrap_or_else(|| {
                    (
                        f32::from(window.mouse_position().x),
                        f32::from(window.mouse_position().y),
                    )
                });
                share(&targets, at, window)
            }
            Command::BatchRename => self.batch_rename(targets, window, cx),
            Command::CopyToOtherPane | Command::MoveToOtherPane => {
                let mode = if action.command == Command::CopyToOtherPane {
                    Mode::Copy
                } else {
                    Mode::Move
                };
                if let Some(folder) = self.other_pane_folder(cx) {
                    let folders = self.folders_across(targets, &folder, cx);
                    self.transfer_into_folders(mode, folders, window, cx);
                }
            }
            Command::CopyToFolder => self.pick_and_transfer(targets, Mode::Copy, window, cx),
            Command::MoveToFolder => self.pick_and_transfer(targets, Mode::Move, window, cx),
            Command::RevealInFinder => reveal(targets, cx),
            Command::OpenGhosttyInFolder => self.open_in_terminal_app(targets, "Ghostty", cx),
            Command::OpenTerminalInFolder => self.open_in_terminal_app(targets, "Terminal", cx),
            Command::OpenInVSCode => self.open_in_terminal_app(targets, "Visual Studio Code", cx),
            Command::AddToDropStack => crate::drop_stack::add(targets, cx),
            Command::Tag(change) => self.change_tags(targets, change, cx),
            Command::NewTag => self.show_new_tag(targets, window, cx),
            Command::EditTags(place) => self.edit_tags(targets, place, window, cx),
            Command::MoveToTrash => self.request_trash(targets, window, cx),
            Command::DeleteImmediately => self.confirm_delete(targets, window, cx),
            Command::NewFolder | Command::NewFile => {
                let kind = if action.command == Command::NewFolder {
                    NewKind::Folder
                } else {
                    NewKind::File
                };
                match self.target_folder(cx) {
                    Some(dir) => self.create_new_in(kind, dir, cx),
                    None => self.create_new(kind, cx),
                }
            }
            Command::QuickLook => crate::preview::quicklook::show_paths(&targets, window),
            Command::GetInfo => {
                if let Some(path) = targets.first() {
                    crate::dialogs::get_info::open_path(self, path, window, cx)
                }
            }
        }
    }

    /// Open files in their apps. An alias of a folder opens like the folder
    /// itself: in the active tab if it is opened `alone`, else in a new one.
    pub(super) fn open_files(
        &mut self,
        paths: Vec<PathBuf>,
        alone: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = cx.background_executor().spawn(async move {
            let (mut folders, mut errors) = (Vec::new(), Vec::new());
            for path in &paths {
                match open_now(path) {
                    Ok(Opened::Alias(folder)) => folders.push(folder),
                    Ok(Opened::InApp) => {}
                    Err(e) => errors.push(e.to_string()),
                }
            }
            (folders, errors)
        });
        // Another tab may be active by the time a slow drive answers.
        let (pane, tab) = (self.active_pane().clone(), self.active_tab(cx));
        cx.spawn_in(window, async move |_, cx| {
            let (folders, errors) = open.await;
            cx.update(|window, cx| {
                if let Some(text) = messages::problems_text(&errors) {
                    crate::notices::show_error(cx, text);
                }
                for folder in folders {
                    let location = TabLocation::Local(folder);
                    if alone {
                        tab.update(cx, |tab, cx| tab.navigate(location, None, cx));
                    } else {
                        pane.update(cx, |pane, cx| {
                            pane.insert_tab(pane.tab_count(), location, window, cx)
                        });
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Open from the context menu: one folder navigates; otherwise files
    /// open in their apps and folders open as new tabs (spec 22).
    fn open_targets(&mut self, targets: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let alone = targets.len() == 1;
        if let [only] = targets.as_slice() {
            if let Some(location) = opens_here(only) {
                self.active_tab(cx)
                    .update(cx, |tab, cx| tab.navigate(location, None, cx));
                return;
            }
        }
        let (mut locations, mut files) = (Vec::new(), Vec::new());
        for target in targets {
            match opens_here(&target) {
                Some(location) => locations.push(location),
                None => files.push(target),
            }
        }
        if !files.is_empty() {
            self.open_files(files, alone, window, cx);
        }
        let pane = self.active_pane().clone();
        for location in locations {
            pane.update(cx, |pane, cx| {
                let index = pane.tab_count();
                pane.insert_tab(index, location, window, cx)
            });
        }
    }
}

fn folder_display(path: &Path) -> String {
    nf_core::entry::display_name(path)
}

/// POSIX single-quote escaping for shell-safe paths.
fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_-.,:@=+".contains(&b))
    {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

/// Where Open leads if NotFinder shows `path` itself: a folder, or what a
/// Smart Folder finds (spec 40 F43).
fn opens_here(path: &Path) -> Option<TabLocation> {
    if opens_as_folder(path) {
        return Some(TabLocation::Local(path.to_path_buf()));
    }
    crate::smart_folders::location(path).filter(|_| path.is_file())
}

/// Whether Open goes into `path`. Packages open in their app (F23).
fn opens_as_folder(path: &Path) -> bool {
    path.is_dir() && !nf_core::package::is_package_dir(path, &folder_display(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quote_handles_plain_spaces_and_apostrophes() {
        assert_eq!(shell_quote("/tmp/a.txt"), "/tmp/a.txt");
        assert_eq!(shell_quote("/tmp/my file.txt"), "'/tmp/my file.txt'");
        assert_eq!(shell_quote("/tmp/it's.txt"), "'/tmp/it'\\''s.txt'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn open_shows_what_a_smart_folder_finds() {
        let dir = tempfile::tempdir().unwrap();
        let smart = dir.path().join("Unpaid.savedSearch");
        assert_eq!(opens_here(&smart), None);
        std::fs::write(&smart, b"").unwrap();
        assert_eq!(opens_here(&smart), Some(TabLocation::SmartFolder(smart)));
        let folder = dir.path().to_path_buf();
        assert_eq!(
            opens_here(&folder),
            Some(TabLocation::Local(folder.clone()))
        );
        assert_eq!(opens_here(&folder.join("notes.txt")), None);
    }

    #[test]
    fn open_goes_into_folders_but_not_into_packages() {
        nf_core::package::set_probe(nf_macos::is_package);
        let dir = tempfile::tempdir().unwrap();
        // macOS knows `.pvt` (a Live Photo) as a package; our list doesn't.
        for name in ["release.v2", "Tool.app", "Photo.pvt"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        assert!(opens_as_folder(&dir.path().join("release.v2")));
        assert!(!opens_as_folder(&dir.path().join("Tool.app")));
        assert!(!opens_as_folder(&dir.path().join("Photo.pvt")));
        assert!(!opens_as_folder(&dir.path().join("missing")));
    }
}
