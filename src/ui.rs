use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use codex_session_manager::{
    management::Operation,
    preferences::{Language, Preferences, Theme},
    session::{Filters, Rollout, Scope, Session, Sort},
    store::{self, Catalog},
    timeline::{self, MatchKind, Message, Role, SearchHit, SearchResult, Timeline},
};
use gpui::{
    ClipboardItem, Context, Div, Entity, FontWeight, HighlightStyle, Image, ImageFormat,
    ListAlignment, ListState, PathPromptOptions, Render, SharedString, Stateful, StyledText,
    Subscription, Task, Window, WindowAppearance, div, img, list, prelude::*, px, rgb,
};
use jiff::Timestamp;
use uuid::Uuid;

use crate::input::{InputEvent, TextInput};

mod manage;
mod menu;
use menu::{Menu, MenuItem};

const PAGE_SIZES: [usize; 3] = [10, 25, 50];
const ROLES: [Role; 4] = [
    Role::User,
    Role::Assistant,
    Role::ToolCall,
    Role::ToolOutput,
];

#[derive(Default)]
struct Job {
    cancellation: Option<Arc<AtomicBool>>,
    task: Option<Task<()>>,
}

impl Job {
    fn begin(&mut self) -> Arc<AtomicBool> {
        self.cancel();
        let flag = Arc::new(AtomicBool::new(false));
        self.cancellation = Some(flag.clone());
        flag
    }

