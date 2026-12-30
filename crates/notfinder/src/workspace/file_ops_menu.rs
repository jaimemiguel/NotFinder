//! The file-area context menus on local tabs, flat view and search results
//! (spec 21, spec 40 F19, F22): the item menu and the background menu,
//! built once when the menu opens and shown with the shared menu widget
//! (`ui::menu`).
//!
//! Other areas add their entries through [`MenuExtras`] (cloud, bookmarks,
//! groups, Show Package Contents, script actions, Quick Actions and
//! Services). Remote tabs have their own menus (`remote::show_menu`), as
//! have items in the Trash (`trash_menu.rs`).

use std::path::PathBuf;

use gpui::{AppContext, Context, Entity, Pixels, Point, Window};
use nf_i18n::{tf, tr};

use super::overlays::Placement;
use super::Workspace;
use crate::actions::file_ops::{self as fa, Command, FileCommand};
use crate::listing::view_actions::folder_view_menu;
use crate::pane::{Pane, TabLocation};
use crate::tags::TagFacts;
use crate::ui::menu::ContextMenu;
use crate::ui::{MenuEntry, MenuItem};
use nf_core::tags::MAX_OWN_TAGS;
use nf_macos::open_with::AppChoice;

/// Everything the menus depend on, gathered when the menu opens.
pub struct MenuFacts {
    pub targets: Vec<PathBuf>,
    /// The single target is a folder (not a package).
    pub single_folder: bool,
    /// The single target is a symbolic link.
    pub single_symlink: bool,
    /// The single target is an archive Extract Here understands.
    pub single_archive: bool,
    /// The single target is an archive Browse Archive can open as a tab.
    pub single_browsable_archive: bool,
    /// The pane's folder; `None` in a search-results tab, where paste and
    /// new items are refused with a notice (spec 40 F19).
    pub folder: Option<PathBuf>,
    /// The current Quick Look, Get Info and Add to Drop Stack keys, shown
    /// as hints.
    pub quick_look_key: Option<String>,
    pub get_info_key: Option<String>,
    pub drop_stack_key: Option<String>,
    /// Files on the pasteboard.
    pub pasteboard_files: usize,
    /// True when the pasteboard's files are a pending Cut (moves on paste).
    pub pasteboard_is_cut: bool,
    /// True when the pasteboard holds plain text (and no files).
    pub pasteboard_has_text: bool,
    /// Apps for Open With (single target), already sorted.
    pub open_with: Vec<AppChoice>,
    /// The other pane's folder in split view.
    pub other_pane: Option<PathBuf>,
    /// Left-side item remembered via "Select Left for Compare".
    pub compare_left: Option<PathBuf>,
    /// "Return opens items" is on (no ↩ hint on Rename).
    pub return_opens_items: bool,
    /// The tags to choose from and those the targets have.
    pub tags: TagFacts,
    /// Where the menu opens (for Share).
    pub anchor: (f32, f32),
}

/// Entries other areas contribute, built when the menu opens.
#[derive(Default)]
pub struct MenuExtras {
    /// Cloud entries for a single target (spec 23): Sync Now, Download,
    /// Free Up Space; or the background menu's "Sync Now with …".
    pub cloud: Vec<MenuEntry>,
    /// Sidebar entries for a single target: Add to Bookmarks / Remove
    /// Bookmark, Add to Group ›.
    pub sidebar: Vec<MenuEntry>,
    /// Search entries for the background menu (spec 40 F14, F22): Save
    /// Search / Forget This Saved Search, Show / Hide Files in Subfolders.
    pub search: Vec<MenuEntry>,
    /// Type-specific entries of the views for a single target: Show
    /// Package Contents (spec 40 F23); or the background menu's Remember /
    /// Forget This Folder's View (F41).
    pub views: Vec<MenuEntry>,
    /// The user's script actions that apply to the targets (spec 26).
    pub scripts: Vec<MenuEntry>,
    /// Quick Actions › and Services › for a single target (spec 26).
    pub actions: Vec<MenuEntry>,
}

pub(super) fn n_items(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        one.to_string()
    } else {
        many.replace("{n}", &n.to_string())
    }
}

pub(super) fn command(facts: &MenuFacts, command: Command) -> FileCommand {
    FileCommand {
        command,
        targets: facts.targets.clone(),
        anchor: Some(facts.anchor),
    }
}

pub(super) fn item(
    label: impl Into<gpui::SharedString>,
    facts: &MenuFacts,
    cmd: Command,
) -> MenuEntry {
    MenuEntry::Item(MenuItem::new(label, command(facts, cmd)))
}

fn local_item(label: impl Into<gpui::SharedString>, facts: &MenuFacts, cmd: Command) -> MenuEntry {
    MenuEntry::Item(MenuItem::new(label, command(facts, cmd)).accent())
}

pub(super) fn folder_label(path: &std::path::Path) -> String {
    nf_core::entry::display_name(path)
}

