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

#[derive(Debug, Serialize, Deserialize)]
pub struct Home {
    pub server_name: String,
    pub membership: Membership,
    pub members: Vec<Membership>,
    pub channels: Vec<Channel>,
    pub server_icon: Option<String>,
    pub theme: Option<ServerTheme>,
}

#[derive(Debug, Serialize, Deserialize)]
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TextMessage {
    pub id: i64,
    pub channel_id: String,
    pub author_id: String,
    pub author_name: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at_unix_ms: Option<i64>,
    pub expires_in_ms: Option<i64>,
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
    },
    Reconcile {
        send_ids: Vec<String>,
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
    Channels {
        channels: Vec<Channel>,
    },
    VoicePresence {
        rooms: Vec<VoiceRoomPresence>,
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
