use super::*;

impl ShellState {
    pub(super) fn server_panel(
        &mut self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let appearance_locked = self.appearance_busy.is_some() || self.appearance_picking.is_some();
        let selected_status = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| server.status());
        let selected = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| {
                server.membership.as_ref().and_then(|membership| {
                    membership.is_admin.then(|| {
                        (
                            server.origin.clone(),
                            server_display_label(server),
                            server.emotes.clone(),
                            server.tile_label(),
                            server
                                .server_icon
                                .as_deref()
                                .and_then(|url| self.thumbnails.get(url))
                                .cloned(),
                        )
                    })
                })
            });
        let Some((origin, server_label, selected_emotes, icon_label, icon_image)) = selected else {
            return div().into_any_element();
        };
        let label = |text: &'static str| ui::section_label(palette.muted(), text).px_0().pt_0();
        let field = |label: &'static str, input: Entity<TextInput>| {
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
                        .child(label),
                )
                .child(input)
        };
        let mut panel = div()
            .id("settings-server")
            .debug_selector(|| "settings-server".into())
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(label("Administrator"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child(format!("Manage {server_label}.")),
                    ),
            );

        let latest_release = self
            .release_manifest
            .as_ref()
            .map(|manifest| manifest.server_version().to_owned());
        let server_version = self
            .server_versions
            .get(&origin)
            .map(|version| version.server_version.clone());
        let release_relation = match (&latest_release, &server_version) {
            (Some(latest), Some(current)) => update::compare_release(latest, current).ok(),
            _ => None,
        };
        let release_error = self.release_manifest_error.clone();
        let has_release_error = release_error.is_some();
        let release_loading = self.release_manifest_loading;
        let release_configured = self.release_config.is_some();
        let server_update_docs = update::server_update_docs_url(
            self.release_config.as_ref(),
            self.release_manifest.as_ref(),
        );
        let (release_status_id, release_status_text) = match (
            &latest_release,
            &server_version,
            release_relation,
        ) {
            (Some(_), None, _) => (
                "server-release-unavailable",
                match selected_status {
                    Some(status) => {
                        format!("Server version unavailable ({status}).")
                    }
                    None => {
                        "Server version unavailable — this server has not reported /v1/version."
                            .to_owned()
                    }
                },
            ),
            (Some(latest), Some(current), Some(update::ReleaseRelation::Newer)) => (
                "server-release-update-available",
                format!(
                    "Update available — this server is Voice {current}; the latest published server release is Voice {latest}."
                ),
            ),
            (Some(latest), Some(current), Some(update::ReleaseRelation::Same)) => (
                "server-release-up-to-date",
                format!(
                    "Up to date — Voice {current} matches the latest published server release ({latest})."
                ),
            ),
            (Some(latest), Some(current), Some(update::ReleaseRelation::Older)) => (
                "server-release-newer-than-latest",
                format!(
                    "This server (Voice {current}) is newer than the latest published server release (Voice {latest})."
                ),
            ),
            (Some(latest), Some(current), None) => (
                "server-release-unavailable",
                format!(
                    "Server version unavailable — could not compare Voice {current} with release {latest}."
                ),
            ),
            (None, _, _) if release_loading => (
                "server-release-loading",
                "Loading the latest published server release…".to_owned(),
            ),
            (None, _, _) => (
                "server-release-unavailable-latest",
                "Latest published server release unavailable.".to_owned(),
            ),
        };
        let mut release = div()
            .id("settings-server-release")
            .debug_selector(|| "settings-server-release".into())
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .min_w_0()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Server updates"));
        if let Some(latest) = &latest_release {
            release = release.child(
                div()
                    .id("settings-server-latest-release")
                    .debug_selector(|| "settings-server-latest-release".into())
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child(format!("Latest published server release: Voice {latest}")),
            );
        }
        release = release.child(
            div()
                .id(release_status_id)
                .debug_selector(move || release_status_id.into())
                .text_sm()
                .text_color(col(palette.text))
                .child(release_status_text),
        );
        if release_relation == Some(update::ReleaseRelation::Newer) {
            release = release.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("See docs/self-hosting.md → Update the server for the backup, rollback, and update steps."),
            );
            if let Some(url) = server_update_docs {
                release = release.child(
                    ui::focusable_button(
                        palette,
                        "server-update-guide",
                        "Open server update instructions",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(move |_this, _ev, _w, cx| {
                        open_external_url(cx, &url);
                    })),
                );
            }
        }
        if let Some(error) = &release_error {
            release = release.child(
                div()
                    .id("server-release-error")
                    .debug_selector(|| "server-release-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if release_configured {
            release = release.child(
                ui::focusable_button(
                    palette,
                    "server-release-refresh",
                    if release_loading {
                        "Refreshing release manifest…"
                    } else {
                        "Refresh release manifest"
                    },
                    ui::ButtonKind::Secondary,
                )
                .when(release_loading, |this| ui::disabled(this, palette))
                .on_click(cx.listener(|this, _ev, _w, cx| {
                    this.start_release_manifest_check(cx);
                })),
            );
        } else if !has_release_error {
            release = release.child(
                div()
                    .id("server-release-unconfigured")
                    .debug_selector(|| "server-release-unconfigured".into())
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Release manifest checks are not configured for this build."),
            );
        }
        panel = panel.child(release);

        let mut appearance = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Server appearance"));
        let icon_preview = if let Some(icon) = icon_image.as_ref() {
            img(icon.clone())
                .size(px(48.0))
                .rounded(px(12.0))
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        } else {
            div()
                .size(px(48.0))
                .rounded(px(12.0))
                .bg(col(palette.surface))
                .border_1()
                .border_color(col(palette.outline()))
                .flex()
                .items_center()
                .justify_center()
                .text_lg()
                .text_color(col(palette.muted()))
                .child(icon_label)
                .into_any_element()
        };
        let icon_upload_origin = origin.clone();
        let has_icon = self
            .selected
            .and_then(|index| self.servers.get(index))
            .is_some_and(|server| server.server_icon.is_some());
        let mut icon_buttons = div().flex().flex_col().gap_1().child(
            ui::focusable_button(
                palette,
                "server-icon-upload",
                "Upload server icon",
                ui::ButtonKind::Secondary,
            )
            .when(appearance_locked, |this| ui::disabled(this, palette))
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                this.pick_appearance_file(
                    icon_upload_origin.clone(),
                    AppearanceKind::ServerIcon,
                    cx,
                );
            })),
        );
        if has_icon {
            let icon_remove_origin = origin.clone();
            icon_buttons = icon_buttons.child(
                ui::focusable_button(
                    palette,
                    "server-icon-remove",
                    "Remove server icon",
                    ui::ButtonKind::Secondary,
                )
                .when(appearance_locked, |this| ui::disabled(this, palette))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    this.send_appearance(
                        icon_remove_origin.clone(),
                        AppearanceAction::RemoveServerIcon,
                        cx,
                    );
                })),
            );
        }
        appearance = appearance.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(icon_preview)
                .child(icon_buttons),
        );
        if let Some((error_origin, kind, error)) = &self.appearance_error
            && error_origin == &origin
            && *kind == AppearanceKind::ServerIcon
        {
            appearance = appearance.child(
                div()
                    .id("server-icon-error")
                    .debug_selector(|| "server-icon-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if let Some((notice_origin, kind, notice)) = &self.appearance_notice
            && notice_origin == &origin
            && *kind == AppearanceKind::ServerIcon
        {
            appearance = appearance.child(
                div()
                    .id("server-icon-notice")
                    .debug_selector(|| "server-icon-notice".into())
                    .text_sm()
                    .text_color(col(palette.success()))
                    .child(notice.clone()),
            );
        }
        appearance = appearance
            .child(label("Server theme"))
            .child(field("Accent", self.theme_accent.clone()))
            .child(field("Background", self.theme_background.clone()))
            .child(field("Surface", self.theme_surface.clone()))
            .child(field("Text", self.theme_text.clone()));
        let apply_origin = origin.clone();
        let clear_origin = origin.clone();
        appearance = appearance.child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(
                    ui::focusable_button(
                        palette,
                        "theme-apply",
                        "Apply theme",
                        ui::ButtonKind::Secondary,
                    )
                    .when(appearance_locked, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        let accent = this.theme_accent.read(cx).value().trim().to_owned();
                        let background = this.theme_background.read(cx).value().trim().to_owned();
                        let surface = this.theme_surface.read(cx).value().trim().to_owned();
                        let text = this.theme_text.read(cx).value().trim().to_owned();
                        this.send_appearance(
                            apply_origin.clone(),
                            AppearanceAction::SetTheme(ServerTheme {
                                accent,
                                background,
                                surface,
                                text,
                            }),
                            cx,
                        );
                    })),
                )
                .child(
                    ui::focusable_button(
                        palette,
                        "theme-clear",
                        "Clear theme",
                        ui::ButtonKind::Secondary,
                    )
                    .when(appearance_locked, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.send_appearance(
                            clear_origin.clone(),
                            AppearanceAction::ClearTheme,
                            cx,
                        );
                    })),
                ),
        );
        if let Some((error_origin, kind, error)) = &self.appearance_error
            && error_origin == &origin
            && *kind == AppearanceKind::Theme
        {
            appearance = appearance.child(
                div()
                    .id("server-theme-error")
                    .debug_selector(|| "server-theme-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if let Some((notice_origin, kind, notice)) = &self.appearance_notice
            && notice_origin == &origin
            && *kind == AppearanceKind::Theme
        {
            appearance = appearance.child(
                div()
                    .id("server-theme-notice")
                    .debug_selector(|| "server-theme-notice".into())
                    .text_sm()
                    .text_color(col(palette.success()))
                    .child(notice.clone()),
            );
        }
        panel = panel.child(appearance);

        let limits_loaded = self.admin_attachment_limits_for.as_ref() == Some(&origin);
        let limits_origin = origin.clone();
        let mut limits = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Attachment limits"))
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Limits are in MiB and apply to new uploads. ZIP archives are accepted; 0 storage disables uploads."),
            )
            .child(field(
                "Per-file upload limit (MiB)",
                self.attachment_upload_limit.clone(),
            ))
            .child(field(
                "Storage limit (MiB, 0 disables uploads)",
                self.attachment_storage_limit.clone(),
            ));
        if let Some(error) = &self.admin_attachment_error {
            limits = limits.child(
                div()
                    .id("attachment-limits-error")
                    .debug_selector(|| "attachment-limits-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if let Some(notice) = &self.admin_attachment_notice {
            limits = limits.child(
                div()
                    .id("attachment-limits-notice")
                    .debug_selector(|| "attachment-limits-notice".into())
                    .text_sm()
                    .text_color(col(palette.success()))
                    .child(notice.clone()),
            );
        }
        limits = limits.child(
            ui::focusable_button(
                palette,
                "attachment-limits-save",
                "Save limits",
                ui::ButtonKind::Secondary,
            )
            .when(!limits_loaded, |this| ui::disabled(this, palette))
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                this.submit_attachment_limits(limits_origin.clone(), cx);
            })),
        );
        panel = panel.child(limits);

        let admin_channel_busy = self.admin_channel_busy.is_some();
        let admin_channel_locked = self.admin_channel_locked();
        let admin_channels_frozen = self.admin_channels.clone();
        let mut channels_section = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Channels"));
        let mut create_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .w_full()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(self.admin_channel_create_name.clone()),
            );
        for (kind, slug, title) in [
            (ChannelKind::Text, "text", "Text"),
            (ChannelKind::Voice, "voice", "Voice"),
        ] {
            let selected_kind = self.admin_channel_create_kind == kind;
            create_row = create_row.child(
                ui::focusable_button(
                    palette,
                    format!("admin-channel-kind-{slug}"),
                    title,
                    if selected_kind {
                        ui::ButtonKind::Primary
                    } else {
                        ui::ButtonKind::Secondary
                    },
                )
                .aria_label(format!("Create a {title} channel"))
                .when(admin_channel_locked, |this| ui::disabled(this, palette))
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.set_admin_channel_create_kind(kind, cx);
                })),
            );
        }
        create_row = create_row.child(
            ui::focusable_button(
                palette,
                "admin-channel-create",
                "Create channel",
                ui::ButtonKind::Primary,
            )
            .when(admin_channel_locked, |this| ui::disabled(this, palette))
            .on_click(cx.listener(|this, _event, _window, cx| {
                this.submit_admin_channel_create(cx);
            })),
        );
        channels_section = channels_section.child(create_row);
        if admin_channel_busy {
            channels_section = channels_section.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Updating channels…"),
            );
        }
        if let Some(error) = &self.admin_channel_error {
            channels_section = channels_section.child(
                div()
                    .id("admin-channel-error")
                    .debug_selector(|| "admin-channel-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if let Some(notice) = &self.admin_channel_notice {
            channels_section = channels_section.child(
                div()
                    .id("admin-channel-notice")
                    .debug_selector(|| "admin-channel-notice".into())
                    .text_sm()
                    .text_color(col(palette.success()))
                    .child(notice.clone()),
            );
        }
        if !self.admin_channels_loaded {
            channels_section =
                channels_section.child(div().flex().flex_row().items_center().gap_2().child(
                    div().text_sm().text_color(col(palette.muted())).child(
                        if self.admin_channel_error.is_some() {
                            "Channels could not be loaded."
                        } else {
                            "Loading channels…"
                        },
                    ),
                ));
            if self.admin_channel_error.is_some() {
                channels_section = channels_section.child(
                    ui::focusable_button(
                        palette,
                        "admin-channel-retry",
                        "Retry",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.retry_admin_channels(cx);
                    })),
                );
            }
        } else if admin_channels_frozen.is_empty() {
            channels_section = channels_section.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("No channels."),
            );
        } else {
            let mut list = div().flex().flex_col().gap_2().w_full();
            for channel in &admin_channels_frozen {
                let kind = match channel.kind {
                    ChannelKind::Text => "Text",
                    ChannelKind::Voice => "Voice",
                };
                let renaming = self.admin_channel_renaming.as_deref() == Some(channel.id.as_str());
                let confirming =
                    self.admin_channel_archive_confirm.as_deref() == Some(channel.id.as_str());
                let mut row = div()
                    .id(format!("admin-channel-row-{}", channel.id))
                    .debug_selector({
                        let id = channel.id.clone();
                        move || format!("admin-channel-row-{id}")
                    })
                    .flex()
                    .flex_col()
                    .gap_2()
                    .w_full()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .p_2();
                if renaming {
                    row = row.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .w_full()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.admin_channel_rename_input.clone()),
                            )
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "admin-channel-rename-save",
                                    "Save",
                                    ui::ButtonKind::Primary,
                                )
                                .when(admin_channel_locked, |this| ui::disabled(this, palette))
                                .on_click(cx.listener(
                                    |this, _event, _window, cx| {
                                        this.submit_admin_channel_rename(cx);
                                    },
                                )),
                            )
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "admin-channel-rename-cancel",
                                    "Cancel",
                                    ui::ButtonKind::Secondary,
                                )
                                .when(admin_channel_locked, |this| ui::disabled(this, palette))
                                .on_click(cx.listener(
                                    |this, _event, _window, cx| {
                                        this.cancel_admin_channel_rename(cx);
                                    },
                                )),
                            ),
                    );
                } else {
                    let restore_origin = origin.clone();
                    let restore_id = channel.id.clone();
                    let archive_confirm_id = channel.id.clone();
                    let rename_id = channel.id.clone();
                    let mut buttons = div().flex().flex_row().flex_wrap().gap_2();
                    buttons = buttons.child(
                        ui::focusable_button(
                            palette,
                            format!("admin-channel-rename-{rename_id}"),
                            "Rename",
                            ui::ButtonKind::Secondary,
                        )
                        .aria_label(format!("Rename {}", channel.name))
                        .when(admin_channel_locked, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(
                            move |this, _event, _window, cx| {
                                this.begin_admin_channel_rename(rename_id.clone(), cx);
                            },
                        )),
                    );
                    if channel.archived {
                        buttons = buttons.child(
                            ui::focusable_button(
                                palette,
                                format!("admin-channel-restore-{restore_id}"),
                                "Restore",
                                ui::ButtonKind::Secondary,
                            )
                            .aria_label(format!("Restore {}", channel.name))
                            .when(admin_channel_locked, |this| ui::disabled(this, palette))
                            .on_click(cx.listener(
                                move |this, _event, _window, cx| {
                                    this.restore_admin_channel(
                                        restore_origin.clone(),
                                        restore_id.clone(),
                                        cx,
                                    );
                                },
                            )),
                        );
                    } else if !confirming {
                        buttons = buttons.child(
                            ui::focusable_button(
                                palette,
                                format!("admin-channel-archive-{archive_confirm_id}"),
                                "Archive",
                                ui::ButtonKind::Secondary,
                            )
                            .aria_label(format!("Archive {}", channel.name))
                            .when(admin_channel_locked, |this| ui::disabled(this, palette))
                            .on_click(cx.listener(
                                move |this, _event, _window, cx| {
                                    this.set_admin_channel_archive_confirm(
                                        Some(archive_confirm_id.clone()),
                                        cx,
                                    );
                                },
                            )),
                        );
                    }
                    row = row.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .w_full()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .min_w_0()
                                    .child(div().text_sm().child(channel.name.clone()))
                                    .child(div().text_xs().text_color(col(palette.muted())).child(
                                        format!(
                                            "{kind}{}",
                                            if channel.archived { " · Archived" } else { "" }
                                        ),
                                    )),
                            )
                            .child(buttons),
                    );
                    if confirming {
                        let confirm_origin = origin.clone();
                        let confirm_id = channel.id.clone();
                        let cancel_id = channel.id.clone();
                        row = row.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .w_full()
                                .child(
                                    div()
                                        .flex_1()
                                        .text_sm()
                                        .text_color(col(palette.muted()))
                                        .child(format!(
                                            "Archive #{}? Active voice sessions will end.",
                                            channel.name
                                        )),
                                )
                                .child(
                                    ui::focusable_button(
                                        palette,
                                        format!("admin-channel-archive-confirm-{confirm_id}"),
                                        "Confirm archive",
                                        ui::ButtonKind::Danger,
                                    )
                                    .when(admin_channel_locked, |this| ui::disabled(this, palette))
                                    .on_click(cx.listener(
                                        move |this, _event, _window, cx| {
                                            this.archive_admin_channel(
                                                confirm_origin.clone(),
                                                confirm_id.clone(),
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    ui::focusable_button(
                                        palette,
                                        format!("admin-channel-archive-cancel-{cancel_id}"),
                                        "Cancel",
                                        ui::ButtonKind::Secondary,
                                    )
                                    .when(admin_channel_locked, |this| ui::disabled(this, palette))
                                    .on_click(cx.listener(
                                        |this, _event, _window, cx| {
                                            this.set_admin_channel_archive_confirm(None, cx);
                                        },
                                    )),
                                ),
                        );
                    }
                }
                list = list.child(row);
            }
            channels_section = channels_section.child(list);
        }
        panel = panel.child(channels_section);

        let emote_busy = self.admin_emote_busy.is_some() || self.admin_emote_picking;
        let mut emotes_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Custom emotes"))
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Up to 64 active emotes. PNG, JPEG, or WebP at most 256 KiB and 256×256; names match [a-z][a-z0-9_]{1,31}."),
            );
        let mut emote_list = div()
            .id("admin-emote-list")
            .debug_selector(|| "admin-emote-list".into())
            .flex()
            .flex_col()
            .gap_1()
            .w_full();
        if selected_emotes.is_empty() {
            emote_list = emote_list.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("No active emotes yet."),
            );
        }
        for emote in &selected_emotes {
            let emote_id = emote.id.clone();
            let emote_name = emote.name.clone();
            let preview = if let Some(image) = self.thumbnails.get(&emote.url) {
                img(image.clone())
                    .size(px(24.0))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element()
            } else {
                div()
                    .size(px(24.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .into_any_element()
            };
            let mut row = div()
                .id(format!("admin-emote-row-{emote_id}"))
                .debug_selector({
                    let emote_id = emote_id.clone();
                    move || format!("admin-emote-row-{emote_id}")
                })
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .py_1()
                .w_full()
                .child(preview)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(format!(":{emote_name}:")),
                );
            if self.admin_emote_delete_confirm.as_deref() == Some(emote_id.as_str()) {
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(col(palette.muted()))
                        .child("Delete this emote?"),
                );
                let confirm_origin = origin.clone();
                let confirm_id = emote_id.clone();
                row = row
                    .child(
                        ui::focusable_button(
                            palette,
                            format!("emote-delete-confirm-{emote_id}"),
                            "Confirm delete",
                            ui::ButtonKind::Danger,
                        )
                        .when(emote_busy, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.submit_admin_emote_delete(
                                confirm_origin.clone(),
                                confirm_id.clone(),
                                cx,
                            );
                        })),
                    )
                    .child(
                        ui::focusable_button(
                            palette,
                            format!("emote-delete-cancel-{emote_id}"),
                            "Cancel",
                            ui::ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.admin_emote_delete_confirm = None;
                            cx.notify();
                        })),
                    );
            } else {
                let delete_id = emote_id.clone();
                row = row.child(
                    ui::focusable_button(
                        palette,
                        format!("emote-delete-{emote_id}"),
                        "Delete",
                        ui::ButtonKind::Secondary,
                    )
                    .when(emote_busy, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.admin_emote_delete_confirm = Some(delete_id.clone());
                        cx.notify();
                    })),
                );
            }
            emote_list = emote_list.child(row);
        }
        emotes_section = emotes_section.child(emote_list);
        let file_label = self
            .admin_emote_file
            .as_ref()
            .map(|(name, bytes)| format!("{name} · {}", media::format_size(bytes.len() as u64)))
            .unwrap_or_else(|| "No image chosen".to_owned());
        let pick_origin = origin.clone();
        emotes_section = emotes_section
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Emote name"),
            )
            .child(self.admin_emote_name.clone())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        ui::focusable_button(
                            palette,
                            "emote-file-pick",
                            if self.admin_emote_file.is_some() {
                                "Change image"
                            } else {
                                "Choose image"
                            },
                            ui::ButtonKind::Secondary,
                        )
                        .when(emote_busy, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.pick_admin_emote_file(pick_origin.clone(), cx);
                        })),
                    )
                    .child(
                        div()
                            .id("emote-file-selected")
                            .debug_selector(|| "emote-file-selected".into())
                            .min_w_0()
                            .flex_1()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child(file_label),
                    ),
            );
        let upload_origin = origin.clone();
        emotes_section = emotes_section.child(
            ui::focusable_button(
                palette,
                "emote-upload",
                "Upload emote",
                ui::ButtonKind::Primary,
            )
            .when(emote_busy, |this| ui::disabled(this, palette))
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                this.submit_admin_emote(upload_origin.clone(), cx);
            })),
        );
        if let Some(error) = &self.admin_emote_error {
            emotes_section = emotes_section.child(
                div()
                    .id("emote-admin-error")
                    .debug_selector(|| "emote-admin-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if let Some(notice) = &self.admin_emote_notice {
            emotes_section = emotes_section.child(
                div()
                    .id("emote-admin-notice")
                    .debug_selector(|| "emote-admin-notice".into())
                    .text_sm()
                    .text_color(col(palette.success()))
                    .child(notice.clone()),
            );
        }
        panel = panel.child(emotes_section);

        let own_id = self
            .selected
            .and_then(|index| self.servers.get(index))
            .map(|server| server.self_id.clone())
            .unwrap_or_default();
        let members: Vec<(String, String, Option<String>, bool)> = self
            .admin_members
            .iter()
            .map(|member| {
                (
                    member.id.clone(),
                    member.display_name.clone(),
                    member.username.clone(),
                    member.is_admin,
                )
            })
            .collect();
        let mut members_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Members"));
        if let Some(error) = &self.admin_error {
            members_section = members_section.child(
                div()
                    .id("admin-error")
                    .debug_selector(|| "admin-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if let Some(token) = &self.admin_token {
            members_section = members_section
                .child(
                    div()
                        .text_sm()
                        .child("Reset token — share it privately (valid 1 hour):"),
                )
                .child(div().font_family("Menlo").child(token.clone()))
                .child(
                    ui::focusable_button(
                        palette,
                        "admin-token-done",
                        "Done",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.admin_token = None;
                        cx.notify();
                    })),
                );
        }
        for (id, display_name, username, member_admin) in members {
            let own = id == own_id;
            let enabled = !own && username.is_some();
            let mut row =
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(display_name),
                    )
                    .child(div().text_sm().text_color(col(palette.muted())).child(
                        match &username {
                            Some(username) => format!("@{username}"),
                            None => "no username".to_owned(),
                        },
                    ))
                    .when(member_admin, |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child("(administrator)"),
                        )
                    });
            let reset_origin = origin.clone();
            let reset_id = id.clone();
            row = row.child(
                ui::focusable_button(
                    palette,
                    format!("admin-reset-{reset_id}"),
                    "Reset password",
                    ui::ButtonKind::Secondary,
                )
                .when(!enabled, |this| ui::disabled(this, palette))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    if enabled && this.admin_origin.as_ref() == Some(&reset_origin) {
                        let _ = this.commands.send(Command::Admin(
                            reset_origin.clone(),
                            AdminAction::ResetToken(reset_id.clone()),
                        ));
                        cx.notify();
                    }
                })),
            );
            let toggle_origin = origin.clone();
            let toggle_id = id.clone();
            row = row.child(
                ui::focusable_button(
                    palette,
                    format!("admin-toggle-{toggle_id}"),
                    if member_admin {
                        "Revoke admin"
                    } else {
                        "Make admin"
                    },
                    ui::ButtonKind::Secondary,
                )
                .when(!enabled, |this| ui::disabled(this, palette))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    if enabled && this.admin_origin.as_ref() == Some(&toggle_origin) {
                        let _ = this.commands.send(Command::Admin(
                            toggle_origin.clone(),
                            AdminAction::SetAdmin(toggle_id.clone(), !member_admin),
                        ));
                        cx.notify();
                    }
                })),
            );
            let removable = !own;
            if self.admin_remove_confirm.as_deref() == Some(id.as_str()) {
                let confirm_origin = origin.clone();
                let confirm_id = id.clone();
                row = row
                    .child(
                        div()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child("Remove this member?"),
                    )
                    .child(
                        ui::focusable_button(
                            palette,
                            format!("admin-remove-confirm-{id}"),
                            "Confirm remove",
                            ui::ButtonKind::Danger,
                        )
                        .when(!removable, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            if removable && this.admin_origin.as_ref() == Some(&confirm_origin) {
                                let _ = this.commands.send(Command::Admin(
                                    confirm_origin.clone(),
                                    AdminAction::Remove(confirm_id.clone()),
                                ));
                                this.admin_remove_confirm = None;
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        ui::focusable_button(
                            palette,
                            format!("admin-remove-cancel-{id}"),
                            "Cancel",
                            ui::ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.admin_remove_confirm = None;
                            cx.notify();
                        })),
                    );
            } else {
                let remove_origin = origin.clone();
                let remove_id = id.clone();
                row = row.child(
                    ui::focusable_button(
                        palette,
                        format!("admin-remove-{remove_id}"),
                        "Remove",
                        ui::ButtonKind::Secondary,
                    )
                    .when(!removable, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        if removable && this.admin_origin.as_ref() == Some(&remove_origin) {
                            this.admin_remove_confirm = Some(remove_id.clone());
                            cx.notify();
                        }
                    })),
                );
            }
            members_section = members_section.child(row);
        }
        if self.admin_members.is_empty() && self.admin_error.is_none() {
            members_section = members_section.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("No members loaded."),
            );
        }
        members_section = members_section.child(
            ui::focusable_button(
                palette,
                "admin-refresh",
                "Refresh members",
                ui::ButtonKind::Secondary,
            )
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.admin_origin = None;
                cx.notify();
            })),
        );
        panel = panel.child(members_section);
        panel.into_any_element()
    }
}
