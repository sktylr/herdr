use super::agent_sidebar::{agent_row, render_agent_row, AgentRow};
use super::render::{display_width, put_right_text, put_text, ShellRenderState};
use super::sidebar;
use super::*;

enum SidebarRow<'a> {
    Machine(usize),
    Space {
        endpoint: usize,
        snapshot: &'a ClientShellSnapshot,
        entry: WorkspaceEntry,
        status: crate::api::schema::AgentStatus,
        tokens: Vec<Vec<crate::ui::ResolvedToken<'static>>>,
    },
    Agent {
        endpoint: usize,
        row: AgentRow<'a>,
        indent: u16,
    },
}

impl SidebarRow<'_> {
    fn height(&self) -> u16 {
        let lines = match self {
            Self::Machine(_) => 1,
            Self::Space { tokens, .. } => tokens.len(),
            Self::Agent { row, .. } => row.rows.len(),
        };
        lines.max(1) as u16
    }

    fn gap(&self, next: &Self, config: &ClientShellConfig) -> u16 {
        match (self, next) {
            (Self::Agent { .. }, Self::Agent { .. }) => config.agents.row_gap,
            (_, Self::Space { entry, .. })
                if !entry.indented && !matches!(self, Self::Machine(_)) =>
            {
                config.spaces.row_gap
            }
            _ => 0,
        }
    }
}

fn sidebar_rows<'a>(
    state: &ShellRenderState<'a>,
    config: &'a ClientShellConfig,
    show_machines: bool,
) -> Vec<SidebarRow<'a>> {
    let endpoints = state.endpoints;
    let mut agents = HashMap::<_, Vec<_>>::new();
    if show_machines {
        for row in super::aggregate_navigation::aggregate_agent_rows(
            endpoints,
            state.active_endpoint_id,
            config.agent_panel_sort,
        ) {
            agents
                .entry((row.endpoint.endpoint_index, row.agent.workspace_id.as_str()))
                .or_default()
                .push(row.agent);
        }
    } else if let Some(snapshot) = endpoints
        .first()
        .and_then(|endpoint| endpoint.snapshot.as_deref())
    {
        for agent in super::agent_sidebar::ordered_agents(snapshot, config.agent_panel_sort) {
            agents
                .entry((0, agent.workspace_id.as_str()))
                .or_default()
                .push(agent);
        }
    }

    let empty_groups = HashSet::new();
    let mut rows = Vec::new();
    for (index, endpoint) in endpoints.iter().enumerate() {
        if show_machines {
            rows.push(SidebarRow::Machine(index));
            if state.collapsed_endpoints.contains(&endpoint.endpoint_id) {
                continue;
            }
        }
        let Some(snapshot) = endpoint.snapshot.as_deref() else {
            continue;
        };
        let collapsed_groups =
            collapsed_groups(state, &endpoint.endpoint_id).unwrap_or(&empty_groups);
        let entries = if state.sidebar_collapsed {
            (0..snapshot.workspaces.len())
                .map(|index| WorkspaceEntry {
                    index,
                    indented: false,
                    last_child: false,
                })
                .collect()
        } else {
            sidebar::workspace_entries(snapshot, collapsed_groups)
        };
        for entry in entries {
            let workspace = &snapshot.workspaces[entry.index];
            let status = if state.sidebar_collapsed {
                workspace.agent_status
            } else {
                sidebar::displayed_workspace_status(snapshot, workspace, collapsed_groups)
            };
            let tokens = if state.sidebar_collapsed {
                Vec::new()
            } else {
                sidebar::workspace_rows(workspace, status, entry.indented, &config.spaces)
            };
            let indent = if entry.indented { 8 } else { 2 };
            rows.push(SidebarRow::Space {
                endpoint: index,
                snapshot,
                entry,
                status,
                tokens,
            });
            for agent in agents
                .remove(&(index, workspace.workspace_id.as_str()))
                .into_iter()
                .flatten()
            {
                let mut row = if state.sidebar_collapsed {
                    AgentRow {
                        pane_id: agent.pane_id.clone(),
                        status: agent.agent_status,
                        focused: agent.focused,
                        rows: Vec::new(),
                    }
                } else {
                    agent_row(
                        snapshot,
                        workspace,
                        agent,
                        config,
                        show_machines.then_some(endpoint.label.as_str()),
                    )
                };
                row.focused &= &endpoint.endpoint_id == state.active_endpoint_id;
                rows.push(SidebarRow::Agent {
                    endpoint: index,
                    row,
                    indent,
                });
            }
        }
    }
    rows
}