/// "Open in New Tab" for a single folder; for a single file listed away
/// from its folder (search results, Recents, flat view), "Open Enclosing
/// Folder in New Tab", which selects the file there.
pub(super) fn open_in_new_tab(facts: &MenuFacts) -> Option<MenuEntry> {
    let [target] = facts.targets.as_slice() else {
        return None;
    };
    if facts.single_folder {
        let action = crate::actions::tabs::OpenInNewTab {
            path: target.clone(),
            reveal: None,
        };
        return Some(MenuEntry::item(tr("Open in New Tab"), action));
    }
    let parent = target.parent()?;
    if facts.folder.as_deref() == Some(parent) {
        return None;
    }
    let action = crate::actions::tabs::OpenInNewTab {
        path: parent.to_path_buf(),
        reveal: target.file_name().map(|n| n.to_string_lossy().into_owned()),
    };
    Some(MenuEntry::item(
        tr("Open Enclosing Folder in New Tab"),
        action,
    ))
}

/// "Open in New Window" for a single folder.
pub(super) fn open_in_new_window(facts: &MenuFacts) -> Option<MenuEntry> {
    let [target] = facts.targets.as_slice() else {
        return None;
    };
    facts.single_folder.then(|| {
        let location = TabLocation::Local(target.clone());
        MenuEntry::item(
            tr("Open in New Window"),
            crate::actions::tabs::OpenInNewWindow { location },
        )
    })
}

/// The first group of the item menus: Open, `new_tab` (Open in New Tab),
/// Open in New Window, Open With ›, Quick Look.
pub(super) fn open_entries(facts: &MenuFacts, new_tab: Option<MenuEntry>) -> Vec<MenuEntry> {
    let n = facts.targets.len();
    let mut out = vec![item(
        n_items(n, tr("Open"), tr("Open {n} Items")),
        facts,
        Command::Open,
    )];
    out.extend(new_tab);
    out.extend(open_in_new_window(facts));
    if n == 1 {
        let apps: Vec<MenuEntry> = if facts.open_with.is_empty() {
            vec![MenuEntry::Item(
                MenuItem::new(tr("No applications"), gpui::NoAction).enabled(false),
            )]
        } else {
            facts
                .open_with
                .iter()
                .map(|app| {
                    let label = if app.is_default {
                        tf!("{} (default)", app.name)
                    } else {
                        app.name.clone()
                    };
                    item(label, facts, Command::OpenWith(app.path.clone()))
                })
                .collect()
        };
        out.push(MenuEntry::submenu(tr("Open With"), apps));
    }
    let mut quick_look = MenuItem::new(
        n_items(n, tr("Quick Look"), tr("Quick Look {n} Items")),
        command(facts, Command::QuickLook),
    );
    if let Some(key) = &facts.quick_look_key {
        quick_look = quick_look.hint(key.clone());
    }
    out.push(MenuEntry::Item(quick_look));
    out
}

