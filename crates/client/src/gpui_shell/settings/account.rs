use super::*;

impl ShellState {
    pub(super) fn account_panel(
        &mut self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        self.account_ensure(cx);
        let appearance_locked = self.appearance_busy.is_some() || self.appearance_picking.is_some();
        let selected_index = self.selected;
        let selected_signed_out = self
            .selected
            .and_then(|index| self.servers.get(index))
            .is_some_and(|server| server.signed_out);
        let label = |text: &'static str| ui::section_label(palette.muted(), text).px_0().pt_0();
        let mut panel = div()
            .id("settings-account")
            .debug_selector(|| "settings-account".into())
            .flex()
            .flex_col()
            .gap_4()
            .w_full();

        let remember = self.remember_me;
        let mut preferences = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(label("Preferences"))
            .child(
                div()
                    .id("remember-me")
                    .debug_selector(|| "remember-me".into())
                    .role(gpui::Role::CheckBox)
                    .aria_label("Remember me on this device")
                    .aria_toggled(if remember {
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
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.remember_me = !this.remember_me;
                        if !this.remember_me {
                            this.plaintext_credentials.clear();
                        }
                        let remember = this.remember_me;
                        let _ = this.commands.send(Command::SetRememberMe(remember));
                        cx.notify();
                    }))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Remember me on this device"),
                    )
                    .child(
                        div()
                            .size(px(18.0))
                            .rounded_md()
                            .border_1()
                            .border_color(col(if remember {
                                palette.accent
                            } else {
                                palette.outline()
                            }))
                            .bg(col(if remember {
                                palette.accent
                            } else {
                                palette.input_bg()
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(col(if remember {
                                palette.accent_ink()
                            } else {
                                palette.text
                            }))
                            .when(remember, |this| this.child("✓")),
                    ),
            );
        if self.remember_me {
            for origin in &self.plaintext_credentials {
                preferences = preferences.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.danger()))
                        .child(format!(
                            "Secure storage is unavailable on this system; the credential for {} is stored in plain text in this profile.",
                            origin.as_str()
                        )),
                );
            }
        }
        panel = panel.child(preferences);

        let rows: Vec<(String, String, bool, Option<String>, Option<&'static str>)> = self
            .servers
            .iter()
            .enumerate()
            .map(|(index, server)| {
                (
                    server
                        .name
                        .clone()
                        .unwrap_or_else(|| server.address().to_owned()),
                    server.address().to_owned(),
                    self.selected == Some(index),
                    server
                        .membership
                        .as_ref()
                        .map(|membership| membership.display_name.clone()),
                    server.status(),
                )
            })
            .collect();
        let mut servers_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(label("Servers"));
        if rows.is_empty() {
            servers_section = servers_section.child(
                div()
                    .text_color(col(palette.muted()))
                    .child("No servers joined yet. Use + to join a server."),
            );
        }
        for (name, address, current, display_name, status) in rows {
            let mut entry = div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .rounded(px(10.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
                .p_3()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().font_weight(gpui::FontWeight::BOLD).child(name))
                        .when(current, |this| {
                            this.child(
                                div()
                                    .text_sm()
                                    .text_color(col(palette.muted()))
                                    .child("(current)"),
                            )
                        }),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(address),
                );
            if let Some(display_name) = display_name {
                entry = entry.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(format!("Display name: {display_name}")),
                );
            }
            if let Some(status) = status {
                entry = entry.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(status),
                );
            }
            servers_section = servers_section.child(entry);
        }
        panel = panel.child(servers_section);

        if selected_signed_out && let Some(index) = selected_index {
            panel = panel
                .child(label("Membership"))
                .child(
                    div()
                        .text_sm()
                        .text_color(col(palette.secondary_text()))
                        .child("This server is signed out on this device."),
                )
                .child(
                    ui::focusable_button(
                        palette,
                        "settings-sign-in",
                        "Sign in",
                        ui::ButtonKind::Primary,
                    )
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.signin_for(index, cx);
                    })),
                );
        }

        let selected_info = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| {
                server.membership.as_ref().map(|membership| {
                    let avatar_image = membership
                        .avatar
                        .as_deref()
                        .and_then(|url| self.thumbnails.get(url))
                        .cloned();
                    (
                        server.origin.clone(),
                        membership.id.clone(),
                        membership.username.clone(),
                        membership.display_name.clone(),
                        membership.avatar.is_some(),
                        avatar_image,
                    )
                })
            });
        if let Some((origin, member_id, username, display_name, has_avatar, avatar_image)) =
            selected_info
        {
            let mut membership = div()
                .flex()
                .flex_col()
                .gap_3()
                .w_full()
                .rounded(px(12.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
                .p_4();
            let upload_origin = origin.clone();
            let mut avatar_buttons = div().flex().flex_col().gap_1().child(
                ui::focusable_button(
                    palette,
                    "avatar-upload",
                    "Upload thumbnail",
                    ui::ButtonKind::Secondary,
                )
                .when(appearance_locked, |this| ui::disabled(this, palette))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    this.pick_appearance_file(upload_origin.clone(), AppearanceKind::Avatar, cx);
                })),
            );
            if has_avatar {
                let remove_origin = origin.clone();
                avatar_buttons = avatar_buttons.child(
                    ui::focusable_button(
                        palette,
                        "avatar-remove",
                        "Remove thumbnail",
                        ui::ButtonKind::Secondary,
                    )
                    .when(appearance_locked, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.send_appearance(
                            remove_origin.clone(),
                            AppearanceAction::RemoveAvatar,
                            cx,
                        );
                    })),
                );
            }
            membership = membership.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(avatar_element(
                        avatar_image.as_ref(),
                        &member_id,
                        &display_name,
                        48.0,
                        false,
                    ))
                    .child(avatar_buttons),
            );
            if let Some((error_origin, kind, error)) = &self.appearance_error
                && error_origin == &origin
                && *kind == AppearanceKind::Avatar
            {
                membership = membership.child(
                    div()
                        .id("avatar-error")
                        .debug_selector(|| "avatar-error".into())
                        .text_sm()
                        .text_color(col(palette.danger()))
                        .child(error.clone()),
                );
            }
            if let Some((notice_origin, kind, notice)) = &self.appearance_notice
                && notice_origin == &origin
                && *kind == AppearanceKind::Avatar
            {
                membership = membership.child(
                    div()
                        .id("avatar-notice")
                        .debug_selector(|| "avatar-notice".into())
                        .text_sm()
                        .text_color(col(palette.success()))
                        .child(notice.clone()),
                );
            }
            membership = membership.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(col(palette.secondary_text()))
                            .child("Display name"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.display_name_input.clone()),
                            )
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "display-name-save",
                                    "Save",
                                    ui::ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(
                                    |this, _ev, _w, cx| {
                                        this.submit_display_name(cx);
                                    },
                                )),
                            ),
                    ),
            );
            if let Some(error) = &self.display_name_error {
                membership = membership.child(
                    div()
                        .id("display-name-error")
                        .debug_selector(|| "display-name-error".into())
                        .text_sm()
                        .text_color(col(palette.danger()))
                        .child(error.clone()),
                );
            }
            match username {
                Some(username) => {
                    membership = membership.child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child(format!("Username: @{username}")),
                    );
                }
                None => {
                    membership = membership
                        .child(div().text_sm().text_color(col(palette.muted())).child(
                            "Add a username and password so you can sign in on another device.",
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .w_full()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(col(palette.secondary_text()))
                                        .child("Username"),
                                )
                                .child(self.upgrade_username.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .w_full()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(col(palette.secondary_text()))
                                        .child("Password"),
                                )
                                .child(self.upgrade_password.clone()),
                        );
                    if let Some(error) = &self.upgrade_error {
                        membership = membership.child(
                            div()
                                .id("upgrade-error")
                                .debug_selector(|| "upgrade-error".into())
                                .text_sm()
                                .text_color(col(palette.danger()))
                                .child(error.clone()),
                        );
                    }
                    membership = membership.child(
                        ui::focusable_button(
                            palette,
                            "upgrade-submit",
                            "Add username and password",
                            ui::ButtonKind::Primary,
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.submit_upgrade(cx);
                        })),
                    );
                }
            }
            if let Some((error_origin, error)) = &self.sign_out_error
                && error_origin == &origin
            {
                membership = membership.child(
                    div()
                        .id("sign-out-error")
                        .debug_selector(|| "sign-out-error".into())
                        .text_sm()
                        .text_color(col(palette.danger()))
                        .child(error.clone()),
                );
            }
            if self.sign_out_pending.as_ref() == Some(&origin) {
                membership = membership.child(
                    div()
                        .id("sign-out-pending")
                        .debug_selector(|| "sign-out-pending".into())
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Signing out…"),
                );
            } else if self.sign_out_confirm.as_ref() == Some(&origin) {
                let confirm_origin = origin.clone();
                membership = membership
                    .child(
                        div()
                            .text_sm()
                            .text_color(col(palette.secondary_text()))
                            .child("Sign out of this server on this device?"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "sign-out-confirm",
                                    "Confirm sign out",
                                    ui::ButtonKind::Danger,
                                )
                                .on_click(cx.listener(
                                    move |this, _ev, _w, cx| {
                                        this.submit_sign_out(confirm_origin.clone(), cx);
                                    },
                                )),
                            )
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "sign-out-cancel",
                                    "Cancel",
                                    ui::ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(
                                    |this, _ev, _w, cx| {
                                        this.sign_out_confirm = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
            } else {
                let confirm_origin = origin.clone();
                membership = membership.child(
                    ui::focusable_button(
                        palette,
                        "sign-out",
                        "Sign out",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.sign_out_confirm = Some(confirm_origin.clone());
                        this.sign_out_error = None;
                        cx.notify();
                    })),
                );
            }
            panel = panel.child(label("Membership")).child(membership);
        }
        let client_version = update::current_version();
        let selected_version = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| self.server_versions.get(&server.origin))
            .cloned();
        let mut about = div()
            .id("settings-about")
            .debug_selector(|| "settings-about".into())
            .flex()
            .flex_col()
            .gap_1()
            .w_full()
            .rounded(px(10.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_3();
        about = about.child(
            div()
                .id("settings-client-version")
                .debug_selector(|| "settings-client-version".into())
                .text_sm()
                .child(format!("Voice client {client_version}")),
        );
        if let Some(build) = voice_protocol::build_id() {
            about = about.child(
                div()
                    .id("settings-client-build")
                    .debug_selector(|| "settings-client-build".into())
                    .text_xs()
                    .text_color(col(palette.muted()))
                    .child(format!("Build {build}")),
            );
        }
        let server_version = match selected_version {
            Some(version) => format!(
                "Selected server: Voice {} (protocol {})",
                version.server_version, version.protocol_version
            ),
            None => "Selected server: version unavailable.".to_owned(),
        };
        about = about.child(
            div()
                .id("settings-server-version")
                .debug_selector(|| "settings-server-version".into())
                .text_sm()
                .text_color(col(palette.muted()))
                .child(server_version),
        );
        panel = panel.child(label("About")).child(about);
        panel.into_any_element()
    }

    pub(super) fn update_panel(
        &mut self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let version = update::current_version();
        let in_call = self.voice.target().is_some();
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .pt_3()
            .border_t_1()
            .border_color(col(palette.outline()))
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Application updates"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child(format!("Voice {version}")),
            );
        let check_button = |label: &'static str, cx: &mut Context<ShellState>| {
            ui::button(palette, "update-check", label, ui::ButtonKind::Secondary).on_click(
                cx.listener(|this, _ev, _w, cx| {
                    this.start_update_check(cx);
                }),
            )
        };
        match &self.update_status {
            UpdateUi::Disabled => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Automatic updates are not configured for this build."),
                );
            }
            UpdateUi::Idle => {
                if self.update_config.is_some() {
                    panel = panel.child(check_button("Check for updates", cx));
                }
            }
            UpdateUi::UpToDate => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(format!("Voice {version} is up to date.")),
                );
                if self.update_config.is_some() {
                    panel = panel.child(check_button("Check for updates", cx));
                }
            }
            UpdateUi::Checking => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Checking for updates…"),
                );
            }
            UpdateUi::Downloading(available) => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(format!("Downloading Voice {}…", available.version)),
                );
            }
            UpdateUi::Ready { update, staged } => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .child(format!("Voice {} is ready to install.", update.version)),
                );
                if !update.notes.trim().is_empty() {
                    let notes: String = update.notes.trim().chars().take(400).collect();
                    panel = panel.child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child(notes),
                    );
                }
                if in_call {
                    panel = panel.child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child("Leave your voice call before restarting."),
                    );
                }
                let update = update.clone();
                let staged = staged.clone();
                panel = panel.child(
                    ui::button(
                        palette,
                        "update-restart",
                        "Restart to update",
                        ui::ButtonKind::Primary,
                    )
                    .when(in_call, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.apply_update_and_restart(update.clone(), staged.clone(), cx);
                    })),
                );
            }
            UpdateUi::Restarting => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Restarting Voice…"),
                );
            }
            UpdateUi::Failed(error) => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col((219, 105, 105)))
                        .child(error.clone()),
                );
                if self.update_config.is_some() {
                    panel = panel.child(check_button("Try again", cx));
                }
            }
        }
        panel.into_any_element()
    }
}