    fn cancel(&mut self) {
        if let Some(flag) = self.cancellation.take() {
            flag.store(true, Ordering::Relaxed);
        }
        self.task.take();
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(crate) struct Manager {
    preferences: Preferences,
    icon: Arc<Image>,
    path_input: Entity<TextInput>,
    search_input: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,
    opened_path: Option<PathBuf>,
    catalog: Option<Arc<Catalog>>,
    scan_job: Job,
    scanning: bool,
    scan_error: Option<String>,
    search_job: Job,
    searching: bool,
    filters: Filters,
    results: SearchResult,
    page: usize,
    page_size: usize,
    active: Option<Uuid>,
    active_file: Option<PathBuf>,
    role: Option<Role>,
    detail_job: Job,
    detail: Option<Arc<Timeline>>,
    detail_error: Option<String>,
    detail_loading: bool,
    timeline_list: ListState,
    visible_messages: Arc<Vec<usize>>,
    exporting: bool,
    notice: Option<String>,
    menu: Option<Menu>,
    selected: BTreeSet<Uuid>,
    managing: bool,
    management_report: Option<String>,
}

impl Manager {
    pub(crate) fn new(directory: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let preferences = Preferences::load();
        let language = preferences.language;
        let directory = directory.or_else(|| preferences.default_root());
        let path_input = cx.new(|cx| {
            let mut input = TextInput::new(
                tr(language, "输入 Codex 目录路径", "Enter the Codex directory"),
                cx,
            );
            if let Some(path) = &directory {
                input.set_text(path.display().to_string(), cx);
            }
            input
        });
        let search_input = cx.new(|cx| {
            TextInput::new(
                tr(
                    language,
                    "搜索标题、ID、历史摘要和正文",
                    "Search titles, IDs, summaries and messages",
                ),
                cx,
            )
        });
        let subscriptions = vec![
            cx.subscribe(&path_input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Submitted) {
                    this.open_typed_path(cx);
                }
            }),
            cx.subscribe(&search_input, |this, _, _event, cx| this.apply_filters(cx)),
        ];

        let mut manager = Self {
            preferences,
            icon: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                include_bytes!("../assets/icon.png").to_vec(),
            )),
            path_input,
            search_input,
            _subscriptions: subscriptions,
            opened_path: None,
            catalog: None,
            scan_job: Job::default(),
            scanning: false,
            scan_error: None,
            search_job: Job::default(),
            searching: false,
            filters: Filters::default(),
            results: SearchResult::default(),
            page: 0,
            page_size: 0,
            active: None,
            active_file: None,
            role: None,
            detail_job: Job::default(),
            detail: None,
            detail_error: None,
            detail_loading: false,
            timeline_list: ListState::new(0, ListAlignment::Top, px(420.)),
            visible_messages: Arc::default(),
            exporting: false,
            notice: None,
            menu: None,
            selected: BTreeSet::new(),
            managing: false,
            management_report: None,
        };
        if let Some(directory) = directory {
            manager.start_scan(directory, false, cx);
        }
        manager
    }

    fn label(&self, zh: &'static str, en: &'static str) -> &'static str {
        tr(self.preferences.language, zh, en)
    }

    fn open_typed_path(&mut self, cx: &mut Context<Self>) {
        let value = self.path_input.read(cx).text().trim();
        if value.is_empty() {
            return;
        }
        let path = if value == "~" || value.starts_with("~/") || value.starts_with("~\\") {
            dirs::home_dir()
                .map(|home| home.join(value.get(2..).unwrap_or_default()))
                .unwrap_or_else(|| value.into())
        } else {
            value.into()
        };
        self.start_scan(path, true, cx);
    }

    fn open_picker(&self, cx: &mut Context<Self>) {
        if self.managing {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(
                self.label("选择 Codex 数据目录", "Choose the Codex data directory")
                    .into(),
            ),
        });
        cx.spawn(async move |entity, cx| {
            let result = paths.await;
            entity
                .update(cx, |this, cx| match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            this.start_scan(path, true, cx);
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => this.set_notice(error.to_string(), cx),
                    Err(_) => this.set_notice(
                        this.label(
                            "目录选择器不可用，请输入路径",
                            "Folder picker unavailable. Enter the path instead.",
                        )
                        .into(),
                        cx,
                    ),
                })
                .ok();
        })
        .detach();
    }

    fn start_scan(&mut self, root: PathBuf, remember: bool, cx: &mut Context<Self>) {
        if self.managing {
            return;
        }
        let same_path = self.opened_path.as_ref() == Some(&root);
        self.opened_path = Some(root.clone());
        self.path_input.update(cx, |input, cx| {
            input.set_text(root.display().to_string(), cx)
        });
        if !same_path {
            self.active = None;
            self.active_file = None;
            self.selected.clear();
            self.management_report = None;
        }
        self.menu = None;
        self.catalog = None;
        self.search_job.cancel();
        self.searching = false;
        self.results = SearchResult::default();
        self.clear_detail();
        self.page = 0;
        self.scanning = true;
        self.scan_error = None;
        self.notice = None;
        let cancelled = self.scan_job.begin();
        let scan =
            cx.background_spawn(
                async move { store::scan(&root, || cancelled.load(Ordering::Relaxed)) },
            );
        self.scan_job.task = Some(cx.spawn(async move |entity, cx| {
            let result = scan.await;
            entity
                .update(cx, |this, cx| {
                    this.scanning = false;
                    match result {
                        Ok(catalog) => {
                            if remember {
                                this.preferences.root = this.opened_path.clone();
                            }
                            this.selected.retain(|id| {
                                catalog
                                    .sessions
                                    .binary_search_by_key(id, |session| session.id)
                                    .is_ok_and(|index| !catalog.sessions[index].rollouts.is_empty())
                            });
                            this.catalog = Some(Arc::new(catalog));
                            if remember {
                                this.save_preferences(cx);
                            }
                            this.apply_filters(cx);
                        }
                        Err(error) => this.scan_error = Some(format!("{error:#}")),
                    }
                    cx.notify();
                })
                .ok();
        }));
        cx.notify();
    }

    fn apply_filters(&mut self, cx: &mut Context<Self>) {
        self.filters.query = self.search_input.read(cx).text().to_owned();
        self.page = 0;
        let cancelled = self.search_job.begin();
        self.searching = false;
        let Some(catalog) = self.catalog.clone() else {
            cx.notify();
            return;
        };
        let candidates = self.filters.candidates(&catalog.sessions);
        let query = self.filters.query.trim().to_owned();
        if query.is_empty() {
            self.finish_search(
                SearchResult {
                    indices: candidates,
                    ..Default::default()
                },
                cx,
            );
            return;
        }
        let scope = self.filters.scope;
        self.searching = true;
        self.results = SearchResult::default();
        let background = cx.background_executor().clone();
        self.search_job.task = Some(cx.spawn(async move |entity, cx| {
            background.timer(Duration::from_millis(180)).await;
            let result = background
                .spawn(async move {
                    timeline::search(
                        &catalog.root,
                        &catalog.sessions,
                        candidates,
                        &query,
                        scope,
                        || cancelled.load(Ordering::Relaxed),
                    )
                })
                .await;
            entity
                .update(cx, |this, cx| this.finish_search(result, cx))
                .ok();
        }));
        cx.notify();
    }

    fn finish_search(&mut self, results: SearchResult, cx: &mut Context<Self>) {
        self.results = results;
        self.searching = false;
        let Some(catalog) = &self.catalog else {
            return;
        };
        let next = self
            .results
            .indices
            .iter()
            .position(|&index| Some(catalog.sessions[index].id) == self.active);
        let index = next
            .map(|position| {
                self.page = position / PAGE_SIZES[self.page_size];
                self.results.indices[position]
            })
            .or_else(|| self.results.indices.first().copied());
        if let Some(index) = index {
            self.select_session(index, cx);
        } else {
            self.active = None;
            self.active_file = None;
            self.clear_detail();
        }
        cx.notify();
    }

    fn current(&self) -> Option<&Session> {
        let id = self.active?;
        let sessions = &self.catalog.as_ref()?.sessions;
        sessions
            .binary_search_by_key(&id, |session| session.id)
            .ok()
            .map(|index| &sessions[index])
    }

    fn current_file(&self) -> Option<&Rollout> {
        let path = self.active_file.as_ref()?;
        self.current()?
            .rollouts
            .iter()
            .find(|file| &file.path == path)
    }

    fn select_session(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(session) = self
            .catalog
            .as_ref()
            .and_then(|catalog| catalog.sessions.get(index))
        else {
            return;
        };
        let matching = self
            .results
            .hits
            .get(&index)
            .and_then(|hit| hit.file.clone());
        let same_session = self.active == Some(session.id);
        let previous = same_session.then(|| self.active_file.clone()).flatten();
        let file = matching
            .or(previous.filter(|path| {
                session
                    .rollouts
                    .iter()
                    .any(|file| file.path == *path && self.filters.scope.includes(file))
            }))
            .or_else(|| {
                let mut files = session
                    .rollouts
                    .iter()
                    .filter(|file| self.filters.scope.includes(file));
                let first = files.next()?;
                files.next().is_none().then(|| first.path.clone())
            });
        let already_loaded = same_session
            && self.active_file == file
            && (self.detail.is_some() || self.detail_loading);
        self.active = Some(session.id);
        self.active_file = file;
        if !already_loaded {
            self.load_detail(cx);
        }
        cx.notify();
    }

    fn clear_detail(&mut self) {
        self.detail_job.cancel();
        self.detail_loading = false;
        self.detail = None;
        self.detail_error = None;
        self.visible_messages = Arc::default();
        self.timeline_list.reset(0);
    }

    fn load_detail(&mut self, cx: &mut Context<Self>) {
        self.clear_detail();
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let Some(id) = self.active else {
            return;
        };
        let Ok(index) = catalog
            .sessions
            .binary_search_by_key(&id, |session| session.id)
        else {
            return;
        };
        let file = self.active_file.clone();
        if file.is_none() && !catalog.sessions[index].rollouts.is_empty() {
            return;
        }
        let cancelled = self.detail_job.begin();
        self.detail_loading = true;
        let task = cx.background_spawn(async move {
            let session = &catalog.sessions[index];
            let rollout =
                file.and_then(|path| session.rollouts.iter().find(|file| file.path == path));
            timeline::read(&catalog.root, session, rollout, || {
                cancelled.load(Ordering::Relaxed)
            })
        });
        self.detail_job.task = Some(cx.spawn(async move |entity, cx| {
            let detail = task.await;
            entity
                .update(cx, |this, cx| {
                    this.detail_loading = false;
                    match detail {
                        Ok(detail) => this.detail = Some(Arc::new(detail)),
                        Err(error) => this.detail_error = Some(format!("{error:#}")),
                    }
                    this.update_visible_messages();
                    cx.notify();
                })
                .ok();
        }));
    }

    fn update_visible_messages(&mut self) {
        self.visible_messages = Arc::new(
            self.detail
                .as_ref()
                .map(|timeline| {
                    timeline
                        .messages
                        .iter()
                        .enumerate()
                        .filter_map(|(index, message)| {
                            self.role
                                .is_none_or(|role| role == message.role)
                                .then_some(index)
                        })
                        .collect()
                })
                .unwrap_or_default(),
        );
        self.timeline_list.reset(self.visible_messages.len());
    }

    fn export_current(&mut self, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let Some(file) = self.current_file().cloned() else {
            return;
        };
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let folder = dirs::download_dir()
            .filter(|path| path.is_dir())
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let filename = file.path.file_name().and_then(|name| name.to_str());
        let destination = cx.prompt_for_new_path(&folder, filename);
        let background = cx.background_executor().clone();
        self.exporting = true;
        cx.spawn(async move |entity, cx| {
            let result = match destination.await {
                Ok(Ok(Some(path))) => {
                    background
                        .spawn(async move {
                            store::export(&catalog.root, &file, &path).map(|_| Some(path))
                        })
                        .await
                }
                Ok(Ok(None)) => Ok(None),
                Ok(Err(error)) => Err(error),
                Err(error) => Err(error.into()),
            };
            entity
                .update(cx, |this, cx| {
                    this.exporting = false;
                    match result {
                        Ok(Some(path)) => this.set_notice(
                            format!(
                                "{} {}",
                                this.label("已导出到", "Exported to"),
                                path.display()
                            ),
                            cx,
                        ),
                        Ok(None) => {}
                        Err(error) => this.set_notice(
                            format!("{} {error:#}", this.label("导出失败。", "Export failed.")),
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

    fn save_preferences(&mut self, cx: &mut Context<Self>) {
        let resolved = self
            .opened_path
            .as_ref()
            .and_then(|path| path.canonicalize().ok());
        if let Err(error) = self.preferences.save(resolved.as_deref()) {
            self.set_notice(
                format!(
                    "{} {error:#}",
                    self.label("无法保存应用设置。", "Could not save app preferences.")
                ),
                cx,
            );
        }
    }

    fn set_notice(&mut self, text: String, cx: &mut Context<Self>) {
        self.notice = Some(text);
        cx.notify();
    }

    fn next_theme(&mut self, cx: &mut Context<Self>) {
        self.preferences.theme = match self.preferences.theme {
            Theme::System => Theme::Light,
            Theme::Light => Theme::Dark,
            Theme::Dark => Theme::System,
        };
        self.save_preferences(cx);
        cx.notify();
    }

    fn change_language(&mut self, cx: &mut Context<Self>) {
        self.preferences.language = match self.preferences.language {
            Language::Chinese => Language::English,
            Language::English => Language::Chinese,
        };
        for (entity, text) in [
            (
                &self.path_input,
                self.label("输入 Codex 目录路径", "Enter the Codex directory"),
            ),
            (
                &self.search_input,
                self.label(
                    "搜索标题、ID、历史摘要和正文",
                    "Search titles, IDs, summaries and messages",
                ),
            ),
        ] {
            entity.update(cx, |field, cx| field.set_placeholder(text, cx));
        }
        self.save_preferences(cx);
        cx.notify();
    }

    fn page_count(&self) -> usize {
        self.results
            .indices
            .len()
            .div_ceil(PAGE_SIZES[self.page_size])
            .max(1)
    }
}

fn tr(language: Language, zh: &'static str, en: &'static str) -> &'static str {
    match language {
        Language::Chinese => zh,
        Language::English => en,
    }
}

fn timestamp(stamp: Option<Timestamp>) -> String {
    stamp
        .map(|stamp| {
            stamp
                .to_zoned(jiff::tz::TimeZone::system())
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}

fn file_size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.1} KiB", bytes as f64 / 1024.),
        _ => format!("{:.1} MiB", bytes as f64 / 1_048_576.),
    }
}

#[derive(Clone, Copy)]
struct Palette {
    background: u32,
    panel: u32,
    sidebar: u32,
    line: u32,
    text: u32,
    subtle: u32,
    field: u32,
    hover: u32,
    selected: u32,
    accent: u32,
    warning: u32,
    highlight: u32,
}

impl Palette {
    fn for_window(theme: Theme, window: &Window) -> Self {
        let dark = theme == Theme::Dark
            || (theme == Theme::System
                && matches!(
                    window.appearance(),
                    WindowAppearance::Dark | WindowAppearance::VibrantDark
                ));
        if dark {
            Self {
                background: 0x131b18,
                panel: 0x19221e,
                sidebar: 0x161f1b,
                line: 0x314239,
                text: 0xe7eee8,
                subtle: 0x9eb2a6,
                field: 0x1d2923,
                hover: 0x273831,
                selected: 0x243e33,
                accent: 0xaad9bb,
                warning: 0xf2bf7f,
                highlight: 0x5a492a,
            }
        } else {
            Self {
                background: 0xf8f9f5,
                panel: 0xffffff,
                sidebar: 0xf3f6f1,
                line: 0xdde5dd,
                text: 0x1d3027,
                subtle: 0x53655c,
                field: 0xffffff,
                hover: 0xe8eee8,
                selected: 0xe0ede4,
                accent: 0x245b43,
                warning: 0x825329,
                highlight: 0xf7e8a6,
            }
        }
    }
}

fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    palette: Palette,
    selected: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .h(px(34.))
        .px(px(10.))
        .whitespace_nowrap()
        .text_size(px(12.))
        .rounded_md()
        .border_1()
        .border_color(rgb(palette.line))
        .bg(rgb(if selected {
            palette.selected
        } else {
            palette.field
        }))
        .text_color(rgb(if selected {
            palette.accent
        } else {
            palette.text
        }))
        .cursor_pointer()
        .hover(move |style| style.bg(rgb(palette.hover)))
        .child(label.into())
}

fn field(input: &Entity<TextInput>, palette: Palette) -> Div {
    div()
        .flex()
        .min_w_0()
        .flex_1()
        .rounded_md()
        .border_1()
        .border_color(rgb(palette.line))
        .bg(rgb(palette.field))
        .child(input.clone())
}

fn paragraph(text: impl Into<SharedString>, palette: Palette) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(20.))
        .text_color(rgb(palette.subtle))
        .child(text.into())
}

fn marked(text: &str, query: &str, palette: Palette) -> StyledText {
    StyledText::new(text.to_owned()).with_highlights(
        timeline::highlight_ranges(text, query)
            .into_iter()
            .map(|range| {
                (
                    range,
                    HighlightStyle {
                        background_color: Some(rgb(palette.highlight).into()),
                        ..Default::default()
                    },
                )
            }),
    )
}

fn marked_hit(hit: &SearchHit, query: &str, palette: Palette) -> StyledText {
    let mut ranges = timeline::highlight_ranges(&hit.snippet, query);
    if !ranges
        .iter()
        .any(|range| range.start < hit.highlight.end && range.end > hit.highlight.start)
    {
        ranges.push(hit.highlight.clone());
        ranges.sort_by_key(|range| range.start);
    }
    StyledText::new(hit.snippet.clone()).with_highlights(ranges.into_iter().map(|range| {
        (
            range,
            HighlightStyle {
                background_color: Some(rgb(palette.highlight).into()),
                ..Default::default()
            },
        )
    }))
}

impl Manager {
    fn toolbar(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        let name = self.label("Codex 会话管理器", "Codex Session Manager");
        let theme = match self.preferences.theme {
            Theme::System => self.label("主题：系统", "Theme: system"),
            Theme::Light => self.label("主题：浅色", "Theme: light"),
            Theme::Dark => self.label("主题：深色", "Theme: dark"),
        };
        div()
            .flex()
            .flex_col()
            .px(px(24.))
            .py(px(14.))
            .gap(px(12.))
            .bg(rgb(palette.panel))
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(img(self.icon.clone()).size(px(33.)).flex_shrink_0())
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        button("locate-codex", "Codex CLI…", palette, false)
                            .on_click(cx.listener(|this, _, _, cx| this.choose_cli(cx))),
                    )
                    .child(
                        button("theme", theme, palette, false)
                            .on_click(cx.listener(|this, _, _, cx| this.next_theme(cx))),
                    )
                    .child(
                        button("language", self.label("EN", "简体中文"), palette, false)
                            .on_click(cx.listener(|this, _, _, cx| this.change_language(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(field(&self.path_input, palette))
                    .child(
                        button(
                            "open-path",
                            self.label("打开路径", "Open path"),
                            palette,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_typed_path(cx))),
                    )
                    .child(
                        button(
                            "choose-folder",
                            self.label("选择目录", "Choose folder"),
                            palette,
                            true,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.open_picker(cx))),
                    )
                    .child(
                        button("refresh", self.label("重新扫描", "Rescan"), palette, false)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(path) = this.opened_path.clone() {
                                    this.start_scan(path, false, cx);
                                }
                            })),
                    ),
            )
    }

    fn sidebar(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        let scopes = [
            (Scope::All, "all", self.label("全部", "All")),
            (Scope::Active, "active", self.label("活跃", "Active")),
            (Scope::Archived, "archived", self.label("归档", "Archived")),
            (
                Scope::IndexOnly,
                "indexed",
                self.label("仅索引", "Index only"),
            ),
        ];
        let per_page = PAGE_SIZES[self.page_size];
        let total = self
            .catalog
            .as_ref()
            .map_or(0, |catalog| catalog.sessions.len());
        let count = if self.scanning {
            self.label("正在扫描…", "Scanning…").into()
        } else if self.searching {
            self.label("正在搜索正文…", "Searching messages…").into()
        } else {
            format!("{} / {total}", self.results.indices.len())
        };
        let rows = self.catalog.iter().flat_map(|catalog| {
            self.results
                .indices
                .iter()
                .skip(self.page * per_page)
                .take(per_page)
                .map(move |&index| (index, &catalog.sessions[index]))
        });
        div()
            .w(px(374.))
            .min_w(px(350.))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.sidebar))
            .border_r_1()
            .border_color(rgb(palette.line))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .px(px(18.))
                    .pt(px(17.))
                    .pb(px(13.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.label("会话", "Sessions")),
                            )
                            .child(paragraph(count, palette)),
                    )
                    .child(field(&self.search_input, palette))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .children(scopes.map(|(scope, id, label)| {
                                button(id, label, palette, self.filters.scope == scope).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.filters.scope = scope;
                                        this.apply_filters(cx);
                                    }),
                                )
                            }))
                            .child(self.sort_menu(palette, cx)),
                    )
                    .child(self.management_toolbar(palette, cx))
                    .when(self.results.incomplete > 0, |style| {
                        style.child(paragraph(
                            format!(
                                "{} {}",
                                self.label(
                                    "部分正文无法完整读取：",
                                    "Sessions with incomplete reads:"
                                ),
                                self.results.incomplete
                            ),
                            palette,
                        ))
                    }),
            )
            .child(
                div()
                    .id("sessions-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(12.))
                    .pb(px(8.))
                    .gap(px(3.))
                    .flex()
                    .flex_col()
                    .children(
                        rows.map(|(index, session)| self.session_row(index, session, palette, cx)),
                    )
                    .when(
                        self.results.indices.is_empty()
                            && !self.scanning
                            && !self.searching
                            && self.catalog.is_some(),
                        |style| {
                            style.child(div().px(px(6.)).py(px(16.)).child(paragraph(
                                self.label(
                                    "没有符合条件的会话。",
                                    "No sessions match these filters.",
                                ),
                                palette,
                            )))
                        },
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(5.))
                    .px(px(12.))
                    .py(px(9.))
                    .border_t_1()
                    .border_color(rgb(palette.line))
                    .child(
                        button(
                            "prev-page",
                            self.label("上一页", "Previous"),
                            palette,
                            false,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.page = this.page.saturating_sub(1);
                            cx.notify();
                        })),
                    )
                    .child(paragraph(
                        format!("{} / {}", self.page + 1, self.page_count()),
                        palette,
                    ))
                    .child(
                        button("next-page", self.label("下一页", "Next"), palette, false).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.page = (this.page + 1).min(this.page_count() - 1);
                                cx.notify();
                            }),
                        ),
                    )
                    .child(self.page_size_menu(palette, cx)),
            )
    }

    fn session_row(
        &self,
        index: usize,
        session: &Session,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let selected = Some(session.id) == self.active;
        let state = if session.rollouts.is_empty() {
            if self
                .catalog
                .as_ref()
                .is_some_and(|catalog| catalog.issues.can_identify_orphans())
            {
                self.label("仅索引", "Index only")
            } else {
                self.label("未验证", "Unverified")
            }
        } else if session.rollouts.iter().all(|file| file.archived) {
            self.label("归档", "Archived")
        } else {
            self.label("活跃", "Active")
        };
        let checked = self.selected.contains(&session.id);
        let id = session.id;
        let hit = self.results.hits.get(&index);
        let title_hit = hit.filter(|hit| hit.kind == MatchKind::Title);
        let title = title_hit.map_or_else(
            || StyledText::new(session.title.clone()),
            |hit| marked_hit(hit, &self.filters.query, palette),
        );
        let content = div()
            .id(("session-detail-link", index))
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .gap(px(4.))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| this.select_session(index, cx)))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(title_hit.is_none(), |row| row.truncate())
                    .child(title),
            )
            .when_some(
                hit.filter(|hit| hit.kind != MatchKind::Title),
                |style, hit| {
                    let label = match hit.kind {
                        MatchKind::Id => self.label("会话 ID", "Session ID"),
                        MatchKind::History => self.label("历史摘要", "History summary"),
                        MatchKind::Message(role) => role_label(self.preferences.language, role),
                        MatchKind::Title => "",
                    };
                    style.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(palette.subtle))
                            .child(div().text_size(px(11.)).child(label))
                            .child(marked_hit(hit, &self.filters.query, palette)),
                    )
                },
            )
            .when(hit.is_none(), |style| {
                style.when_some(session.history.first(), |style, preview| {
                    style.child(
                        div()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(palette.subtle))
                            .child(preview.clone()),
                    )
                })
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(11.))
                    .text_color(rgb(palette.subtle))
                    .child(format!(
                        "{}  ·  {}",
                        timestamp(session.updated),
                        file_size(session.size())
                    ))
                    .child(state),
            );
        div()
            .id(("session-row", index))
            .flex()
            .items_start()
            .flex_shrink_0()
            .w_full()
            .gap(px(7.))
            .py(px(9.))
            .px(px(10.))
            .rounded_md()
            .bg(rgb(if selected {
                palette.selected
            } else {
                palette.sidebar
            }))
            .hover(move |style| style.bg(rgb(palette.hover)))
            .when(!session.rollouts.is_empty(), |view| {
                view.child(
                    button(
                        ("select-session", index),
                        if checked { "✓" } else { "" },
                        palette,
                        checked,
                    )
                    .size(px(17.))
                    .px_0()
                    .mt(px(1.))
                    .flex_shrink_0()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.managing {
                            return;
                        }
                        if !this.selected.remove(&id) {
                            this.selected.insert(id);
                        }
                        cx.notify();
                    })),
                )
            })
            .child(content)
    }

    fn details(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        let box_view = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.background));
        let Some(session) = self.current() else {
            let text = if self.catalog.is_none() {
                self.label(
                    "打开 Codex 数据目录以浏览会话。",
                    "Open a Codex directory to browse sessions.",
                )
            } else {
                self.label(
                    "选择一个会话以查看时间线。",
                    "Select a session to view its timeline.",
                )
            };
            return box_view
                .items_center()
                .justify_center()
                .child(paragraph(text, palette));
        };
        let files: Vec<_> = session
            .rollouts
            .iter()
            .filter(|file| self.filters.scope.includes(file))
            .collect();
        let file = self.current_file();
        let archive = file.map(|file| {
            if file.archived {
                self.label("归档", "Archived")
            } else {
                self.label("活跃", "Active")
            }
        });
        let mut header = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(22.))
            .py(px(16.))
            .bg(rgb(palette.panel))
            .border_b_1()
            .border_color(rgb(palette.line))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(marked(&session.title, &self.filters.query, palette)),
                    )
                    .when(file.is_some(), |style| {
                        style.child(
                            button(
                                "export",
                                if self.exporting {
                                    self.label("导出中…", "Exporting…")
                                } else {
                                    self.label("导出原始文件", "Export original")
                                },
                                palette,
                                true,
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.export_current(cx))),
                        )
                    }),
            )
            .child(div().truncate().child(paragraph(
                format!("{}  ·  {}", session.id, timestamp(session.updated)),
                palette,
            )))
            .when(!session.rollouts.is_empty(), |style| {
                style.child(self.session_actions(palette, session, cx))
            });
        if files.len() > 1 {
            header = header.child(
                div()
                    .id("rollout-versions")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .overflow_x_scroll()
                    .children(files.iter().enumerate().map(|(index, rollout)| {
                        let selected = file.is_some_and(|file| file.path == rollout.path);
                        let path = rollout.path.clone();
                        let label = format!("{} {}", self.label("日志", "Rollout"), index + 1);
                        button(("rollout", index), label, palette, selected).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.active_file = Some(path.clone());
                                this.load_detail(cx);
                                cx.notify();
                            },
                        ))
                    })),
            );
        }
        if let Some(file) = file {
            let relative = self
                .catalog
                .as_ref()
                .and_then(|catalog| file.path.strip_prefix(&catalog.root).ok())
                .unwrap_or(&file.path);
            header = header.child(div().truncate().child(paragraph(
                format!(
                    "{}  ·  {}  ·  {}",
                    archive.unwrap_or_default(),
                    file_size(file.size),
                    relative.display()
                ),
                palette,
            )));
        }
        if let Some(timeline) = self.detail.as_ref() {
            let labels = std::iter::once(None).chain(ROLES.map(Some));
            header = header.child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(labels.enumerate().map(|(index, role)| {
                        let label = role
                            .map(|role| role_label(self.preferences.language, role))
                            .unwrap_or_else(|| self.label("全部消息", "All messages"));
                        button(("role", index), label, palette, self.role == role).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.role = role;
                                this.update_visible_messages();
                                cx.notify();
                            }),
                        )
                    }))
                    .child(paragraph(
                        format!(
                            "{} / {}",
                            self.visible_messages.len(),
                            timeline.messages.len()
                        ),
                        palette,
                    )),
            );
        }
        if file.is_none() && !files.is_empty() {
            return box_view
                .child(header)
                .child(div().p(px(22.)).child(paragraph(
                    self.label(
                        "该会话有多个日志文件。请选择要查看的版本。",
                        "This session has multiple logs. Select a version to view.",
                    ),
                    palette,
                )));
        }
        if self.detail_loading {
            return box_view
                .child(header)
                .child(div().p(px(22.)).child(paragraph(
                    self.label("正在读取会话…", "Reading session…"),
                    palette,
                )));
        }
        if let Some(error) = &self.detail_error {
            return box_view.child(header).child(
                div()
                    .p(px(22.))
                    .text_color(rgb(palette.warning))
                    .child(error.clone()),
            );
        }
        let Some(timeline) = self.detail.clone() else {
            return box_view.child(header);
        };
        let mut status = Vec::new();
        if file.is_none() {
            status.push(
                self.label(
                    "仅显示索引中的历史摘要。",
                    "Showing summaries from the local history index.",
                )
                .to_owned(),
            );
        }
        if timeline.invalid_lines > 0 || timeline.incomplete {
            status.push(
                self.label(
                    "日志部分记录未能读取，以下为可用内容。",
                    "Some records could not be read. Showing the available messages.",
                )
                .to_owned(),
            );
        }
        if timeline.limited {
            status.push(
                self.label(
                    "已达到预览上限，可导出完整日志。",
                    "Preview limit reached. Export the original for the full log.",
                )
                .to_owned(),
            );
        }
        let visible = self.visible_messages.clone();
        let lang = self.preferences.language;
        let query = self.filters.query.clone();
        box_view
            .child(header)
            .children(
                status
                    .into_iter()
                    .map(|text| div().px(px(22.)).pt(px(8.)).child(paragraph(text, palette))),
            )
            .when(visible.is_empty(), |style| {
                style.child(div().p(px(22.)).child(paragraph(
                    self.label("没有可显示的消息。", "No messages to show."),
                    palette,
                )))
            })
            .when(!visible.is_empty(), |style| {
                style.child(
                    div().flex_1().min_h_0().overflow_hidden().child(
                        list(self.timeline_list.clone(), move |row, _, _| {
                            let index = visible[row];
                            message_card(index, &timeline.messages[index], &query, lang, palette)
                                .into_any_element()
                        })
                        .flex_1()
                        .size_full(),
                    ),
                )
            })
    }
}