/// The item menu (spec 21 "Item menu on a local tab").
pub fn item_menu(facts: &MenuFacts, extras: MenuExtras) -> Vec<MenuEntry> {
    let n = facts.targets.len();
    let single = n == 1;

    // Group 1: open / look.
    let mut out = open_entries(facts, open_in_new_tab(facts));
    out.push(MenuEntry::Separator);

    // Group 2: cloud, type-specific, scripts.
    out.extend(extras.cloud);
    if single && facts.single_archive {
        out.push(item(tr("Extract Here"), facts, Command::ExtractHere));
    }
    if single && facts.single_browsable_archive {
        out.push(item("Browse Archive", facts, Command::BrowseArchive));
    }
    out.extend(extras.views);
    if single && facts.single_folder {
        out.push(MenuEntry::item(
            tr("Show Disk Usage"),
            crate::actions::disk_usage::ShowDiskUsage {
                path: facts.targets[0].clone(),
            },
        ));
        out.push(MenuEntry::item(
            tr("Find Duplicates"),
            crate::actions::duplicates::FindDuplicates {
                path: facts.targets[0].clone(),
            },
        ));
    }
    out.extend(extras.scripts);
    out.push(MenuEntry::Separator);

    // Group 3: clipboard.
    out.push(item(
        n_items(n, tr("Copy"), tr("Copy {n} Items")),
        facts,
        Command::Copy,
    ));
    out.push(local_item(
        n_items(n, "Cut", "Cut {n} Items"),
        facts,
        Command::Cut,
    ));
    let mut stack = MenuItem::new(
        n_items(
            n,
            tr("Add to Drop Stack"),
            tr("Add {n} Items to Drop Stack"),
        ),
        command(facts, Command::AddToDropStack),
    );
    if let Some(key) = &facts.drop_stack_key {
        stack = stack.hint(key.clone());
    }
    out.push(MenuEntry::Item(stack));
    let mut copy_as = vec![
        item(
            n_items(n, "Name", "Names"),
            facts,
            Command::CopyFilename,
        ),
        item(n_items(n, "Path", "Paths"), facts, Command::CopyPath),
        item(
            n_items(n, "Parent Folder Path", "Parent Folder Paths"),
            facts,
            Command::CopyParentPath,
        ),
        item(
            n_items(n, "Shell-Escaped Path", "Shell-Escaped Paths"),
            facts,
            Command::CopyShellPath,
        ),
    ];
    if let Some(folder) = &facts.folder {
        copy_as.push(item(
            n_items(n, "Relative Path", "Relative Paths"),
            facts,
            Command::CopyRelativePath(folder.clone()),
        ));
    }
    out.push(MenuEntry::submenu("Copy as", copy_as));
    if single && facts.single_folder && facts.pasteboard_files > 0 {
        let (one, many) = if facts.pasteboard_is_cut {
            ("Move 1 Item Into Folder", "Move {n} Items Into Folder")
        } else {
            ("Paste 1 Item Into Folder", "Paste {n} Items Into Folder")
        };
        let label = n_items(facts.pasteboard_files, one, many);
        let cmd = Command::PasteInto(facts.targets[0].clone());
        out.push(if facts.pasteboard_is_cut {
            local_item(label, facts, cmd)
        } else {
            item(label, facts, cmd)
        });
    }
    out.push(MenuEntry::Separator);

    // Group 4: file operations.
    if single {
        let mut rename = MenuItem::new(tr("Rename"), command(facts, Command::Rename));
        if !facts.return_opens_items {
            rename = rename.hint("↩");
        }
        out.push(MenuEntry::Item(rename));
    }
    out.push(item(
        n_items(n, tr("Duplicate"), tr("Duplicate {n} Items")),
        facts,
        Command::Duplicate,
    ));
    if single && facts.single_symlink {
        out.push(item("Show Original", facts, Command::ShowOriginal));
    }
    if single {
        out.push(item(tr("Make Alias"), facts, Command::MakeAlias));
    }
    let symlinks = match (&facts.other_pane, n) {
        (Some(_), 1) => tr("Make Symlink in Other Pane").to_string(),
        (Some(_), _) => tf!("Make {n} Symlinks in Other Pane"),
        (None, 1) => tr("Make Symlink").to_string(),
        (None, _) => tf!("Make {n} Symlinks"),
    };
    out.push(item(symlinks, facts, Command::MakeSymlinks));
    out.push(item(
        n_items(n, tr("Compress"), tr("Compress {n} Items")),
        facts,
        Command::Compress,
    ));
    out.push(item(tr("Share…"), facts, Command::Share));
    if single {
        let mut info = MenuItem::new(tr("Get Info"), command(facts, Command::GetInfo));
        if let Some(key) = &facts.get_info_key {
            info = info.hint(key.clone());
        }
        out.push(MenuEntry::Item(info));
    } else {
        out.push(item(tf!("Rename {n} Items…"), facts, Command::BatchRename));
    }
    if let Some(other) = &facts.other_pane {
        let name = folder_label(other);
        out.push(item(
            tf!("Copy to “{name}”"),
            facts,
            Command::CopyToOtherPane,
        ));
        out.push(item(
            tf!("Move to “{name}”"),
            facts,
            Command::MoveToOtherPane,
        ));
    }
    out.push(local_item("Copy to…", facts, Command::CopyToFolder));
    out.push(local_item("Move to…", facts, Command::MoveToFolder));
    if single {
        if let Some(left) = &facts.compare_left {
            if left != &facts.targets[0] {
                let name = nf_core::entry::display_name(left);
                out.push(local_item(
                    format!("Compare with “{name}”"),
                    facts,
                    Command::CompareWithLeft,
                ));
            }
        }
        let select_label = if facts.single_folder {
            "Select Left Folder for Compare"
        } else {
            "Select Left File for Compare"
        };
        out.push(local_item(select_label, facts, Command::SelectLeftForCompare));
    }
    if n == 2 {
        let both_dirs = facts.targets.iter().all(|p| p.is_dir());
        let any_dir = facts.targets.iter().any(|p| p.is_dir());
        if both_dirs {
            out.push(local_item(
                "Compare Folders Side by Side",
                facts,
                Command::CompareFoldersTab,
            ));
        }
        if beyond_compare_bin().is_some() {
            let label = if both_dirs {
                "Compare Folders in Beyond Compare"
            } else {
                "Compare in Beyond Compare"
            };
            out.push(local_item(label, facts, Command::CompareSelected));
        } else if !any_dir && has_vscode() {
            out.push(local_item(
                "Compare in VS Code",
                facts,
                Command::CompareSelected,
            ));
        }
    }
    if single {
        out.push(item(tr("Reveal in Finder"), facts, Command::RevealInFinder));
        if has_ghostty() {
            out.push(local_item(
                "Open Ghostty In Folder",
                facts,
                Command::OpenGhosttyInFolder,
            ));
        }
        out.push(local_item(
            "Open Terminal in Folder",
            facts,
            Command::OpenTerminalInFolder,
        ));
        if has_vscode() {
            out.push(local_item("Open in VS Code", facts, Command::OpenInVSCode));
        }
        out.extend(extras.sidebar);
    }
    out.push(MenuEntry::Separator);

    // Group 5: tags and actions.
    out.push(super::file_ops_tags::menu(facts));
    out.extend(extras.actions);
    out.push(MenuEntry::Separator);

    // Group 6: destructive.
    out.push(MenuEntry::Item(
        MenuItem::new(
            n_items(n, tr("Move to Trash"), tr("Move {n} Items to Trash")),
            command(facts, Command::MoveToTrash),
        )
        .destructive()
        .hint("⌦"),
    ));
    out.push(MenuEntry::Separator);

    // Group 7: always last.
    out.extend(new_items(facts));
    if facts.pasteboard_files == 0 && facts.pasteboard_has_text {
        if let Some(folder) = &facts.folder {
            out.push(local_item(
                "Paste Text as New File",
                facts,
                Command::PasteTextAsNewFile(folder.clone()),
            ));
        }
    }
    out
}

