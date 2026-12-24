use super::*;

#[gpui::test]
fn rendered_join_form_is_modern_and_tab_traverses_visible_fields(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.open_join(cx);
        state.join_error = Some("Invite code is invalid.".into());
        cx.notify();
    });
    let window = cx.open_window(size(px(700.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();

    expect_controls(
        &mut view,
        &[
            "join-card",
            "join-scroll",
            "join-tab-Sign in",
            "join-tab-Join with an invite",
            "join-tab-Reset password",
            "join-submit",
            "join-error",
        ],
        &[],
    );
    let card = view.debug_bounds("join-card").unwrap();
    let scroll = view.debug_bounds("join-scroll").unwrap();
    assert!(card.left() >= px(0.0) && card.right() <= px(700.0));
    assert!(card.size.width <= px(460.0));
    assert!(card.top() >= scroll.top());
    assert!(scroll.top() >= px(0.0) && scroll.bottom() <= px(750.0));

    let handles = state.read_with(cx, |state, cx| {
        (
            state.join_origin.read(cx).focus_handle(cx),
            state.join_invite.read(cx).focus_handle(cx),
            state.join_display_name.read(cx).focus_handle(cx),
            state.join_username.read(cx).focus_handle(cx),
            state.join_password.read(cx).focus_handle(cx),
            state.join_submit_focus.clone(),
        )
    });
    state.update(cx, |state, cx| {
        state.focus_join = Some(JoinField::Origin);
        cx.notify();
    });
    view.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(handles.0.clone()));
        })
        .unwrap();
    for expected in [&handles.1, &handles.2, &handles.3, &handles.4, &handles.5] {
        view.simulate_keystrokes("tab");
        view.run_until_parked();
        let expected = expected.clone();
        window
            .update(cx, |_, window, cx| {
                assert_eq!(window.focused(cx), Some(expected));
            })
            .unwrap();
    }
    view.simulate_keystrokes("shift-tab");
    view.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(handles.4.clone()));
        })
        .unwrap();

    click(&mut view, "join-tab-Sign in");
    state.read_with(cx, |state, _| {
        assert!(matches!(state.join_mode, JoinMode::SignIn))
    });
    state.update(cx, |state, cx| {
        state.focus_join = Some(JoinField::Origin);
        cx.notify();
    });
    view.run_until_parked();
    view.simulate_keystrokes("tab");
    view.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(handles.3.clone()));
        })
        .unwrap();
}
