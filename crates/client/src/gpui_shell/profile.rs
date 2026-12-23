use super::*;

#[derive(Clone)]
pub(super) struct ProfilePopup {
    origin: Origin,
    member_id: String,
    position: Point<Pixels>,
}

impl ShellState {
    pub(super) fn open_profile_popup(
        &mut self,
        origin: Origin,
        member_id: String,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let exists = self
            .servers
            .iter()
            .find(|server| server.origin == origin)
            .is_some_and(|server| server.members.iter().any(|member| member.id == member_id));
        self.message_menu = None;
        self.profile_popup = exists.then_some(ProfilePopup {
            origin,
            member_id,
            position,
        });
        cx.notify();
    }

    pub(super) fn render_profile_popup(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let popup = self.profile_popup.clone()?;
        let server_index = self
            .servers
            .iter()
            .position(|server| server.origin == popup.origin)?;
        let server = &self.servers[server_index];
        let member = server
            .members
            .iter()
            .find(|member| member.id == popup.member_id)?;
        let is_self = member.id == server.self_id;
        let is_admin = member.is_admin;
        let display_name = member.display_name.clone();
        let username = member.username.clone();
        let member_id = member.id.clone();
        let avatar = member
            .avatar
            .as_deref()
            .and_then(|url| self.thumbnails.get(url))
            .cloned();
        let online = server
            .chat
            .online_members
            .as_ref()
            .map(|members| members.contains(&member.id));
        let server_label = server_display_label(server);

        let mut identity = div().min_w_0().flex_1().flex().flex_col().gap_1().child(
            div()
                .truncate()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(col(palette.text))
                .child(display_name.clone()),
        );
        if let Some(username) = username {
            identity = identity.child(
                div()
                    .truncate()
                    .text_xs()
                    .text_color(col(palette.muted()))
                    .child(format!("@{username}")),
            );
        }
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(avatar_element(
                avatar.as_ref(),
                &member_id,
                &display_name,
                44.0,
                false,
            ))
            .child(identity);

        let mut card = div()
            .id("profile-popup")
            .debug_selector(|| "profile-popup".into())
            .flex()
            .flex_col()
            .gap_2()
            .w(px(248.0))
            .p_3()
            .rounded(px(10.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.surface))
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.profile_popup = None;
                cx.notify();
            }))
            .child(header);
        if let Some(online) = online {
            card = card.child(
                div()
                    .id("profile-status")
                    .debug_selector(|| "profile-status".into())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .size(px(8.0))
                            .rounded_full()
                            .border_1()
                            .border_color(col(if online {
                                palette.success()
                            } else {
                                palette.muted()
                            }))
                            .bg(col(if online {
                                palette.success()
                            } else {
                                palette.input_bg()
                            })),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(col(if online {
                                palette.success()
                            } else {
                                palette.muted()
                            }))
                            .child(if online { "Online" } else { "Offline" }),
                    ),
            );
        }
        card = card.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .rounded(px(4.0))
                        .bg(col(palette.raised()))
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(col(palette.secondary_text()))
                        .child(if is_admin { "Admin" } else { "Member" }),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(col(palette.muted()))
                        .child(server_label),
                ),
        );
        if !is_self {
            let origin = popup.origin.clone();
            let dm_member = popup.member_id.clone();
            card = card.child(
                ui::button(
                    palette,
                    "profile-dm-btn",
                    "Direct message",
                    ui::ButtonKind::Primary,
                )
                .w_full()
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.profile_popup = None;
                    if let Some(index) = this
                        .servers
                        .iter()
                        .position(|server| server.origin == origin)
                    {
                        this.open_member_dm(index, dm_member.clone(), cx);
                    }
                    cx.notify();
                })),
            );
        }
        let popup_view = deferred(
            anchored()
                .position(popup.position)
                .offset(gpui::point(px(8.0), px(8.0)))
                .snap_to_window_with_margin(px(8.0))
                .child(card),
        )
        .with_priority(21);
        Some(popup_view.into_any_element())
    }
}