fn collapsed_groups<'a>(
    state: &ShellRenderState<'a>,
    endpoint_id: &ClientEndpointId,
) -> Option<&'a HashSet<String>> {
    if endpoint_id.is_local() {
        Some(state.collapsed_groups)
    } else {
        state.remote_collapsed_groups.get(endpoint_id)
    }
}

pub(super) fn render(
    buffer: &mut Buffer,
    area: Rect,
    active_snapshot: Option<&ClientShellSnapshot>,
    config: &ClientShellConfig,
    state: &mut ShellRenderState<'_>,
    hits: &mut ShellHitMap,
) {
    let palette = &config.palette;
    let content = Rect::new(area.x, area.y, area.width.saturating_sub(1), area.height);
    if content.is_empty() {
        return;
    }
    super::render::render_sidebar_background(buffer, area, palette);
    let compact = state.sidebar_collapsed;
    let show_machines = state.endpoints.len() > 1 || active_snapshot.is_none();
    let header = if compact { 0 } else { WORKSPACE_HEADER_ROWS };
    let body = Rect::new(
        content.x,
        content.y.saturating_add(header),
        content.width,
        content.height.saturating_sub(header + 1),
    );
    hits.workspace_body = body;
    if !compact {
        hits.sidebar_divider = Rect::new(content.right(), area.y, 1, area.height);
        render_header(
            buffer,
            content,
            active_snapshot,
            config,
            show_machines,
            hits,
        );
    }
    render_footer(
        buffer,
        content,
        active_snapshot,
        config,
        state,
        show_machines,
        hits,
    );
    if body.is_empty() {
        return;
    }

    let rows = sidebar_rows(state, config, show_machines);
    let heights = rows.iter().map(SidebarRow::height).collect::<Vec<_>>();
    let gaps = rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            if compact {
                0
            } else {
                rows.get(index + 1).map_or(0, |next| row.gap(next, config))
            }
        })
        .collect::<Vec<_>>();
    let navigation = std::mem::take(state.reveal_navigation_workspace);
    let focus = !compact && std::mem::take(state.reveal_focused_workspace);
    let reveal_agent = state
        .pending_agent_reveal
        .take_if(|(endpoint, _)| endpoint == state.active_endpoint_id);
    let agent_target = reveal_agent.as_ref().and_then(|(target_endpoint, pane_id)| {
        rows.iter().position(|row| matches!(row, SidebarRow::Agent { endpoint, row, .. }
            if &state.endpoints[*endpoint].endpoint_id == target_endpoint && &row.pane_id == pane_id))
    });
    let target = agent_target.or_else(|| {
        (navigation || focus)
            .then(|| {
                rows.iter().position(|row| {
                    let SidebarRow::Space {
                        endpoint,
                        snapshot,
                        entry,
                        ..
                    } = row
                    else {
                        return false;
                    };
                    let endpoint_id = &state.endpoints[*endpoint].endpoint_id;
                    let workspace = &snapshot.workspaces[entry.index];
                    if navigation {
                        state.selected_workspace_id.is_some_and(|target| {
                            target.matches(endpoint_id, &workspace.workspace_id)
                        })
                    } else {
                        endpoint_id == state.active_endpoint_id && workspace.focused
                    }
                })
            })
            .flatten()
    });
    if let Some(target) = target {
        *state.workspace_scroll = super::scroll::list_scroll_start_to_reveal(
            &heights,
            &gaps,
            body.height,
            *state.workspace_scroll,
            target,
        );
    }
    let metrics =
        super::scroll::list_scroll_metrics(&heights, &gaps, body.height, *state.workspace_scroll);
    hits.workspace_max_scroll = metrics.max_offset_from_bottom;
    hits.workspace_scroll_metrics = Some(metrics);
    *state.workspace_scroll = metrics
        .max_offset_from_bottom
        .saturating_sub(metrics.offset_from_bottom);
    let scrollbar = !compact && metrics.max_offset_from_bottom > 0 && body.width > 1;
    let width = body.width.saturating_sub(u16::from(scrollbar));
    let mut y = body.y;
    let empty_groups = HashSet::new();
    for (index, row) in rows.iter().enumerate().skip(*state.workspace_scroll) {
        let height = heights[index].min(body.height);
        if y.saturating_add(height) > body.bottom() {
            break;
        }
        let rect = Rect::new(body.x, y, width, height);
        match row {
            SidebarRow::Machine(index) => {
                render_machine(buffer, rect, state, *index, palette, hits)
            }
            SidebarRow::Space {
                endpoint,
                snapshot,
                entry,
                status,
                tokens,
            } => {
                let endpoint = &state.endpoints[*endpoint];
                let workspace = &snapshot.workspaces[entry.index];
                let active = &endpoint.endpoint_id == state.active_endpoint_id;
                let focused = active && workspace.focused;
                let selected = state.selected_workspace_id.is_some_and(|target| {
                    target.matches(&endpoint.endpoint_id, &workspace.workspace_id)
                });
                let dragged =
                    active && state.dragged_workspace_id == Some(workspace.workspace_id.as_str());
                let navigating = state.selected_workspace_id.is_some();
                let mut group_toggle = None;
                if compact {
                    if selected || focused {
                        let background = if selected {
                            sidebar::workspace_selection_background(palette)
                        } else {
                            sidebar::workspace_active_background(palette, navigating)
                        };
                        buffer.set_style(rect, Style::default().bg(background));
                    }
                    let number = format!("{:<2}", workspace.number);
                    put_text(
                        buffer,
                        rect.x,
                        rect.y,
                        rect.width.min(2),
                        &number,
                        Style::default().fg(if focused {
                            palette.text
                        } else {
                            palette.overlay0
                        }),
                    );
                    render_compact_status(buffer, rect, *status, config);
                } else {
                    let inset = if show_machines { 2 } else { 0 };
                    let nested = Rect::new(
                        rect.x + inset,
                        rect.y,
                        rect.width.saturating_sub(inset),
                        rect.height,
                    );
                    sidebar::render_workspace_rows(
                        buffer,
                        nested,
                        *status,
                        config.status_indicators,
                        entry,
                        tokens,
                        focused,
                        selected,
                        navigating,
                        dragged,
                        palette,
                    );
                    group_toggle = sidebar::render_parent_group_toggle(
                        buffer,
                        rect,
                        snapshot,
                        entry.index,
                        collapsed_groups(state, &endpoint.endpoint_id).unwrap_or(&empty_groups),
                        palette,
                    );
                }
                dim_if_stale(buffer, rect, endpoint, palette);
                hits.workspaces.push(WorkspaceHit {
                    rect,
                    endpoint_id: endpoint.endpoint_id.clone(),
                    workspace_id: workspace.workspace_id.clone(),
                    indented: entry.indented,
                    group_toggle,
                });
            }
            SidebarRow::Agent {
                endpoint,
                row,
                indent,
            } => {
                let endpoint = &state.endpoints[*endpoint];
                if compact {
                    if row.focused {
                        buffer.set_style(rect, Style::default().bg(palette.active_row_bg));
                    }
                    render_compact_status(buffer, rect, row.status, config);
                } else {
                    let inset = (*indent + u16::from(show_machines)).min(rect.width);
                    render_agent_row(
                        buffer,
                        Rect::new(rect.x + inset, rect.y, rect.width - inset, rect.height),
                        row,
                        config,
                    );
                }
                dim_if_stale(buffer, rect, endpoint, palette);
                if show_machines {
                    hits.endpoint_agents.push((
                        rect,
                        endpoint.endpoint_id.clone(),
                        row.pane_id.clone(),
                    ));
                } else {
                    hits.agents.push((rect, row.pane_id.clone()));
                }
            }
        }
        y = y.saturating_add(height).saturating_add(gaps[index]);
    }
    if scrollbar {
        let track = Rect::new(body.right() - 1, body.y, 1, body.height);
        hits.workspace_scrollbar = track;
        super::scroll::render_list_scrollbar(buffer, track, metrics, palette);
    }
    if let Some(row) = state
        .workspace_drop_indicator_row
        .filter(|row| *row >= body.y && *row < body.bottom())
    {
        put_text(
            buffer,
            body.x,
            row,
            body.width,
            &"─".repeat(body.width as usize),
            Style::default().fg(palette.accent),
        );
    }
}

