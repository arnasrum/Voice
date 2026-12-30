mod account;
mod server;

use super::*;

fn settings_description(palette: Palette, text: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_sm()
        .text_color(col(palette.secondary_text()))
        .child(text.into())
}

fn settings_label(text: impl Into<gpui::SharedString>) -> Div {
    div()
        .text_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(text.into())
}

fn settings_section(palette: Palette, title: &'static str, description: &str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_3()
        .w_full()
        .min_w_0()
        .rounded(px(10.0))
        .border_1()
        .border_color(col(palette.hairline()))
        .bg(col(palette.window_fill()))
        .p_4()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(settings_label(title))
                .when(!description.is_empty(), |header| {
                    header.child(settings_description(palette, description.to_owned()))
                }),
        )
}

fn settings_field(title: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .child(settings_label(title))
        .child(control)
}

fn settings_actions() -> Div {
    div().flex().flex_row().flex_wrap().items_center().gap_2()
}

fn settings_row(palette: Palette) -> Div {
    settings_actions()
        .justify_between()
        .min_w_0()
        .border_t_1()
        .border_color(col(palette.hairline()))
        .pt_3()
}

pub(super) fn settings_toggle(
    palette: Palette,
    id: &'static str,
    title: &'static str,
    description: &'static str,
    enabled: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(gpui::Role::CheckBox)
        .aria_label(title)
        .aria_toggled(if enabled {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .w_full()
        .rounded(px(8.0))
        .border_1()
        .border_color(col(palette.hairline()))
        .px_3()
        .py_2()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .hover(move |style| style.bg(col(palette.hover())))
        .focus_visible(move |style| style.border_color(col(palette.accent_text())))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .flex_1()
                .min_w_0()
                .child(settings_label(title))
                .child(settings_description(palette, description)),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .when(enabled, |switch| switch.justify_end())
                .w(px(34.0))
                .h(px(20.0))
                .px(px(3.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(col(if enabled {
                    palette.accent
                } else {
                    palette.outline()
                }))
                .bg(col(if enabled {
                    palette.accent
                } else {
                    palette.input_bg()
                }))
                .child(div().size(px(12.0)).rounded(px(6.0)).bg(col(if enabled {
                    palette.accent_ink()
                } else {
                    palette.secondary_text()
                }))),
        )
}

pub(super) fn settings_option(
    palette: Palette,
    id: impl Into<String>,
    title: impl Into<String>,
    active: bool,
) -> gpui::Stateful<Div> {
    ui::focusable_button(palette, id, title, ui::ButtonKind::Secondary)
        .aria_selected(active)
        .h(px(28.0))
        .px_2()
        .rounded(px(6.0))
        .font_weight(gpui::FontWeight::MEDIUM)
        .when(active, |option| {
            option
                .border_color(col(palette.accent))
                .bg(col(palette.selection_fill()))
        })
        .when(!active, |option| {
            option
                .border_color(gpui::transparent_black())
                .bg(col(palette.input_bg()))
                .text_color(col(palette.secondary_text()))
        })
}

impl ShellState {
    pub(super) fn server_address_section(
        &self,
        palette: Palette,
        origin: Origin,
        cx: &mut Context<Self>,
    ) -> Div {
        let busy = self.server_address_busy.as_ref() == Some(&origin);
        let any_busy = self.server_address_busy.is_some();
        let error = self
            .server_address_error
            .as_ref()
            .filter(|(error_origin, _)| error_origin == &origin)
            .map(|(_, error)| error.clone());
        let submit_origin = origin.clone();
        let mut section = settings_section(
            palette,
            "Server address",
            "This device connects to this URL. Changing it signs this server out so you can sign in again at the new address.",
        )
        .child(settings_field(
            "Server URL",
            self.server_address_input.clone(),
        ))
        .child(
            settings_actions().child(
                ui::focusable_button(
                    palette,
                    "server-address-save",
                    if busy {
                        "Saving address…"
                    } else {
                        "Save address"
                    },
                    ui::ButtonKind::Primary,
                )
                .when(any_busy, |this| ui::disabled(this, palette))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    this.submit_server_address(submit_origin.clone(), cx);
                })),
            ),
        );
        if busy {
            section = section.child(
                div()
                    .id("server-address-busy")
                    .debug_selector(|| "server-address-busy".into())
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Changing server address…"),
            );
        } else if any_busy {
            section = section.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Another server address change is in progress."),
            );
        }
        if let Some(error) = error {
            section = section.child(
                div()
                    .id("server-address-error")
                    .debug_selector(|| "server-address-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error),
            );
        }
        section
    }

    pub(super) fn render_settings_dialog(
        &mut self,
        palette: Palette,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.show_settings {
            return None;
        }
        self.account_ensure(cx);
        let selected_is_admin = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| server.membership.as_ref())
            .is_some_and(|membership| membership.is_admin);
        let mut section = self.settings_section;
        if section == SettingsSection::Server && !selected_is_admin {
            section = SettingsSection::Account;
        }
        let server_mode = section == SettingsSection::Server;
        let server_name = self
            .selected
            .and_then(|index| self.servers.get(index))
            .map(server_display_label)
            .unwrap_or_else(|| "Server".to_owned());
        let server_address = self
            .selected
            .and_then(|index| self.servers.get(index))
            .map(|server| (server.origin.clone(), server.address().to_owned()));
        if let Some((origin, _)) = &server_address {
            self.sync_server_address_form(origin, cx);
        }
        let nav_button =
            |label: &'static str, target: SettingsSection, cx: &mut Context<ShellState>| {
                let active = section == target;
                div()
                    .id(format!("settings-tab-{label}"))
                    .debug_selector(move || format!("settings-tab-{label}"))
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .aria_selected(active)
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .rounded(px(6.0))
                    .border_1()
                    .px_2()
                    .py_1()
                    .text_sm()
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .when(active, |this| {
                        this.bg(col(palette.selection_fill()))
                            .border_color(col(palette.hairline()))
                            .text_color(col(palette.text))
                    })
                    .when(!active, |this| {
                        this.border_color(gpui::transparent_black())
                            .text_color(col(palette.secondary_text()))
                    })
                    .hover(|style| style.bg(col(palette.hover())).text_color(col(palette.text)))
                    .focus_ring(palette)
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        if this.settings_section != target {
                            if this.settings_section == SettingsSection::Audio {
                                this.stop_device_tests();
                            }
                            this.capture_voice_shortcut = None;
                            this.shortcut_error = None;
                            this.settings_section = target;
                            this.settings_scroll
                                .set_offset(gpui::point(px(0.0), px(0.0)));
                            this.sign_out_confirm = None;
                            this.sign_out_error = None;
                            this.leave_confirm = None;
                            this.leave_error = None;
                            this.admin_remove_confirm = None;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .flex_none()
                            .w(px(2.0))
                            .h(px(14.0))
                            .rounded(px(1.0))
                            .when(active, |marker| marker.bg(col(palette.accent))),
                    )
                    .child(label)
            };
        let mut nav = div().flex().gap_1().px_3().py_2();
        nav = if compact {
            nav.flex_row()
                .flex_wrap()
                .items_center()
                .w_full()
                .border_b_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
        } else {
            nav.flex_col()
                .flex_none()
                .w(px(158.0))
                .py_4()
                .border_r_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
                .child(
                    div()
                        .px_2()
                        .pb_1()
                        .text_xs()
                        .text_color(col(palette.secondary_text()))
                        .child("Application"),
                )
        };
        nav = nav
            .child(nav_button("Account", SettingsSection::Account, cx))
            .child(nav_button("Audio", SettingsSection::Audio, cx))
            .child(nav_button(
                "Notifications",
                SettingsSection::Notifications,
                cx,
            ))
            .child(nav_button("Shortcuts", SettingsSection::Shortcuts, cx));

        let mut content = div()
            .id("settings-content")
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .min_w_0()
            .max_w(px(620.0));
        content = match section {
            SettingsSection::Account => content
                .child(self.account_panel(palette, cx))
                .child(self.update_panel(palette, cx)),
            SettingsSection::Audio => content.child(self.audio_panel(palette, cx)),
            SettingsSection::Notifications => content.child(self.notifications_panel(palette, cx)),
            SettingsSection::Shortcuts => content.child(self.shortcuts_panel(palette)),
            SettingsSection::Server => content.child(self.server_panel(palette, cx)),
        };
        let scroll = div()
            .id("settings-scroll")
            .debug_selector(|| "settings-scroll".into())
            .flex()
            .flex_col()
            .items_center()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .track_scroll(&self.settings_scroll)
            .overflow_y_scroll()
            .px(if compact { px(12.0) } else { px(24.0) })
            .py_4()
            .child(content);
        let body = if server_mode {
            div().flex().flex_col().flex_1().min_h_0().child(scroll)
        } else if compact {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(nav)
                .child(scroll)
        } else {
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_h_0()
                .child(nav)
                .child(scroll)
        };
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(col(palette.hairline()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(if server_mode {
                                "Server settings"
                            } else {
                                "Settings"
                            }),
                    )
                    .when(server_mode, |header| {
                        let subtitle = server_address
                            .map(|(_, address)| format!("{server_name} · {address}"))
                            .unwrap_or(server_name);
                        header.child(settings_description(palette, subtitle))
                    }),
            )
            .child(
                ui::focusable_button(
                    palette,
                    "settings-close",
                    "Close",
                    ui::ButtonKind::Secondary,
                )
                .flex_none()
                .on_click(cx.listener(|this, _ev, window, cx| {
                    this.close_settings(window, cx);
                })),
            );
        let card = div()
            .id("settings-dialog")
            .debug_selector(|| "settings-dialog".into())
            .role(gpui::Role::Dialog)
            .aria_label(if server_mode {
                "Server settings"
            } else {
                "Settings"
            })
            .track_focus(&self.settings_focus)
            .tab_group()
            .tab_stop(true)
            .flex()
            .flex_col()
            .w(gpui::relative(0.94))
            .max_w(px(920.0))
            .h(gpui::relative(0.92))
            .max_h(px(720.0))
            .min_h(px(0.0))
            .rounded(px(14.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.surface))
            .text_color(col(palette.text))
            .shadow_lg()
            .overflow_hidden()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if this.capture_voice_shortcut.is_some() {
                        this.capture_voice_shortcut = None;
                        this.shortcut_error = None;
                        cx.notify();
                    } else {
                        this.close_settings(window, cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .child(body);
        let backdrop = div()
            .id("settings-backdrop")
            .debug_selector(|| "settings-backdrop".into())
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(rgb(0x000000).opacity(0.55))
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, window, cx| {
                    this.close_settings(window, cx);
                }),
            )
            .child(card);
        Some(deferred(backdrop).with_priority(24).into_any_element())
    }

    fn audio_panel(&mut self, palette: Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let in_call = self.voice.target().is_some();
        let mut content = div()
            .id("settings-audio")
            .debug_selector(|| "settings-audio".into())
            .flex()
            .flex_col()
            .gap_4()
            .w_full();
        if self.audio_load_failed {
            content = content.child(
                div()
                    .id("audio-load-error")
                    .debug_selector(|| "audio-load-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child("Saved audio settings could not be read; defaults are in use."),
            );
        }
        if self.audio_save_failed {
            content = content.child(
                div()
                    .id("audio-save-error")
                    .debug_selector(|| "audio-save-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child("Could not save audio settings on this device."),
            );
        }
        let lists = self.device_lists.clone().unwrap_or(DeviceLists {
            inputs: Vec::new(),
            outputs: Vec::new(),
            default_input: None,
            default_output: None,
        });
        let device_options = |rows: Vec<gpui::AnyElement>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .rounded(px(6.0))
                .bg(col(palette.input_bg()))
                .p_1()
                .text_sm()
                .children(rows)
        };
        let mut devices = settings_section(
            palette,
            "Audio devices",
            "Device selections apply on the next call. Settings are saved on this device.",
        )
        .child(settings_field(
            "Microphone",
            device_options(device_rows(
                "device",
                false,
                true,
                &self.audio_settings.input,
                &lists.inputs,
                palette,
                cx,
            )),
        ))
        .child(settings_field(
            "Playback device",
            device_options(device_rows(
                "device",
                false,
                false,
                &self.audio_settings.output,
                &lists.outputs,
                palette,
                cx,
            )),
        ));
        if let Some(warning) = &self.device_rejoin_warning {
            devices = devices.child(
                div()
                    .id("audio-rejoin-warning")
                    .debug_selector(|| "audio-rejoin-warning".into())
                    .w_full()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(col(mix(palette.surface, palette.warning(), 0.45)))
                    .bg(col(mix(palette.surface, palette.warning(), 0.12)))
                    .px_3()
                    .py_2()
                    .text_sm()
                    .text_color(col(palette.warning()))
                    .child(warning.clone()),
            );
        }

        content = content
            .child(devices)
            .child(
                settings_section(palette, "Voice processing", "")
                    .child(
                        settings_toggle(
                            palette,
                            "noise-toggle",
                            "Noise suppression",
                            "Reduce background noise in outgoing microphone audio. Applies immediately.",
                            self.audio_settings.noise_suppression,
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.audio_settings.noise_suppression =
                                !this.audio_settings.noise_suppression;
                            this.apply_audio_settings(cx);
                        })),
                    )
                    .child(
                        settings_toggle(
                            palette,
                            "agc-toggle",
                            "Automatic gain control",
                            "Keep quiet voices audible and prevent loud input clipping. Applies immediately.",
                            self.audio_settings.agc,
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.audio_settings.agc = !this.audio_settings.agc;
                            this.apply_audio_settings(cx);
                        })),
                    )
                    .child(
                        settings_row(palette)
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .flex_auto()
                                    .child(settings_label("Suppression model"))
                                    .child(settings_description(
                                        palette,
                                        "Standard is light on CPU. Enhanced removes clicks and background noise more thoroughly.",
                                    )),
                            )
                            .child(
                                settings_actions()
                                    .gap_1()
                                    .child(
                                        settings_option(
                                            palette,
                                            "noise-model-standard",
                                            "Standard",
                                            self.audio_settings.noise_suppression_model
                                                == NoiseSuppressionModel::Standard,
                                        )
                                        .aria_label("Standard noise suppression")
                                        .on_click(cx.listener(|this, _ev, _w, cx| {
                                            this.audio_settings.noise_suppression_model =
                                                NoiseSuppressionModel::Standard;
                                            this.apply_audio_settings(cx);
                                        })),
                                    )
                                    .child(
                                        settings_option(
                                            palette,
                                            "noise-model-enhanced",
                                            "Enhanced",
                                            self.audio_settings.noise_suppression_model
                                                == NoiseSuppressionModel::Enhanced,
                                        )
                                        .aria_label("Enhanced noise suppression")
                                        .on_click(cx.listener(|this, _ev, _w, cx| {
                                            this.audio_settings.noise_suppression_model =
                                                NoiseSuppressionModel::Enhanced;
                                            this.apply_audio_settings(cx);
                                        })),
                                    ),
                            ),
                    )
                    .child(
                        settings_toggle(
                            palette,
                            "ptt-toggle",
                            "Push to talk",
                            "Off by default. Hold the shortcut to transmit when not muted.",
                            self.audio_settings.push_to_talk,
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.audio_settings.push_to_talk = !this.audio_settings.push_to_talk;
                            this.capture_voice_shortcut = None;
                            this.shortcut_error = None;
                            this.apply_push_to_talk_settings(cx);
                        })),
                    ),
            );
        let mut shortcuts_card = settings_section(
            palette,
            "Voice shortcuts",
            "Shortcuts are ignored while typing or while a modal is open.",
        )
        .id("voice-shortcuts")
        .debug_selector(|| "voice-shortcuts".into());
        for (action, title, capture_id, reset_id) in [
            (
                VoiceShortcutAction::ToggleMute,
                "Toggle mute",
                "mute-shortcut-capture",
                "mute-shortcut-reset",
            ),
            (
                VoiceShortcutAction::ToggleDeafen,
                "Toggle deafen",
                "deafen-shortcut-capture",
                "deafen-shortcut-reset",
            ),
            (
                VoiceShortcutAction::PushToTalk,
                "Push-to-talk",
                "ptt-key-capture",
                "ptt-shortcut-reset",
            ),
        ] {
            let shortcut = self.shortcut_for(action).clone();
            let capturing = self.capture_voice_shortcut == Some(action);
            let row = settings_row(palette).child(settings_label(title)).child(
                settings_actions()
                    .child(
                        ui::button(
                            palette,
                            capture_id,
                            if capturing {
                                "Press shortcut… (Esc)".to_owned()
                            } else {
                                format!("Set ({})", shortcut.label())
                            },
                            ui::ButtonKind::Secondary,
                        )
                        .aria_label(format!("{title} shortcut: {}", shortcut.label()))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.capture_voice_shortcut = Some(action);
                            this.shortcut_error = None;
                            cx.notify();
                        })),
                    )
                    .child(
                        ui::button(palette, reset_id, "Reset", ui::ButtonKind::Secondary).on_click(
                            cx.listener(move |this, _ev, _w, cx| {
                                let default = ShellState::default_voice_shortcut(action);
                                this.set_voice_shortcut(action, default);
                                if this.capture_voice_shortcut == Some(action) {
                                    this.capture_voice_shortcut = None;
                                }
                                this.shortcut_error = None;
                                this.apply_voice_shortcut(action, cx);
                            }),
                        ),
                    ),
            );
            shortcuts_card = shortcuts_card.child(row);
        }
        if let Some(error) = &self.shortcut_error {
            shortcuts_card = shortcuts_card.child(
                div()
                    .id("shortcut-error")
                    .debug_selector(|| "shortcut-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        content = content.child(shortcuts_card);

        let mut tests = settings_section(
            palette,
            "Device tests",
            "Test your microphone and speakers locally. Test audio is never transmitted.",
        );
        if in_call {
            tests = tests.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Available outside a call."),
            );
        }
        let mic_on = self.mic_test.is_some();
        tests = tests.child(
            ui::focusable_button(
                palette,
                "mic-test-toggle",
                if mic_on {
                    "Stop microphone test"
                } else {
                    "Test microphone"
                },
                ui::ButtonKind::Secondary,
            )
            .self_start()
            .when(in_call, |this| ui::disabled(this, palette))
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.toggle_mic_test(cx);
            })),
        );
        if self.mic_level_rx.is_some() {
            let level = self.mic_level.clamp(0.0, 1.0);
            tests = tests.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(6.0))
                            .bg(col(palette.input_bg()))
                            .rounded(px(3.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(level))
                                    .bg(col(palette.accent)),
                            ),
                    )
                    .child(div().text_sm().child(format!("{:.0}%", level * 100.0))),
            );
        }
        if let Some(error) = &self.mic_error {
            tests = tests.child(
                div()
                    .id("mic-test-error")
                    .debug_selector(|| "mic-test-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if !in_call {
            if let Some(test_state) = self.mic_test.as_ref().map(|t| t.sample_state()) {
                let recording = test_state == SampleState::Recording;
                let playing = self.test_playback.is_some();
                tests = tests.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Compare the same 3-second sample. It stays on this device and is discarded when the test closes."),
                );
                tests = tests.child(
                    ui::focusable_button(
                        palette,
                        "record-sample-btn",
                        "Record sample",
                        ui::ButtonKind::Secondary,
                    )
                    .self_start()
                    .when(playing || recording, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        if this.test_playback.is_none()
                            && this
                                .mic_test
                                .as_ref()
                                .is_some_and(|t| t.sample_state() != SampleState::Recording)
                        {
                            if let Some(test) = &this.mic_test {
                                test.record();
                            }
                            cx.notify();
                        }
                    })),
                );
                if recording {
                    tests = tests.child(div().child("Recording…"));
                } else if test_state == SampleState::Ready {
                    tests = tests.child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "play-raw-btn",
                                    "Play without suppression",
                                    ui::ButtonKind::Secondary,
                                )
                                .when(playing, |this| ui::disabled(this, palette))
                                .on_click(cx.listener(
                                    |this, _ev, _w, cx| {
                                        if this.test_playback.is_some() {
                                            return;
                                        }
                                        this.playback_error = None;
                                        let result = this.mic_test.as_ref().map(|test| {
                                            test.play_sample(&this.audio_settings.output, None)
                                        });
                                        match result {
                                            Some(Ok(handle)) => this.test_playback = Some(handle),
                                            Some(Err(error)) => this.playback_error = Some(error),
                                            None => {}
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "play-suppressed-btn",
                                    "Play with suppression",
                                    ui::ButtonKind::Secondary,
                                )
                                .when(playing, |this| ui::disabled(this, palette))
                                .on_click(cx.listener(
                                    |this, _ev, _w, cx| {
                                        if this.test_playback.is_some() {
                                            return;
                                        }
                                        this.playback_error = None;
                                        let model = this.audio_settings.noise_suppression_model;
                                        let result = this.mic_test.as_ref().map(|test| {
                                            test.play_sample(
                                                &this.audio_settings.output,
                                                Some(model),
                                            )
                                        });
                                        match result {
                                            Some(Ok(handle)) => this.test_playback = Some(handle),
                                            Some(Err(error)) => this.playback_error = Some(error),
                                            None => {}
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
                }
            }
            let playing = self.test_playback.is_some();
            let recording = self
                .mic_test
                .as_ref()
                .is_some_and(|t| t.sample_state() == SampleState::Recording);
            tests = tests.child(
                ui::focusable_button(
                    palette,
                    "test-speakers-btn",
                    "Test speakers",
                    ui::ButtonKind::Secondary,
                )
                .self_start()
                .when(playing || recording, |this| ui::disabled(this, palette))
                .on_click(cx.listener(|this, _ev, _w, cx| {
                    let recording = this
                        .mic_test
                        .as_ref()
                        .is_some_and(|t| t.sample_state() == SampleState::Recording);
                    if this.test_playback.is_none() && !recording {
                        this.playback_error = None;
                        match audio::play_tone(&this.audio_settings.output) {
                            Ok(handle) => this.test_playback = Some(handle),
                            Err(error) => this.playback_error = Some(error),
                        }
                        cx.notify();
                    }
                })),
            );
            if playing {
                tests = tests.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().child("Playing local audio…"))
                        .child(
                            ui::focusable_button(
                                palette,
                                "stop-playback-btn",
                                "Stop playback",
                                ui::ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(
                                |this, _ev, _w, cx| {
                                    this.test_playback = None;
                                    cx.notify();
                                },
                            )),
                        ),
                );
            }
            if let Some(error) = &self.playback_error {
                tests = tests.child(
                    div()
                        .id("playback-error")
                        .debug_selector(|| "playback-error".into())
                        .text_sm()
                        .text_color(col(palette.danger()))
                        .child(error.clone()),
                );
            }
        }
        content = content.child(tests);

        if in_call {
            let mut active = settings_section(palette, "In use now", "");
            if let Some((input, output)) = &self.call_devices {
                active = active
                    .child(settings_description(
                        palette,
                        format!("Microphone: {input}"),
                    ))
                    .child(settings_description(palette, format!("Playback: {output}")));
            }
            content = content.child(active);
        }
        content.into_any_element()
    }

    fn notifications_panel(
        &mut self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let permission = self.notifications.permission();
        let permission_text = match permission {
            NotificationPermission::NotDetermined => "Not requested",
            NotificationPermission::Authorized => "Allowed",
            NotificationPermission::Provisional => "Provisional",
            NotificationPermission::Denied => "Denied — enable notifications in System Settings",
            NotificationPermission::Unavailable => "Unavailable on this system",
        };
        let mut panel = div()
            .id("settings-notifications")
            .debug_selector(|| "settings-notifications".into())
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .child(
                settings_section(palette, "Desktop notifications", "").child(
                    settings_row(palette)
                        .child(settings_description(palette, permission_text).flex_auto())
                        .when(
                            !permission.can_deliver()
                                && permission != NotificationPermission::Unavailable,
                            |row| {
                                row.child(
                                    ui::focusable_button(
                                        palette,
                                        "notifications-request-permission",
                                        "Request permission",
                                        ui::ButtonKind::Secondary,
                                    )
                                    .on_click(cx.listener(
                                        |this, _event, _window, cx| {
                                            this.request_notification_permission(cx);
                                        },
                                    )),
                                )
                            },
                        ),
                ),
            );
        if let Some(error) = &self.notification_save_error {
            panel = panel.child(
                div()
                    .text_xs()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        let mut levels = settings_section(
            palette,
            "Server defaults",
            "Choose which conversations can send desktop notifications by default.",
        );
        for (index, server) in self.servers.iter().enumerate() {
            let origin = &server.origin;
            let name = server_display_label(server);
            let current = self.notifications.preferences().server_level(origin);
            let mut buttons = settings_actions().gap_1();
            for level in [
                NotificationLevel::All,
                NotificationLevel::MentionsAndDms,
                NotificationLevel::Muted,
            ] {
                let origin = origin.clone();
                let active = current == level;
                let level_slug = match level {
                    NotificationLevel::All => "all",
                    NotificationLevel::MentionsAndDms => "mentions-dms",
                    NotificationLevel::Muted => "muted",
                };
                buttons = buttons.child(
                    settings_option(
                        palette,
                        format!("notifications-server-{index}-{level_slug}"),
                        level.label(),
                        active,
                    )
                    .aria_label(format!("{} server notifications: {}", name, level.label()))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.set_server_notification_level(origin.clone(), level, cx);
                    })),
                );
            }
            levels = levels.child(
                settings_row(palette)
                    .child(settings_label(name).flex_auto())
                    .child(buttons),
            );
        }
        if self.servers.is_empty() {
            levels = levels.child(settings_description(palette, "No servers joined yet."));
        }
        panel = panel.child(levels);
        if let Some(index) = self.selected
            && let Some(server) = self.servers.get(index)
        {
            let origin = server.origin.clone();
            let server_name = server_display_label(server);
            let mut overrides = settings_section(
                palette,
                "Channel and DM overrides",
                &format!("{server_name} · Default follows the server’s notification level."),
            );
            for channel in server
                .channels
                .iter()
                .filter(|channel| channel.kind == ChannelKind::Text)
            {
                let target = NotificationTarget::Channel(channel.id.clone());
                let current = self
                    .notifications
                    .preferences()
                    .conversation_override(&origin, &target);
                let mut buttons = settings_actions().gap_1();
                for (slug, label, value) in [
                    ("default", "Default".to_owned(), None),
                    (
                        "all",
                        NotificationLevel::All.label().to_owned(),
                        Some(NotificationLevel::All),
                    ),
                    (
                        "mentions-dms",
                        NotificationLevel::MentionsAndDms.label().to_owned(),
                        Some(NotificationLevel::MentionsAndDms),
                    ),
                    (
                        "muted",
                        NotificationLevel::Muted.label().to_owned(),
                        Some(NotificationLevel::Muted),
                    ),
                ] {
                    let origin = origin.clone();
                    let target = target.clone();
                    let active = current == value;
                    let accessible = format!("# {} notifications: {}", channel.name, label);
                    buttons = buttons.child(
                        settings_option(
                            palette,
                            format!("notifications-channel-{}-{slug}", channel.id),
                            label,
                            active,
                        )
                        .aria_label(accessible)
                        .on_click(cx.listener(
                            move |this, _event, _window, cx| {
                                this.set_conversation_notification_level(
                                    origin.clone(),
                                    target.clone(),
                                    value,
                                    cx,
                                );
                            },
                        )),
                    );
                }
                overrides = overrides.child(
                    settings_row(palette)
                        .child(settings_label(format!("# {}", channel.name)).flex_auto())
                        .child(buttons),
                );
            }
            for conversation in &server.chat.direct.conversations {
                let target = NotificationTarget::Direct(conversation.id.clone());
                let current = self
                    .notifications
                    .preferences()
                    .conversation_override(&origin, &target);
                let mut buttons = settings_actions().gap_1();
                for (slug, label, value) in [
                    ("default", "Default".to_owned(), None),
                    (
                        "all",
                        NotificationLevel::All.label().to_owned(),
                        Some(NotificationLevel::All),
                    ),
                    (
                        "mentions-dms",
                        NotificationLevel::MentionsAndDms.label().to_owned(),
                        Some(NotificationLevel::MentionsAndDms),
                    ),
                    (
                        "muted",
                        NotificationLevel::Muted.label().to_owned(),
                        Some(NotificationLevel::Muted),
                    ),
                ] {
                    let origin = origin.clone();
                    let target = target.clone();
                    let active = current == value;
                    let accessible = format!(
                        "{} direct message notifications: {}",
                        conversation.member.display_name, label
                    );
                    buttons = buttons.child(
                        settings_option(
                            palette,
                            format!("notifications-dm-{}-{slug}", conversation.id),
                            label,
                            active,
                        )
                        .aria_label(accessible)
                        .on_click(cx.listener(
                            move |this, _event, _window, cx| {
                                this.set_conversation_notification_level(
                                    origin.clone(),
                                    target.clone(),
                                    value,
                                    cx,
                                );
                            },
                        )),
                    );
                }
                overrides = overrides.child(
                    settings_row(palette)
                        .child(settings_label(conversation.member.display_name.clone()).flex_auto())
                        .child(buttons),
                );
            }
            panel = panel.child(overrides);
        }
        panel.into_any_element()
    }

    fn shortcuts_panel(&self, palette: Palette) -> gpui::AnyElement {
        let primary = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        let shortcuts = [
            (format!("{primary}+K"), "Open quick switcher"),
            (format!("{primary}+,"), "Open settings"),
            (
                self.audio_settings.toggle_mute_shortcut.label(),
                "Toggle mute voice",
            ),
            (
                self.audio_settings.toggle_deafen_shortcut.label(),
                "Toggle deafen voice",
            ),
            (
                self.audio_settings.push_to_talk_shortcut.label(),
                "Push-to-talk (hold)",
            ),
            ("Alt+Shift+Down".to_owned(), "Next unread conversation"),
            ("Alt+Shift+Up".to_owned(), "Previous unread conversation"),
            (
                "Enter".to_owned(),
                "Send message / open selected switcher result",
            ),
            ("Shift+Enter".to_owned(), "Insert a new line"),
            ("Up / Down".to_owned(), "Move picker or switcher selection"),
            (
                "Right click".to_owned(),
                "Open channel or direct message actions",
            ),
            (
                "Alt+Shift+M".to_owned(),
                "Mark the current channel or direct message read/unread",
            ),
            ("Esc".to_owned(), "Close the topmost menu or overlay"),
        ];
        let mut panel = settings_section(
            palette,
            "Keyboard shortcuts",
            "Navigation shortcuts do not fire while you are typing in a field.",
        )
        .id("settings-shortcuts")
        .debug_selector(|| "settings-shortcuts".into());
        for (keys, action) in shortcuts {
            panel = panel.child(
                settings_row(palette)
                    .id(format!("shortcut-row-{}", action.replace(' ', "-")))
                    .aria_label(format!("{keys}: {action}"))
                    .child(settings_label(action).flex_auto())
                    .child(
                        div()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(col(palette.hairline()))
                            .bg(col(palette.input_bg()))
                            .px_2()
                            .py_1()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(keys),
                    ),
            );
        }
        panel.into_any_element()
    }
}
