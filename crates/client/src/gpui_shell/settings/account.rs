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
        let selected_origin = self
            .selected
            .and_then(|index| self.servers.get(index))
            .map(|server| server.origin.clone());
        let selected_signed_out = self
            .selected
            .and_then(|index| self.servers.get(index))
            .is_some_and(|server| server.signed_out);
        let mut panel = div()
            .id("settings-account")
            .debug_selector(|| "settings-account".into())
            .flex()
            .flex_col()
            .gap_4()
            .w_full();

        let mut appearance = settings_section(
            palette,
            "Appearance",
            "Choose the default theme for the app. A server theme overrides it while that server is selected.",
        )
        .child(
            settings_row(palette)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .flex_auto()
                        .child(settings_label("Default theme"))
                        .child(settings_description(
                            palette,
                            "System follows your OS appearance; Light uses bright off-white surfaces; Dark uses deep slate surfaces.",
                        )),
                )
                .child(
                    settings_actions()
                        .gap_1()
                        .child(
                            settings_option(
                                palette,
                                "default-theme-system",
                                "System",
                                self.default_theme == DefaultTheme::System,
                            )
                            .aria_label("System default theme")
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.set_default_theme(DefaultTheme::System, cx);
                            })),
                        )
                        .child(
                            settings_option(
                                palette,
                                "default-theme-light",
                                "Light",
                                self.default_theme == DefaultTheme::Light,
                            )
                            .aria_label("Light default theme")
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.set_default_theme(DefaultTheme::Light, cx);
                            })),
                        )
                        .child(
                            settings_option(
                                palette,
                                "default-theme-dark",
                                "Dark",
                                self.default_theme == DefaultTheme::Dark,
                            )
                            .aria_label("Dark default theme")
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.set_default_theme(DefaultTheme::Dark, cx);
                            })),
                        ),
                ),
        );
        if let Some(error) = self.theme_save_error {
            appearance = appearance.child(
                div()
                    .id("default-theme-error")
                    .debug_selector(|| "default-theme-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error),
            );
        }
        panel = panel.child(appearance);

        let mut preferences = settings_section(palette, "Account preferences", "").child(
            settings_toggle(
                palette,
                "remember-me",
                "Remember me on this device",
                "Keep your server sign-ins when you close Voice.",
                self.remember_me,
            )
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.remember_me = !this.remember_me;
                if !this.remember_me {
                    this.plaintext_credentials.clear();
                }
                let remember = this.remember_me;
                let _ = this.commands.send(Command::SetRememberMe(remember));
                cx.notify();
            })),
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
        if let Some(origin) = selected_origin {
            panel = panel.child(self.server_address_section(palette, origin, cx));
        }

        let mut servers_section = settings_section(palette, "Servers", "");
        if self.servers.is_empty() {
            servers_section = servers_section.child(settings_description(
                palette,
                "No servers joined yet. Use + to join a server.",
            ));
        }
        let another_leave_pending = self.leave_pending.is_some();
        for (index, server) in self.servers.iter().enumerate() {
            let name = server_display_label(server);
            let origin = server.origin.clone();
            let local_only = server.signed_out || server.removed.is_some();
            let pending = self.leave_pending.as_ref() == Some(&origin);
            let confirming = self.leave_confirm.as_ref() == Some(&origin);
            let mut identity = div()
                .flex()
                .flex_col()
                .min_w_0()
                .flex_auto()
                .gap_1()
                .child(settings_label(name.clone()))
                .child(settings_description(palette, server.address().to_owned()).truncate());
            if let Some(membership) = &server.membership {
                identity = identity.child(settings_description(
                    palette,
                    format!("Display name: {}", membership.display_name),
                ));
            }
            if let Some(status) = server.status() {
                identity = identity.child(settings_description(palette, status));
            }
            let mut row = settings_row(palette).child(identity);
            if self.selected == Some(index) {
                row = row.child(
                    div()
                        .rounded(px(6.0))
                        .bg(col(palette.selection_fill()))
                        .px_2()
                        .py_1()
                        .text_xs()
                        .child("Current server"),
                );
            }
            if pending {
                row = row.child(ui::disabled(
                    ui::focusable_button(
                        palette,
                        format!("leave-server-{index}"),
                        "Leaving…",
                        ui::ButtonKind::Secondary,
                    ),
                    palette,
                ));
            } else if confirming {
                let confirm_origin = origin.clone();
                let cancel_origin = origin.clone();
                row = row
                    .child(
                        div()
                            .w_full()
                            .text_sm()
                            .text_color(col(palette.secondary_text()))
                            .child(if local_only {
                                format!("Remove {name} from this device?")
                            } else {
                                format!("Leave {name}? You will need a new invite to rejoin.")
                            }),
                    )
                    .child(
                        settings_actions()
                            .child(
                                ui::focusable_button(
                                    palette,
                                    format!("leave-server-confirm-{index}"),
                                    if local_only {
                                        "Remove server"
                                    } else {
                                        "Leave server"
                                    },
                                    ui::ButtonKind::Danger,
                                )
                                .on_click(cx.listener(
                                    move |this, _ev, _w, cx| {
                                        this.submit_leave(confirm_origin.clone(), cx);
                                    },
                                )),
                            )
                            .child(
                                ui::focusable_button(
                                    palette,
                                    format!("leave-server-cancel-{index}"),
                                    "Cancel",
                                    ui::ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(
                                    move |this, _ev, _w, cx| {
                                        if this.leave_confirm.as_ref() == Some(&cancel_origin) {
                                            this.leave_confirm = None;
                                            cx.notify();
                                        }
                                    },
                                )),
                            ),
                    );
            } else {
                let confirm_origin = origin.clone();
                let mut button = ui::focusable_button(
                    palette,
                    format!("leave-server-{index}"),
                    if local_only {
                        "Remove from device"
                    } else {
                        "Leave server"
                    },
                    ui::ButtonKind::Secondary,
                );
                if another_leave_pending {
                    button = ui::disabled(button, palette);
                } else {
                    button = button.on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.leave_confirm = Some(confirm_origin.clone());
                        this.leave_error = None;
                        cx.notify();
                    }));
                }
                row = row.child(button);
            }
            servers_section = servers_section.child(row);
        }
        if let Some((_, error)) = &self.leave_error {
            servers_section = servers_section.child(
                div()
                    .id("leave-error")
                    .debug_selector(|| "leave-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        panel = panel.child(servers_section);

        if selected_signed_out && let Some(index) = selected_index {
            panel = panel.child(
                settings_section(
                    palette,
                    "Membership",
                    "This server is signed out on this device.",
                )
                .child(
                    ui::focusable_button(
                        palette,
                        "settings-sign-in",
                        "Sign in",
                        ui::ButtonKind::Primary,
                    )
                    .self_start()
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.signin_for(index, cx);
                    })),
                ),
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
            let mut membership = settings_section(
                palette,
                "Membership",
                "Your identity on the selected server.",
            );
            let upload_origin = origin.clone();
            let mut avatar_buttons = settings_actions().child(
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
                settings_row(palette)
                    .child(
                        settings_actions()
                            .child(avatar_element(
                                avatar_image.as_ref(),
                                &member_id,
                                &display_name,
                                48.0,
                                false,
                            ))
                            .child(settings_label("Member thumbnail")),
                    )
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
            membership = membership.child(settings_field(
                "Display name",
                settings_actions()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(120.0))
                            .child(self.display_name_input.clone()),
                    )
                    .child(
                        ui::focusable_button(
                            palette,
                            "display-name-save",
                            "Save",
                            ui::ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.submit_display_name(cx);
                        })),
                    ),
            ));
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
                        settings_row(palette)
                            .child(settings_label("Username"))
                            .child(settings_description(palette, format!("@{username}"))),
                    );
                }
                None => {
                    membership = membership
                        .child(
                            settings_row(palette)
                                .child(settings_label("Sign-in credentials"))
                                .child(
                                    settings_description(
                                        palette,
                                        "Add a username and password so you can sign in on another device.",
                                    )
                                    .w_full(),
                                ),
                        )
                        .child(
                            settings_actions()
                                .child(
                                    settings_field("Username", self.upgrade_username.clone())
                                        .flex_1()
                                        .min_w(px(152.0)),
                                )
                                .child(
                                    settings_field("Password", self.upgrade_password.clone())
                                        .flex_1()
                                        .min_w(px(152.0)),
                                ),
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
                        .self_start()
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
                        settings_actions()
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
                    .self_start()
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.sign_out_confirm = Some(confirm_origin.clone());
                        this.sign_out_error = None;
                        cx.notify();
                    })),
                );
            }
            panel = panel.child(membership);
        }
        let client_version = update::current_version();
        let selected_version = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| self.server_versions.get(&server.origin))
            .cloned();
        let mut about = settings_section(palette, "About", "")
            .id("settings-about")
            .debug_selector(|| "settings-about".into())
            .gap_1();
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
        panel = panel.child(about);
        panel.into_any_element()
    }

    pub(super) fn update_panel(
        &mut self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let version = update::current_version();
        let in_call = self.voice.target().is_some();
        let mut panel =
            settings_section(palette, "Application updates", &format!("Voice {version}"));
        let check_button = |label: &'static str, cx: &mut Context<ShellState>| {
            ui::button(palette, "update-check", label, ui::ButtonKind::Secondary)
                .self_start()
                .on_click(cx.listener(|this, _ev, _w, cx| {
                    this.start_update_check(cx);
                }))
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
                    .self_start()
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
                        .text_color(col(palette.danger()))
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
