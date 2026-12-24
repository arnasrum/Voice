use super::*;

impl ShellState {
    pub(super) fn render_voice_bar(
        &self,
        palette: Palette,
        wide: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let call_palette = self
            .voice
            .active()
            .map(|call| {
                self.servers
                    .iter()
                    .find(|s| s.origin == call.origin)
                    .map(|s| resolve_palette(s.theme.as_ref()))
                    .unwrap_or(Palette::DEFAULT)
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
            .border_t_1()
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
            let mic_state = match microphone {
                Microphone::Muted => "Mic muted".into(),
                Microphone::Open => "Mic open".into(),
                Microphone::PushToTalkLive => "Push to talk live".into(),
                Microphone::PushToTalkIdle => {
                    let key = self.audio_settings.push_to_talk_shortcut.label();
                    format!("Hold {key} to talk")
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
                        .child(div().min_w_0().truncate().child(format!("· {mic_state}"))),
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
            let device_button = |id, icon, label, open| {
                ui::icon_button_sized(
                    call_palette,
                    id,
                    icon,
                    label,
                    ui::ButtonKind::Secondary,
                    open,
                    false,
                    34.0,
                )
                .w(px(42.0))
                .gap_1()
                .when(!open, |button| {
                    button.border_color(col(call_palette.hairline()))
                })
                .child(
                    div()
                        .text_xs()
                        .text_color(col(call_palette.muted()))
                        .child("▾"),
                )
            };
            let input_button = device_button(
                "voice-input-device-btn",
                include_bytes!("../../assets/mic.svg").as_slice(),
                format!("Choose microphone for next call. In use: {input_in_use}"),
                self.call_device_menu == Some(CallDeviceKind::Input),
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
            let output_button = device_button(
                "voice-output-device-btn",
                include_bytes!("../../assets/volume-2.svg").as_slice(),
                format!("Choose speakers for next call. In use: {output_in_use}"),
                self.call_device_menu == Some(CallDeviceKind::Output),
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
            bar = bar.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(info)
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .flex_wrap()
                            .max_w(gpui::relative(1.0))
                            .gap_1()
                            .child(mute_button)
                            .child(deafen_button)
                            .child(leave_button)
                            .child(input_button)
                            .child(output_button),
                    ),
            );
            if let Some(share) = &call.screen.share {
                let sharer = format!("{} is sharing their screen", share.display_name);
                let id = call.id;
                let share_id = share.id.clone();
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
                                ui::button(
                                    call_palette,
                                    "voice-watch-screen",
                                    "Watch",
                                    ui::ButtonKind::Primary,
                                )
                                .flex_none()
                                .track_focus(&self.screen_watch_focus)
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.watch_screen(id, &share_id, window, cx);
                                    },
                                )),
                            )
                        }),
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