fn dim_if_stale(
    buffer: &mut Buffer,
    rect: Rect,
    endpoint: &ClientShellEndpoint,
    palette: &Palette,
) {
    if endpoint.status != ClientEndpointStatus::Online {
        buffer.set_style(
            rect,
            Style::default()
                .fg(palette.overlay0)
                .add_modifier(Modifier::DIM),
        );
    }
}

fn render_compact_status(
    buffer: &mut Buffer,
    rect: Rect,
    status: crate::api::schema::AgentStatus,
    config: &ClientShellConfig,
) {
    put_text(
        buffer,
        rect.x.saturating_add(2),
        rect.y,
        rect.width.saturating_sub(2),
        status_icon(status, config.status_indicators),
        Style::default().fg(status_color(status, &config.palette)),
    );
}

fn render_header(
    buffer: &mut Buffer,
    area: Rect,
    snapshot: Option<&ClientShellSnapshot>,
    config: &ClientShellConfig,
    show_machines: bool,
    hits: &mut ShellHitMap,
) {
    let style = Style::default()
        .fg(config.palette.overlay0)
        .add_modifier(Modifier::BOLD);
    put_text(
        buffer,
        area.x,
        area.y,
        area.width,
        if show_machines {
            " machines"
        } else {
            " spaces"
        },
        style,
    );
    let view = snapshot.and_then(|snapshot| snapshot.agent_view_label.as_deref());
    let label = view.unwrap_or(match config.agent_panel_sort {
        crate::config::AgentPanelSortConfig::Spaces => "grouped",
        crate::config::AgentPanelSortConfig::Priority => "priority",
    });
    let width = display_width(label).min(area.width);
    if config.mouse_capture && view.is_none() {
        hits.agent_sort_toggle = Rect::new(area.right() - width, area.y, width, 1);
    }
    let style = if view.is_some() {
        style.fg(config.palette.accent)
    } else {
        style
    };
    put_right_text(buffer, area, area.y, label, style);
}

