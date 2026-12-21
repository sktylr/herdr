use super::*;

#[derive(Default)]
pub(super) struct RightSidebarHits {
    pub area: Rect,
    pub tabs: Vec<(Rect, RightSidebarTab)>,
    pub todo: super::todos::TodoHits,
    pub toggle: Rect,
    pub popup: Rect,
}

pub(super) struct RightSidebarState {
    pub collapsed: bool,
    pub focused: bool,
    pub active_tab: RightSidebarTab,
    pub available: bool,
    pub todo: super::todos::TodoTab,
}

impl RightSidebarState {
    pub fn new() -> Self {
        Self {
            collapsed: true,
            focused: false,
            active_tab: RightSidebarTab::Todos,
            available: true,
            todo: super::todos::TodoTab::empty(),
        }
    }

    pub fn update_visibility(&mut self, hidden: bool) {
        self.available = !hidden;
        if hidden {
            self.collapsed = true;
            self.focused = false;
            self.todo.prompt = None;
        }
    }

    pub fn handle_key(&mut self, key: &crate::input::TerminalKey) -> bool {
        if self.collapsed || !self.focused {
            return false;
        }
        if key.code == crossterm::event::KeyCode::Esc && self.todo.prompt.is_none() {
            self.focused = false;
            return true;
        }
        self.todo.handle_key(key)
    }

    pub fn handle_paste(&mut self, text: &str) -> bool {
        !self.collapsed && self.focused && self.todo.handle_paste(text)
    }

    pub fn toggle(&mut self) {
        self.collapsed = !self.collapsed;
        self.focused = !self.collapsed;
        if !self.collapsed {
            let was_loaded = self.todo.loaded;
            self.todo.ensure_loaded();
            if was_loaded {
                if let Err(error) = self.todo.list.refresh() {
                    self.todo.notice = Some(error);
                }
            }
            self.todo.reconcile();
        }
    }

    pub fn render(
        &mut self,
        hits: &mut RightSidebarHits,
        area: Rect,
        buffer: &mut Buffer,
        palette: &Palette,
    ) {
        if area.is_empty() {
            self.focused = false;
            self.todo.prompt = None;
        }
        render_shell(hits, area, buffer, self, palette);
    }

    pub fn modal_active(&self) -> bool {
        self.focused && !self.collapsed && self.todo.prompt.is_some()
    }

    pub fn render_modal(
        &self,
        buffer: &mut Buffer,
        screen: Rect,
        palette: &Palette,
    ) -> Option<(Rect, Option<crate::protocol::CursorState>)> {
        self.todo
            .prompt
            .as_ref()
            .filter(|_| self.focused && !self.collapsed)
            .map(|editor| render_add_popup(buffer, screen, editor, palette))
    }

    pub fn tick(&mut self) -> bool {
        if !self.todo.loaded {
            return false;
        }
        match self.todo.list.expire_completed() {
            Ok(expired) => {
                if expired {
                    self.todo.reconcile();
                }
                expired
            }
            Err(error) => {
                let changed = self.todo.notice.as_deref() != Some(error.as_str());
                self.todo.notice = Some(error);
                changed
            }
        }
    }

    pub fn handle_mouse(
        &mut self,
        hits: &RightSidebarHits,
        kind: crossterm::event::MouseEventKind,
        point: (u16, u16),
    ) -> bool {
        use crossterm::event::{MouseButton, MouseEventKind};
        let contains = |rect: Rect| {
            point.0 >= rect.x
                && point.0 < rect.right()
                && point.1 >= rect.y
                && point.1 < rect.bottom()
        };
        if self.todo.prompt.is_some() {
            self.todo.handle_mouse(hits, kind, point);
            return true;
        }
        if kind == MouseEventKind::Down(MouseButton::Left) && contains(hits.toggle) {
            self.toggle();
            return true;
        }
        if kind == MouseEventKind::Down(MouseButton::Left) {
            if let Some((_, tab)) = hits.tabs.iter().find(|(rect, _)| contains(*rect)) {
                self.active_tab = *tab;
                self.focused = true;
                return true;
            }
        }
        if self.todo.handle_mouse(hits, kind, point) {
            self.focused = true;
            return true;
        }
        if kind == MouseEventKind::Down(MouseButton::Left) && contains(hits.area) {
            self.focused = !self.collapsed;
            return true;
        }
        false
    }
}

pub(super) fn render_shell(
    hits: &mut RightSidebarHits,
    area: Rect,
    buffer: &mut Buffer,
    sidebar: &mut RightSidebarState,
    palette: &Palette,
) {
    hits.tabs.clear();
    hits.todo = super::todos::TodoHits::default();
    hits.toggle = Rect::default();
    hits.popup = Rect::default();
    hits.area = area;
    if area.is_empty() {
        return;
    }
    buffer.set_style(area, Style::default().bg(palette.sidebar_bg));
    let toggle = Rect::new(area.x, area.y, 1, 1);
    hits.toggle = toggle;
    for y in area.y..area.bottom() {
        if let Some(cell) = buffer.cell_mut((area.x, y)) {
            cell.set_symbol("│");
            cell.set_style(Style::default().fg(palette.surface_dim));
        }
    }
    hits.tabs = render_tabs(
        buffer,
        Rect::new(
            area.x.saturating_add(1),
            area.y,
            area.width.saturating_sub(2),
            1,
        ),
        sidebar.active_tab,
        palette,
    );
    let close = Rect::new(area.right().saturating_sub(1), area.y, 1, 1);
    hits.toggle = close;
    buffer.set_string(
        close.x,
        close.y,
        if sidebar.collapsed { "‹" } else { "×" },
        Style::default().fg(palette.accent).bg(palette.sidebar_bg),
    );
    if sidebar.collapsed {
        return;
    }
    let body = Rect::new(
        area.x.saturating_add(1),
        area.y.saturating_add(1),
        area.width.saturating_sub(1),
        area.height.saturating_sub(1),
    );
    hits.todo = match sidebar.active_tab {
        RightSidebarTab::Todos => sidebar.todo.render_sidebar(body, buffer, palette),
    };
}

