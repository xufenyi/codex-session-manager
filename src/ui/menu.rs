use gpui::{
    Anchor, AnchoredPositionMode, Bounds, Context, Div, Window, anchored, deferred, div, point,
    prelude::*, px, rgb, size,
};

use super::{Manager, PAGE_SIZES, Palette, Sort, button};
use crate::ui::Operation;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Menu {
    Sort,
    PageSize,
    Management,
}

#[derive(Clone, Copy)]
pub(super) enum Choice {
    Sort(Sort),
    PageSize(usize),
    Selected(Operation),
    DeleteAll,
    IndexReport,
}

pub(super) struct MenuItem {
    pub label: String,
    pub choice: Choice,
    pub selected: bool,
    pub enabled: bool,
}

impl Manager {
    pub(super) fn sort_menu(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        let options = [
            (Sort::Recent, self.label("最近更新", "Recent")),
            (Sort::Size, self.label("文件大小", "File size")),
            (Sort::Title, self.label("标题 A–Z", "Title A–Z")),
        ];
        let label = options
            .iter()
            .find_map(|(sort, label)| (*sort == self.filters.sort).then_some(*label))
            .unwrap_or(options[0].1);
        self.dropdown(
            Menu::Sort,
            label.into(),
            options.map(|(sort, label)| MenuItem {
                label: label.into(),
                choice: Choice::Sort(sort),
                selected: self.filters.sort == sort,
                enabled: true,
            }),
            palette,
            cx,
        )
    }

    pub(super) fn page_size_menu(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        let label = |count| format!("{count}{}", self.label(" 条/页", " / page"));
        self.dropdown(
            Menu::PageSize,
            label(PAGE_SIZES[self.page_size]),
            PAGE_SIZES
                .into_iter()
                .enumerate()
                .map(|(index, count)| MenuItem {
                    label: label(count),
                    choice: Choice::PageSize(index),
                    selected: self.page_size == index,
                    enabled: true,
                }),
            palette,
            cx,
        )
    }

    pub(super) fn dropdown(
        &self,
        menu: Menu,
        label: String,
        items: impl IntoIterator<Item = MenuItem>,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let id = match menu {
            Menu::Sort => "sort",
            Menu::PageSize => "page-size",
            Menu::Management => "management",
        };
        let open = self.menu == Some(menu);
        div()
            .relative()
            .flex_shrink_0()
            .child(
                button(id, format!("{label}  ▾"), palette, open).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.menu = (this.menu != Some(menu)).then_some(menu);
                        cx.notify();
                    },
                )),
            )
            .when(open, |view| {
                view.child(
                    deferred(
                        anchored()
                            .anchor(Anchor::TopLeft)
                            .position_mode(AnchoredPositionMode::Local)
                            .attach(
                                Bounds::new(point(px(0.), px(0.)), size(px(0.), px(34.))),
                                Anchor::BottomLeft,
                            )
                            .offset(point(px(0.), px(4.)))
                            .snap_to_window_with_margin(px(8.))
                            .child(
                                div()
                                    .id("session-menu-items")
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.))
                                    .min_w(px(132.))
                                    .p(px(5.))
                                    .rounded_md()
                                    .border_1()
                                    .border_color(rgb(palette.line))
                                    .bg(rgb(palette.panel))
                                    .shadow_lg()
                                    .occlude()
                                    .children(items.into_iter().enumerate().map(
                                        |(index, item)| {
                                            let choice = item.choice;
                                            button(
                                                ("menu-choice", index),
                                                if item.selected {
                                                    format!("✓  {}", item.label)
                                                } else {
                                                    item.label
                                                },
                                                palette,
                                                item.selected,
                                            )
                                            .justify_start()
                                            .border_0()
                                            .when(!item.enabled, |row| {
                                                row.opacity(0.48).cursor_default()
                                            })
                                            .when(
                                                item.enabled,
                                                |row| {
                                                    row.on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.menu = None;
                                                            this.choose(choice, window, cx);
                                                            cx.notify();
                                                        },
                                                    ))
                                                },
                                            )
                                        },
                                    )),
                            ),
                    )
                    .with_priority(2),
                )
            })
    }

    pub(super) fn menu_backdrop(&self, cx: &mut Context<Self>) -> impl IntoElement {
        deferred(
            div()
                .id("dismiss-menu-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.menu = None;
                    cx.notify();
                })),
        )
        .with_priority(1)
    }

    fn choose(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        match choice {
            Choice::Sort(sort) => {
                self.filters.sort = sort;
                self.apply_filters(cx);
            }
            Choice::PageSize(index) => {
                let first = self.page * PAGE_SIZES[self.page_size];
                self.page_size = index;
                self.page = (first / PAGE_SIZES[index]).min(self.page_count() - 1);
            }
            Choice::Selected(operation) => {
                self.manage(operation, super::manage::Selection::Selected, window, cx)
            }
            Choice::DeleteAll => {
                self.manage(Operation::Delete, super::manage::Selection::All, window, cx)
            }
            Choice::IndexReport => self.index_report(window, cx),
        }
    }
}
