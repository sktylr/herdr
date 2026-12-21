//! Client-local TODO storage and rendering for the right sidebar.
//!
//! TODOs belong to the local client rather than a server session: they survive
//! detaching and are shared by local attachments on this machine.

use std::{
    fs,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::app::state::Palette;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
    text::Line,
    widgets::{Paragraph, Widget},
};
use serde::{Deserialize, Serialize};

const EXPIRY: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct TodoItem {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) completed_at: Option<u64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StoredTodos {
    items: Vec<TodoItem>,
    #[serde(default)]
    completed_collapsed: bool,
    #[serde(default = "initial_todo_id")]
    next_id: u64,
}

#[derive(Clone, Debug, Default)]
pub(super) struct TodoList {
    stored: StoredTodos,
    path: PathBuf,
    next_expiry: Option<u64>,
    expiry_retry_after: Option<u64>,
}

pub(super) struct TodoTab {
    pub(super) loaded: bool,
    pub(super) list: TodoList,
    pub(super) notice: Option<String>,
    pub(super) prompt: Option<super::text_editor::TextEditor>,
    pub(super) selection: Option<TodoSelection>,
    pub(super) scroll: usize,
    pub(super) rows_height: usize,
}

impl TodoTab {
    pub(super) fn render_sidebar(
        &mut self,
        area: Rect,
        buffer: &mut Buffer,
        palette: &crate::app::state::Palette,
    ) -> TodoHits {
        let footer_height = usize::from(area.height > 1) as u16;
        let mut content = Rect::new(
            area.x,
            area.y,
            area.width,
            area.height.saturating_sub(footer_height),
        );
        if let Some(notice) = self.notice.as_deref() {
            if content.height > 0 {
                buffer.set_string(
                    content.x,
                    content.y,
                    crate::ui::truncate_end(notice, usize::from(content.width)),
                    ratatui::style::Style::default()
                        .fg(palette.red)
                        .bg(palette.sidebar_bg),
                );
                content.y = content.y.saturating_add(1);
                content.height = content.height.saturating_sub(1);
            }
        }
        if footer_height > 0 {
            let footer = Rect::new(area.x, area.bottom().saturating_sub(1), area.width, 1);
            let key_style = ratatui::style::Style::default()
                .fg(palette.accent)
                .bg(palette.sidebar_bg)
                .add_modifier(ratatui::style::Modifier::BOLD);
            let text_style = ratatui::style::Style::default()
                .fg(palette.overlay1)
                .bg(palette.sidebar_bg);
            let line = ratatui::text::Line::from(vec![
                ratatui::text::Span::styled("n", key_style),
                ratatui::text::Span::styled(" New  ", text_style),
                ratatui::text::Span::styled("d", key_style),
                ratatui::text::Span::styled(" Delete", text_style),
            ]);
            ratatui::widgets::Widget::render(
                ratatui::widgets::Paragraph::new(line),
                footer,
                buffer,
            );
        }
        self.rows_height = usize::from(content.height).max(1);
        self.list.render_content(
            content,
            buffer,
            palette,
            self.selection.as_ref(),
            self.scroll,
        )
    }

    pub(super) fn empty() -> Self {
        Self {
            loaded: false,
            list: TodoList::default(),
            notice: None,
            prompt: None,
            selection: None,
            scroll: 0,
            rows_height: 8,
        }
    }
    pub(super) fn ensure_loaded(&mut self) {
        if !self.loaded {
            let (list, notice) = TodoList::load();
            self.list = list;
            self.notice = notice;
            self.loaded = true;
        }
    }
    pub(super) fn handle_paste(&mut self, text: &str) -> bool {
        self.ensure_loaded();
        if let Some(prompt) = self.prompt.as_mut() {
            prompt.insert(text);
            true
        } else {
            false
        }
    }

