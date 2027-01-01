use super::{screen_viewer::ScreenPickerTab, *};

use crate::screen_capture::{ScreenFps, ScreenResolution};

impl ShellState {
    pub(super) fn render_voice_bar(
        &self,
        palette: Palette,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let default_palette = self.default_palette();
        let call_palette = self
            .voice
            .active()
            .map(|call| {
                self.servers
                    .iter()
                    .find(|s| s.origin == call.origin)
                    .map(|s| resolve_palette_with_fallback(s.theme.as_ref(), default_palette))
                    .unwrap_or(default_palette)
            })
            .unwrap_or(palette);
        let bar_fill = if self.voice.active().is_some() {
            call_palette.call_fill()
        } else {
            call_palette.surface
        };
        let mut bar = div()
            .id("voice-bar")
            .debug_selector(|| "voice-bar".into())
            .flex()
            .flex_col()
            .gap_2()
            .px(px(if wide { 16.0 } else { 12.0 }))
            .py_2()
            .bg(col(bar_fill))
            .border_b_1()
            .border_color(col(call_palette.hairline()))
            .text_color(col(call_palette.text));
        if let Some(call) = self.voice.active() {
            let show_call_server = self.dm_view
                || self.show_join
                || self
                    .selected
                    .and_then(|index| self.servers.get(index))
                    .is_none_or(|s| s.origin != call.origin);
            let microphone = self.voice.microphone();
            let mic_state = if call.microphone_error.is_some() {
                "Mic unavailable".into()
            } else {
                match microphone {
                    Microphone::Muted => "Mic muted".into(),
                    Microphone::Open => "Mic open".into(),
                    Microphone::PushToTalkLive => "Push to talk live".into(),
                    Microphone::PushToTalkIdle => {
                        let key = self.audio_settings.push_to_talk_shortcut.label();
                        format!("Hold {key} to talk")
                    }
                }
            };
            let (input_in_use, output_in_use) = self
                .call_devices
                .as_ref()
                .map(|(input, output)| (input.as_str(), output.as_str()))
                .unwrap_or(("System default", "System default"));
            let (status_id, status, status_color) = if !call.connected {
                ("voice-status-joining", "Joining…", call_palette.muted())
            } else if call.deafened {
                (
                    "voice-status-connected-deafened",
                    "Deafened",
                    call_palette.danger(),
                )
            } else {
                (
                    "voice-status-connected",
                    "Connected",
                    call_palette.success(),
                )
            };
            let info = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(208.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("voice-channel-name")
                                .debug_selector(|| "voice-channel-name".into())
                                .tooltip(ui::tooltip(call.channel.name.clone(), call_palette))
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(call.channel.name.clone()),
                        )
                        .when(show_call_server, |row| {
                            row.child(
                                div()
                                    .id("voice-other-server")
                                    .debug_selector(|| "voice-other-server".into())
                                    .tooltip(ui::tooltip(
                                        format!("{} · {}", call.server_name, call.origin.as_str()),
                                        call_palette,
                                    ))
                                    .max_w(px(132.0))
                                    .flex_shrink_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(col(call_palette.muted()))
                                    .child(format!("on {}", call.server_name)),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .text_color(col(call_palette.muted()))
                        .child(
                            div()
                                .id(status_id)
                                .debug_selector(move || status_id.into())
                                .flex_shrink_0()
                                .text_color(col(status_color))
                                .child(status),
                        )
                        .child(div().min_w_0().truncate().child(format!("· {mic_state}")))
                        .when(call.e2ee.encrypted || call.e2ee.error.is_some(), |row| {
                            let text = call.e2ee.error.clone().unwrap_or_else(|| {
                                match &call.e2ee.verification {
                                    Some(code) => format!("End-to-end encrypted · verify {code}"),
                                    None => "End-to-end encrypted".to_owned(),
                                }
                            });
                            row.child(
                                div()
                                    .id("voice-e2ee-status")
                                    .debug_selector(|| "voice-e2ee-status".into())
                                    .min_w_0()
                                    .truncate()
                                    .text_color(col(if call.e2ee.encrypted {
                                        call_palette.success()
                                    } else {
                                        call_palette.danger()
                                    }))
                                    .child(format!("· {text}")),
                            )
                        }),
                );
            let mute_label = if microphone == Microphone::Muted {
                "Unmute microphone"
            } else {
                "Mute microphone"
            };
            let deafen_label = if call.deafened { "Undeafen" } else { "Deafen" };
            let muted_or_idle =
                matches!(microphone, Microphone::Muted | Microphone::PushToTalkIdle);
            let mute_icon = if muted_or_idle {
                include_bytes!("../../assets/mic-off.svg").as_slice()
            } else {
                include_bytes!("../../assets/mic.svg").as_slice()
            };
            let deafen_icon = if call.deafened {
                include_bytes!("../../assets/headphones-off.svg").as_slice()
            } else {
                include_bytes!("../../assets/headphones.svg").as_slice()
            };
            let mut mute_button = ui::icon_button_sized(
                call_palette,
                "voice-mute-btn",
                mute_icon,
                mute_label,
                ui::ButtonKind::Secondary,
                muted_or_idle,
                !call.connected,
                34.0,
            );
            if call.connected {
                mute_button = mute_button.on_click(cx.listener(|this, _ev, _w, cx| {
                    this.toggle_mute_voice(cx);
                }));
            }
            let mut deafen_button = ui::icon_button_sized(
                call_palette,
                "voice-deafen-btn",
                deafen_icon,
                deafen_label,
                ui::ButtonKind::Secondary,
                call.deafened,
                !call.connected,
                34.0,
            );
            if call.connected {
                deafen_button = deafen_button.on_click(cx.listener(|this, _ev, _w, cx| {
                    this.toggle_deafen_voice(cx);
                }));
            }
            let leave_button = ui::icon_button_sized(
                call_palette,
                "voice-leave-btn",
                include_bytes!("../../assets/phone-hangup.svg").as_slice(),
                "Leave voice",
                ui::ButtonKind::Danger,
                false,
                false,
                34.0,
            )
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.leave_voice(cx);
            }));
            let menu_button = |id, label, open, disabled| {
                ui::icon_button_sized(
                    call_palette,
                    id,
                    include_bytes!("../../assets/chevron-down.svg").as_slice(),
                    label,
                    ui::ButtonKind::Secondary,
                    open,
                    disabled,
                    34.0,
                )
                .w(px(26.0))
            };
            let input_button = menu_button(
                "voice-input-device-btn",
                format!("Choose microphone for next call. In use: {input_in_use}"),
                self.call_device_menu == Some(CallDeviceKind::Input),
                false,
            )
            .track_focus(&self.voice_input_device_focus)
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.device_lists = Some(audio::list_devices());
                this.call_device_menu = if this.call_device_menu == Some(CallDeviceKind::Input) {
                    None
                } else {
                    Some(CallDeviceKind::Input)
                };
                cx.notify();
            }));
            let output_button = menu_button(
                "voice-output-device-btn",
                format!("Choose speakers for next call. In use: {output_in_use}"),
                self.call_device_menu == Some(CallDeviceKind::Output),
                false,
            )
            .track_focus(&self.voice_output_device_focus)
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.device_lists = Some(audio::list_devices());
                this.call_device_menu = if this.call_device_menu == Some(CallDeviceKind::Output) {
                    None
                } else {
                    Some(CallDeviceKind::Output)
                };
                cx.notify();
            }));
            let call_id = call.id;
            let share_picker_open = self
                .screen_picker
                .as_ref()
                .is_some_and(|picker| picker.call_id == call.id);
            let own_share = call.owns_screen_share();
            let share_controls = call.screen.can_publish
                && !call.screen.starting
                && (own_share || call.screen.share.is_none());
            let share_stops = call.screen.sharing;
            let share_enabled = call.connected && (!own_share || share_stops);
            let share_options_enabled =
                call.connected && (call.screen.share.is_none() || (own_share && share_stops));
            let mut share_button = None;
            let mut share_options_button = None;
            if share_controls {
                let label = if share_stops {
                    "Stop sharing screen"
                } else if own_share {
                    "Stopping screen share…"
                } else {
                    "Share screen"
                };
                let mut button = ui::icon_button_sized(
                    call_palette,
                    "voice-share-screen-btn",
                    include_bytes!("../../assets/screen-share.svg").as_slice(),
                    label,
                    ui::ButtonKind::Secondary,
                    own_share || share_picker_open,
                    !share_enabled,
                    34.0,
                )
                .track_focus(&self.screen_share_focus);
                if share_enabled {
                    button = button
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if share_stops {
                                this.stop_sharing_screen(call_id, window, cx);
                            } else {
                                this.open_screen_picker(call_id, cx);
                            }
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if ui::activation_key(event) {
                                if share_stops {
                                    this.stop_sharing_screen(call_id, window, cx);
                                } else {
                                    this.open_screen_picker(call_id, cx);
                                }
                                cx.stop_propagation();
                            }
                        }));
                }
                share_button = Some(button);

                let options_label = if share_picker_open {
                    "Close screen picker"
                } else if share_stops {
                    "Change shared screen or window"
                } else {
                    "Choose screen or window to share"
                };
                let mut options = menu_button(
                    "voice-share-screen-menu-btn",
                    options_label.to_owned(),
                    share_picker_open,
                    !share_options_enabled,
                );
                if share_options_enabled {
                    options = options
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if share_picker_open {
                                this.close_screen_picker(window, cx);
                            } else {
                                this.open_screen_picker(call_id, cx);
                            }
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if ui::activation_key(event) {
                                if share_picker_open {
                                    this.close_screen_picker(window, cx);
                                } else {
                                    this.open_screen_picker(call_id, cx);
                                }
                                cx.stop_propagation();
                            }
                        }));
                }
                share_options_button = Some(options);
            }
            let camera_stops = call.camera.publishing || call.camera.starting;
            let camera_enabled = call.connected && !call.camera.starting;
            let mut camera_button = None;
            let mut camera_quality_button = None;
            if call.camera.can_publish && !camera_stops {
                let label = call.camera_quality.label().to_owned();
                let mut button = ui::button(
                    call_palette,
                    "voice-camera-quality-btn",
                    label,
                    ui::ButtonKind::Secondary,
                )
                .h(px(34.0))
                .px_2()
                .text_xs();
                if call.connected {
                    button = button.on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_camera_quality(call_id, cx);
                    }));
                }
                camera_quality_button = Some(button);
            }
            if call.camera.can_publish {
                let label = if camera_stops {
                    "Stop camera"
                } else {
                    "Start camera"
                };
                let mut button = ui::button(
                    call_palette,
                    "voice-camera-btn",
                    label.to_owned(),
                    ui::ButtonKind::Secondary,
                )
                .h(px(34.0))
                .px_2()
                .text_xs();
                if camera_enabled {
                    button = button.on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_camera(call_id, cx);
                    }));
                }
                camera_button = Some(button);
            }
            let mut actions = div()
                .flex()
                .flex_none()
                .flex_wrap()
                .justify_end()
                .max_w(gpui::relative(1.0))
                .gap_1()
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_0p5()
                        .child(mute_button)
                        .child(input_button),
                )
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_0p5()
                        .child(deafen_button)
                        .child(output_button),
                );
            if let Some(button) = share_button {
                let mut group = div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_0p5()
                    .child(button);
                if let Some(options) = share_options_button {
                    group = group.child(options);
                }
                actions = actions.child(group);
            }
            if let Some(button) = camera_button {
                actions = actions.child(button);
            }
            if let Some(button) = camera_quality_button {
                actions = actions.child(button);
            }
            actions = actions.child(leave_button);
            bar = bar.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(info)
                    .child(actions),
            );
            if call.screen.starting {
                bar = bar.child(
                    div()
                        .id("voice-screen-starting")
                        .debug_selector(|| "voice-screen-starting".into())
                        .text_sm()
                        .text_color(col(call_palette.muted()))
                        .child("Starting screen share…"),
                );
            }
            if own_share {
                bar = bar.child(
                    div().flex().items_center().gap_2().child(
                        div()
                            .id("voice-screen-sharing")
                            .debug_selector(|| "voice-screen-sharing".into())
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child(if call.screen.sharing {
                                "You are sharing your screen"
                            } else {
                                "Stopping screen share…"
                            }),
                    ),
                );
            } else if let Some(share) = &call.screen.share {
                let sharer = format!("{} is sharing their screen", share.display_name);
                let id = call.id;
                let click_share_id = share.id.clone();
                let key_share_id = share.id.clone();
                bar = bar.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id("voice-screen-sharer")
                                .debug_selector(|| "voice-screen-sharer".into())
                                .tooltip(ui::tooltip(sharer.clone(), call_palette))
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(sharer),
                        )
                        .when(call.connected && !call.screen.watching, |row| {
                            row.child(
                                ui::icon_button_sized(
                                    call_palette,
                                    "voice-watch-screen",
                                    include_bytes!("../../assets/eye.svg").as_slice(),
                                    "Watch screen",
                                    ui::ButtonKind::Primary,
                                    false,
                                    false,
                                    28.0,
                                )
                                .track_focus(&self.screen_watch_focus)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.watch_screen(id, &click_share_id, window, cx);
                                }))
                                .on_key_down(cx.listener(
                                    move |this, event: &KeyDownEvent, window, cx| {
                                        if ui::activation_key(event) {
                                            this.watch_screen(id, &key_share_id, window, cx);
                                            cx.stop_propagation();
                                        }
                                    },
                                )),
                            )
                        }),
                );
            }
            if call.camera.starting {
                bar = bar.child(
                    div()
                        .id("voice-camera-starting")
                        .debug_selector(|| "voice-camera-starting".into())
                        .text_sm()
                        .text_color(col(call_palette.muted()))
                        .child("Starting camera…"),
                );
            }
            if call.camera.publishing {
                bar = bar.child(
                    div()
                        .id("voice-camera-publishing")
                        .debug_selector(|| "voice-camera-publishing".into())
                        .text_sm()
                        .child("Your camera is on"),
                );
            }
            if let Some(error) = &call.camera.error {
                bar = bar.child(
                    div()
                        .id("voice-camera-error")
                        .debug_selector(|| "voice-camera-error".into())
                        .text_sm()
                        .text_color(col(call_palette.danger()))
                        .child(error.clone()),
                );
            }
            let own_member = call.member_id.map(|id| id.to_string());
            let cameras: Vec<voice_protocol::CameraInfo> = call
                .camera
                .cameras
                .iter()
                .filter(|camera| Some(camera.member_id.as_str()) != own_member.as_deref())
                .cloned()
                .collect();
            if !cameras.is_empty() {
                let mut row = div()
                    .id("voice-cameras")
                    .debug_selector(|| "voice-cameras".into())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2();
                let call_id = call.id;
                for camera in cameras {
                    let watching = call.camera.watching.as_deref() == Some(camera.id.as_str());
                    let label = if watching {
                        format!("Stop watching {}'s camera", camera.display_name)
                    } else {
                        format!("Watch {}'s camera", camera.display_name)
                    };
                    let camera_id = camera.id.clone();
                    let button = ui::button(
                        call_palette,
                        "voice-watch-camera",
                        label,
                        ui::ButtonKind::Secondary,
                    )
                    .h(px(28.0))
                    .px_2()
                    .text_xs()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let next = if watching {
                            None
                        } else {
                            Some(camera_id.clone())
                        };
                        this.watch_camera(call_id, next, cx);
                    }));
                    row = row.child(button);
                }
                bar = bar.child(row);
            }
            if let Some(picker) = self
                .screen_picker
                .as_ref()
                .filter(|picker| picker.call_id == call.id)
            {
                let native = self.native_screen_picker;
                let choose_visible = native && !picker.loading;
                let source_list_visible = !picker.loading
                    && picker.error.is_none()
                    && picker.sources.iter().any(|source| picker.tab.shows(source));
                let mut panel = div()
                    .id("screen-picker")
                    .debug_selector(|| "screen-picker".into())
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(col(call_palette.hairline()))
                    .bg(col(call_palette.window_fill()))
                    .p_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(col(call_palette.muted()))
                            .child("Share a screen or window"),
                    );
                let mut resolution_options = div().flex().flex_row().flex_wrap().gap_1();
                for resolution in ScreenResolution::ALL {
                    let next_quality = picker.quality.with_resolution(resolution);
                    resolution_options = resolution_options.child(screen_quality_button(
                        call_palette,
                        format!(
                            "screen-resolution-{}",
                            resolution.label().trim_end_matches('p')
                        ),
                        resolution.label(),
                        format!("Resolution {}", resolution.label()),
                        picker.quality.resolution == resolution,
                        move |this, cx| this.set_screen_quality(call_id, next_quality, cx),
                        cx,
                    ));
                }
                let mut fps_options = div().flex().flex_row().flex_wrap().gap_1();
                for fps in ScreenFps::ALL {
                    let next_quality = picker.quality.with_fps(fps);
                    fps_options = fps_options.child(screen_quality_button(
                        call_palette,
                        format!("screen-fps-{}", fps.fps()),
                        fps.label(),
                        format!("Frame rate {}", fps.label()),
                        picker.quality.fps == fps,
                        move |this, cx| this.set_screen_quality(call_id, next_quality, cx),
                        cx,
                    ));
                }
                panel = panel.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(72.0))
                                        .text_xs()
                                        .text_color(col(call_palette.muted()))
                                        .child("Resolution"),
                                )
                                .child(resolution_options),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .w(px(72.0))
                                        .text_xs()
                                        .text_color(col(call_palette.muted()))
                                        .child("Frame rate"),
                                )
                                .child(fps_options),
                        ),
                );
                if picker.loading {
                    panel = panel.child(
                        div()
                            .id("screen-picker-loading")
                            .debug_selector(|| "screen-picker-loading".into())
                            .text_sm()
                            .text_color(col(call_palette.muted()))
                            .child("Finding displays and windows…"),
                    );
                } else if let Some(error) = &picker.error {
                    panel = panel.child(
                        div()
                            .id("screen-picker-error")
                            .debug_selector(|| "screen-picker-error".into())
                            .text_sm()
                            .text_color(col(call_palette.warning()))
                            .child(error.clone()),
                    );
                } else if !native && picker.sources.is_empty() {
                    panel = panel.child(
                        div()
                            .id("screen-picker-empty")
                            .debug_selector(|| "screen-picker-empty".into())
                            .text_sm()
                            .text_color(col(call_palette.muted()))
                            .child("No shareable displays or windows found."),
                    );
                } else if !picker.sources.is_empty() {
                    let screen_count = picker
                        .sources
                        .iter()
                        .filter(|source| ScreenPickerTab::Screens.shows(source))
                        .count();
                    let window_count = picker
                        .sources
                        .iter()
                        .filter(|source| ScreenPickerTab::Windows.shows(source))
                        .count();
                    let mut tabs = div().flex().flex_row().gap_1().w_full().child(
                        super::settings::settings_option(
                            call_palette,
                            "screen-picker-tab-screens",
                            format!("Screens ({screen_count})"),
                            picker.tab == ScreenPickerTab::Screens,
                        )
                        .aria_label("Show screens")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_screen_picker_tab(call_id, ScreenPickerTab::Screens, cx);
                        })),
                    );
                    tabs = tabs.child(
                        super::settings::settings_option(
                            call_palette,
                            "screen-picker-tab-windows",
                            format!("Windows ({window_count})"),
                            picker.tab == ScreenPickerTab::Windows,
                        )
                        .aria_label("Show windows")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_screen_picker_tab(call_id, ScreenPickerTab::Windows, cx);
                        })),
                    );
                    let mut list = div()
                        .id("screen-source-list")
                        .debug_selector(|| "screen-source-list".into())
                        .flex()
                        .flex_col()
                        .gap_1()
                        .max_h(px(220.0))
                        .overflow_y_scroll()
                        .w_full();
                    let first_index = picker
                        .sources
                        .iter()
                        .enumerate()
                        .find(|(_, source)| picker.tab.shows(source))
                        .map(|(index, _)| index);
                    for (index, source) in picker.sources.iter().enumerate() {
                        if !picker.tab.shows(source) {
                            continue;
                        }
                        let quality = picker.quality;
                        let click_source = source.clone();
                        let key_source = source.clone();
                        let label = format!("{} — {}", source.title, source.subtitle);
                        let mut row = div()
                            .id(format!("screen-source-{index}"))
                            .debug_selector(move || format!("screen-source-{index}"))
                            .role(gpui::Role::Button)
                            .aria_label(label)
                            .focusable()
                            .tab_stop(true)
                            .focus_ring(call_palette)
                            .cursor_pointer()
                            .rounded(px(6.0))
                            .px_2()
                            .py_1p5()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .hover(|style| style.bg(col(call_palette.hover())))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_screen_source(
                                    call_id,
                                    click_source.clone(),
                                    quality,
                                    cx,
                                );
                            }))
                            .on_key_down(cx.listener(
                                move |this, event: &KeyDownEvent, _window, cx| {
                                    if ui::activation_key(event) {
                                        this.select_screen_source(
                                            call_id,
                                            key_source.clone(),
                                            quality,
                                            cx,
                                        );
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(source.title.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(col(call_palette.muted()))
                                    .child(source.subtitle.clone()),
                            );
                        if Some(index) == first_index && source_list_visible {
                            row = row.track_focus(&self.screen_picker_focus);
                        }
                        list = list.child(row);
                    }
                    if first_index.is_none() {
                        list = list.child(
                            div()
                                .id("screen-picker-tab-empty")
                                .debug_selector(|| "screen-picker-tab-empty".into())
                                .text_sm()
                                .text_color(col(call_palette.muted()))
                                .child(match picker.tab {
                                    ScreenPickerTab::Screens => "No shareable screens found.",
                                    ScreenPickerTab::Windows => "No shareable windows found.",
                                }),
                        );
                    }
                    panel = panel.child(tabs).child(list);
                }
                if choose_visible {
                    panel = panel.child(
                        ui::button(
                            call_palette,
                            "screen-picker-choose",
                            "Choose screen or window…",
                            ui::ButtonKind::Primary,
                        )
                        .h(px(28.0))
                        .text_xs()
                        .track_focus(&self.screen_picker_focus)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.choose_native_screen_source(call_id, cx);
                        }))
                        .on_key_down(cx.listener(
                            move |this, event: &KeyDownEvent, _window, cx| {
                                if ui::activation_key(event) {
                                    this.choose_native_screen_source(call_id, cx);
                                    cx.stop_propagation();
                                }
                            },
                        )),
                    );
                }
                panel = panel.child(
                    div().flex().justify_end().child(
                        ui::icon_button_sized(
                            call_palette,
                            "screen-picker-cancel",
                            include_bytes!("../../assets/x.svg").as_slice(),
                            "Cancel screen picker",
                            ui::ButtonKind::Secondary,
                            false,
                            false,
                            28.0,
                        )
                        .when(!source_list_visible && !choose_visible, |button| {
                            button.track_focus(&self.screen_picker_focus)
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_screen_picker(window, cx);
                        }))
                        .on_key_down(cx.listener(
                            |this, event: &KeyDownEvent, window, cx| {
                                if ui::activation_key(event) {
                                    this.close_screen_picker(window, cx);
                                    cx.stop_propagation();
                                }
                            },
                        )),
                    ),
                );
                bar = bar.child(panel);
            }
            if let Some(error) = &call.microphone_error {
                bar = bar.child(
                    div()
                        .id("voice-microphone-error")
                        .debug_selector(|| "voice-microphone-error".into())
                        .text_xs()
                        .text_color(col(call_palette.warning()))
                        .child(format!(
                            "{error} You can still listen. Mute and unmute to retry."
                        )),
                );
            }
            if let Some(error) = &call.screen.error {
                bar = bar.child(
                    div()
                        .id("voice-screen-error")
                        .debug_selector(|| "voice-screen-error".into())
                        .text_xs()
                        .text_color(col(call_palette.warning()))
                        .child(error.clone()),
                );
            }
            if let Some(warning) = &self.device_rejoin_warning {
                bar = bar.child(
                    div()
                        .id("device-rejoin-warning")
                        .debug_selector(|| "device-rejoin-warning".into())
                        .w_full()
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(col(mix(call_palette.surface, call_palette.warning(), 0.45)))
                        .bg(col(mix(call_palette.surface, call_palette.warning(), 0.12)))
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(col(call_palette.warning()))
                        .child(warning.clone()),
                );
            }
            if let Some(kind) = self.call_device_menu {
                let lists = self.device_lists.clone().unwrap_or(DeviceLists {
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                    default_input: None,
                    default_output: None,
                });
                let (is_input, current, names, current_in_use) = match kind {
                    CallDeviceKind::Input => (
                        true,
                        &self.audio_settings.input,
                        &lists.inputs,
                        input_in_use,
                    ),
                    CallDeviceKind::Output => (
                        false,
                        &self.audio_settings.output,
                        &lists.outputs,
                        output_in_use,
                    ),
                };
                let picker_label = if is_input {
                    format!(
                        "Apply microphone changes on the next call. This call keeps {current_in_use}."
                    )
                } else {
                    format!(
                        "Apply speaker changes on the next call. This call keeps {current_in_use}."
                    )
                };
                bar = bar.child(
                    div()
                        .id("call-device-picker")
                        .debug_selector(|| "call-device-picker".into())
                        .flex()
                        .flex_col()
                        .gap_1()
                        .w_full()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(col(call_palette.hairline()))
                        .bg(col(call_palette.window_fill()))
                        .p_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(col(call_palette.muted()))
                                .child(picker_label),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap_1()
                                .w_full()
                                .children(device_rows(
                                    "call-device",
                                    true,
                                    is_input,
                                    current,
                                    names,
                                    call_palette,
                                    cx,
                                )),
                        ),
                );
            }
            if self.audio_save_failed {
                bar = bar.child(
                    div()
                        .id("call-device-error")
                        .debug_selector(|| "call-device-error".into())
                        .text_xs()
                        .text_color(col(call_palette.danger()))
                        .child("Could not save audio settings on this device."),
                );
            }
        } else if let Some(notice) = self.voice.notice() {
            let origin = notice.origin.clone();
            let channel_name = notice.channel.name.clone();
            let end = &notice.end;
            match end {
                voice::End::Unavailable(message) | voice::End::Server(message) => {
                    let title = if matches!(end, voice::End::Unavailable(_)) {
                        "Voice unavailable"
                    } else {
                        "Voice session ended"
                    };
                    bar = bar.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .flex_wrap()
                            .w_full()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(div().text_xs().text_color(col(call_palette.muted())).child(
                                format!(
                                    "{} · {} · Rejoin starts muted",
                                    origin.as_str().trim_end_matches('/'),
                                    channel_name
                                ),
                            ))
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(col(mix(
                                        call_palette.surface,
                                        call_palette.danger(),
                                        0.45,
                                    )))
                                    .text_xs()
                                    .text_color(col(call_palette.danger()))
                                    .child(message.clone()),
                            )
                            .child(
                                ui::focusable_button(
                                    call_palette,
                                    "voice-rejoin-btn",
                                    "Rejoin muted",
                                    ui::ButtonKind::Secondary,
                                )
                                .aria_label(format!("Rejoin {channel_name} muted"))
                                .on_click(cx.listener(
                                    |this, _ev, _w, cx| {
                                        this.rejoin_voice(cx);
                                    },
                                )),
                            ),
                    );
                }
                voice::End::MembershipUnknown | voice::End::MembershipLost => {
                    bar = bar
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("Voice membership unavailable"),
                        )
                        .child(div().text_xs().text_color(col(call_palette.muted())).child(
                            format!(
                                "{} · {} · Sign in again to reconnect voice",
                                origin.as_str().trim_end_matches('/'),
                                channel_name
                            ),
                        ));
                }
                _ => {
                    bar = bar.child(
                        div()
                            .text_xs()
                            .text_color(col(call_palette.muted()))
                            .child("Not in a voice channel"),
                    );
                }
            }
        } else {
            bar = bar.child(
                div()
                    .text_xs()
                    .text_color(col(call_palette.muted()))
                    .child("Not in a voice channel"),
            );
        }
        bar
    }
}