fn role_label(language: Language, role: Role) -> &'static str {
    match role {
        Role::User => tr(language, "用户", "User"),
        Role::Assistant => tr(language, "助手", "Assistant"),
        Role::ToolCall => tr(language, "工具调用", "Tool call"),
        Role::ToolOutput => tr(language, "工具输出", "Tool output"),
    }
}

fn message_card(
    index: usize,
    message: &Message,
    query: &str,
    language: Language,
    palette: Palette,
) -> Div {
    let role = role_label(language, message.role);
    let body: SharedString = message.body.clone().into();
    let shown_query = if matches!(message.role, Role::User | Role::Assistant) {
        query
    } else {
        ""
    };
    div().px(px(20.)).pt(px(9.)).pb(px(3.)).w_full().child(
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(12.))
            .w_full()
            .rounded_lg()
            .border_1()
            .border_color(rgb(palette.line))
            .bg(rgb(palette.panel))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(palette.accent))
                            .child(role),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.))
                            .text_color(rgb(palette.subtle))
                            .child(timestamp(message.time)),
                    )
                    .child(
                        button(
                            ("copy-message", index),
                            tr(language, "复制", "Copy"),
                            palette,
                            false,
                        )
                        .h(px(28.))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(body.to_string()));
                        }),
                    ),
            )
            .child(div().text_size(px(14.)).line_height(px(22.)).child(marked(
                &message.body,
                shown_query,
                palette,
            )))
            .when(message.truncated, |style| {
                style.child(paragraph(
                    tr(
                        language,
                        "消息过长，导出可查看完整内容。",
                        "Message shortened. Export to see the full text.",
                    ),
                    palette,
                ))
            }),
    )
}

