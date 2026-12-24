use super::*;

impl ShellState {
    pub(super) fn observe_screen(
        &mut self,
        id: Uuid,
        mut receiver: tokio::sync::watch::Receiver<voice::ScreenView>,
        cx: &mut Context<Self>,
    ) {
        let Some(call) = self
            .voice
            .active_mut()
            .filter(|call| call.id == id && call.screen_task.is_none())
        else {
            return;
        };
        let origin = call.origin.clone();
        let generation = call.generation;
        call.screen_task = Some(cx.spawn(async move |this, cx| {
            let mut closed = false;
            loop {
                let next = if closed {
                    voice::ScreenView::default()
                } else {
                    receiver.borrow_and_update().clone()
                };
                let current = this.update(cx, |state, cx| {
                    let Some(call) = state.voice.active_mut().filter(|call| {
                        call.id == id && call.origin == origin && call.generation == generation
                    }) else {
                        return false;
                    };
                    let previous = std::mem::replace(&mut call.screen, next);
                    if let Some(frame) = previous.frame
                        && call.screen.frame.as_ref() != Some(&frame)
                    {
                        cx.drop_image(frame, None);
                    }
                    cx.notify();
                    true
                });
                if closed || !matches!(current, Ok(true)) {
                    break;
                }
                closed = receiver.changed().await.is_err();
            }
        }));
    }

    pub(super) fn clear_screen_session(&mut self, cx: &mut App) {
        if let Some(call) = self.voice.active_mut() {
            call.screen_task = None;
            if let Some(frame) = std::mem::take(&mut call.screen).frame {
                cx.drop_image(frame, None);
            }
        }
    }

    pub(super) fn voice_membership_ended(&mut self, origin: &Origin, cx: &mut App) {
        if self
            .voice
            .active()
            .is_some_and(|call| &call.origin == origin)
        {
            self.clear_screen_session(cx);
        }
        self.voice.membership_ended(origin);
    }

    pub(super) fn screen_viewing(&self) -> bool {
        self.voice.active().is_some_and(|call| call.screen.watching)
    }

    pub(super) fn screen_focus_blocked(&self) -> bool {
        self.show_settings
            || self.quick_switcher.open
            || self.message_menu.is_some()
            || self.profile_popup.is_some()
            || self.conversation_menu.is_some()
            || self.image_modal.is_some()
    }

    pub(super) fn sync_screen_focus(&mut self, window: &mut Window, cx: &mut App) {
        if self.screen_focus_blocked() {
            return;
        }
        let active_share = self.voice.active().and_then(|call| {
            call.connected
                .then_some(call.screen.share.as_ref())
                .flatten()
                .map(|share| (call.id, share.id.as_str()))
        });
        if self.screen_viewing() {
            if self.screen_watch_focus.is_focused(window)
                && self
                    .screen_return_to
                    .as_ref()
                    .is_some_and(|(id, share)| active_share == Some((*id, share.as_str())))
            {
                window.focus(&self.screen_stop_focus, cx);
            }
        } else if self.screen_stop_focus.is_focused(window)
            || (self.screen_watch_focus.is_focused(window) && active_share.is_none())
        {
            let restore = self
                .screen_return_to
                .take()
                .is_some_and(|(id, share)| active_share == Some((id, share.as_str())));
            let target = if restore {
                &self.screen_watch_focus
            } else if self.voice.active().is_some() {
                &self.voice_input_device_focus
            } else if self.servers.is_empty() {
                &self.image_modal_focus
            } else {
                &self.settings_button_focus
            };
            window.focus(target, cx);
        }
    }

    pub(super) fn watch_screen(
        &mut self,
        id: Uuid,
        share_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(call) = self.voice.active().filter(|call| {
            call.id == id
                && call.connected
                && !call.screen.watching
                && call
                    .screen
                    .share
                    .as_ref()
                    .is_some_and(|share| share.id == share_id)
        }) else {
            return;
        };
        if self
            .commands
            .send(Command::Voice(
                call.origin.clone(),
                call.generation,
                voice::Command::WatchScreen {
                    id,
                    share_id: share_id.to_owned(),
                },
            ))
            .is_ok()
        {
            self.screen_return_to = Some((id, share_id.to_owned()));
            window.focus(&self.screen_watch_focus, cx);
        }
    }

    pub(super) fn stop_watching_screen(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(call) = self.voice.active().filter(|call| call.screen.watching) {
            let _ = self.commands.send(Command::Voice(
                call.origin.clone(),
                call.generation,
                voice::Command::StopWatchingScreen { id: call.id },
            ));
            window.focus(&self.screen_stop_focus, cx);
        }
    }

    pub(super) fn render_screen_viewer(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let screen = &self.voice.active()?.screen;
        if !screen.watching {
            return None;
        }
        let stop = ui::button(
            palette,
            "screen-viewer-stop",
            "Stop watching",
            ui::ButtonKind::Secondary,
        )
        .track_focus(&self.screen_stop_focus)
        .on_click(cx.listener(|this, _, window, cx| this.stop_watching_screen(window, cx)));
        let frame = match &screen.frame {
            Some(frame) => img(frame.clone())
                .size_full()
                .object_fit(ObjectFit::ScaleDown)
                .into_any_element(),
            None => div()
                .id("screen-viewer-waiting")
                .debug_selector(|| "screen-viewer-waiting".into())
                .p_2()
                .text_sm()
                .text_color(col(palette.muted()))
                .child("Waiting for screen video…")
                .into_any_element(),
        };
        Some(
            div()
                .id("screen-viewer")
                .debug_selector(|| "screen-viewer".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .bg(col(palette.canvas()))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .justify_end()
                        .px_2()
                        .py_1()
                        .child(stop),
                )
                .child(
                    div()
                        .id("screen-viewer-video")
                        .debug_selector(|| "screen-viewer-video".into())
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .overflow_hidden()
                        .items_center()
                        .justify_center()
                        .bg(col(palette.background))
                        .child(frame),
                )
                .into_any_element(),
        )
    }
}