/// New Folder / New File. Without a folder (search results) they run the
/// keyboard commands, which refuse with the results notice.
fn new_items(facts: &MenuFacts) -> [MenuEntry; 2] {
    match facts.folder {
        Some(_) => [
            item(tr("New Folder"), facts, Command::NewFolder),
            item(tr("New File"), facts, Command::NewFile),
        ],
        None => [
            MenuEntry::item(tr("New Folder"), fa::NewFolder),
            MenuEntry::item(tr("New File"), fa::NewFile),
        ],
    }
}

/// Fast cached check for optional macOS apps (sub-millisecond filesystem
/// check, zero LaunchServices call).
fn app_installed(bundle_name: &str) -> bool {
    if PathBuf::from("/Applications").join(bundle_name).is_dir() {
        return true;
    }
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("Applications").join(bundle_name))
        .is_some_and(|p| p.is_dir())
}

fn has_ghostty() -> bool {
    static PRESENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PRESENT.get_or_init(|| app_installed("Ghostty.app"))
}

fn has_vscode() -> bool {
    static PRESENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PRESENT.get_or_init(|| app_installed("Visual Studio Code.app"))
}

/// Fast cached path to Beyond Compare's CLI launcher (`bcomp`).
pub(crate) fn beyond_compare_bin() -> Option<PathBuf> {
    static BIN: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    BIN.get_or_init(|| {
        let bundles = ["Beyond Compare.app", "Beyond Compare 2.app"];
        let mut candidates = Vec::new();
        for bundle in bundles {
            candidates.push(
                PathBuf::from("/Applications")
                    .join(bundle)
                    .join("Contents/MacOS/bcomp"),
            );
            if let Some(home) = std::env::var_os("HOME") {
                candidates.push(
                    PathBuf::from(home)
                        .join("Applications")
                        .join(bundle)
                        .join("Contents/MacOS/bcomp"),
                );
            }
        }
        candidates.push(PathBuf::from("/opt/homebrew/bin/bcomp"));
        candidates.push(PathBuf::from("/usr/local/bin/bcomp"));
        candidates.into_iter().find(|p| p.is_file())
    })
    .clone()
}

/// The background menu (spec 21 "Background menu on a local tab").
pub fn background_menu(facts: &MenuFacts, extras: MenuExtras) -> Vec<MenuEntry> {
    let mut out = Vec::new();
    if facts.pasteboard_files > 0 {
        let (one, many) = if facts.pasteboard_is_cut {
            ("Move 1 Item Here", "Move {n} Items Here")
        } else {
            (tr("Paste 1 Item"), tr("Paste {n} Items"))
        };
        let label = n_items(facts.pasteboard_files, one, many);
        out.push(match &facts.folder {
            Some(folder) if facts.pasteboard_is_cut => {
                local_item(label, facts, Command::PasteInto(folder.clone()))
            }
            Some(folder) => item(label, facts, Command::PasteInto(folder.clone())),
            // Search results: ⌘V's command, refused with its notice.
            None if facts.pasteboard_is_cut => {
                MenuEntry::Item(MenuItem::new(label, fa::PasteFiles).accent())
            }
            None => MenuEntry::item(label, fa::PasteFiles),
        });
        out.push(MenuEntry::Separator);
    } else if facts.pasteboard_has_text {
        if let Some(folder) = &facts.folder {
            out.push(local_item(
                "Paste Text as New File",
                facts,
                Command::PasteTextAsNewFile(folder.clone()),
            ));
            out.push(MenuEntry::Separator);
        }
    }
    if !extras.cloud.is_empty() {
        out.extend(extras.cloud);
        out.push(MenuEntry::Separator);
    }
    out.extend(new_items(facts));
    if let Some(folder) = &facts.folder {
        out.push(MenuEntry::Separator);
        let mut apps: Vec<(&str, Command)> = Vec::new();
        if has_ghostty() {
            apps.push(("Open Ghostty In Folder", Command::OpenGhosttyInFolder));
        }
        apps.push(("Open Terminal in Folder", Command::OpenTerminalInFolder));
        if has_vscode() {
            apps.push(("Open in VS Code", Command::OpenInVSCode));
        }
        for (label, cmd) in apps {
            out.push(MenuEntry::Item(
                MenuItem::new(
                    label,
                    FileCommand {
                        command: cmd,
                        targets: vec![folder.clone()],
                        anchor: Some(facts.anchor),
                    },
                )
                .accent(),
            ));
        }
        if let Some(other) = &facts.other_pane {
            out.push(MenuEntry::Item(
                MenuItem::new(
                    "Compare Panes Side by Side",
                    FileCommand {
                        command: Command::CompareFoldersTab,
                        targets: vec![folder.clone(), other.clone()],
                        anchor: Some(facts.anchor),
                    },
                )
                .accent(),
            ));
            if beyond_compare_bin().is_some() {
                out.push(MenuEntry::Item(
                    MenuItem::new(
                        "Compare Folders in Beyond Compare",
                        FileCommand {
                            command: Command::CompareSelected,
                            targets: vec![folder.clone(), other.clone()],
                            anchor: Some(facts.anchor),
                        },
                    )
                    .accent(),
                ));
            }
        }
    }
    if !extras.search.is_empty() || !extras.views.is_empty() {
        out.push(MenuEntry::Separator);
        out.extend(extras.search);
        out.extend(extras.views);
    }
    out
}

