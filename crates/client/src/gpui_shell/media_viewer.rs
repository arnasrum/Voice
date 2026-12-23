use gpui::relative;

use super::*;

#[derive(Clone)]
pub(super) struct ImageModal {
    pub(super) origin: Origin,
    pub(super) attachment: Attachment,
}

impl ShellState {
    pub(super) fn open_image_modal(
        &mut self,
        origin: Origin,
        attachment: Attachment,
        cx: &mut Context<Self>,
    ) {
        if attachment.kind != AttachmentKind::Image {
            return;
        }
        let key = attachment_media_key(&origin, &attachment.id);
        if !self.media_images.contains_key(&key) {
            return;
        }
        self.message_menu = None;
        self.profile_popup = None;
        self.image_modal = Some(ImageModal { origin, attachment });
        self.image_modal_focused = true;
        cx.notify();
    }

    pub(super) fn close_image_modal(&mut self, cx: &mut Context<Self>) {
        if self.image_modal.take().is_some() {
            self.focus_composer = true;
            cx.notify();
        }
    }

    pub(super) fn render_image_modal(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let modal = self.image_modal.as_ref()?;
        let key = attachment_media_key(&modal.origin, &modal.attachment.id);
        let image = self.media_images.get(&key)?.clone();
        let attachment = modal.attachment.clone();
        let size = media::format_size(attachment.size_bytes);
        let pending = self.download_pending.contains(&key);
        let error = self.download_errors.get(&key).cloned();

        let close = ui::button(
            palette,
            "image-modal-close",
            "Close",
            ui::ButtonKind::Secondary,
        )
        .on_click(cx.listener(|this, _event, _window, cx| {
            this.close_image_modal(cx);
        }));
        let download = download_button(
            palette,
            "image-modal-download".into(),
            pending,
            &modal.origin,
            &attachment,
            cx,
        );

        let mut content = div()
            .id("image-modal-content")
            .debug_selector(|| "image-modal-content".into())
            .w(relative(0.94))
            .h(relative(0.92))
            .flex()
            .flex_col()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.surface))
            .shadow_lg()
            .overflow_hidden()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(col(palette.hairline()))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(col(palette.text))
                            .child(format!("{} · {}", attachment.name, size)),
                    )
                    .child(download)
                    .child(close),
            );
        if let Some(error) = error {
            content = content.child(
                div()
                    .id("image-modal-download-error")
                    .debug_selector(|| "image-modal-download-error".into())
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(col(palette.hairline()))
                    .text_xs()
                    .text_color(col(palette.danger()))
                    .child(error),
            );
        }
        content = content.child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(col(palette.background))
                .child(
                    img(image)
                        .max_w(relative(0.96))
                        .max_h(relative(0.94))
                        .object_fit(ObjectFit::Contain),
                ),
        );

        let backdrop = div()
            .id("image-modal")
            .debug_selector(|| "image-modal".into())
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(rgb(0x000000).opacity(0.86))
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    this.close_image_modal(cx);
                }),
            )
            .child(content);
        Some(deferred(backdrop).with_priority(30).into_any_element())
    }

    pub(super) fn download_attachment(
        &mut self,
        origin: Origin,
        attachment: Attachment,
        cx: &mut Context<Self>,
    ) {
        let key = attachment_media_key(&origin, &attachment.id);
        if self.download_pending.contains(&key) {
            return;
        }
        let suggested = attachment_display_name(&attachment.name);
        let initial_directory = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| self.profile_dir.clone());
        self.download_pending.insert(key.clone());
        self.download_errors.remove(&key);
        cx.notify();
        let receiver = cx.prompt_for_new_path(&initial_directory, Some(&suggested));
        let commands = self.commands.clone();
        cx.spawn(async move |this, cx| {
            let path = match receiver.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) => {
                    let _ = this.update(cx, |state, cx| {
                        state.download_pending.remove(&key);
                        cx.notify();
                    });
                    return;
                }
                Ok(Err(error)) => {
                    let message = format!("Could not open the save dialog: {error}");
                    let _ = this.update(cx, |state, cx| {
                        state.download_pending.remove(&key);
                        state.download_errors.insert(key, message);
                        cx.notify();
                    });
                    return;
                }
                Err(_) => {
                    let message = "Could not open the save dialog.".to_owned();
                    let _ = this.update(cx, |state, cx| {
                        state.download_pending.remove(&key);
                        state.download_errors.insert(key, message);
                        cx.notify();
                    });
                    return;
                }
            };
            if path.as_os_str().is_empty() || path.is_dir() {
                let message = "Choose a file path to save this attachment.".to_owned();
                let _ = this.update(cx, |state, cx| {
                    state.download_pending.remove(&key);
                    state.download_errors.insert(key, message);
                    cx.notify();
                });
                return;
            }
            let _ = this.update(cx, |state, cx| {
                state.download_paths.insert(key.clone(), path.clone());
                if commands
                    .send(Command::DownloadAttachment {
                        origin,
                        attachment_id: attachment.id,
                        url: attachment.url,
                    })
                    .is_err()
                {
                    state.download_pending.remove(&key);
                    state.download_paths.remove(&key);
                    state
                        .download_errors
                        .insert(key, "The background worker stopped.".to_owned());
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn apply_attachment_downloaded(
        &mut self,
        origin: Origin,
        attachment_id: String,
        result: Result<Vec<u8>, AttachmentError>,
        cx: &mut Context<Self>,
    ) {
        let key = attachment_media_key(&origin, &attachment_id);
        let Some(path) = self.download_paths.remove(&key) else {
            self.download_pending.remove(&key);
            return;
        };
        match result {
            Ok(bytes) => {
                cx.spawn(async move |this, cx| {
                    let write = cx
                        .background_executor()
                        .spawn(async move { std::fs::write(&path, bytes) })
                        .await;
                    let _ = this.update(cx, |state, cx| {
                        state.download_pending.remove(&key);
                        match write {
                            Ok(()) => {
                                state.download_errors.remove(&key);
                            }
                            Err(error) => {
                                state
                                    .download_errors
                                    .insert(key, format!("Could not save the file: {error}"));
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Err(error) => {
                self.download_pending.remove(&key);
                self.download_errors.insert(key, error.message().to_owned());
                cx.notify();
            }
        }
    }
}

pub(super) fn download_button(
    palette: Palette,
    id: String,
    pending: bool,
    origin: &Origin,
    attachment: &Attachment,
    cx: &mut Context<ShellState>,
) -> gpui::Stateful<Div> {
    let origin = origin.clone();
    let attachment = attachment.clone();
    ui::button(
        palette,
        id,
        if pending {
            "Downloading…"
        } else {
            "Download"
        },
        ui::ButtonKind::Secondary,
    )
    .when(pending, |button| ui::disabled(button, palette))
    .on_click(cx.listener(move |this, _event, _window, cx| {
        this.download_attachment(origin.clone(), attachment.clone(), cx);
    }))
}

pub(super) fn download_error_element(
    palette: Palette,
    id: String,
    error: Option<String>,
) -> Option<gpui::Stateful<Div>> {
    error.map(|error| {
        let debug_id = id.clone();
        div()
            .id(id)
            .debug_selector(move || debug_id.clone())
            .text_xs()
            .text_color(col(palette.danger()))
            .child(error)
    })
}
