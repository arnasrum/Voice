use super::*;

impl ShellState {
    pub(super) fn observe_camera(
        &mut self,
        id: Uuid,
        mut receiver: tokio::sync::watch::Receiver<voice::CameraView>,
        cx: &mut Context<Self>,
    ) {
        let Some(call) = self
            .voice
            .active_mut()
            .filter(|call| call.id == id && call.camera_task.is_none())
        else {
            return;
        };
        let origin = call.origin.clone();
        let generation = call.generation;
        call.camera_task = Some(cx.spawn(async move |this, cx| {
            let mut closed = false;
            loop {
                let next = if closed {
                    voice::CameraView::default()
                } else {
                    receiver.borrow_and_update().clone()
                };
                let current = this.update(cx, |state, cx| {
                    let Some(call) = state.voice.active_mut().filter(|call| {
                        call.id == id && call.origin == origin && call.generation == generation
                    }) else {
                        return false;
                    };
                    let previous = std::mem::replace(&mut call.camera, next);
                    for frame in [previous.frame, previous.preview].into_iter().flatten() {
                        let still_used = call.camera.frame.as_ref() == Some(&frame)
                            || call.camera.preview.as_ref() == Some(&frame);
                        if !still_used {
                            cx.drop_image(frame, None);
                        }
                    }
                    cx.notify();
                    true
                });
                if closed || !matches!(current, Ok(true)) {
                    break;
                }
                closed = receiver.changed().await.is_err();
            }
        }));
    }

    pub(super) fn observe_e2ee(
        &mut self,
        id: Uuid,
        mut receiver: tokio::sync::watch::Receiver<voice::E2eeView>,
        cx: &mut Context<Self>,
    ) {
        let Some(call) = self
            .voice
            .active_mut()
            .filter(|call| call.id == id && call.e2ee_task.is_none())
        else {
            return;
        };
        let origin = call.origin.clone();
        let generation = call.generation;
        call.e2ee_task = Some(cx.spawn(async move |this, cx| {
            let mut closed = false;
            loop {
                let next = if closed {
                    voice::E2eeView::default()
                } else {
                    receiver.borrow_and_update().clone()
                };
                let current = this.update(cx, |state, cx| {
                    let Some(call) = state.voice.active_mut().filter(|call| {
                        call.id == id && call.origin == origin && call.generation == generation
                    }) else {
                        return false;
                    };
                    call.e2ee = next;
                    cx.notify();
                    true
                });
                if closed || !matches!(current, Ok(true)) {
                    break;
                }
                closed = receiver.changed().await.is_err();
            }
        }));
    }

    pub(super) fn clear_camera_session(&mut self, cx: &mut App) {
        if let Some(call) = self.voice.active_mut() {
            call.camera_task = None;
            call.e2ee_task = None;
            let mut images = Vec::new();
            if let Some(frame) = call.camera.frame.take() {
                images.push(frame);
            }
            if let Some(preview) = call.camera.preview.take() {
                images.push(preview);
            }
            for image in images {
                cx.drop_image(image, None);
            }
        }
    }

    pub(super) fn toggle_camera(&mut self, call_id: Uuid, cx: &mut Context<Self>) {
        let Some(call) = self.voice.active() else {
            return;
        };
        let command = if call.camera.publishing || call.camera.starting {
            voice::Command::StopCamera { id: call_id }
        } else {
            voice::Command::StartCamera {
                id: call_id,
                device_id: None,
                quality: call.camera_quality,
            }
        };
        let _ = self.commands.send(Command::Voice(
            call.origin.clone(),
            call.generation,
            command,
        ));
        cx.notify();
    }

    pub(super) fn toggle_camera_quality(&mut self, call_id: Uuid, cx: &mut Context<Self>) {
        if let Some(call) = self.voice.active_mut().filter(|call| call.id == call_id) {
            call.camera_quality = call.camera_quality.toggled();
            cx.notify();
        }
    }

    pub(super) fn watch_camera(
        &mut self,
        call_id: Uuid,
        camera_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(call) = self.voice.active() else {
            return;
        };
        let command = match camera_id {
            Some(camera_id) => voice::Command::WatchCamera {
                id: call_id,
                camera_id,
            },
            None => voice::Command::StopWatchingCamera { id: call_id },
        };
        let _ = self.commands.send(Command::Voice(
            call.origin.clone(),
            call.generation,
            command,
        ));
        cx.notify();
    }

    pub(super) fn render_camera_viewer(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let call = self.voice.active()?;
        let camera = &call.camera;
        let viewing = camera.watching.is_some();
        let previewing = camera.publishing && camera.preview.is_some();
        if !viewing && !previewing {
            return None;
        }
        let watching_name = camera
            .watching
            .as_deref()
            .and_then(|id| camera.cameras.iter().find(|camera| camera.id == id))
            .map(|camera| camera.display_name.clone());
        let title = if previewing && !viewing {
            "Your camera preview".to_owned()
        } else {
            watching_name
                .map(|name| format!("Watching {name}'s camera"))
                .unwrap_or_else(|| "Watching camera".to_owned())
        };
        let call_id = call.id;
        let close_label = if viewing {
            "Stop watching"
        } else {
            "Stop camera"
        };
        let close = ui::button(
            palette,
            "camera-viewer-stop",
            close_label.to_owned(),
            ui::ButtonKind::Secondary,
        )
        .h(px(28.0))
        .px_2()
        .text_xs()
        .on_click(cx.listener(move |this, _, _, cx| {
            if viewing {
                this.watch_camera(call_id, None, cx);
            } else {
                this.toggle_camera(call_id, cx);
            }
        }));
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(col(palette.hairline()))
            .child(
                div()
                    .id("camera-viewer-title")
                    .debug_selector(|| "camera-viewer-title".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(col(palette.text))
                    .child(title),
            )
            .child(close);
        let image = camera.frame.as_ref().or(camera.preview.as_ref());
        let body = if let Some(frame) = image {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .items_center()
                .justify_center()
                .bg(col(palette.background))
                .child(img(frame.clone()))
        } else {
            div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(col(palette.muted()))
                .child(if viewing {
                    "Waiting for the camera video…"
                } else {
                    "Starting camera preview…"
                })
        };
        Some(
            div()
                .id("camera-viewer")
                .debug_selector(|| "camera-viewer".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .bg(col(palette.canvas()))
                .text_color(col(palette.text))
                .child(header)
                .child(body)
                .into_any_element(),
        )
    }
}
