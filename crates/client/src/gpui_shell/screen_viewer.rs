use super::*;

use crate::screen_capture::{ScreenQuality, ScreenSource};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ScreenPickerTab {
    #[default]
    Screens,
    Windows,
}

impl ScreenPickerTab {
    pub(super) fn shows(self, source: &ScreenSource) -> bool {
        match self {
            Self::Screens => !source.is_window(),
            Self::Windows => source.is_window(),
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Screens => Self::Windows,
            Self::Windows => Self::Screens,
        }
    }
}

pub(super) struct ScreenPicker {
    pub(super) call_id: Uuid,
    pub(super) loading: bool,
    pub(super) sources: Vec<ScreenSource>,
    pub(super) tab: ScreenPickerTab,
    pub(super) error: Option<String>,
    pub(super) quality: ScreenQuality,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ScreenZoom {
    #[default]
    Fit,
    Percent(u16),
}

impl ScreenZoom {
    fn label(self) -> String {
        match self {
            Self::Fit => "Fit".to_owned(),
            Self::Percent(percent) => format!("{percent}%"),
        }
    }

    fn percent(self) -> Option<u16> {
        match self {
            Self::Fit => None,
            Self::Percent(percent) => Some(percent),
        }
    }

    fn zoom_in(self) -> Self {
        match self {
            Self::Fit | Self::Percent(0..=74) => Self::Percent(100),
            Self::Percent(75..=99) => Self::Percent(100),
            Self::Percent(100..=149) => Self::Percent(150),
            Self::Percent(150..=199) => Self::Percent(200),
            Self::Percent(200..) => Self::Percent(300),
        }
    }