fn screen_quality_button(
    palette: Palette,
    id: String,
    label: &'static str,
    aria_label: String,
    selected: bool,
    activate: impl Fn(&mut ShellState, &mut Context<ShellState>) + Clone + 'static,
    cx: &mut Context<ShellState>,
) -> gpui::Stateful<Div> {
    let debug_id = id.clone();
    let click_activate = activate.clone();
    let key_activate = activate;
    div()
        .id(id)
        .debug_selector(move || debug_id.clone().into())
        .role(gpui::Role::Button)
        .aria_label(aria_label)
        .aria_selected(selected)
        .focusable()
        .tab_stop(true)
        .focus_ring(palette)
        .cursor_pointer()
        .h(px(24.0))
        .px_2()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .border_1()
        .border_color(col(if selected {
            palette.accent
        } else {
            palette.hairline()
        }))
        .bg(col(if selected {
            palette.accent
        } else {
            palette.surface
        }))
        .text_color(col(if selected {
            palette.accent_ink()
        } else {
            palette.text
        }))
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .hover(move |style| {
            if selected {
                style.opacity(0.9)
            } else {
                style.bg(col(palette.hover()))
            }
        })
        .child(label)
        .on_click(cx.listener(move |this, _, _, cx| click_activate(this, cx)))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
            if ui::activation_key(event) {
                key_activate(this, cx);
                cx.stop_propagation();
            }
        }))
}
