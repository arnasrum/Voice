mod account;
mod server;

use super::*;

impl ShellState {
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
                    .rounded(px(8.0))
                    .border_1()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .when(active, |this| {
                        this.bg(col(palette.selection_fill()))
                            .border_color(col(palette.accent))
                            .text_color(col(palette.text))
                    })
                    .when(!active, |this| {
                        this.border_color(col(palette.hairline()))
                            .text_color(col(palette.secondary_text()))
                            .hover(|style| {
                                style
                                    .bg(col(palette.hover()))
                                    .border_color(col(palette.outline()))
                                    .text_color(col(palette.text))
                            })
                    })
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
                            this.admin_remove_confirm = None;
                            cx.notify();
                        }
                    }))
                    .child(label)
            };
        let mut nav = div().flex().gap_1().p_3();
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
                .w(px(188.0))
                .border_r_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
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
            .max_w(px(640.0));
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
            .track_scroll(&self.settings_scroll)
            .overflow_y_scroll()
            .p_5()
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
            .px_5()
            .py_4()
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
                    .child(div().text_xs().text_color(col(palette.muted())).child(
                        if server_mode {
                            format!("Only applies to {server_name}")
                        } else {
                            match section {
                                SettingsSection::Account => "Account and memberships".to_owned(),
                                SettingsSection::Audio => {
                                    "Devices, noise suppression, and tests".to_owned()
                                }
                                SettingsSection::Notifications => {
                                    "Desktop notifications".to_owned()
                                }
                                SettingsSection::Shortcuts => {
                                    "Quick switcher and keyboard shortcuts".to_owned()
                                }
                                SettingsSection::Server => unreachable!(),
                            }
                        },
                    )),
            )
            .child(
                ui::focusable_button(
                    palette,
                    "settings-close",
                    "Close",
                    ui::ButtonKind::Secondary,
                )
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
        let label = |text: &'static str| ui::section_label(palette.muted(), text).px_0().pt_0();
        let mut content = div()
            .id("settings-audio")
            .debug_selector(|| "settings-audio".into())
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Audio settings"),
            )
            .child(div().text_sm().text_color(col(palette.muted())).child(
                "Device selections apply on the next call. Settings are saved on this device.",
            ));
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
        let devices = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Devices"))
            .child(div().text_sm().child("Microphone"))
            .children(device_rows(
                "device",
                false,
                true,
                &self.audio_settings.input,
                &lists.inputs,
                palette,
                cx,
            ))
            .child(div().text_sm().child("Playback device"))
            .children(device_rows(
                "device",
                false,
                false,
                &self.audio_settings.output,
                &lists.outputs,
                palette,
                cx,
            ));
        content = content.child(devices);
        if let Some(warning) = &self.device_rejoin_warning {
            content = content.child(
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

        let noise_on = self.audio_settings.noise_suppression;
        let noise = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(
                div()
                    .id("noise-toggle")
                    .debug_selector(|| "noise-toggle".into())
                    .role(gpui::Role::CheckBox)
                    .aria_label("Noise suppression")
                    .aria_toggled(if noise_on {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .w_full()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.input_bg()))
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .hover(|style| style.bg(col(palette.hover())))
                    .focus(|style| {
                        style
                            .border_color(col(palette.accent))
                            .bg(col(palette.hover()))
                    })
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Noise suppression"),
                    )
                    .child(
                        div()
                            .size(px(18.0))
                            .rounded_md()
                            .border_1()
                            .border_color(col(if noise_on {
                                palette.accent
                            } else {
                                palette.outline()
                            }))
                            .bg(col(if noise_on {
                                palette.accent
                            } else {
                                palette.input_bg()
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(col(if noise_on {
                                palette.accent_ink()
                            } else {
                                palette.text
                            }))
                            .when(noise_on, |this| this.child("✓")),
                    )
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.audio_settings.noise_suppression =
                            !this.audio_settings.noise_suppression;
                        this.apply_audio_settings(cx);
                    })),
            )
            .child(div().text_sm().text_color(col(palette.muted())).child(
                "Reduce steady background noise in outgoing microphone audio. Applies immediately.",
            ));
        content = content.child(noise);

        let ptt_on = self.audio_settings.push_to_talk;
        let ptt = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(
                div()
                    .id("ptt-toggle")
                    .debug_selector(|| "ptt-toggle".into())
                    .role(gpui::Role::CheckBox)
                    .aria_label("Push to talk")
                    .aria_toggled(if ptt_on {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .w_full()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.input_bg()))
                    .px_3()
                    .py_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .hover(|style| style.bg(col(palette.hover())))
                    .focus(|style| {
                        style
                            .border_color(col(palette.accent))
                            .bg(col(palette.hover()))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child("Push to talk"),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(col(palette.muted()))
                                    .child("Hold the shortcut to transmit when not muted"),
                            ),
                    )
                    .child(
                        div()
                            .size(px(18.0))
                            .rounded_md()
                            .border_1()
                            .border_color(col(if ptt_on {
                                palette.accent
                            } else {
                                palette.outline()
                            }))
                            .bg(col(if ptt_on {
                                palette.accent
                            } else {
                                palette.input_bg()
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(col(if ptt_on {
                                palette.accent_ink()
                            } else {
                                palette.text
                            }))
                            .when(ptt_on, |this| this.child("✓")),
                    )
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.audio_settings.push_to_talk = !this.audio_settings.push_to_talk;
                        this.capture_voice_shortcut = None;
                        this.shortcut_error = None;
                        this.apply_push_to_talk_settings(cx);
                    })),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child(
                        "Off by default. Local microphone and speaker tests stay local and are never transmitted.",
                    ),
            );
        content = content.child(ptt);
        let mut shortcuts_card = div()
            .id("voice-shortcuts")
            .debug_selector(|| "voice-shortcuts".into())
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Voice shortcuts"))
            .child(div().text_sm().text_color(col(palette.muted())).child(
                "Application-wide shortcuts. Shortcuts are ignored while typing or while a modal is open.",
            ));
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
            let row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .text_color(col(palette.text))
                        .child(title),
                )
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

        let mut tests = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Device tests"));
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
                            .relative()
                            .w(px(240.0))
                            .h(px(18.0))
                            .border_1()
                            .border_color(col(palette.outline()))
                            .rounded_md()
                            .overflow_hidden()
                            .child(
                                div()
                                    .absolute()
                                    .h_full()
                                    .w(px(240.0 * level))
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
                                            test.play_sample(&this.audio_settings.output, false)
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
                                        let result = this.mic_test.as_ref().map(|test| {
                                            test.play_sample(&this.audio_settings.output, true)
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
            let mut active = div()
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .rounded(px(12.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
                .p_4()
                .child(label("In use now"));
            if let Some((input, output)) = &self.call_devices {
                active = active
                    .child(format!("Microphone: {input}"))
                    .child(format!("Playback: {output}"));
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
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Notifications"),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.window_fill()))
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(col(palette.secondary_text()))
                            .child(format!("Desktop notifications: {permission_text}")),
                    )
                    .child(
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
        panel = panel.child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child("Server levels"),
        );
        let servers: Vec<(usize, Origin, String, NotificationLevel)> = self
            .servers
            .iter()
            .enumerate()
            .map(|(index, server)| {
                let origin = server.origin.clone();
                let level = self.notifications.preferences().server_level(&origin);
                (index, origin, server_display_label(server), level)
            })
            .collect();
        for (index, origin, name, current) in servers {
            let row = div()
                .flex()
                .flex_col()
                .gap_2()
                .rounded(px(10.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
                .p_3()
                .child(
                    div()
                        .text_sm()
                        .text_color(col(palette.text))
                        .child(name.clone()),
                );
            let mut buttons = div().flex().flex_row().flex_wrap().gap_2();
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
                    ui::focusable_button(
                        palette,
                        format!("notifications-server-{index}-{level_slug}"),
                        level.label(),
                        if active {
                            ui::ButtonKind::Primary
                        } else {
                            ui::ButtonKind::Secondary
                        },
                    )
                    .aria_label(format!("{} server notifications: {}", name, level.label()))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.set_server_notification_level(origin.clone(), level, cx);
                    })),
                );
            }
            panel = panel.child(row.child(buttons));
        }
        if let Some(index) = self.selected
            && let Some(server) = self.servers.get(index)
        {
            let origin = server.origin.clone();
            let server_name = server_display_label(server);
            let mut overrides = div().flex().flex_col().gap_2().child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(format!("Channel and DM overrides · {server_name}")),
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
                let mut buttons = div().flex().flex_row().flex_wrap().gap_1();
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
                        ui::focusable_button(
                            palette,
                            format!("notifications-channel-{}-{slug}", channel.id),
                            label,
                            if active {
                                ui::ButtonKind::Primary
                            } else {
                                ui::ButtonKind::Secondary
                            },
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
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(col(palette.hairline()))
                        .p_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(col(palette.secondary_text()))
                                .child(format!("# {}", channel.name)),
                        )
                        .child(buttons),
                );
            }
            for conversation in &server.chat.direct.conversations {
                let target = NotificationTarget::Direct(conversation.id.clone());
                let current = self
                    .notifications
                    .preferences()
                    .conversation_override(&origin, &target);
                let mut buttons = div().flex().flex_row().flex_wrap().gap_1();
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
                        ui::focusable_button(
                            palette,
                            format!("notifications-dm-{}-{slug}", conversation.id),
                            label,
                            if active {
                                ui::ButtonKind::Primary
                            } else {
                                ui::ButtonKind::Secondary
                            },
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
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(col(palette.hairline()))
                        .p_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(col(palette.secondary_text()))
                                .child(conversation.member.display_name.clone()),
                        )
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
        let mut panel = div()
            .id("settings-shortcuts")
            .debug_selector(|| "settings-shortcuts".into())
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Keyboard shortcuts"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Global shortcuts work from anywhere; navigation shortcuts do not fire while you are typing in a field."),
            );
        for (keys, action) in shortcuts {
            panel = panel.child(
                div()
                    .id(format!("shortcut-row-{}", action.replace(' ', "-")))
                    .aria_label(format!("{keys}: {action}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.window_fill()))
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .min_w(px(138.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(col(palette.outline()))
                            .bg(col(palette.input_bg()))
                            .px_2()
                            .py_1()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(col(palette.text))
                            .child(keys),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(col(palette.secondary_text()))
                            .child(action),
                    ),
            );
        }
        panel.into_any_element()
    }
}
