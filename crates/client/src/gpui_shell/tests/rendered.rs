use super::*;
use gpui::VisualTestContext;

struct MessageActionsView(Entity<ShellState>);

impl Render for MessageActionsView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}

fn show_channel(
    state: &mut ShellState,
    messages: BTreeMap<i64, VisibleMessage>,
    cx: &mut Context<ShellState>,
) {
    state.servers[0].channels = vec![text_channel("general", "General", false)];
    state.select_channel("general".into(), cx);
    state.servers[0].chat.conversation = Some(Conversation {
        channel_id: "general".into(),
        messages,
        loaded: true,
        ..Conversation::default()
    });
    // Matches the live first-page history path, which follows the latest message.
    state.servers[0].chat.scroll.scroll_to_bottom();
}

fn click(view: &mut VisualTestContext, control: &'static str) {
    let point = view
        .debug_bounds(control)
        .unwrap_or_else(|| panic!("missing rendered control {control}"))
        .center();
    view.simulate_mouse_move(point, None, gpui::Modifiers::none());
    view.simulate_click(point, gpui::Modifiers::none());
    view.run_until_parked();
}

fn settings_scroll_to(
    view: &mut VisualTestContext,
    state: &Entity<ShellState>,
    control: &'static str,
) {
    for _ in 0..60 {
        let Some(bounds) = view.debug_bounds(control) else {
            break;
        };
        let scroll = view.debug_bounds("settings-scroll").unwrap();
        if bounds.top() >= scroll.top() + px(4.0) && bounds.bottom() <= scroll.bottom() - px(4.0) {
            break;
        }
        let delta = if bounds.center().y < scroll.top() {
            px(140.0)
        } else {
            px(-140.0)
        };
        state.update(&mut view.cx, |state, cx| {
            let offset = state.settings_scroll.offset();
            let max = state.settings_scroll.max_offset();
            let y = (offset.y + delta).clamp(-max.y, px(0.0));
            state.settings_scroll.set_offset(gpui::point(offset.x, y));
            cx.notify();
        });
        view.run_until_parked();
    }
}

fn settings_click(view: &mut VisualTestContext, state: &Entity<ShellState>, control: &'static str) {
    settings_scroll_to(view, state, control);
    click(view, control);
}

fn right_click(view: &mut VisualTestContext, message: &'static str) {
    let point = view
        .debug_bounds(message)
        .unwrap_or_else(|| panic!("missing rendered message {message}"))
        .center();
    view.simulate_mouse_move(point, None, gpui::Modifiers::none());
    view.simulate_mouse_down(point, MouseButton::Right, gpui::Modifiers::none());
    view.simulate_mouse_up(point, MouseButton::Right, gpui::Modifiers::none());
    view.run_until_parked();
}

fn menu_click(view: &mut VisualTestContext, message: &'static str, action: &'static str) {
    right_click(view, message);
    click(view, action);
}

fn expect_controls(view: &mut VisualTestContext, shown: &[&'static str], hidden: &[&'static str]) {
    view.run_until_parked();
    for &id in shown {
        assert!(view.debug_bounds(id).is_some(), "missing {id}");
    }
    for &id in hidden {
        assert!(view.debug_bounds(id).is_none(), "unexpected {id}");
    }
}

mod attachment_composer;
mod attachment_viewer;
mod compose;
mod join_form;
mod layout;
mod message_interactions;
mod navigation;
mod notifications;
mod screen_viewer;
mod server_emotes;
mod server_folders;
mod settings_dialog;
mod signed_out;
mod timeline;
mod voice_bar;

fn test_emote(id: &str, name: &str, hash: &str) -> Emote {
    Emote {
        id: id.to_owned(),
        name: name.to_owned(),
        url: format!("/v1/emotes/{id}?v={hash}"),
    }
}

fn emote_images(emote: &Emote) -> HashMap<String, Arc<Image>> {
    HashMap::from([(
        emote.url.clone(),
        Arc::new(Image::from_bytes(ImageFormat::Png, tiny_attachment_png())),
    )])
}
