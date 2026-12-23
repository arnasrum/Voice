use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct JoinRequest {
    pub invite: String,
    pub username: String,
    pub password: String,
    pub display_name: String,
}

#[derive(Serialize, Deserialize)]
pub struct SignInRequest {
    pub username: String,
    pub password: String,
}

#[derive(Serialize, Deserialize)]
pub struct ResetPasswordRequest {
    pub username: String,
    pub reset_token: String,
    pub password: String,
}

fn default_upload_max_bytes() -> u64 {
    100 * 1024 * 1024
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Emote {
    pub id: String,
    pub name: String,
    pub url: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Home {
    pub server_name: String,
    pub membership: Membership,
    pub members: Vec<Membership>,
    pub channels: Vec<Channel>,
    pub server_icon: Option<String>,
    pub theme: Option<ServerTheme>,
    #[serde(default = "default_upload_max_bytes")]
    pub upload_max_bytes: u64,
    #[serde(default)]
    pub emotes: Vec<Emote>,
    #[serde(default)]
    pub channel_summaries: Vec<ChannelSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Membership {
    pub id: String,
    pub display_name: String,
    pub username: Option<String>,
    pub is_admin: bool,
    pub avatar: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServerTheme {
    pub accent: String,
    pub background: String,
    pub surface: String,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
pub struct AdminGrantRequest {
    pub is_admin: bool,
}

#[derive(Serialize, Deserialize)]
pub struct AdminResetTokenRequest {
    pub membership_id: String,
}

#[derive(Serialize, Deserialize)]
pub struct AdminResetTokenResponse {
    pub token: String,
    pub expires_in_hours: i32,
}

#[derive(Serialize, Deserialize)]
pub struct UpgradeRequest {
    pub username: String,
    pub password: String,
}

#[derive(Serialize, Deserialize)]
pub struct ChangeDisplayNameRequest {
    pub display_name: String,
}

#[derive(Serialize, Deserialize)]
pub struct CreateChannelRequest {
    pub name: String,
    pub kind: ChannelKind,
}

#[derive(Serialize, Deserialize)]
pub struct RenameChannelRequest {
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub kind: ChannelKind,
    pub archived: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelKind {
    Text,
    Voice,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ErrorResponse {
    pub message: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReplyPreview {
    pub id: i64,
    pub author_id: String,
    pub author_name: String,
    pub excerpt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at_unix_ms: Option<i64>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ChannelSummary {
    pub channel_id: String,
    pub latest_message_id: Option<i64>,
    pub latest_mention_id: Option<i64>,
    #[serde(default)]
    pub last_read_message_id: Option<i64>,
    #[serde(default)]
    pub unread_count: u32,
    #[serde(default)]
    pub mention_count: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentKind {
    Image,
    Audio,
    Video,
    File,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AttachmentSettings {
    pub upload_max_bytes: u64,
    pub storage_max_bytes: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    pub id: String,
    pub kind: AttachmentKind,
    pub name: String,
    pub media_type: String,
    pub size_bytes: u64,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPreview {
    pub url: String,
    pub domain: String,
    pub title: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AttachmentDraft {
    pub id: String,
    pub kind: AttachmentKind,
    pub name: String,
    pub media_type: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TextMessage {
    pub id: i64,
    pub channel_id: String,
    pub author_id: String,
    pub author_name: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at_unix_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at_unix_ms: Option<i64>,
    pub expires_in_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<ReplyPreview>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<LinkPreview>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectMessage {
    pub id: i64,
    pub conversation_id: String,
    pub author_id: String,
    pub author_name: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at_unix_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_at_unix_ms: Option<i64>,
    pub expires_in_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<ReplyPreview>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<LinkPreview>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DirectConversation {
    pub id: String,
    /// The other participant's display identity.
    pub member: Membership,
    /// False once the other participant has been removed.
    pub available: bool,
    pub last_message: Option<DirectMessage>,
    #[serde(default)]
    pub last_read_message_id: Option<i64>,
    #[serde(default)]
    pub unread_count: u32,
    #[serde(default)]
    pub mention_count: u32,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TextRequest {
    ClearSelection,
    Read {
        channel_id: String,
        before: Option<i64>,
    },
    Send {
        channel_id: String,
        send_id: String,
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to_id: Option<i64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mentions: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<String>,
    },
    Edit {
        channel_id: String,
        message_id: i64,
        request_id: String,
        body: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mentions: Vec<String>,
    },
    Delete {
        channel_id: String,
        message_id: i64,
        request_id: String,
    },
    Reconcile {
        send_ids: Vec<String>,
    },
    DirectOpen {
        member_id: String,
    },
    DirectList,
    DirectRead {
        conversation_id: String,
        before: Option<i64>,
    },
    DirectSend {
        conversation_id: String,
        send_id: String,
        body: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to_id: Option<i64>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<String>,
    },
    DirectEdit {
        conversation_id: String,
        message_id: i64,
        request_id: String,
        body: String,
    },
    DirectDelete {
        conversation_id: String,
        message_id: i64,
        request_id: String,
    },
    MarkRead {
        channel_id: String,
        #[serde(default)]
        message_id: Option<i64>,
    },
    Typing {
        channel_id: String,
        typing: bool,
    },
    MarkUnread {
        channel_id: String,
        message_id: i64,
    },
    DirectTyping {
        conversation_id: String,
        typing: bool,
    },
    DirectMarkRead {
        conversation_id: String,
        #[serde(default)]
        message_id: Option<i64>,
    },
    DirectMarkUnread {
        conversation_id: String,
        message_id: i64,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TextEvent {
    SelectionCleared,
    History {
        channel_id: String,
        before: Option<i64>,
        messages: Vec<TextMessage>,
        has_more: bool,
    },
    Message {
        message: TextMessage,
    },
    Accepted {
        send_id: String,
        message: Option<TextMessage>,
    },
    Reconciled {
        confirmed: Vec<String>,
    },
    Rejected {
        send_id: Option<String>,
        message: String,
    },
    ReadMarkerRejected {
        channel_id: Option<String>,
        conversation_id: Option<String>,
        message: String,
    },
    Channels {
        channels: Vec<Channel>,
    },
    ChannelSummaries {
        channels: Vec<ChannelSummary>,
    },
    ChannelActivity {
        channel_id: String,
        message_id: i64,
        mentions_caller: bool,
        #[serde(default)]
        unread_count: u32,
        #[serde(default)]
        mention_count: u32,
        #[serde(default)]
        author_id: String,
        #[serde(default)]
        author_name: String,
        #[serde(default)]
        body: String,
    },
    Typing {
        channel_id: String,
        member_id: String,
        member_name: String,
        typing: bool,
    },
    DirectTyping {
        conversation_id: String,
        member_id: String,
        member_name: String,
        typing: bool,
    },
    TypingAccepted,
    VoicePresence {
        rooms: Vec<VoiceRoomPresence>,
    },
    OnlinePresence {
        members: Vec<String>,
    },
    DirectConversation {
        conversation: DirectConversation,
    },
    DirectConversations {
        conversations: Vec<DirectConversation>,
    },
    DirectConversationUpdated {
        conversation: DirectConversation,
    },
    DirectHistory {
        conversation_id: String,
        before: Option<i64>,
        messages: Vec<DirectMessage>,
        has_more: bool,
    },
    DirectAccepted {
        send_id: String,
        message: Option<DirectMessage>,
    },
    PreviewUpdated {
        channel_id: String,
        message_id: i64,
        preview: LinkPreview,
    },
    EditAccepted {
        request_id: String,
        message: TextMessage,
    },
    DeleteAccepted {
        request_id: String,
        channel_id: String,
        message_id: i64,
    },
    DirectEditAccepted {
        request_id: String,
        message: DirectMessage,
    },
    DirectDeleteAccepted {
        request_id: String,
        conversation_id: String,
        message_id: i64,
    },
    MutationRejected {
        request_id: String,
        message: String,
    },
    MessageEdited {
        message: TextMessage,
    },
    MessageDeleted {
        channel_id: String,
        message_id: i64,
        #[serde(default)]
        summary: Option<ChannelSummary>,
    },
    ChannelSummaryUpdated {
        summary: ChannelSummary,
    },
    DirectMessageEdited {
        message: DirectMessage,
    },
    DirectMessageDeleted {
        conversation_id: String,
        message_id: i64,
        last_message: Option<DirectMessage>,
        #[serde(default)]
        last_read_message_id: Option<i64>,
        #[serde(default)]
        unread_count: u32,
        #[serde(default)]
        mention_count: u32,
    },
    MembershipRemoved,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceParticipant {
    pub member_id: String,
    pub display_name: String,
    pub muted: bool,
    pub speaking: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceRoomPresence {
    pub channel_id: String,
    pub participants: Vec<VoiceParticipant>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VoiceRequest {
    Join { channel_id: String },
    Answer { sdp: String },
    SetMuted { muted: bool },
    Speaking { active: bool },
    Leave,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VoiceEvent {
    Offer { sdp: String },
    Ended { message: String },
}