    pub(super) fn handle_mouse(
        &mut self,
        hits: &super::right_sidebar::RightSidebarHits,
        kind: crossterm::event::MouseEventKind,
        point: (u16, u16),
    ) -> bool {
        use crossterm::event::{MouseButton, MouseEventKind};
        let contains = |r: ratatui::layout::Rect| {
            point.0 >= r.x && point.0 < r.right() && point.1 >= r.y && point.1 < r.bottom()
        };
        if self.prompt.is_some() {
            if kind == MouseEventKind::Down(MouseButton::Left) && !contains(hits.popup) {
                self.prompt = None;
            }
            return true;
        }
        if kind == MouseEventKind::Down(MouseButton::Left)
            && contains(hits.todo.completed_header.unwrap_or_default())
        {
            self.selection = Some(TodoSelection::CompletedHeader);
            self.notice = self.list.toggle_completed_collapsed().err();
            self.reconcile();
            return true;
        }
        if kind == MouseEventKind::Down(MouseButton::Left) {
            if let Some((_, id)) = hits.todo.rows.iter().find(|(r, _)| contains(*r)) {
                let id = id.clone();
                self.selection = Some(TodoSelection::Item(id.clone()));
                self.notice = self.list.toggle(&id).err();
                self.reconcile();
                return true;
            }
        }
        if matches!(kind, MouseEventKind::ScrollUp | MouseEventKind::ScrollDown)
            && (contains(hits.todo.content) || hits.tabs.iter().any(|(r, _)| contains(*r)))
        {
            let max = self
                .list
                .row_count()
                .saturating_sub(self.rows_height.max(1));
            self.scroll = if kind == MouseEventKind::ScrollUp {
                self.scroll.saturating_sub(1)
            } else {
                (self.scroll + 1).min(max)
            };
            return true;
        }
        false
    }
    pub(super) fn handle_key(&mut self, key: &crate::input::TerminalKey) -> bool {
        self.ensure_loaded();
        use crossterm::event::KeyCode;
        if let Some(prompt) = self.prompt.as_mut() {
            match key.code {
                KeyCode::Esc => self.prompt = None,
                KeyCode::Enter => {
                    let title = self.prompt.take().unwrap_or_default().as_str().to_owned();
                    match self.list.add(title) {
                        Ok(Some(id)) => {
                            self.selection = Some(TodoSelection::Item(id));
                            self.reconcile();
                        }
                        Ok(None) => {}
                        Err(error) => self.notice = Some(error),
                    }
                }
                _ => {
                    prompt.handle_key(key);
                }
            }
            return true;
        }
        match key.code {
            KeyCode::Up | KeyCode::Down if key.modifiers.is_empty() => {
                let nav = self.list.navigation();
                if !nav.is_empty() {
                    let current = self
                        .selection
                        .as_ref()
                        .and_then(|s| nav.iter().position(|(n, _)| n == s));
                    let i = if key.code == KeyCode::Up {
                        current.unwrap_or(nav.len()).saturating_sub(1)
                    } else {
                        current.map_or(0, |i| (i + 1).min(nav.len() - 1))
                    };
                    self.selection = Some(nav[i].0.clone());
                    self.reveal(nav[i].1);
                }
            }
            KeyCode::Enter if key.modifiers.is_empty() => {
                let result = match self.selection.as_ref() {
                    Some(TodoSelection::Item(id)) => self.list.toggle(id),
                    Some(TodoSelection::CompletedHeader) => self.list.toggle_completed_collapsed(),
                    None => Ok(()),
                };
                self.notice = result.err();
                self.reconcile();
            }
            KeyCode::Char('d' | 'n') if key.modifiers.is_empty() => match key.code {
                KeyCode::Char('d') => {
                    if let Some(TodoSelection::Item(id)) = self.selection.take() {
                        self.notice = self.list.delete(&id).err();
                    }
                    self.reconcile();
                }
                KeyCode::Char('n') => {
                    self.prompt = Some(super::text_editor::TextEditor::default());
                    self.notice = None;
                }
                _ => {}
            },
            _ => return false,
        }
        true
    }