impl Workspace {
    /// A right-click in `pane` (spec 21): cancel any rename, work out the
    /// targets, gather what the menu needs off the main thread, then show
    /// it at the pointer.
    pub(super) fn show_file_menu(
        &mut self,
        pane: &Entity<Pane>,
        position: Point<Pixels>,
        item: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(listing) = pane.read(cx).active_listing(cx) else {
            return;
        };
        if matches!(
            listing.read(cx).location(),
            crate::pane::TabLocation::Remote(_)
        ) {
            return crate::remote::show_menu(self, pane, position, item, window, cx);
        }
        listing.update(cx, |l, cx| l.cancel_rename(cx));
        let (folder, targets, menu_target, single) = {
            let l = listing.read(cx);
            // Column view: new items and pastes go to the focused column.
            let folder = match l.location() {
                TabLocation::Local(path) => Some(l.target_folder().unwrap_or(path.clone())),
                // Results, Recents and the Trash aren't a folder: paste and
                // new items are refused.
                TabLocation::SearchResults(_) | TabLocation::Recents | TabLocation::Trash => None,
                _ => return, // Remote tabs have their own menu (above).
            };
            match item.and_then(|ix| l.context_item(ix).map(|i| (ix, i))) {
                Some((_, (entry, true, _))) => {
                    let mut paths: Vec<PathBuf> = l
                        .selected_entries()
                        .iter()
                        .map(|e| e.path.clone())
                        .collect();
                    paths.sort();
                    let single = (paths.len() == 1).then(|| entry.clone());
                    (folder, paths, None, single)
                }
                Some((ix, (entry, false, deep))) => (
                    folder,
                    vec![entry.path.clone()],
                    (!deep).then_some(ix),
                    Some(entry.clone()),
                ),
                None => (folder, Vec::new(), None, None),
            }
        };
        let single_folder = single.as_ref().is_some_and(|e| e.is_navigable_dir());
        let single_symlink = single.as_ref().is_some_and(|e| e.is_symlink);
        listing.update(cx, |l, cx| l.set_menu_target(menu_target, cx));
        let facts_base = MenuFacts {
            single_archive: targets.len() == 1
                && nf_core::ops::archive::archive_kind(&nf_core::entry::display_name(&targets[0]))
                    .is_some(),
            single_browsable_archive: targets.len() == 1
                && nf_core::archive_vfs::is_browsable_archive(&nf_core::entry::display_name(
                    &targets[0],
                )),
            targets,
            single_folder,
            single_symlink,
            folder,
            quick_look_key: crate::keymap::display_binding("preview.quicklook", cx),
            get_info_key: crate::keymap::display_binding("file.info", cx),
            drop_stack_key: crate::keymap::display_binding("stack.add", cx),
            pasteboard_files: 0,
            pasteboard_is_cut: false,
            pasteboard_has_text: false,
            open_with: Vec::new(),
            other_pane: self.other_pane_folder(cx),
            compare_left: super::file_ops::compare_left(cx),
            return_opens_items: crate::keymap::return_opens_items(cx),
            tags: TagFacts::default(),
            anchor: (f32::from(position.x), f32::from(position.y)),
        };
        let lookup_target = (facts_base.targets.len() == 1).then(|| facts_base.targets[0].clone());
        let tag_targets = facts_base.targets.clone();
        let tags_in_use = crate::tags::in_use(cx);
        let gather = cx.background_executor().spawn(async move {
            let apps = lookup_target
                .map(|path| {
                    nf_macos::open_with::apps_for(&path, || {
                        nf_core::text_sniff::looks_like_text(&path)
                    })
                })
                .unwrap_or_default();
            let tags = crate::tags::gather(&tag_targets, &tags_in_use, MAX_OWN_TAGS);
            let pb_files = nf_macos::pasteboard::read_files();
            let pb_change = nf_macos::pasteboard::change_count();
            let pb_has_text = pb_files.is_empty() && nf_macos::pasteboard::read_text().is_some();
            (apps, pb_files, pb_change, pb_has_text, tags)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (open_with, pb_files, pb_change, pasteboard_has_text, tags) = gather.await;
            this.update_in(cx, |ws, window, cx| {
                let pasteboard_files = pb_files.len();
                let pasteboard_is_cut = pasteboard_files > 0
                    && crate::ops::ops(cx)
                        .read(cx)
                        .is_cut_for(&pb_files, pb_change);
                let facts = MenuFacts {
                    open_with,
                    pasteboard_files,
                    pasteboard_is_cut,
                    pasteboard_has_text,
                    tags,
                    ..facts_base
                };
                // The Trash has menus of its own (trash_menu.rs, F33).
                let entries = if facts.targets.is_empty() && listing.read(cx).is_trash() {
                    let has_items = listing.read(cx).trash_summary().is_some();
                    super::trash_menu::background_menu(has_items, cx)
                } else if super::trash_menu::is_for(&facts.targets) {
                    super::trash_menu::item_menu(&facts, cx)
                } else if facts.targets.is_empty() {
                    let shown = listing.read(cx);
                    let every = crate::prefs::prefs(cx).listing.remember_views;
                    let views = folder_view_menu(shown.location(), shown.has_folder_view(), every);
                    let search = crate::search::menu::background_menu_entries(shown, cx);
                    let extras = MenuExtras {
                        cloud: facts
                            .folder
                            .as_ref()
                            .map(|folder| crate::cloud::background_entries(folder, cx))
                            .unwrap_or_default(),
                        search,
                        views,
                        ..Default::default()
                    };
                    background_menu(&facts, extras)
                } else {
                    let mut extras = match (facts.targets.as_slice(), &single) {
                        ([one], Some(entry)) => MenuExtras {
                            cloud: crate::cloud::menu_entries(one, single_folder, cx),
                            sidebar: crate::sidebar::menus::item_entries(one, cx),
                            views: crate::listing::view_actions::package_menu(entry),
                            ..Default::default()
                        },
                        _ => MenuExtras::default(),
                    };
                    if let Some(first) = facts.targets.first() {
                        let only = facts.targets.len() == 1;
                        let folder = facts
                            .folder
                            .clone()
                            .or_else(|| first.parent().map(|p| p.to_path_buf()));
                        if let Some(folder) = folder {
                            extras.scripts = crate::scripts::menu_entries(
                                first,
                                only && single_folder,
                                &facts.targets,
                                &folder,
                                cx,
                            );
                        }
                        if only {
                            extras.actions =
                                crate::image_tools::menu_entries(first, single_folder, cx);
                        }
                    }
                    item_menu(&facts, extras)
                };
                let clear = listing.downgrade();
                let menu = cx.new(|cx| {
                    ContextMenu::new(entries, position, cx).on_dismiss(move |cx| {
                        clear.update(cx, |l, cx| l.set_menu_target(None, cx)).ok();
                    })
                });
                ws.show_overlay(menu, Placement::At(Point::default()), window, cx);
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub fn facts(targets: &[&str]) -> MenuFacts {
        MenuFacts {
            targets: targets.iter().map(PathBuf::from).collect(),
            single_folder: false,
            single_symlink: false,
            single_archive: false,
            single_browsable_archive: false,
            folder: Some(PathBuf::from("/d")),
            quick_look_key: Some("⌘Y".into()),
            get_info_key: Some("⌘I".into()),
            drop_stack_key: Some("⌘S".into()),
            pasteboard_files: 0,
            pasteboard_is_cut: false,
            pasteboard_has_text: false,
            open_with: Vec::new(),
            other_pane: None,
            compare_left: None,
            return_opens_items: false,
            tags: TagFacts::default(),
            anchor: (0., 0.),
        }
    }

    fn command_of(entries: &[MenuEntry], label: &str) -> Option<Command> {
        entries.iter().find_map(|e| match e {
            MenuEntry::Item(i) if i.label == label => i
                .action
                .as_any()
                .downcast_ref::<FileCommand>()
                .map(|c| c.command.clone()),
            _ => None,
        })
    }

    pub fn labels(entries: &[MenuEntry]) -> Vec<String> {
        crate::ui::menu_model::tidy(
            entries
                .iter()
                .map(|e| match e {
                    MenuEntry::Item(i) => MenuEntry::Header(i.label.clone()),
                    MenuEntry::Submenu { label, .. } => {
                        MenuEntry::Header(format!("{label} ›").into())
                    }
                    MenuEntry::Separator => MenuEntry::Separator,
                    MenuEntry::Header(h) => MenuEntry::Header(h.clone()),
                })
                .collect(),
        )
        .iter()
        .map(|e| match e {
            MenuEntry::Header(h) => h.to_string(),
            _ => "—".to_string(),
        })
        .collect()
    }

    #[test]
    fn single_item_menu() {
        let l = labels(&item_menu(&facts(&["/d/a.txt"]), MenuExtras::default()));
        let mut expected = vec![
            "Open",
            "Open With ›",
            "Quick Look",
            "—",
            "Copy",
            "Cut",
            "Add to Drop Stack",
            "Copy as ›",
            "—",
            "Rename",
            "Duplicate",
            "Make Alias",
            "Make Symlink",
            "Compress",
            "Share…",
            "Get Info",
            "Copy to…",
            "Move to…",
            "Select Left File for Compare",
            "Reveal in Finder",
        ];
        if has_ghostty() {
            expected.push("Open Ghostty In Folder");
        }
        expected.push("Open Terminal in Folder");
        if has_vscode() {
            expected.push("Open in VS Code");
        }
        expected.extend([
            "—",
            "Tags ›",
            "—",
            "Move to Trash",
            "—",
            "New Folder",
            "New File",
        ]);
        assert_eq!(l, expected);
    }

    fn new_tab_action(
        entries: &[MenuEntry],
    ) -> Option<(String, crate::actions::tabs::OpenInNewTab)> {
        entries.iter().find_map(|e| match e {
            MenuEntry::Item(i) => i
                .action
                .as_any()
                .downcast_ref::<crate::actions::tabs::OpenInNewTab>()
                .map(|a| (i.label.to_string(), a.clone())),
            _ => None,
        })
    }

    #[test]
    fn folder_opens_in_new_tab() {
        let mut f = facts(&["/d/Projects"]);
        f.single_folder = true;
        let menu = item_menu(&f, MenuExtras::default());
        assert_eq!(
            labels(&menu)[..3],
            ["Open", "Open in New Tab", "Open in New Window"]
        );
        let (_, action) = new_tab_action(&menu).unwrap();
        assert_eq!(action.path, PathBuf::from("/d/Projects"));
        assert_eq!(action.reveal, None);
    }

    #[test]
    fn file_away_from_its_folder_opens_the_folder_in_new_tab() {
        let mut f = facts(&["/e/notes/a.txt"]);
        f.folder = None; // a search-results tab
        let (label, action) = new_tab_action(&item_menu(&f, MenuExtras::default())).unwrap();
        assert_eq!(label, "Open Enclosing Folder in New Tab");
        assert_eq!(action.path, PathBuf::from("/e/notes"));
        assert_eq!(action.reveal.as_deref(), Some("a.txt"));
    }

    #[test]
    fn no_new_tab_entry_for_a_file_in_its_own_folder_or_many_items() {
        assert!(new_tab_action(&item_menu(&facts(&["/d/a.txt"]), MenuExtras::default())).is_none());
        let mut f = facts(&["/d/a", "/d/b"]);
        f.single_folder = true;
        assert!(new_tab_action(&item_menu(&f, MenuExtras::default())).is_none());
    }

    #[test]
    fn multi_item_menu_in_split_view() {
        let mut f = facts(&["/d/a", "/d/b", "/d/c"]);
        f.other_pane = Some(PathBuf::from("/e/Projects"));
        let l = labels(&item_menu(&f, MenuExtras::default()));
        for expected in [
            "Open 3 Items",
            "Quick Look 3 Items",
            "Copy 3 Items",
            "Cut 3 Items",
            "Add 3 Items to Drop Stack",
            "Copy as ›",
            "Duplicate 3 Items",
            "Make 3 Symlinks in Other Pane",
            "Compress 3 Items",
            "Rename 3 Items…",
            "Copy to “Projects”",
            "Move to “Projects”",
            "Move 3 Items to Trash",
        ] {
            assert!(
                l.contains(&expected.to_string()),
                "missing {expected}: {l:?}"
            );
        }
        assert!(!l.contains(&"Rename".to_string()));
        assert!(!l.contains(&"Open With ›".to_string()));
        assert!(!l.contains(&"Get Info".to_string()));
    }

    #[test]
    fn quick_look_and_get_info_act_on_the_targets() {
        let entries = item_menu(&facts(&["/d/a.txt"]), MenuExtras::default());
        assert_eq!(command_of(&entries, "Quick Look"), Some(Command::QuickLook));
        assert_eq!(command_of(&entries, "Get Info"), Some(Command::GetInfo));
        let hint = entries.iter().find_map(|e| match e {
            MenuEntry::Item(i) if i.label == "Quick Look" => i.hint.clone(),
            _ => None,
        });
        assert_eq!(hint.map(|h| h.to_string()).as_deref(), Some("⌘Y"));
    }

    #[test]
    fn scripts_and_quick_actions_land_in_their_groups() {
        let extras = MenuExtras {
            scripts: vec![MenuEntry::item("Run Me", gpui::NoAction)],
            actions: vec![MenuEntry::submenu("Quick Actions", Vec::new())],
            ..Default::default()
        };
        let l = labels(&item_menu(&facts(&["/d/a.png"]), extras));
        let at = |label: &str| l.iter().position(|s| s == label).unwrap();
        assert!(
            at("Quick Look") < at("Run Me") && at("Run Me") < at("Copy"),
            "{l:?}"
        );
        assert!(at("Tags ›") < at("Quick Actions ›"), "{l:?}");
        assert!(at("Quick Actions ›") < at("Move to Trash"), "{l:?}");
    }

    #[test]
    fn package_contents_from_the_views() {
        let mut app = nf_core::Entry::synthetic("Tool.app", true);
        app.is_package = true;
        let extras = MenuExtras {
            views: crate::listing::view_actions::package_menu(&app),
            ..Default::default()
        };
        let l = labels(&item_menu(&facts(&["/d/Tool.app"]), extras));
        let at = l.iter().position(|s| s == "Show Package Contents");
        assert!(at.is_some_and(|i| l[i - 1] == "—"), "{l:?}");
    }

    #[test]
    fn results_refuse_paste_and_new_items() {
        // In a results tab, paste and new items run the keyboard commands,
        // which refuse with the results notice.
        let mut f = facts(&[]);
        f.folder = None;
        f.pasteboard_files = 1;
        let entries = background_menu(&f, MenuExtras::default());
        assert_eq!(
            labels(&entries),
            ["Paste 1 Item", "—", "New Folder", "New File"]
        );
        for label in ["Paste 1 Item", "New Folder", "New File"] {
            assert_eq!(command_of(&entries, label), None, "{label}");
        }
    }

    #[test]
    fn background_menu_offers_paste() {
        let mut tail = vec!["—"];
        if has_ghostty() {
            tail.push("Open Ghostty In Folder");
        }
        tail.push("Open Terminal in Folder");
        if has_vscode() {
            tail.push("Open in VS Code");
        }
        let mut f = facts(&[]);
        let mut expected = vec!["New Folder", "New File"];
        expected.extend(&tail);
        assert_eq!(
            labels(&background_menu(&f, MenuExtras::default())),
            expected
        );

        f.pasteboard_files = 2;
        let mut expected = vec!["Paste 2 Items", "—", "New Folder", "New File"];
        expected.extend(&tail);
        assert_eq!(
            labels(&background_menu(&f, MenuExtras::default())),
            expected
        );

        f.pasteboard_is_cut = true;
        let mut expected = vec!["Move 2 Items Here", "—", "New Folder", "New File"];
        expected.extend(&tail);
        assert_eq!(
            labels(&background_menu(&f, MenuExtras::default())),
            expected
        );

        f.pasteboard_files = 1;
        let mut expected = vec!["Move 1 Item Here", "—", "New Folder", "New File"];
        expected.extend(&tail);
        assert_eq!(
            labels(&background_menu(&f, MenuExtras::default())),
            expected
        );
    }

    #[test]
    fn background_menu_ends_with_the_folders_view() {
        let here = TabLocation::local("/d");
        let menu = |remembered, search| {
            let extras = MenuExtras {
                views: folder_view_menu(&here, remembered, false),
                search,
                ..Default::default()
            };
            labels(&background_menu(&facts(&[]), extras))
        };
        let mut tail = vec!["—"];
        if has_ghostty() {
            tail.push("Open Ghostty In Folder");
        }
        tail.push("Open Terminal in Folder");
        if has_vscode() {
            tail.push("Open in VS Code");
        }
        tail.push("—");
        let mut expected = vec!["New Folder", "New File"];
        expected.extend(&tail);
        expected.push("Remember This Folder's View");
        assert_eq!(menu(false, Vec::new()), expected);
        let flat = vec![MenuEntry::item("Show Files in Subfolders", gpui::NoAction)];
        let mut expected_flat = tail.clone();
        expected_flat.extend(["Show Files in Subfolders", "Forget This Folder's View"]);
        assert_eq!(menu(true, flat)[2..], expected_flat);
    }

    #[test]
    fn paste_into_a_folder() {
        let mut f = facts(&["/d/folder"]);
        f.single_folder = true;
        f.pasteboard_files = 1;
        assert!(labels(&item_menu(&f, MenuExtras::default()))
            .contains(&"Paste 1 Item Into Folder".to_string()));
        f.pasteboard_is_cut = true;
        assert!(labels(&item_menu(&f, MenuExtras::default()))
            .contains(&"Move 1 Item Into Folder".to_string()));
    }

    #[test]
    fn item_menu_offers_paste_text_as_new_file() {
        let mut f = facts(&["/d/a.txt"]);
        f.pasteboard_has_text = true;
        assert!(labels(&item_menu(&f, MenuExtras::default()))
            .contains(&"Paste Text as New File".to_string()));
        f.pasteboard_files = 1;
        assert!(!labels(&item_menu(&f, MenuExtras::default()))
            .contains(&"Paste Text as New File".to_string()));
    }
}
