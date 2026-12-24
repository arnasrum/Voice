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
            .px_4()
            .py_2()
            .bg(col(bar_fill))
            .border_t_1()
            .border_color(col(call_palette.hairline()))
            .text_color(col(call_palette.text));
        if let Some(call) = self.voice.active() {
            let other_server = self
                .selected
                .and_then(|index| self.servers.get(index))
                .is_some_and(|s| s.origin != call.origin);
            let address = call.origin.as_str().trim_end_matches('/');
            let microphone = self.voice.microphone();
            let mic_state = match microphone {
                Microphone::Muted => "Microphone muted".to_owned(),
                Microphone::Open => "Microphone unmuted".to_owned(),
                Microphone::PushToTalkLive => "Microphone live (push to talk)".to_owned(),
                Microphone::PushToTalkIdle => {
                    let key = self.audio_settings.push_to_talk_shortcut.label();
                    format!("Microphone idle (hold {key})")
                }
            };
            let speaker_state = if call.deafened {
                "Deafened — incoming audio off"
            } else {
                "Listening"
            };
            let state_line = format!("{address} · {mic_state} · {speaker_state}");
            let in_use = self
                .call_devices
                .clone()
                .unwrap_or_else(|| ("System default".into(), "System default".into()));
            let device_line = format!("In use: {} → {}", in_use.0, in_use.1);
            let status_id = if !call.connected {
                "voice-status-joining"
            } else if call.deafened {
                "voice-status-connected-deafened"
            } else {
                "voice-status-connected"
            };
            let mut info = div()
                .flex()
                .flex_col()
                .gap_1()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .id(status_id)
                                .debug_selector(move || status_id.into())
                                .text_xs()
                                .font_weight(gpui::FontWeight::BOLD)
                                .text_color(col(if call.deafened {
                                    call_palette.danger()
                                } else {
                                    call_palette.success()
                                }))
                                .child(if !call.connected {
                                    "JOINING VOICE…"
                                } else if call.deafened {
                                    "VOICE CONNECTED · DEAFENED"
                                } else {
                                    "VOICE CONNECTED"
                                }),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(format!("{} / {}", call.server_name, call.channel.name)),
                        ),
                )
                .child(div().text_xs().text_color(col(call_palette.muted())).child(
                    if other_server {
                        format!("{state_line} · Other server")
                    } else {
                        state_line
                    },
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(col(call_palette.muted()))
                        .child(device_line),
                );
            if !wide {
                info = info.flex_shrink_0();
            }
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
            let row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(info)
                .child(mute_button)
                .child(deafen_button)
                .child(leave_button);
            bar = bar.child(row);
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
            let input_open = self.call_device_menu == Some(CallDeviceKind::Input);
            let output_open = self.call_device_menu == Some(CallDeviceKind::Output);
            bar = bar.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_wrap()
                    .gap_2()
                    .w_full()
                    .child(
                        div()
                            .text_xs()
                            .text_color(col(call_palette.muted()))
                            .child("Next-call devices:"),
                    )
                    .child(
                        ui::icon_button_sized(
                            call_palette,
                            "voice-input-device-btn",
                            include_bytes!("../../assets/mic.svg").as_slice(),
                            format!("Choose microphone for next call. In use: {}", in_use.0),
                            ui::ButtonKind::Secondary,
                            input_open,
                            false,
                            34.0,
                        )
                        .track_focus(&self.voice_input_device_focus)
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.device_lists = Some(audio::list_devices());
                            this.call_device_menu =
                                if this.call_device_menu == Some(CallDeviceKind::Input) {
                                    None
                                } else {
                                    Some(CallDeviceKind::Input)
                                };
                            cx.notify();
                        })),
                    )
                    .child(
                        ui::icon_button_sized(
                            call_palette,
                            "voice-output-device-btn",
                            include_bytes!("../../assets/volume-2.svg").as_slice(),
                            format!("Choose speakers for next call. In use: {}", in_use.1),
                            ui::ButtonKind::Secondary,
                            output_open,
                            false,
                            34.0,
                        )
                        .track_focus(&self.voice_output_device_focus)
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.device_lists = Some(audio::list_devices());
                            this.call_device_menu =
                                if this.call_device_menu == Some(CallDeviceKind::Output) {
                                    None
                                } else {
                                    Some(CallDeviceKind::Output)
                                };
                            cx.notify();
                        })),
                    ),
            );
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
                        in_use.0.clone(),
                    ),
                    CallDeviceKind::Output => (
                        false,
                        &self.audio_settings.output,
                        &lists.outputs,
                        in_use.1.clone(),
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
