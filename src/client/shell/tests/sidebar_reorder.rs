use super::*;
use crate::api::schema::Method;

fn three_tabs() -> ClientShellSnapshot {
    let mut projected = snapshot();
    for number in 2..=3 {
        projected.tabs.push(ClientShellTab {
            tab_id: format!("tab_{number}"),
            number,
            label: format!("Tab {number}"),
            focused: false,
            ..projected.tabs[0].clone()
        });
    }
    projected
}

fn mouse(state: &mut ClientShellState, kind: MouseEventKind, rect: Rect) -> ClientShellInput {
    state.handle_raw_events(vec![RawInputEvent::Mouse(MouseEvent {
        kind,
        column: rect.x + 3,
        row: rect.y,
        modifiers: KeyModifiers::NONE,
    })])
}

#[test]
fn tab_titles_stay_in_the_tab_bar() {
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(three_tabs()));
    state.set_pane_surface(surface());
    let frame = state.compose(106, 20).expect("tab bar and sidebar");
    assert_eq!(state.hits.tabs.len(), 3);
    let sidebar_width = state.hits.workspace_body.right() as usize;
    for row in frame_rows(&frame) {
        let sidebar: String = row.chars().take(sidebar_width).collect();
        assert!(!sidebar.contains("Tab 2"));
        assert!(!sidebar.contains("Tab 3"));
    }
}

fn select_goto_row(state: &mut ClientShellState, target: ClientNavigatorTarget) {
    state.handle_input_bytes(b"\x02g");
    let Some(ClientShellOverlay::Navigator(navigator)) = state.overlay.as_mut() else {
        panic!("expected Goto picker");
    };
    navigator.selected = Some(target);
}

#[test]
fn sidebar_machine_drag_moves_an_offline_heading_without_switching_machines() {
    let profile = SavedSshEndpoint::new("Build", "build", "default").unwrap();
    let remote = ClientEndpointId::Ssh(profile.id.clone());
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_endpoint_catalog(&[profile]);
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("machine sidebar");
    let first = state.hits.machines[0].rect;
    let second = state.hits.machines[1].rect;

    mouse(&mut state, MouseEventKind::Down(MouseButton::Left), second);
    let drag = mouse(&mut state, MouseEventKind::Drag(MouseButton::Left), first);
    assert!(drag.repaint);
    let release = mouse(&mut state, MouseEventKind::Up(MouseButton::Left), first);
    assert!(release.actions.is_empty());
    assert_eq!(state.endpoints[0].endpoint_id, remote);
    assert_eq!(state.active_endpoint_id, ClientEndpointId::Local);
}

#[test]
fn navigation_keys_move_a_workspace_through_the_endpoint_api() {
    let mut projected = snapshot();
    projected.workspaces.push(ClientShellWorkspace {
        workspace_id: "ws_2".into(),
        number: 2,
        focused: false,
        ..projected.workspaces[0].clone()
    });
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(projected));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("workspace sidebar");
    select_goto_row(
        &mut state,
        ClientNavigatorTarget::Workspace {
            endpoint_id: ClientEndpointId::Local,
            workspace_id: "ws_1".into(),
        },
    );
    let moved = state.handle_input_bytes(b"\x1b[1;2B");
    assert!(matches!(
        &moved.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(&request.method, Method::WorkspaceMove(params)
                if params.workspace_id == "ws_1" && params.insert_index == 2)
    ));
}

#[test]
fn navigation_moves_a_workspace_before_the_first_member_of_a_worktree_group() {
    let mut projected = snapshot();
    let focused = projected.workspaces[0].clone();
    let parent = ClientShellWorkspace {
        workspace_id: "ws_parent".into(),
        worktree: Some(ClientShellWorktree {
            key: "shared-repo".into(),
            label: "repo".into(),
            is_linked_worktree: false,
        }),
        focused: false,
        ..focused.clone()
    };
    let child = ClientShellWorkspace {
        workspace_id: "ws_child".into(),
        worktree: Some(ClientShellWorktree {
            is_linked_worktree: true,
            ..parent.worktree.clone().unwrap()
        }),
        ..parent.clone()
    };
    projected.workspaces = vec![child, focused, parent];
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&Config::default()));
    state.set_snapshot(Box::new(projected));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("grouped workspace sidebar");
    select_goto_row(
        &mut state,
        ClientNavigatorTarget::Workspace {
            endpoint_id: ClientEndpointId::Local,
            workspace_id: "ws_1".into(),
        },
    );
    let moved = state.handle_input_bytes(b"\x1b[1;2A");
    assert!(matches!(
        &moved.actions[..],
        [ClientShellAction::Endpoint { request, .. }]
            if matches!(&request.method, Method::WorkspaceMove(params)
                if params.workspace_id == "ws_1" && params.insert_index == 0)
    ));
}

#[test]
fn navigation_keys_move_a_machine_and_save_its_order_across_catalog_reloads() {
    let profile = SavedSshEndpoint::new("Build", "build", "default").unwrap();
    let remote = ClientEndpointId::Ssh(profile.id.clone());
    let path = std::env::temp_dir().join(format!("herdr-machine-order-{}.json", profile.id));
    let make_config =
        || ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone());
    let mut state = ClientShellState::new(make_config());
    state.set_endpoint_catalog(std::slice::from_ref(&profile));
    state.set_snapshot(Box::new(snapshot()));
    state.set_pane_surface(surface());
    state.compose(106, 20).expect("machine sidebar");
    select_goto_row(
        &mut state,
        ClientNavigatorTarget::Machine {
            endpoint_id: ClientEndpointId::Local,
        },
    );
    let moved = state.handle_input_bytes(b"\x1b[1;2B");
    assert!(moved.repaint);
    assert!(moved.actions.is_empty());
    assert_eq!(state.endpoints[0].endpoint_id, remote);
    assert_eq!(state.active_endpoint_id, ClientEndpointId::Local);
    state.set_endpoint_catalog(std::slice::from_ref(&profile));
    assert_eq!(state.endpoints[0].endpoint_id, remote);

    let mut restored = ClientShellState::new(make_config());
    let new_profile = SavedSshEndpoint::new("New", "new", "default").unwrap();
    let new_machine = ClientEndpointId::Ssh(new_profile.id.clone());
    restored.set_endpoint_catalog(&[new_profile, profile]);
    std::fs::remove_file(path).unwrap();
    let order: Vec<_> = restored
        .endpoints
        .into_iter()
        .map(|endpoint| endpoint.endpoint_id)
        .collect();
    assert_eq!(order, [remote, ClientEndpointId::Local, new_machine]);
}
