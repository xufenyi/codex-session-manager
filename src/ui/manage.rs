use std::sync::Arc;

use codex_session_manager::{
    management::{self, Location, Operation, Outcome, Report, Target},
    session::Session,
    store,
};
use gpui::{
    ClipboardItem, Context, Div, PathPromptOptions, PromptButton, PromptLevel, Window, div,
    prelude::*, px, rgb,
};

use super::{Manager, Menu, MenuItem, PAGE_SIZES, Palette, button, menu::Choice, paragraph};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Selection {
    Current,
    Selected,
    All,
}

impl Manager {
    pub(super) fn choose_cli(&self, cx: &mut Context<Self>) {
        if self.managing {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                self.label(
                    "选择 Codex CLI 可执行文件",
                    "Choose the Codex CLI executable",
                )
                .into(),
            ),
        });
        cx.spawn(async move |entity, cx| {
            let selection = match paths.await {
                Ok(Ok(Some(paths))) => paths
                    .into_iter()
                    .next()
                    .map(|path| management::find_binary(Some(&path))),
                Ok(Ok(None)) => None,
                Ok(Err(error)) => Some(Err(error)),
                Err(error) => Some(Err(error.into())),
            };
            let Some(result) = selection else {
                return;
            };
            entity
                .update(cx, |this, cx| match result {
                    Ok(path) => {
                        this.preferences.codex_binary = Some(path.clone());
                        this.set_notice(format!("Codex CLI · {}", path.display()), cx);
                        this.save_preferences(cx);
                    }
                    Err(error) => this.set_notice(
                        format!(
                            "{} {error:#}",
                            this.label("无法使用此 Codex CLI。", "This Codex CLI cannot be used.")
                        ),
                        cx,
                    ),
                })
                .ok();
        })
        .detach();
    }

    fn page_ids(&self) -> impl Iterator<Item = uuid::Uuid> + '_ {
        let per_page = PAGE_SIZES[self.page_size];
        self.catalog.iter().flat_map(move |catalog| {
            self.results
                .indices
                .iter()
                .skip(self.page * per_page)
                .take(per_page)
                .filter_map(move |&index| {
                    let session = &catalog.sessions[index];
                    (!session.rollouts.is_empty()).then_some(session.id)
                })
        })
    }

    fn toggle_page(&mut self, cx: &mut Context<Self>) {
        if self.managing || self.searching {
            return;
        }
        let ids: Vec<_> = self.page_ids().collect();
        if ids.iter().all(|id| self.selected.contains(id)) {
            for id in ids {
                self.selected.remove(&id);
            }
        } else {
            self.selected.extend(ids);
        }
        cx.notify();
    }

    pub(super) fn management_toolbar(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        let all_on_page = self.page_ids().all(|id| self.selected.contains(&id));
        let has_page = self.page_ids().next().is_some();
        let selected = !self.selected.is_empty() && !self.managing;
        let total = self.catalog.as_ref().is_some_and(|catalog| {
            catalog
                .sessions
                .iter()
                .any(|session| !session.rollouts.is_empty())
        });
        let eligible = |operation: Operation| {
            selected
                && self.catalog.as_ref().is_some_and(|catalog| {
                    catalog.sessions.iter().any(|session| {
                        self.selected.contains(&session.id) && operation.applies_to(session)
                    })
                })
        };
        let items = [
            (
                Choice::Selected(Operation::Archive),
                self.label("归档选中…", "Archive selected…"),
                eligible(Operation::Archive),
            ),
            (
                Choice::Selected(Operation::Restore),
                self.label("恢复选中…", "Restore selected…"),
                eligible(Operation::Restore),
            ),
            (
                Choice::Selected(Operation::Delete),
                self.label("永久删除选中…", "Permanently delete selected…"),
                selected,
            ),
            (
                Choice::DeleteAll,
                self.label(
                    "永久删除此目录全部会话…",
                    "Permanently delete all in this directory…",
                ),
                total && !self.managing,
            ),
            (
                Choice::IndexReport,
                self.label("索引诊断…", "Index diagnostics…"),
                self.catalog.is_some(),
            ),
        ];
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                button(
                    "select-page",
                    if all_on_page && has_page {
                        self.label("取消本页", "Unselect page")
                    } else {
                        self.label("全选本页", "Select page")
                    },
                    palette,
                    false,
                )
                .when(!has_page || self.managing || self.searching, |row| {
                    row.opacity(0.48).cursor_default()
                })
                .on_click(cx.listener(|this, _, _, cx| this.toggle_page(cx))),
            )
            .child(self.dropdown(
                Menu::Management,
                self.label("管理", "Manage").into(),
                items.map(|(choice, label, enabled)| MenuItem {
                    choice,
                    label: label.into(),
                    selected: false,
                    enabled,
                }),
                palette,
                cx,
            ))
            .child(div().flex_1())
            .when(!self.selected.is_empty(), |view| {
                view.child(
                    button(
                        "clear-selection",
                        format!(
                            "{} {} ×",
                            self.label("已选", "Selected"),
                            self.selected.len()
                        ),
                        palette,
                        true,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.managing {
                            this.selected.clear();
                            cx.notify();
                        }
                    })),
                )
            })
    }

    pub(super) fn session_actions(
        &self,
        palette: Palette,
        session: &Session,
        cx: &mut Context<Self>,
    ) -> Div {
        let choices = [
            (
                Operation::Archive,
                "archive",
                self.label("归档…", "Archive…"),
            ),
            (
                Operation::Restore,
                "restore",
                self.label("恢复归档…", "Restore from archive…"),
            ),
            (
                Operation::Delete,
                "delete",
                self.label("永久删除…", "Permanently delete…"),
            ),
        ];
        div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(6.))
            .children(
                choices
                    .into_iter()
                    .filter(|(operation, _, _)| operation.applies_to(session))
                    .map(|(operation, id, label)| {
                        button(id, label, palette, false)
                            .when(operation == Operation::Delete, |button| {
                                button.text_color(rgb(palette.warning))
                            })
                            .when(self.managing, |button| {
                                button.opacity(0.48).cursor_default()
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.manage(operation, Selection::Current, window, cx)
                            }))
                    }),
            )
    }

    pub(super) fn manage(
        &mut self,
        operation: Operation,
        selection: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.managing || self.scanning {
            return;
        }
        let Some(catalog) = self.catalog.as_ref() else {
            return;
        };
        let targets: Vec<_> = catalog
            .sessions
            .iter()
            .filter(|session| match selection {
                Selection::Current => Some(session.id) == self.active,
                Selection::Selected => self.selected.contains(&session.id),
                Selection::All => true,
            })
            .filter_map(|session| Target::for_session(session, operation))
            .collect();
        if targets.is_empty() {
            self.set_notice(
                self.label(
                    "没有可执行此操作的会话。",
                    "No sessions are eligible for this operation.",
                )
                .into(),
                cx,
            );
            return;
        }
        let prepared = Location::resolve(&catalog.root).and_then(|location| {
            let binary = management::find_binary(self.preferences.codex_binary.as_deref())?;
            Ok((binary, location))
        });
        let (binary, location) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.set_notice(
                    format!(
                        "{} {error:#}",
                        self.label("无法开始管理操作。", "Cannot start management operation.")
                    ),
                    cx,
                );
                return;
            }
        };
        let action = match (operation, selection) {
            (Operation::Archive, _) => self.label("归档会话", "Archive sessions"),
            (Operation::Restore, _) => self.label("恢复归档会话", "Restore archived sessions"),
            (Operation::Delete, Selection::All) => self.label(
                "永久删除当前目录的全部会话",
                "Permanently delete all sessions in this directory",
            ),
            (Operation::Delete, _) => self.label("永久删除会话", "Permanently delete sessions"),
        };
        let mut detail = format!(
            "{} {}\n{} {}",
            self.label("会话数：", "Session count:"),
            targets.len(),
            self.label("Codex 目录：", "Codex directory:"),
            location.root.display()
        );
        if location.sqlite != location.root {
            detail.push_str(&format!("\nSQLite · {}", location.sqlite.display()));
        }
        if selection != Selection::All {
            for session in targets.iter().take(4) {
                detail.push_str(&format!(
                    "\n• {}",
                    session.title.chars().take(100).collect::<String>()
                ));
            }
            if targets.len() > 4 {
                detail.push_str("\n…");
            }
        }
        if operation == Operation::Delete {
            if selection == Selection::All {
                detail.push_str(self.label(
                    "\n此范围包含归档会话，并忽略搜索、筛选和分页。",
                    "\nIncludes archived sessions across all filters and pages.",
                ));
                if !catalog.issues.can_identify_orphans() {
                    detail.push_str(self.label(
                        "\n本次扫描不完整，本操作只包含已识别的会话。",
                        "\nThe scan was incomplete. This operation covers the sessions found in that scan.",
                    ));
                }
            }
            detail.push_str(self.label(
                "\nCodex 也会删除这些会话产生的派生会话。此操作无法恢复。",
                "\nCodex also deletes spawned descendant sessions. This action is permanent.",
            ));
        } else if operation == Operation::Archive {
            detail.push_str(self.label(
                "\nCodex 会尝试同时归档派生会话。",
                "\nCodex also attempts to archive spawned descendant sessions.",
            ));
        }
        let choice = window.prompt(
            if operation == Operation::Delete {
                PromptLevel::Warning
            } else {
                PromptLevel::Info
            },
            action,
            Some(&detail),
            &[
                PromptButton::cancel(self.label("取消", "Cancel")),
                PromptButton::new(action),
            ],
            cx,
        );
        self.managing = true;
        let background = cx.background_executor().clone();
        cx.spawn(async move |entity, cx| {
            if !matches!(choice.await, Ok(1)) {
                entity
                    .update(cx, |this, cx| {
                        this.managing = false;
                        cx.notify();
                    })
                    .ok();
                return;
            }
            entity
                .update(cx, |this, cx| {
                    this.management_report = None;
                    this.notice = None;
                    cx.notify();
                })
                .ok();
            let (result, refreshed) = background
                .spawn(async move {
                    let result = management::execute(&binary, &location, operation, targets);
                    let catalog = store::scan(&location.root, || false);
                    (result, catalog)
                })
                .await;
            entity
                .update(cx, |this, cx| {
                    this.managing = false;
                    match refreshed {
                        Ok(catalog) => {
                            this.selected.retain(|id| {
                                catalog
                                    .sessions
                                    .binary_search_by_key(id, |session| session.id)
                                    .is_ok_and(|index| !catalog.sessions[index].rollouts.is_empty())
                            });
                            this.catalog = Some(Arc::new(catalog));
                            this.scan_error = None;
                        }
                        Err(error) => {
                            this.catalog = None;
                            this.scan_error = Some(format!("{error:#}"));
                        }
                    }
                    this.clear_detail();
                    this.results = Default::default();
                    this.apply_filters(cx);
                    match result {
                        Ok(report) => this.show_management_report(report, operation, cx),
                        Err(error) => this.set_notice(
                            format!(
                                "{} {error:#}",
                                this.label(
                                    "管理操作未能执行。",
                                    "The management operation could not start."
                                )
                            ),
                            cx,
                        ),
                    }
                    cx.notify();
                })
                .ok();
        })
        .detach();
        cx.notify();
    }

    fn show_management_report(
        &mut self,
        report: Report,
        operation: Operation,
        cx: &mut Context<Self>,
    ) {
        let mut completed = 0;
        let mut skipped = 0;
        let mut failed = 0;
        let mut unverified = 0;
        let mut rows = Vec::with_capacity(report.items.len());
        for item in report.items {
            let confirmation = self.catalog.as_ref().is_some_and(|catalog| {
                let session = catalog
                    .sessions
                    .binary_search_by_key(&item.id, |session| session.id)
                    .ok()
                    .map(|index| &catalog.sessions[index]);
                match operation {
                    Operation::Archive => session
                        .is_some_and(|session| session.rollouts.iter().any(|file| file.archived)),
                    Operation::Restore => session
                        .is_some_and(|session| session.rollouts.iter().any(|file| !file.archived)),
                    Operation::Delete => {
                        catalog.issues.can_identify_orphans()
                            && session.is_none_or(|session| session.rollouts.is_empty())
                    }
                }
            });
            let (status, reason) = match item.outcome {
                Outcome::Completed if confirmation => {
                    completed += 1;
                    (self.label("完成", "Completed"), String::new())
                }
                Outcome::Completed => {
                    unverified += 1;
                    (
                        self.label("待核对", "Unverified"),
                        self.label(
                            "Codex 已响应，重新扫描未能验证最终状态。",
                            "Codex responded, but the rescan could not verify the final state.",
                        )
                        .into(),
                    )
                }
                Outcome::Skipped(reason) => {
                    skipped += 1;
                    (self.label("跳过", "Skipped"), reason)
                }
                Outcome::Failed(reason) => {
                    failed += 1;
                    (self.label("失败", "Failed"), reason)
                }
                Outcome::Uncertain(reason) => {
                    unverified += 1;
                    (self.label("待核对", "Unverified"), reason)
                }
                Outcome::NotAttempted => {
                    skipped += 1;
                    (self.label("未执行", "Not attempted"), String::new())
                }
            };
            if reason.is_empty() && confirmation && status == self.label("完成", "Completed") {
                self.selected.remove(&item.id);
            }
            rows.push((
                reason.is_empty(),
                format!("{status} · {} [{}]\n{reason}", item.title, item.id),
            ));
        }
        rows.sort_by_key(|(completed, _)| *completed);
        let prefix = self.label("管理结果", "Management results");
        let summary = format!(
            "{prefix} · {} {completed} · {} {skipped} · {} {failed} · {} {unverified}",
            self.label("完成", "Completed"),
            self.label("跳过", "Skipped"),
            self.label("失败", "Failed"),
            self.label("待核对", "Unverified")
        );
        self.management_report = Some(format!(
            "{summary}\n\n{}",
            rows.into_iter()
                .map(|(_, row)| row)
                .collect::<Vec<_>>()
                .join("\n")
        ));
        self.set_notice(summary, cx);
    }

    pub(super) fn index_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(catalog) = &self.catalog else {
            return;
        };
        let missing: Vec<_> = catalog
            .sessions
            .iter()
            .filter(|session| session.rollouts.is_empty())
            .collect();
        let summary = if catalog.issues.can_identify_orphans() {
            self.label("这些会话只有索引记录，扫描未找到相应的普通或归档日志。", "These sessions have index records and no matching active or archived log in the completed scan.")
        } else {
            self.label(
                "扫描不完整，以下项目的日志状态尚未验证。",
                "The scan was incomplete. The log status of these items remains unverified.",
            )
        };
        let entries = missing
            .iter()
            .map(|session| format!("{} · {}", session.id, session.title))
            .collect::<Vec<_>>()
            .join("\n");
        let title = self.label("索引诊断", "Index diagnostics");
        let text = format!(
            "{summary}\n{} · {}\n\n{entries}",
            catalog.root.display(),
            missing.len()
        );
        self.report_prompt(title, text, window, cx);
    }

    pub(super) fn report_prompt(
        &self,
        title: &str,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut preview = text.lines().take(16).collect::<Vec<_>>().join("\n");
        if preview.len() < text.len() {
            preview.push_str("\n…");
        }
        let choice = window.prompt(
            PromptLevel::Info,
            title,
            Some(&preview),
            &[
                PromptButton::cancel(self.label("关闭", "Close")),
                PromptButton::new(self.label("复制报告", "Copy report")),
            ],
            cx,
        );
        cx.spawn(async move |entity, cx| {
            if matches!(choice.await, Ok(1)) {
                entity
                    .update(cx, |_, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(text))
                    })
                    .ok();
            }
        })
        .detach();
    }

    pub(super) fn busy_notice(&self, palette: Palette) -> Div {
        div()
            .px(px(24.))
            .py(px(5.))
            .bg(rgb(palette.panel))
            .child(paragraph(
                self.label("管理操作进行中。", "Management operation in progress."),
                palette,
            ))
    }
}