fn render_footer(
    buffer: &mut Buffer,
    content: Rect,
    snapshot: Option<&ClientShellSnapshot>,
    config: &ClientShellConfig,
    state: &ShellRenderState<'_>,
    show_machines: bool,
    hits: &mut ShellHitMap,
) {
    let palette = &config.palette;
    let attention = snapshot.is_some_and(super::global_menu::global_menu_attention);
    let y = content.bottom() - 1;
    let compact = state.sidebar_collapsed;
    let toggle_x = if compact {
        content.x + content.width / 2
    } else {
        content.right() - 1
    };
    hits.sidebar_toggle = Rect::new(toggle_x, y, 1, 1);
    put_text(
        buffer,
        toggle_x,
        y,
        1,
        if compact { "»" } else { "«" },
        Style::default().fg(if compact && attention {
            palette.accent
        } else {
            palette.overlay0
        }),
    );
    if compact || !config.mouse_capture || content.height <= WORKSPACE_HEADER_ROWS {
        return;
    }

    let menu = if attention { "● menu" } else { "menu" };
    let footer = Rect::new(content.x, y, content.width.saturating_sub(2), 1);
    let menu_width = (display_width(menu) + 2).min(footer.width);
    hits.global_launcher = Rect::new(footer.right() - menu_width, y, menu_width, 1);
    put_right_text(
        buffer,
        footer,
        y,
        menu,
        Style::default().fg(palette.overlay0),
    );
    if attention && footer.width >= display_width(menu) {
        put_text(
            buffer,
            footer.right() - display_width(menu),
            y,
            1,
            "●",
            Style::default()
                .fg(palette.accent)
                .add_modifier(Modifier::BOLD),
        );
    }
    let label = if show_machines {
        let machine = state
            .endpoints
            .iter()
            .find(|endpoint| &endpoint.endpoint_id == state.active_endpoint_id)
            .map_or("Local", |endpoint| endpoint.label.as_str());
        format!(" new · {machine}")
    } else {
        " new".to_owned()
    };
    let width = display_width(&label).min(footer.width.saturating_sub(menu_width));
    hits.new_workspace = Rect::new(footer.x, y, width, 1);
    put_text(
        buffer,
        footer.x,
        y,
        width,
        &label,
        Style::default().fg(palette.overlay0),
    );
}