    fn zoom_out(self) -> Self {
        match self {
            Self::Fit => Self::Fit,
            Self::Percent(301..) => Self::Percent(200),
            Self::Percent(201..=300) => Self::Percent(150),
            Self::Percent(151..=200) => Self::Percent(100),
            Self::Percent(101..=150) => Self::Percent(75),
            Self::Percent(_) => Self::Fit,
        }
    }
}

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
        if self.native_screen_picker && self.screen_picker.is_some() {
            crate::screen_capture::cancel_native_picker();
        }
        if let Some(call) = self.voice.active_mut() {
            call.screen_task = None;
            if let Some(frame) = std::mem::take(&mut call.screen).frame {
                cx.drop_image(frame, None);
            }
        }
        self.screen_zoom = ScreenZoom::Fit;
        self.screen_scroll
            .set_offset(point(Pixels::ZERO, Pixels::ZERO));
        self.screen_picker = None;
        self.focus_screen_picker = false;
        self.restore_screen_share_focus = false;
    }

    pub(super) fn open_screen_picker(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let can_pick = self.voice.active().is_some_and(|call| {
            call.id == id
                && call.connected
                && call.screen.can_publish
                && !call.screen.starting
                && (call.screen.share.is_none()
                    || (call.owns_screen_share() && call.screen.sharing))
        });
        if !can_pick {
            return;
        }
        if self.screen_picker.is_some() {
            return;
        }
        self.call_device_menu = None;
        let native = self.native_screen_picker;
        self.screen_picker = Some(ScreenPicker {
            call_id: id,
            loading: !native,
            sources: Vec::new(),
            tab: ScreenPickerTab::Screens,
            error: None,
            quality: ScreenQuality::default(),
        });
        self.focus_screen_picker = true;
        if !native {
            let _ = self.commands.send(Command::ListScreenSources { id });
        }
        cx.notify();
    }

    pub(super) fn set_screen_picker_tab(
        &mut self,
        call_id: Uuid,
        tab: ScreenPickerTab,
        cx: &mut Context<Self>,
    ) {
        if let Some(picker) = self
            .screen_picker
            .as_mut()
            .filter(|picker| picker.call_id == call_id)
        {
            picker.tab = tab;
            cx.notify();
        }
    }

    pub(super) fn set_screen_quality(
        &mut self,
        call_id: Uuid,
        quality: ScreenQuality,
        cx: &mut Context<Self>,
    ) {
        if let Some(picker) = self
            .screen_picker
            .as_mut()
            .filter(|picker| picker.call_id == call_id)
        {
            picker.quality = quality;
            cx.notify();
        }
    }

    pub(super) fn choose_native_screen_source(&mut self, call_id: Uuid, cx: &mut Context<Self>) {
        let Some(picker) = self
            .screen_picker
            .as_mut()
            .filter(|picker| picker.call_id == call_id && !picker.loading)
        else {
            return;
        };
        picker.loading = true;
        picker.error = None;
        picker.sources.clear();
        let _ = self
            .commands
            .send(Command::ListScreenSources { id: call_id });
        cx.notify();
    }

    pub(super) fn close_screen_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.native_screen_picker && self.screen_picker.is_some() {
            crate::screen_capture::cancel_native_picker();
        }
        let had_picker = self.screen_picker.take().is_some();
        self.focus_screen_picker = false;
        self.restore_screen_share_focus = false;
        let share_control_visible = self.voice.active().is_some_and(|call| {
            call.screen.can_publish
                && !call.screen.starting
                && (call.screen.share.is_none() || call.owns_screen_share())
        });
        if had_picker && share_control_visible {
            window.focus(&self.screen_share_focus, cx);
        }
        cx.notify();
    }

    pub(super) fn apply_screen_sources(
        &mut self,
        id: Uuid,
        result: Result<Vec<ScreenSource>, String>,
        cx: &mut Context<Self>,
    ) {
        let active = self.voice.active().is_some_and(|call| call.id == id);
        let picker_open = self
            .screen_picker
            .as_ref()
            .is_some_and(|picker| picker.call_id == id);
        if !active || !picker_open {
            if self.native_screen_picker && result.is_ok() {
                crate::screen_capture::discard_native_sources();
            }
            return;
        }
        if self.native_screen_picker {
            match result {
                Ok(sources) => {
                    let quality = self
                        .screen_picker
                        .as_ref()
                        .filter(|picker| picker.call_id == id)
                        .map(|picker| picker.quality)
                        .unwrap_or_default();
                    if let Some(source) = sources.into_iter().next() {
                        self.select_screen_source(id, source, quality, cx);
                    } else {
                        self.screen_picker = None;
                        self.focus_screen_picker = false;
                        self.restore_screen_share_focus = true;
                        cx.notify();
                    }
                }
                Err(error) => {
                    if let Some(picker) = self.screen_picker.as_mut() {
                        picker.loading = false;
                        picker.sources.clear();
                        picker.error = Some(error);
                    }
                    cx.notify();
                }
            }
            return;
        }
        if let Some(picker) = self.screen_picker.as_mut() {
            picker.loading = false;
            match result {
                Ok(sources) => {
                    picker.sources = sources;
                    picker.error = None;
                    let active_has_sources =
                        picker.sources.iter().any(|source| picker.tab.shows(source));
                    if !active_has_sources {
                        let other = picker.tab.other();
                        if picker.sources.iter().any(|source| other.shows(source)) {
                            picker.tab = other;
                        }
                    }
                }
                Err(error) => {
                    picker.sources.clear();
                    picker.error = Some(error);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn select_screen_source(
        &mut self,
        call_id: Uuid,
        source: ScreenSource,
        quality: ScreenQuality,
        cx: &mut Context<Self>,
    ) {
        let Some(call) = self
            .voice
            .active()
            .filter(|call| call.id == call_id && call.connected)
        else {
            return;
        };
        let _ = self.commands.send(Command::Voice(
            call.origin.clone(),
            call.generation,
            voice::Command::StartScreenShare {
                id: call_id,
                source,
                quality,
            },
        ));
        self.screen_picker = None;
        self.focus_screen_picker = false;
        self.restore_screen_share_focus = false;
        cx.notify();
    }

    pub(super) fn stop_sharing_screen(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((origin, generation)) = self
            .voice
            .active()
            .filter(|call| call.id == id && call.screen.sharing)
            .map(|call| (call.origin.clone(), call.generation))
        else {
            return;
        };
        if self
            .screen_picker
            .as_ref()
            .is_some_and(|picker| picker.call_id == id)
        {
            self.close_screen_picker(window, cx);
        }
        let _ = self.commands.send(Command::Voice(
            origin,
            generation,
            voice::Command::StopScreenShare { id },
        ));
        cx.notify();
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
            || self.gain_menu.is_some()
            || self.conversation_menu.is_some()
            || self.image_modal.is_some()
            || self.screen_picker.is_some()
    }

    pub(super) fn sync_screen_focus(&mut self, window: &mut Window, cx: &mut App) {
        if self.restore_screen_share_focus {
            self.restore_screen_share_focus = false;
            let can_share = self.voice.active().is_some_and(|call| {
                call.connected
                    && call.screen.can_publish
                    && !call.screen.starting
                    && (call.screen.share.is_none()
                        || (call.owns_screen_share() && call.screen.sharing))
            });
            if can_share {
                window.focus(&self.screen_share_focus, cx);
            }
        }
        if self.focus_screen_picker && self.screen_picker.is_some() {
            self.focus_screen_picker = false;
            window.focus(&self.screen_picker_focus, cx);
            return;
        }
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
            self.screen_zoom = ScreenZoom::Fit;
            self.screen_scroll
                .set_offset(point(Pixels::ZERO, Pixels::ZERO));
            window.focus(&self.screen_watch_focus, cx);
        }
    }

    pub(super) fn stop_watching_screen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen_viewer_fullscreen {
            if window.is_fullscreen() {
                window.toggle_fullscreen();
            }
            self.screen_viewer_fullscreen = false;
        }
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
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let (screen, call_origin) = {
            let call = self.voice.active()?;
            (call.screen.clone(), call.origin.clone())
        };
        if !screen.watching {
            return None;
        }
        let stop = ui::icon_button_sized(
            palette,
            "screen-viewer-stop",
            include_bytes!("../../assets/eye-off.svg").as_slice(),
            "Stop watching",
            ui::ButtonKind::Secondary,
            false,
            false,
            28.0,
        )
        .track_focus(&self.screen_stop_focus)
        .on_click(cx.listener(|this, _, window, cx| this.stop_watching_screen(window, cx)))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if ui::activation_key(event) {
                this.stop_watching_screen(window, cx);
                cx.stop_propagation();
            }
        }));

        let sharer = screen
            .share
            .as_ref()
            .map(|share| share.display_name.trim())
            .filter(|name| !name.is_empty())
            .unwrap_or("Someone");
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(col(palette.hairline()))
            .child(
                div()
                    .id("screen-viewer-sharer")
                    .debug_selector(|| "screen-viewer-sharer".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(col(palette.text))
                    .child(format!("Watching {sharer}'s screen")),
            )
            .child(stop);

        let toolbar_button = |id: &'static str, label: String| {
            ui::button(palette, id, label, ui::ButtonKind::Secondary)
                .h(px(26.0))
                .px_2()
                .text_xs()
        };
        let fullscreen_label = if window.is_fullscreen() {
            "Exit fullscreen".to_owned()
        } else {
            "Fullscreen".to_owned()
        };
        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .child(
                toolbar_button("screen-viewer-zoom-out", "−".to_owned()).on_click(cx.listener(
                    |this, _, _window, cx| {
                        this.screen_zoom = this.screen_zoom.zoom_out();
                        this.screen_scroll
                            .set_offset(point(Pixels::ZERO, Pixels::ZERO));
                        cx.notify();
                    },
                )),
            )
            .child(
                div()
                    .id("screen-viewer-zoom-label")
                    .debug_selector(|| "screen-viewer-zoom-label".into())
                    .min_w(px(42.0))
                    .text_center()
                    .text_xs()
                    .text_color(col(palette.muted()))
                    .child(self.screen_zoom.label()),
            )
            .child(
                toolbar_button("screen-viewer-zoom-in", "+".to_owned()).on_click(cx.listener(
                    |this, _, _window, cx| {
                        this.screen_zoom = this.screen_zoom.zoom_in();
                        this.screen_scroll
                            .set_offset(point(Pixels::ZERO, Pixels::ZERO));
                        cx.notify();
                    },
                )),
            )
            .child(
                toolbar_button("screen-viewer-fit", "Fit".to_owned()).on_click(cx.listener(
                    |this, _, _window, cx| {
                        this.screen_zoom = ScreenZoom::Fit;
                        this.screen_scroll
                            .set_offset(point(Pixels::ZERO, Pixels::ZERO));
                        cx.notify();
                    },
                )),
            )
            .child(
                toolbar_button("screen-viewer-fullscreen", fullscreen_label).on_click(cx.listener(
                    |this, _, window, cx| {
                        let entering = !window.is_fullscreen();
                        window.toggle_fullscreen();
                        this.screen_viewer_fullscreen = entering;
                        cx.notify();
                    },
                )),
            );
        let mut toolbar = toolbar;
        if screen.audio {
            let gain = self.member_gain(&call_origin, "screen-audio");
            let volume_origin = call_origin.clone();
            let volume = media_slider(
                palette,
                "screen-viewer-volume".into(),
                gain / audio::MAX_GAIN,
                false,
                Some(
                    move |this: &mut ShellState, fraction, cx: &mut Context<ShellState>| {
                        this.set_member_gain(
                            volume_origin.clone(),
                            "screen-audio".into(),
                            fraction * audio::MAX_GAIN,
                            cx,
                        );
                    },
                ),
                cx,
            );
            toolbar = toolbar.child(
                div()
                    .id("screen-viewer-volume-row")
                    .debug_selector(|| "screen-viewer-volume-row".into())
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(col(palette.text))
                    .child(media_volume_row(palette, gain / audio::MAX_GAIN, volume)),
            );
        }

        let fullscreen_target = div().flex().flex_1().min_h_0().min_w_0().on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                if event.click_count == 2 {
                    let entering = !window.is_fullscreen();
                    window.toggle_fullscreen();
                    this.screen_viewer_fullscreen = entering;
                    cx.notify();
                }
            }),
        );

        let viewer_video = match (&screen.frame, self.screen_zoom.percent()) {
            (Some(frame), None) => div()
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
                .child(
                    img(frame.clone())
                        .size_full()
                        .object_fit(ObjectFit::ScaleDown),
                )
                .into_any_element(),
            (Some(frame), Some(percent)) => {
                let natural = frame.size(0);
                let factor = percent as f32 / 100.0;
                let width = px(u32::from(natural.width) as f32 * factor);
                let height = px(u32::from(natural.height) as f32 * factor);
                let scroll = self.screen_scroll.clone();
                div()
                    .id("screen-viewer-video")
                    .debug_selector(|| "screen-viewer-video".into())
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .bg(col(palette.background))
                    .track_scroll(&scroll)
                    .overflow_scroll()
                    .child(
                        div().p_2().child(
                            img(frame.clone())
                                .w(width)
                                .h(height)
                                .object_fit(ObjectFit::Fill),
                        ),
                    )
                    .into_any_element()
            }
            (None, _) => div()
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
                .child(header)
                .child(toolbar)
                .child(fullscreen_target.child(viewer_video))
                .into_any_element(),
        )
    }
}