    pub(super) fn reveal(&mut self, index: usize) {
        let h = self.rows_height.max(1);
        if index < self.scroll {
            self.scroll = index;
        } else if index >= self.scroll.saturating_add(h) {
            self.scroll = index.saturating_add(1).saturating_sub(h);
        }
    }
    pub(super) fn reconcile(&mut self) {
        let nav = self.list.navigation();
        if self
            .selection
            .as_ref()
            .is_some_and(|s| !nav.iter().any(|(entry, _)| entry == s))
        {
            self.selection = nav.first().map(|(entry, _)| entry.clone());
        }
        self.scroll = self.scroll.min(
            self.list
                .row_count()
                .saturating_sub(self.rows_height.max(1)),
        );
        if let Some(i) = self.selection.as_ref().and_then(|s| {
            nav.iter()
                .find(|(entry, _)| entry == s)
                .map(|(_, row)| *row)
        }) {
            self.reveal(i);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct TodoHits {
    pub(super) rows: Vec<(Rect, String)>,
    pub(super) completed_header: Option<Rect>,
    pub(super) content: Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum TodoSelection {
    Item(String),
    CompletedHeader,
}

enum DisplayRow<'a> {
    Spacer,
    Item(&'a TodoItem),
    CompletedHeader,
}

impl TodoList {
    #[cfg(test)]
    pub(super) fn items(&self) -> &[TodoItem] {
        &self.stored.items
    }
    pub(super) fn load() -> (Self, Option<String>) {
        Self::load_from_path(crate::config::state_dir().join("todos.json"))
    }
    fn load_from_path(path: PathBuf) -> (Self, Option<String>) {
        let mut list = Self {
            stored: StoredTodos::default(),
            path,
            next_expiry: None,
            expiry_retry_after: None,
        };
        let notice = list
            .read_store()
            .and_then(|stored| list.install_store(stored))
            .err();
        (list, notice)
    }

    fn display_rows(&self) -> Vec<DisplayRow<'_>> {
        let item_count = self.stored.items.len();
        let mut rows = Vec::with_capacity(item_count.saturating_mul(2).saturating_add(2));
        let has_incomplete = append_entries(
            &mut rows,
            self.stored
                .items
                .iter()
                .filter(|item| item.completed_at.is_none()),
        );
        let has_completed = !self.stored.completed_collapsed
            && self
                .stored
                .items
                .iter()
                .any(|item| item.completed_at.is_some());
        if has_incomplete {
            rows.push(DisplayRow::Spacer);
        }
        rows.push(DisplayRow::CompletedHeader);
        if has_completed {
            rows.push(DisplayRow::Spacer);
            append_entries(
                &mut rows,
                self.stored
                    .items
                    .iter()
                    .filter(|item| item.completed_at.is_some()),
            );
        }
        rows
    }
    pub(super) fn navigation(&self) -> Vec<(TodoSelection, usize)> {
        self.display_rows()
            .into_iter()
            .enumerate()
            .filter_map(|(index, row)| match row {
                DisplayRow::Item(item) => Some((TodoSelection::Item(item.id.clone()), index)),
                DisplayRow::CompletedHeader => Some((TodoSelection::CompletedHeader, index)),
                DisplayRow::Spacer => None,
            })
            .collect()
    }
    pub(super) fn row_count(&self) -> usize {
        self.display_rows().len()
    }
    pub(super) fn refresh(&mut self) -> Result<(), String> {
        // Atomic replacement means an unlocked read sees one complete snapshot.
        self.install_store(self.read_store()?)
    }
    fn install_store(&mut self, stored: StoredTodos) -> Result<(), String> {
        self.stored = stored;
        self.update_next_expiry();
        let _ = self.expire_completed()?;
        Ok(())
    }
    pub(super) fn add(&mut self, title: String) -> Result<Option<String>, String> {
        let title = title.trim();
        if title.is_empty() {
            return Ok(None);
        }
        let id = self.transaction(|stored| {
            let id = format!("todo-{}", stored.next_id.max(1));
            stored.next_id = stored.next_id.max(1).saturating_add(1);
            stored.items.push(TodoItem {
                id: id.clone(),
                title: title.to_owned(),
                completed_at: None,
            });
            id
        })?;
        Ok(Some(id))
    }
    pub(super) fn toggle(&mut self, id: &str) -> Result<(), String> {
        self.transaction(|stored| {
            if let Some(item) = stored.items.iter_mut().find(|item| item.id == id) {
                item.completed_at = if item.completed_at.is_some() {
                    None
                } else {
                    Some(now_secs())
                };
            }
        })
    }
    pub(super) fn delete(&mut self, id: &str) -> Result<(), String> {
        self.transaction(|stored| stored.items.retain(|item| item.id != id))
    }
    pub(super) fn toggle_completed_collapsed(&mut self) -> Result<(), String> {
        self.transaction(|stored| stored.completed_collapsed = !stored.completed_collapsed)
    }
    pub(super) fn expire_completed(&mut self) -> Result<bool, String> {
        let now = now_secs();
        if self
            .expiry_retry_after
            .is_some_and(|deadline| now < deadline)
            || self.next_expiry.is_none_or(|deadline| now < deadline)
        {
            return Ok(false);
        }
        let before = self.stored.items.len();
        if let Err(error) = self.transaction(|stored| {
            let now = now_secs();
            stored.items.retain(|item| {
                item.completed_at
                    .is_none_or(|at| now.saturating_sub(at) < EXPIRY.as_secs())
            });
        }) {
            self.expiry_retry_after = Some(now.saturating_add(60));
            return Err(error);
        }
        self.expiry_retry_after = None;
        self.update_next_expiry();
        Ok(before != self.stored.items.len())
    }

    pub(super) fn render_content(
        &self,
        area: Rect,
        buffer: &mut Buffer,
        palette: &Palette,
        focused: Option<&TodoSelection>,
        scroll: usize,
    ) -> TodoHits {
        let mut hits = TodoHits {
            content: area,
            ..TodoHits::default()
        };
        if area.width == 0 || area.height == 0 {
            return hits;
        }
        let rows = self.display_rows();
        let visible = visible_range(rows.len(), scroll, area.height as usize);
        let start = visible.start;
        for offset in 0..visible.len() {
            let visible_index = start + offset;
            let row = &rows[visible_index];
            let y = area.y.saturating_add(offset as u16);
            let rect = Rect::new(area.x, y, area.width, 1);
            let selected = match (row, focused) {
                (DisplayRow::Item(item), Some(TodoSelection::Item(id))) => item.id == *id,
                (DisplayRow::CompletedHeader, Some(TodoSelection::CompletedHeader)) => true,
                _ => false,
            };
            let completed = matches!(row, DisplayRow::Item(item) if item.completed_at.is_some());
            let line = match row {
                DisplayRow::Spacer => continue,
                DisplayRow::Item(item) => {
                    let checkbox = if completed { "✔" } else { "□" };
                    let checkbox_style = Style::default()
                        .fg(if completed {
                            palette.green
                        } else {
                            palette.overlay0
                        })
                        .add_modifier(Modifier::BOLD);
                    Line::from(vec![
                        ratatui::text::Span::styled(checkbox, checkbox_style),
                        ratatui::text::Span::raw(format!(" {}", item.title)),
                    ])
                }
                DisplayRow::CompletedHeader => Line::from(format!(
                    "{} Completed",
                    if self.stored.completed_collapsed {
                        "▸"
                    } else {
                        "▾"
                    }
                )),
            };
            let style = if selected {
                Style::default()
                    .fg(palette.accent)
                    .bg(palette.active_row_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(if completed {
                        palette.green
                    } else {
                        palette.text
                    })
                    .add_modifier(if completed {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    })
            };
            Paragraph::new(line).style(style).render(rect, buffer);
            match row {
                DisplayRow::Item(item) => hits.rows.push((rect, item.id.clone())),
                DisplayRow::CompletedHeader => hits.completed_header = Some(rect),
                DisplayRow::Spacer => unreachable!(),
            }
        }
        hits
    }

    fn read_store(&self) -> Result<StoredTodos, String> {
        match fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|error| {
                format!("TODO file is invalid ({}): {error}", self.path.display())
            }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(StoredTodos::default())
            }
            Err(error) => Err(format!("Could not read TODOs: {error}")),
        }
    }
    fn transaction<T>(&mut self, mutate: impl FnOnce(&mut StoredTodos) -> T) -> Result<T, String> {
        let parent = self
            .path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."));
        fs::create_dir_all(parent)
            .map_err(|error| format!("Could not create TODO storage: {error}"))?;
        let lock_path = self.path.with_extension("lock");
        let _lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(lock_path)
            .map_err(|error| format!("Could not open TODO lock: {error}"))?;
        _lock
            .lock()
            .map_err(|error| format!("Could not lock TODO storage: {error}"))?;
        let mut fresh = self.read_store()?;
        let result = mutate(&mut fresh);
        let old = std::mem::replace(&mut self.stored, fresh);
        if let Err(error) = self.save_store() {
            self.stored = old;
            return Err(error);
        }
        self.update_next_expiry();
        Ok(result)
    }
    fn update_next_expiry(&mut self) {
        self.next_expiry = self
            .stored
            .items
            .iter()
            .filter_map(|item| {
                item.completed_at
                    .map(|at| at.saturating_add(EXPIRY.as_secs()))
            })
            .min();
    }
    fn save_store(&self) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&self.stored).map_err(|error| error.to_string())?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, bytes).map_err(|error| format!("Could not write TODOs: {error}"))?;
        if let Err(error) = crate::platform::replace_file(&tmp, &self.path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("Could not replace TODOs: {error}"));
        }
        Ok(())
    }
}

