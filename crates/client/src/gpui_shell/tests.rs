use super::*;
use std::io::Cursor;

mod appearance;
mod attachments;
mod direct_conversations;
mod links;
mod media_playback;
mod member_profiles;
mod message_composer;
mod read_markers;
mod shell;

#[cfg(debug_assertions)]
mod rendered;

fn member(id: &str, name: &str) -> Membership {
    Membership {
        id: id.to_owned(),
        display_name: name.to_owned(),
        username: None,
        is_admin: false,
        avatar: None,
    }
}

fn message(
    id: i64,
    conversation_id: &str,
    author_id: &str,
    author_name: &str,
    body: &str,
    sent: i64,
) -> DirectMessage {
    DirectMessage {
        id,
        conversation_id: conversation_id.to_owned(),
        author_id: author_id.to_owned(),
        author_name: author_name.to_owned(),
        body: body.to_owned(),
        sent_at_unix_ms: Some(sent),
        edited_at_unix_ms: None,
        expires_in_ms: Some(60_000),
        reply_to: None,
        attachments: Vec::new(),
        preview: None,
    }
}

fn text_channel(id: &str, name: &str, archived: bool) -> Channel {
    Channel {
        id: id.to_owned(),
        name: name.to_owned(),
        kind: ChannelKind::Text,
        archived,
    }
}

fn channel_message(
    id: i64,
    channel_id: &str,
    author_id: &str,
    author_name: &str,
    body: &str,
    reply_to: Option<ReplyPreview>,
) -> VisibleMessage {
    VisibleMessage::from(TextMessage {
        id,
        channel_id: channel_id.to_owned(),
        author_id: author_id.to_owned(),
        author_name: author_name.to_owned(),
        body: body.to_owned(),
        sent_at_unix_ms: Some(1_700_000_000_000 + id),
        edited_at_unix_ms: None,
        expires_in_ms: None,
        reply_to,
        mentions: Vec::new(),
        attachments: Vec::new(),
        preview: None,
    })
}

fn conversation(
    id: &str,
    other: Membership,
    available: bool,
    last: Option<DirectMessage>,
) -> DirectConversation {
    DirectConversation {
        id: id.to_owned(),
        member: other,
        available,
        last_message: last,
        last_read_message_id: None,
        unread_count: 0,
        mention_count: 0,
    }
}

fn server(origin: &Options) -> ShellServer {
    ShellServer {
        origin: origin.origin.clone(),
        name: Some("Server".into()),
        theme: None,
        server_icon: None,
        emotes: Vec::new(),
        channels: Vec::new(),
        members: vec![
            member("me", "Me"),
            member("bob", "Bob"),
            member("carol", "Carol"),
            member("dave", "Dave"),
        ],
        membership: Some(member("me", "Me")),
        self_id: "me".into(),
        generation: 3,
        upload_max_bytes: 100 * 1024 * 1024,
        message_max_bytes: 4096,
        signed_out: false,
        removed: None,
        unavailable: None,
        chat: ChatData::default(),
    }
}

struct Options {
    origin: Origin,
}

fn state_with_server(
    cx: &mut gpui::TestAppContext,
    dir: &std::path::Path,
    reads: HashMap<String, i64>,
) -> (
    Entity<ShellState>,
    tokio::sync::mpsc::UnboundedReceiver<Command>,
) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let state = cx.new(|cx| {
        ShellState::new(
            sender,
            AudioSettings::default(),
            false,
            dir.to_path_buf(),
            reads,
            cx,
        )
    });
    let origin = Origin::parse("https://dm.example").unwrap();
    state.update(cx, |state, _cx| {
        let mut shell = server(&Options {
            origin: origin.clone(),
        });
        shell.chat.connection = Conn::Online(7);
        state.servers.push(shell);
        state.selected = Some(0);
        state.loaded = true;
    });
    (state, receiver)
}

fn tiny_attachment_png() -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
    let mut bytes = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

fn test_attachment(id: &str, kind: AttachmentKind) -> Attachment {
    let (extension, media_type, width, height) = match kind {
        AttachmentKind::Image => ("png", "image/png", Some(2), Some(2)),
        AttachmentKind::Audio => ("ogg", "audio/ogg", None, None),
        AttachmentKind::Video => ("webm", "video/webm", None, None),
        AttachmentKind::File => ("zip", "application/zip", None, None),
    };
    Attachment {
        id: id.to_owned(),
        kind,
        name: format!("{id}.{extension}"),
        media_type: media_type.to_owned(),
        size_bytes: 1234,
        url: format!("/v1/attachments/{id}"),
        width,
        height,
    }
}

fn test_draft(id: &str, kind: AttachmentKind) -> AttachmentDraft {
    let (extension, media_type, width, height) = match kind {
        AttachmentKind::Image => ("png", "image/png", Some(2), Some(2)),
        AttachmentKind::Audio => ("ogg", "audio/ogg", None, None),
        AttachmentKind::Video => ("mp4", "video/mp4", None, None),
        AttachmentKind::File => ("zip", "application/zip", None, None),
    };
    AttachmentDraft {
        id: format!("uploaded-{id}"),
        kind,
        name: format!("{id}.{extension}"),
        media_type: media_type.to_owned(),
        size_bytes: 1234,
        width,
        height,
    }
}

fn attached_text_message(
    id: i64,
    channel_id: &str,
    body: &str,
    attachments: Vec<Attachment>,
    expires_in_ms: Option<i64>,
) -> VisibleMessage {
    VisibleMessage::from(TextMessage {
        id,
        channel_id: channel_id.to_owned(),
        author_id: "bob".to_owned(),
        author_name: "Bob".to_owned(),
        body: body.to_owned(),
        sent_at_unix_ms: Some(1_700_000_000_000 + id),
        edited_at_unix_ms: None,
        expires_in_ms,
        reply_to: None,
        mentions: Vec::new(),
        attachments,
        preview: None,
    })
}

fn attached_direct_message(
    id: i64,
    body: &str,
    attachments: Vec<Attachment>,
    expires_in_ms: Option<i64>,
) -> DirectVisible {
    DirectVisible::from(DirectMessage {
        id,
        conversation_id: "c-bob".to_owned(),
        author_id: "bob".to_owned(),
        author_name: "Bob".to_owned(),
        body: body.to_owned(),
        sent_at_unix_ms: Some(1_700_000_000_000 + id),
        edited_at_unix_ms: None,
        expires_in_ms,
        reply_to: None,
        attachments,
        preview: None,
    })
}

fn flush_commands(receiver: &mut tokio::sync::mpsc::UnboundedReceiver<Command>) {
    while receiver.try_recv().is_ok() {}
}

#[test]
fn window_bounds_file_validation_and_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    assert!(load_window_bounds(dir.path()).is_none());
    std::fs::write(dir.path().join("window.json"), b"not json").unwrap();
    assert!(load_window_bounds(dir.path()).is_none());
    std::fs::write(
        dir.path().join("window.json"),
        br#"{"x":10.0,"y":20.0,"width":200.0,"height":600.0}"#,
    )
    .unwrap();
    assert!(load_window_bounds(dir.path()).is_none());
    std::fs::write(
        dir.path().join("window.json"),
        br#"{"x":10.0,"y":20.0,"width":900.0,"height":600.0}"#,
    )
    .unwrap();
    let bounds = load_window_bounds(dir.path()).unwrap();
    assert_eq!(bounds.origin, point(px(10.0), px(20.0)));
    assert_eq!(bounds.size, size(px(900.0), px(600.0)));
}