fn render_machine(
    buffer: &mut Buffer,
    rect: Rect,
    state: &ShellRenderState<'_>,
    index: usize,
    palette: &Palette,
    hits: &mut ShellHitMap,
) {
    let endpoint = &state.endpoints[index];
    let collapsed = state.collapsed_endpoints.contains(&endpoint.endpoint_id);
    let marker = if collapsed { "▸" } else { "▾" };
    let highlighted = collapsed && &endpoint.endpoint_id == state.active_endpoint_id;
    let status_badge = if state.sidebar_collapsed {
        if highlighted {
            buffer.set_style(rect, Style::default().bg(palette.active_row_bg));
        }
        let label = if endpoint.endpoint_id.is_local() {
            "L".to_owned()
        } else {
            (index + 1).to_string()
        };
        put_text(
            buffer,
            rect.x,
            rect.y,
            rect.width,
            &format!("{marker}{label}"),
            Style::default().fg(if endpoint.status == ClientEndpointStatus::Online {
                palette.text
            } else {
                palette.overlay0
            }),
        );
        if endpoint.endpoint_id.is_local() {
            Rect::default()
        } else {
            let (glyph, _, color) = endpoint_status_presentation(endpoint.status, palette);
            let width = display_width(glyph).min(rect.width);
            put_right_text(
                buffer,
                rect,
                rect.y,
                glyph,
                state.machine_diagnostics.badge_style(
                    endpoint,
                    palette,
                    Style::default().fg(color),
                ),
            );
            Rect::new(rect.right() - width, rect.y, width, 1)
        }
    } else {
        render_endpoint_row(
            buffer,
            rect,
            marker,
            endpoint,
            highlighted,
            state.machine_diagnostics,
            palette,
        )
    };
    hits.machines.push(MachineHit {
        rect,
        status_badge,
        collapse_toggle: Rect::new(
            rect.x + u16::from(!state.sidebar_collapsed),
            rect.y,
            u16::from(rect.width > 1),
            1,
        ),
        endpoint_id: endpoint.endpoint_id.clone(),
    });
}

fn render_endpoint_row(
    buffer: &mut Buffer,
    rect: Rect,
    marker: &str,
    endpoint: &ClientShellEndpoint,
    highlighted: bool,
    auth: &super::machine_diagnostics::MachineDiagnostics,
    palette: &Palette,
) -> Rect {
    if highlighted {
        buffer.set_style(rect, Style::default().bg(palette.active_row_bg));
    }
    let (glyph, state, color) = endpoint_status_presentation(endpoint.status, palette);
    let state = if endpoint.status == ClientEndpointStatus::Online {
        ""
    } else {
        state
    };
    let signal = if auth.required_for(endpoint) {
        "! auth".to_owned()
    } else if endpoint.status == ClientEndpointStatus::Attention {
        "! error".to_owned()
    } else if endpoint.endpoint_id.is_local() {
        String::new()
    } else if state.is_empty() {
        glyph.to_owned()
    } else {
        format!("{glyph} {state}")
    };
    let signal_width = display_width(&signal).min(rect.width);
    put_text(
        buffer,
        rect.x,
        rect.y,
        rect.width.saturating_sub(signal_width.saturating_add(1)),
        &format!(" {marker} {}", endpoint.label),
        Style::default()
            .fg(
                if matches!(endpoint.status, ClientEndpointStatus::Disabled) {
                    palette.overlay0
                } else {
                    palette.text
                },
            )
            .add_modifier(Modifier::BOLD),
    );
    put_right_text(
        buffer,
        rect,
        rect.y,
        &signal,
        auth.badge_style(endpoint, palette, Style::default().fg(color)),
    );
    Rect::new(
        rect.right().saturating_sub(signal_width),
        rect.y,
        signal_width,
        1,
    )
}