impl Render for Manager {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(self.preferences.theme, window);
        let scan_note = self.catalog.as_ref().and_then(|catalog| {
            let issues = &catalog.issues;
            let count = issues.unavailable
                + issues.unsupported_files
                + issues.invalid_lines
                + issues.partial_indexes;
            (count > 0).then(|| {
                format!(
                    "{} {count}",
                    self.label(
                        "扫描中发现无法读取或不支持的记录：",
                        "Unreadable or unsupported records found:"
                    )
                )
            })
        });
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette.background))
            .text_color(rgb(palette.text))
            .text_size(px(14.))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.menu.take().is_some() {
                    cx.notify();
                }
            }))
            .child(self.toolbar(palette, cx))
            .when_some(
                self.scan_error
                    .as_ref()
                    .map(|error| {
                        format!(
                            "{} {error}",
                            self.label("无法打开目录。", "Could not open directory.")
                        )
                    })
                    .or(scan_note),
                |style, text| {
                    style.child(
                        div()
                            .px(px(24.))
                            .py(px(7.))
                            .bg(rgb(palette.panel))
                            .text_size(px(12.))
                            .text_color(rgb(palette.warning))
                            .child(text),
                    )
                },
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.sidebar(palette, cx))
                    .child(self.details(palette, cx)),
            )
            .when(self.managing, |style| {
                style.child(self.busy_notice(palette))
            })
            .when_some(self.notice.clone(), |style, text| {
                style.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .border_t_1()
                        .border_color(rgb(palette.line))
                        .px(px(24.))
                        .py(px(5.))
                        .child(div().flex_1().truncate().child(paragraph(text, palette)))
                        .when(self.management_report.is_some(), |style| {
                            style.child(
                                button(
                                    "management-report",
                                    self.label("详情", "Details"),
                                    palette,
                                    false,
                                )
                                .h(px(27.))
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        if let Some(report) = this.management_report.clone() {
                                            this.report_prompt(
                                                this.label("管理结果", "Management results"),
                                                report,
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                )),
                            )
                        })
                        .child(
                            button(
                                "dismiss-notice",
                                self.label("关闭", "Dismiss"),
                                palette,
                                false,
                            )
                            .h(px(27.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice = None;
                                cx.notify();
                            })),
                        ),
                )
            })
            .when(self.menu.is_some(), |style| {
                style.child(self.menu_backdrop(cx))
            })
    }
}
