use super::*;

fn server_with_origin(origin: &str, name: &str) -> ShellServer {
    let mut shell = server(&Options {
        origin: Origin::parse(origin).unwrap(),
    });
    shell.name = Some(name.to_owned());
    shell
}

#[gpui::test]
fn rendered_server_rail_reorders_and_folders_servers(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].name = Some("Alpha".into());
        state
            .servers
            .push(server_with_origin("https://beta.example", "Beta"));
        state
            .servers
            .push(server_with_origin("https://gamma.example", "Gamma"));
        state.persist_server_layout();
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let alpha = view.debug_bounds("gpui-tile-0").unwrap();
    let beta = view.debug_bounds("gpui-tile-1").unwrap();
    let gamma = view.debug_bounds("gpui-tile-2").unwrap();
    assert!(alpha.top() < beta.top() && beta.top() < gamma.top());

    right_click(&mut view, "gpui-tile-2");
    expect_controls(&mut view, &["server-menu"], &[]);
    click(&mut view, "server-menu-move-up");
    expect_controls(&mut view, &["gpui-tile-2"], &["server-menu"]);
    let beta = view.debug_bounds("gpui-tile-1").unwrap();
    let gamma = view.debug_bounds("gpui-tile-2").unwrap();
    assert!(gamma.top() < beta.top());
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.server_layout.order,
            vec![
                Origin::parse("https://dm.example").unwrap(),
                Origin::parse("https://gamma.example").unwrap(),
                Origin::parse("https://beta.example").unwrap(),
            ]
        );
    });

    right_click(&mut view, "gpui-tile-2");
    click(&mut view, "server-menu-new-folder");
    expect_controls(&mut view, &["folder-dialog"], &["server-menu"]);
    view.simulate_keystrokes("g a m e s enter");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["server-folder-games", "gpui-tile-2"],
        &["folder-dialog"],
    );
    state.read_with(cx, |state, _| {
        assert_eq!(
            state
                .server_layout
                .folder_for_origin(&Origin::parse("https://gamma.example").unwrap()),
            Some("games")
        );
    });

    click(&mut view, "server-folder-games");
    expect_controls(&mut view, &["server-folder-games"], &["gpui-tile-2"]);
    click(&mut view, "server-folder-games");
    expect_controls(&mut view, &["server-folder-games", "gpui-tile-2"], &[]);

    right_click(&mut view, "server-folder-games");
    expect_controls(&mut view, &["folder-menu-delete"], &[]);
    click(&mut view, "folder-menu-delete");
    expect_controls(&mut view, &["gpui-tile-2"], &["server-folder-games"]);
    state.read_with(cx, |state, _| {
        assert!(state.server_layout.folders.is_empty());
    });
}

#[gpui::test]
fn rendered_server_rail_folders_work_in_narrow_layout(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].name = Some("Alpha".into());
        state
            .servers
            .push(server_with_origin("https://beta.example", "Beta"));
        state.persist_server_layout();
        state
            .server_layout
            .create_folder(
                &state.server_origins(),
                "games",
                &Origin::parse("https://beta.example").unwrap(),
            )
            .unwrap();
        state.persist_server_layout();
        cx.notify();
    });
    let window = cx.open_window(size(px(600.0), px(600.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(&mut view, &["server-folder-games", "gpui-tile-1"], &[]);
    click(&mut view, "server-folder-games");
    expect_controls(&mut view, &["server-folder-games"], &["gpui-tile-1"]);
}
