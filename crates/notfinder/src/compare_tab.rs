//! Beyond Compare–inspired side-by-side folder comparison tab.
//!
//! Shows two local folders side by side with color-coded differences
//! (orphan = blue, newer = red, different size = amber, same = plain),
//! filter pills (All / Diffs / Orphans), one-click copy left→right /
//! right→left buttons in the center gutter, and an "Open in Beyond Compare"
//! button when `bcomp` is installed.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use gpui::{
    div, prelude::*, px, Context, Hsla, MouseButton, Render, Rgba, SharedString, Window,
};
use nf_core::compare_dirs::{compare_dirs, CompareRow, CompareSide, DiffKind};
use nf_core::format::format_size;

use crate::theme::ActiveTheme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Filter {
    All,
    Diffs,
    Orphans,
}

pub struct CompareView {
    left: PathBuf,
    right: PathBuf,
    rows: Vec<CompareRow>,
    loading: bool,
    error: Option<String>,
    filter: Filter,
}

impl CompareView {
    pub fn new(left: PathBuf, right: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut view = CompareView {
            left,
            right,
            rows: Vec::new(),
            loading: false,
            error: None,
            filter: Filter::All,
        };
        view.reload(cx);
        view
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        let left = self.left.clone();
        let right = self.right.clone();
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { compare_dirs(&left, &right) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |view, cx| {
                view.loading = false;
                match result {
                    Ok(rows) => view.rows = rows,
                    Err(e) => view.error = Some(nf_core::ops::sys::reason(&e)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn copy_side(&mut self, src: PathBuf, dest_dir: PathBuf, cx: &mut Context<Self>) {
        let name = nf_core::entry::display_name(&src);
        let dest = dest_dir.join(&name);
        let task = cx.background_executor().spawn(async move {
            copy_item(&src, &dest)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |view, cx| {
                match result {
                    Ok(()) => {
                        crate::notices::show(cx, format!("Copied “{name}”"));
                        view.reload(cx);
                    }
                    Err(e) => {
                        crate::notices::show_error(
                            cx,
                            format!("Couldn't copy “{name}”: {e}"),
                        );
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_in_beyond_compare(&self, cx: &mut Context<Self>) {
        let Some(bin) = crate::workspace::file_ops_menu::beyond_compare_bin() else {
            return;
        };
        let (left, right) = (self.left.clone(), self.right.clone());
        cx.spawn(async move |_, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    std::process::Command::new(bin)
                        .arg(left)
                        .arg(right)
                        .spawn()
                })
                .await;
            if let Err(e) = res {
                cx.update(|cx| {
                    crate::notices::show_error(cx, format!("Couldn't open Beyond Compare: {e}"))
                })
                .ok();
            }
        })
        .detach();
    }

    fn visible_rows(&self) -> Vec<CompareRow> {
        self.rows
            .iter()
            .filter(|r| match self.filter {
                Filter::All => true,
                Filter::Diffs => r.diff.is_diff(),
                Filter::Orphans => r.diff.is_orphan(),
            })
            .cloned()
            .collect()
    }

    fn toolbar_button(
        label: &'static str,
        active: bool,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let bg = if active {
            theme.accent
        } else {
            theme.surface
        };
        let fg = if active {
            theme.on_accent
        } else {
            theme.text
        };
        div()
            .px(px(9.0))
            .py(px(3.0))
            .rounded(px(4.0))
            .bg(bg)
            .text_color(fg)
            .text_size(px(12.0))
            .border_1()
            .border_color(if active { theme.accent } else { theme.border })
            .cursor_pointer()
            .hover(|s| s.opacity(0.9))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| on_click(this, window, cx)),
            )
            .child(label)
    }
}

/// Recursive copy helper for a file or folder into `dest` (creating parent dirs
/// and preserving modification time via `cp -Rp` on macOS).
fn copy_item(src: &Path, dest: &Path) -> Result<(), String> {
    if dest.exists() {
        let _ = nf_core::ops::remove::remove_tree(dest);
    }
    let output = std::process::Command::new("/bin/cp")
        .args(["-Rp"])
        .arg(src)
        .arg(dest)
        .output()
        .map_err(|e| nf_core::ops::sys::reason(&e))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(stderr.trim().to_string())
    }
}

fn format_time(time: Option<SystemTime>) -> String {
    let Some(t) = time else {
        return String::new();
    };
    nf_core::format::format_date(t)
}

/// Beyond Compare–style row colors.
fn side_colors(diff: DiffKind, is_left: bool, is_dark: bool, default_text: Hsla, muted: Hsla) -> (Option<Hsla>, Hsla) {
    let alpha = if is_dark { 0.22 } else { 0.12 };
    let blue: Hsla = Rgba { r: 0.20, g: 0.50, b: 0.95, a: alpha }.into();
    let red: Hsla = Rgba { r: 0.90, g: 0.22, b: 0.22, a: alpha }.into();
    let amber: Hsla = Rgba { r: 0.92, g: 0.65, b: 0.10, a: alpha }.into();
    let red_text: Hsla = if is_dark {
        Rgba { r: 1.0, g: 0.45, b: 0.45, a: 1.0 }.into()
    } else {
        Rgba { r: 0.72, g: 0.10, b: 0.10, a: 1.0 }.into()
    };
    let blue_text: Hsla = if is_dark {
        Rgba { r: 0.50, g: 0.76, b: 1.0, a: 1.0 }.into()
    } else {
        Rgba { r: 0.08, g: 0.34, b: 0.75, a: 1.0 }.into()
    };
    let amber_text: Hsla = if is_dark {
        Rgba { r: 1.0, g: 0.80, b: 0.35, a: 1.0 }.into()
    } else {
        Rgba { r: 0.62, g: 0.40, b: 0.0, a: 1.0 }.into()
    };

    match (diff, is_left) {
        (DiffKind::LeftOnly, true) | (DiffKind::RightOnly, false) => (Some(blue), blue_text),
        (DiffKind::LeftNewer, true) | (DiffKind::RightNewer, false) => (Some(red), red_text),
        (DiffKind::LeftNewer, false) | (DiffKind::RightNewer, true) => (None, muted),
        (DiffKind::DifferentSize, _) => (Some(amber), amber_text),
        _ => (None, default_text),
    }
}

fn render_side(
    name: &str,
    is_dir: bool,
    side: Option<&CompareSide>,
    bg: Option<Hsla>,
    text_color: Hsla,
    muted: Hsla,
) -> impl IntoElement {
    let mut cell = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .px(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(8.0));
    if let Some(bg) = bg {
        cell = cell.bg(bg);
    }
    let Some(s) = side else {
        return cell;
    };
    let prefix = if is_dir { "▸ " } else { "" };
    let size = s.size.map(format_size).unwrap_or_else(|| "—".to_string());
    let modified = format_time(s.modified);

    cell.child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_size(px(12.5))
            .text_color(text_color)
            .child(SharedString::from(format!("{prefix}{name}"))),
    )
    .child(
        div()
            .w(px(70.0))
            .flex_none()
            .text_right()
            .text_size(px(11.5))
            .text_color(muted)
            .child(SharedString::from(size)),
    )
    .child(
        div()
            .w(px(120.0))
            .flex_none()
            .text_right()
            .text_size(px(11.5))
            .text_color(muted)
            .child(SharedString::from(modified)),
    )
}

impl Render for CompareView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let has_bcomp = crate::workspace::file_ops_menu::beyond_compare_bin().is_some();
        let diffs = self.rows.iter().filter(|r| r.diff.is_diff()).count();
        let orphans = self.rows.iter().filter(|r| r.diff.is_orphan()).count();
        let visible = self.visible_rows();
        let left_dir = self.left.clone();
        let right_dir = self.right.clone();

        let toolbar = div()
            .flex_none()
            .h(px(36.0))
            .px(px(10.0))
            .bg(theme.surface)
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(Self::toolbar_button(
                "All",
                self.filter == Filter::All,
                |v, _, cx| {
                    v.filter = Filter::All;
                    cx.notify();
                },
                cx,
            ))
            .child(Self::toolbar_button(
                "Diffs",
                self.filter == Filter::Diffs,
                |v, _, cx| {
                    v.filter = Filter::Diffs;
                    cx.notify();
                },
                cx,
            ))
            .child(Self::toolbar_button(
                "Orphans",
                self.filter == Filter::Orphans,
                |v, _, cx| {
                    v.filter = Filter::Orphans;
                    cx.notify();
                },
                cx,
            ))
            .child(div().w(px(8.0)))
            .child(Self::toolbar_button(
                "⇄ Swap",
                false,
                |v, _, cx| {
                    std::mem::swap(&mut v.left, &mut v.right);
                    v.reload(cx);
                },
                cx,
            ))
            .child(Self::toolbar_button(
                "↻ Refresh",
                false,
                |v, _, cx| v.reload(cx),
                cx,
            ))
            .when(has_bcomp, |d| {
                d.child(Self::toolbar_button(
                    "Open in Beyond Compare",
                    false,
                    |v, _, cx| v.open_in_beyond_compare(cx),
                    cx,
                ))
            })
            .child(div().flex_1())
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.text_muted)
                    .child(SharedString::from(format!(
                        "{} items · {diffs} diffs · {orphans} orphans",
                        self.rows.len()
                    ))),
            );

        let headers = div()
            .flex_none()
            .h(px(28.0))
            .bg(theme.background)
            .border_b_1()
            .border_color(theme.border)
            .flex()
            .flex_row()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(8.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(11.5))
                    .text_color(theme.header_text_active)
                    .child(SharedString::from(self.left.display().to_string())),
            )
            .child(
                div()
                    .w(px(64.0))
                    .flex_none()
                    .text_center()
                    .text_size(px(11.0))
                    .text_color(theme.header_text)
                    .child("Copy"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(8.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(11.5))
                    .text_color(theme.header_text_active)
                    .child(SharedString::from(self.right.display().to_string())),
            );

        let mut list = div()
            .id("compare-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();

        if self.loading {
            list = list.child(
                div()
                    .p(px(16.0))
                    .text_size(px(12.5))
                    .text_color(theme.text_muted)
                    .child("Comparing folders…"),
            );
        } else if let Some(err) = &self.error {
            list = list.child(
                div()
                    .p(px(16.0))
                    .text_size(px(12.5))
                    .text_color(theme.error)
                    .child(SharedString::from(err.clone())),
            );
        } else if visible.is_empty() {
            list = list.child(
                div()
                    .p(px(16.0))
                    .text_size(px(12.5))
                    .text_color(theme.text_muted)
                    .child("No matching items."),
            );
        } else {
            for (ix, row) in visible.into_iter().enumerate() {
                let (lbg, lfg) = side_colors(
                    row.diff,
                    true,
                    theme.is_dark,
                    theme.text,
                    theme.text_muted,
                );
                let (rbg, rfg) = side_colors(
                    row.diff,
                    false,
                    theme.is_dark,
                    theme.text,
                    theme.text_muted,
                );
                let left_src = row.left.as_ref().map(|s| s.path.clone());
                let right_src = row.right.as_ref().map(|s| s.path.clone());
                let ldir = left_dir.clone();
                let rdir = right_dir.clone();
                let is_diff = row.diff.is_diff();

                let gutter = div()
                    .w(px(64.0))
                    .flex_none()
                    .h_full()
                    .border_x_1()
                    .border_color(theme.border)
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .when(left_src.is_some() && is_diff, |d| {
                        let src = left_src.clone().unwrap();
                        let dest = rdir.clone();
                        d.child(
                            div()
                                .id(("copy-r", ix))
                                .px(px(4.0))
                                .rounded(px(3.0))
                                .text_size(px(12.0))
                                .text_color(theme.accent)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.row_hover))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.copy_side(src.clone(), dest.clone(), cx);
                                    }),
                                )
                                .child("→"),
                        )
                    })
                    .when(!is_diff, |d| {
                        d.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.text_muted)
                                .child("="),
                        )
                    })
                    .when(right_src.is_some() && is_diff, |d| {
                        let src = right_src.clone().unwrap();
                        let dest = ldir.clone();
                        d.child(
                            div()
                                .id(("copy-l", ix))
                                .px(px(4.0))
                                .rounded(px(3.0))
                                .text_size(px(12.0))
                                .text_color(theme.accent)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.row_hover))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.copy_side(src.clone(), dest.clone(), cx);
                                    }),
                                )
                                .child("←"),
                        )
                    });

                list = list.child(
                    div()
                        .id(("compare-row", ix))
                        .w_full()
                        .h(px(24.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .border_b_1()
                        .border_color(theme.border.opacity(0.45))
                        .hover(|s| s.bg(theme.row_hover))
                        .child(render_side(
                            &row.name,
                            row.is_dir,
                            row.left.as_ref(),
                            lbg,
                            lfg,
                            theme.text_muted,
                        ))
                        .child(gutter)
                        .child(render_side(
                            &row.name,
                            row.is_dir,
                            row.right.as_ref(),
                            rbg,
                            rfg,
                            theme.text_muted,
                        )),
                );
            }
        }

        div()
            .size_full()
            .bg(theme.background)
            .flex()
            .flex_col()
            .child(toolbar)
            .child(headers)
            .child(list)
    }
}