fn append_entries<'a>(
    rows: &mut Vec<DisplayRow<'a>>,
    entries: impl Iterator<Item = &'a TodoItem>,
) -> bool {
    let mut found = false;
    for item in entries {
        if found {
            rows.push(DisplayRow::Spacer);
        }
        rows.push(DisplayRow::Item(item));
        found = true;
    }
    found
}

fn initial_todo_id() -> u64 {
    1
}

fn visible_range(total: usize, scroll: usize, height: usize) -> std::ops::Range<usize> {
    let start = scroll.min(total.saturating_sub(height));
    start..start.saturating_add(height).min(total)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    static NEXT_TEST_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    fn temp_store(name: &str) -> TodoList {
        let path = std::env::temp_dir().join(format!(
            "herdr-todos-{name}-{}-{}.json",
            std::process::id(),
            NEXT_TEST_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        TodoList {
            stored: StoredTodos::default(),
            path,
            next_expiry: None,
            expiry_retry_after: None,
        }
    }
    #[test]
    fn expires_completed_items_at_seven_days() {
        let mut list = temp_store("expiry");
        list.stored.items = vec![
            TodoItem {
                id: "old".into(),
                title: "old".into(),
                completed_at: Some(now_secs().saturating_sub(EXPIRY.as_secs())),
            },
            TodoItem {
                id: "new".into(),
                title: "new".into(),
                completed_at: Some(now_secs()),
            },
        ];
        list.update_next_expiry();
        list.save_store().unwrap();
        assert!(list.expire_completed().unwrap());
        assert_eq!(
            list.items()
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["new"]
        );
        let _ = fs::remove_file(list.path);
    }
    #[test]
    fn corrupt_store_is_not_overwritten() {
        let list = temp_store("corrupt");
        fs::write(&list.path, b"not json").unwrap();
        let (mut loaded, error) = TodoList::load_from_path(list.path.clone());
        assert!(error.is_some());
        assert!(loaded.add("keep file intact".into()).is_err());
        assert_eq!(fs::read(&list.path).unwrap(), b"not json");
        let _ = fs::remove_file(list.path);
    }
    #[test]
    fn stale_instances_reload_before_mutating() {
        let first = temp_store("shared");
        let mut second = TodoList {
            stored: StoredTodos::default(),
            path: first.path.clone(),
            next_expiry: None,
            expiry_retry_after: None,
        };
        let mut first = first;
        first.add("one".into()).unwrap();
        second.add("two".into()).unwrap();
        let loaded = second.read_store().unwrap();
        assert_eq!(loaded.items.len(), 2);
        let _ = fs::remove_file(second.path);
    }
    #[test]
    fn failed_write_keeps_visible_state_unchanged() {
        let mut list = temp_store("failed-write");
        let blocker = list.path.with_extension("blocked-dir");
        fs::write(&blocker, b"file prevents directory creation").unwrap();
        list.path = blocker.join("todos.json");
        list.stored.items.push(TodoItem {
            id: "one".into(),
            title: "one".into(),
            completed_at: None,
        });
        assert!(list.toggle("one").is_err());
        assert!(list.items()[0].completed_at.is_none());
        let _ = fs::remove_file(blocker);
    }
    #[test]
    fn overflow_scroll_exposes_last_row_and_keeps_navigation_range() {
        assert_eq!(visible_range(20, 17, 3), 17..20);
        assert_eq!(visible_range(20, 0, 3).len(), 3);
    }
    #[test]
    fn navigation_uses_display_row_indices_around_completed_section() {
        let mut list = temp_store("display-order");
        list.stored.items = vec![
            TodoItem {
                id: "open".into(),
                title: "open".into(),
                completed_at: None,
            },
            TodoItem {
                id: "open-2".into(),
                title: "open two".into(),
                completed_at: None,
            },
            TodoItem {
                id: "done".into(),
                title: "done".into(),
                completed_at: Some(now_secs()),
            },
        ];
        let nav = list.navigation();
        assert_eq!(
            nav,
            vec![
                (TodoSelection::Item("open".into()), 0),
                (TodoSelection::Item("open-2".into()), 2),
                (TodoSelection::CompletedHeader, 4),
                (TodoSelection::Item("done".into()), 6),
            ]
        );
        assert_eq!(list.row_count(), 7);
        list.stored.completed_collapsed = true;
        assert_eq!(
            list.navigation(),
            vec![
                (TodoSelection::Item("open".into()), 0),
                (TodoSelection::Item("open-2".into()), 2),
                (TodoSelection::CompletedHeader, 4),
            ]
        );
    }
}