/// Stable identifiers for client-local right sidebar tabs.
///
/// Keeping tab identity here lets fork features add a module without mixing
/// their data or interaction logic into the shell renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum RightSidebarTab {
    Todos,
}

#[derive(Clone, Copy)]
pub(super) struct RightSidebarTabRegistration {
    pub id: RightSidebarTab,
    pub title: &'static str,
}

pub(super) const TABS: &[RightSidebarTabRegistration] = &[RightSidebarTabRegistration {
    id: RightSidebarTab::Todos,
    title: "TODO",
}];

pub(super) fn render_add_popup(
    buffer: &mut Buffer,
    area: Rect,
    editor: &TextEditor,
    palette: &Palette,
) -> (Rect, Option<crate::protocol::CursorState>) {
    let Some(popup) = crate::ui::centered_popup_rect(area, 52, 5) else {
        return (Rect::default(), None);
    };
    ratatui::widgets::Widget::render(ratatui::widgets::Clear, popup, buffer);
    ratatui::widgets::Widget::render(
        ratatui::widgets::Block::default()
            .title(" Add TODO ")
            .borders(ratatui::widgets::Borders::ALL)
            .border_style(Style::default().fg(palette.accent))
            .style(Style::default().fg(palette.text).bg(palette.panel_bg)),
        popup,
        buffer,
    );
    if popup.height > 2 {
        let input = Rect::new(popup.x + 1, popup.y + 2, popup.width.saturating_sub(2), 1);
        let cursor = super::text_editor::render(
            buffer,
            input,
            editor,
            Style::default().fg(palette.text).bg(palette.panel_bg),
        );
        return (popup, cursor);
    }
    (popup, None)
}

pub(super) fn render_tabs(
    buffer: &mut Buffer,
    area: Rect,
    active: RightSidebarTab,
    palette: &Palette,
) -> Vec<(Rect, RightSidebarTab)> {
    let mut hits = Vec::new();
    if area.is_empty() {
        return hits;
    }
    buffer.set_style(area, Style::default().bg(palette.sidebar_bg));
    let mut x = area.x;
    for tab in TABS {
        if x >= area.right() {
            break;
        }
        let label_width = u16::try_from(unicode_width::UnicodeWidthStr::width(tab.title))
            .unwrap_or(u16::MAX)
            .saturating_add(2);
        let width = label_width.min(area.right().saturating_sub(x));
        let rect = Rect::new(x, area.y, width, 1);
        let style = if tab.id == active {
            Style::default()
                .fg(palette.accent_foreground())
                .bg(palette.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(palette.overlay1).bg(palette.surface0)
        };
        buffer.set_stringn(
            rect.x,
            rect.y,
            format!(" {} ", tab.title),
            usize::from(rect.width),
            style,
        );
        hits.push((rect, tab.id));
        x = rect.right().saturating_add(1);
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};

    fn state() -> RightSidebarState {
        RightSidebarState {
            collapsed: false,
            focused: true,
            active_tab: RightSidebarTab::Todos,
            available: true,
            todo: super::super::todos::TodoTab {
                loaded: true,
                list: super::super::todos::TodoList::default(),
                notice: None,
                prompt: None,
                selection: None,
                scroll: 0,
                rows_height: 4,
            },
        }
    }

    #[test]
    fn todo_add_key_is_unmodified_and_opens_popup() {
        let mut sidebar = state();
        let modified = crate::input::TerminalKey::from(KeyEvent::new(
            KeyCode::Char('n'),
            KeyModifiers::CONTROL,
        ));
        assert!(!sidebar.handle_key(&modified));
        let plain =
            crate::input::TerminalKey::from(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        assert!(sidebar.handle_key(&plain));
        assert!(sidebar.todo.prompt.is_some());
    }

    #[test]
    fn blank_sidebar_click_acquires_focus_and_popup_click_outside_closes_it() {
        let mut sidebar = state();
        sidebar.focused = false;
        let hits = RightSidebarHits {
            area: Rect::new(10, 0, 20, 10),
            ..RightSidebarHits::default()
        };
        assert!(sidebar.handle_mouse(&hits, MouseEventKind::Down(MouseButton::Left), (15, 5)));
        assert!(sidebar.focused);
        sidebar.todo.prompt = Some(TextEditor::default());
        assert!(sidebar.handle_mouse(&hits, MouseEventKind::Down(MouseButton::Left), (15, 5)));
        assert!(sidebar.todo.prompt.is_none());
    }

    #[test]
    fn narrow_resize_clears_sidebar_focus_and_pending_popup() {
        let mut shell = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
        shell.right_sidebar.focused = true;
        shell.right_sidebar.todo.prompt = Some(TextEditor::default());
        shell.update_right_sidebar_visibility(50, 20);
        assert!(!shell.right_sidebar.available);
        assert!(!shell.right_sidebar.focused);
        assert!(shell.right_sidebar.todo.prompt.is_none());
        assert!(shell.right_sidebar.collapsed);
    }
}
