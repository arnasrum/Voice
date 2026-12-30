use super::*;

#[gpui::test]
fn rendered_signed_out_server_hides_server_chrome(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        let server = &mut state.servers[0];
        server.signed_out = true;
        server.membership = None;
        server.channels = vec![
            text_channel("general", "General", false),
            Channel {
                id: "voice".into(),
                name: "Voice".into(),
                kind: ChannelKind::Voice,
                archived: false,
            },
        ];
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["sign-in-again"],
        &[
            "sidebar-scroll",
            "members-sidebar",
            "sidebar-state-text",
            "sidebar-state-voice",
            "members-state",
        ],
    );
}

#[gpui::test]
fn rendered_signed_out_server_hides_compact_channel_bars(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        let server = &mut state.servers[0];
        server.signed_out = true;
        server.membership = None;
        server.channels = vec![
            text_channel("general", "General", false),
            Channel {
                id: "voice".into(),
                name: "Voice".into(),
                kind: ChannelKind::Voice,
                archived: false,
            },
        ];
        cx.notify();
    });
    let window = cx.open_window(size(px(600.0), px(600.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["sign-in-again"],
        &[
            "chip-general",
            "voice-chip-voice",
            "compact-state-text",
            "compact-state-voice",
        ],
    );
}

#[gpui::test]
fn rendered_signed_out_server_offers_saved_sign_in_when_remembering(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        let server = &mut state.servers[0];
        server.signed_out = true;
        server.membership = None;
        state.remember_me = true;
        cx.notify();
    });
    let window = cx.open_window(size(px(900.0), px(600.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(&mut view, &["unlock-saved-sign-in", "sign-in-again"], &[]);

    click(&mut view, "unlock-saved-sign-in");
    state.read_with(cx, |state, _| {
        assert!(state.unlocking.as_ref() == Some(&origin));
    });

    state.update(cx, |state, cx| {
        state.remember_me = false;
        state.unlocking = None;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &["sign-in-again"], &["unlock-saved-sign-in"]);
}
