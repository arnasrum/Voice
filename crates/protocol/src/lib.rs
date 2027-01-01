use serde::{Deserialize, Serialize};

pub mod impairment;
pub mod media_stats;
pub mod reorder;

/// Release version baked into both binaries, overridable for build-then-tag releases.
pub const APP_VERSION: &str = match option_env!("VOICE_APP_VERSION") {
    Some(version) if !version.is_empty() => version,
    _ => env!("CARGO_PKG_VERSION"),
};
/// Current wire/API protocol version.
pub const PROTOCOL_VERSION: u32 = 1;
/// Oldest client protocol this server accepts.
pub const MINIMUM_CLIENT_PROTOCOL_VERSION: u32 = 1;
/// Oldest client release this server accepts.
pub const MINIMUM_CLIENT_VERSION: &str = APP_VERSION;
/// Oldest server protocol this client accepts.
pub const MINIMUM_SERVER_PROTOCOL_VERSION: u32 = 1;
pub const PROTOCOL_HEADER: &str = "x-voice-protocol";
pub const CLIENT_VERSION_HEADER: &str = "x-voice-client-version";

/// Optional build identifier baked in with `VOICE_BUILD_SHA` or `VOICE_BUILD_ID`.
pub fn build_id() -> Option<&'static str> {
    option_env!("VOICE_BUILD_SHA").or(option_env!("VOICE_BUILD_ID"))
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServerVersion {
    pub server_version: String,
    pub protocol_version: u32,
    pub minimum_client_protocol: u32,
    pub minimum_client_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
}

impl ServerVersion {
    pub fn current() -> Self {
        Self {
            server_version: APP_VERSION.to_owned(),
            protocol_version: PROTOCOL_VERSION,
            minimum_client_protocol: MINIMUM_CLIENT_PROTOCOL_VERSION,
            minimum_client_version: MINIMUM_CLIENT_VERSION.to_owned(),
            build: build_id().map(str::to_owned),
        }
    }

    pub fn compatibility(
        &self,
        client_protocol: u32,
        client_version: Option<&str>,
    ) -> Compatibility {
        let client_too_old = client_protocol < self.minimum_client_protocol
            || client_version.is_some_and(|version| {
                !client_version_supported(version, &self.minimum_client_version)
            });
        if client_too_old {
            return Compatibility::ClientUpdateRequired(format!(
                "This server is Voice {} (protocol {}) and requires Voice {} or newer (protocol {}+). This client is Voice {} (protocol {}). Update Voice before continuing.",
                self.server_version,
                self.protocol_version,
                self.minimum_client_version,
                self.minimum_client_protocol,
                client_version.unwrap_or("unknown"),
                client_protocol,
            ));
        }
        if client_protocol > self.protocol_version
            || self.protocol_version < MINIMUM_SERVER_PROTOCOL_VERSION
        {
            return Compatibility::ServerUpdateRequired(format!(
                "This server is Voice {} (protocol {}), but this client is Voice {} (protocol {}). Ask the host to update the server.",
                self.server_version,
                self.protocol_version,
                client_version.unwrap_or("unknown"),
                client_protocol,
            ));
        }
        Compatibility::Compatible
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatibilityAction {
    UpdateClient,
    UpdateServer,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Compatibility {
    Compatible,
    ClientUpdateRequired(String),
    ServerUpdateRequired(String),
}

impl Compatibility {
    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Compatible => None,
            Self::ClientUpdateRequired(message) | Self::ServerUpdateRequired(message) => {
                Some(message)
            }
        }
    }

    pub fn action(&self) -> Option<CompatibilityAction> {
        match self {
            Self::Compatible => None,
            Self::ClientUpdateRequired(_) => Some(CompatibilityAction::UpdateClient),
            Self::ServerUpdateRequired(_) => Some(CompatibilityAction::UpdateServer),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProtocolErrorResponse {
    pub message: String,
    pub server_version: String,
    pub protocol_version: u32,
    pub minimum_client_protocol: u32,
    pub minimum_client_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_protocol: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<CompatibilityAction>,
}

fn client_version_supported(client_version: &str, minimum: &str) -> bool {
    let Some(client) = parse_stable_version(client_version) else {
        return false;
    };
    let Some(minimum) = parse_stable_version(minimum) else {
        return false;
    };
    client >= minimum
}

fn parse_stable_version(raw: &str) -> Option<(u64, u64, u64)> {
    let raw = raw.trim().trim_start_matches('v');
    let mut parts = raw.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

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

fn default_message_max_bytes() -> u64 {
    4096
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
    #[serde(default = "default_message_max_bytes")]
    pub message_max_bytes: u64,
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
pub struct CreateInviteRequest {
    pub expires_in_hours: i32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CreatedInvite {
    pub id: String,
    pub code: String,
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
    #[serde(default = "default_message_max_bytes")]
    pub message_max_bytes: u64,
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

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MessageSearchHit {
    /// Set for a text channel hit; mutually exclusive with conversation_id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    /// Set for a direct message hit; mutually exclusive with channel_id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    pub message_id: i64,
    pub author_id: String,
    pub author_name: String,
    /// Bounded excerpt of the matching message body (max 240 chars).
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at_unix_ms: Option<i64>,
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
    Search {
        request_id: String,
        query: String,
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
    SearchResults {
        request_id: String,
        query: String,
        results: Vec<MessageSearchHit>,
    },
    SearchRejected {
        request_id: String,
        message: String,
    },
    MembershipRemoved,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceParticipant {
    pub member_id: String,
    pub display_name: String,
    pub muted: bool,
    pub speaking: bool,
    #[serde(default)]
    pub sharing_screen: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub camera: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VoiceRoomPresence {
    pub channel_id: String,
    pub participants: Vec<VoiceParticipant>,
}

/// Each VP8 RTP packet carries the 16 network-order bytes of its share UUID.
pub const SCREEN_SHARE_RTP_EXTENSION: &str = "urn:voice:screen-share-id";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScreenCapabilities {
    pub publish: bool,
    pub watch: bool,
    pub audio: bool,
}

impl ScreenCapabilities {
    pub fn is_empty(&self) -> bool {
        !self.publish && !self.watch && !self.audio
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenShare {
    pub id: String,
    pub member_id: String,
    pub display_name: String,
    #[serde(default)]
    pub audio: bool,
}

/// Camera video carries the 16 network-order bytes of its camera-session UUID
/// in this RTP header extension.
pub const CAMERA_RTP_EXTENSION: &str = "urn:voice:camera-id";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraCapabilities {
    pub publish: bool,
    pub watch: bool,
}

impl CameraCapabilities {
    pub fn is_empty(&self) -> bool {
        !self.publish && !self.watch
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraInfo {
    pub id: String,
    pub member_id: String,
    pub display_name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct E2eeMember {
    pub member_id: String,
    pub display_name: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VoiceRequest {
    Join {
        channel_id: String,
        #[serde(default, skip_serializing_if = "ScreenCapabilities::is_empty")]
        screen: ScreenCapabilities,
        #[serde(default, skip_serializing_if = "CameraCapabilities::is_empty")]
        camera: CameraCapabilities,
        #[serde(default, skip_serializing_if = "is_false")]
        e2ee: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        audio_feedback: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        screen_feedback: bool,
    },
    Answer {
        sdp: String,
    },
    SetMuted {
        muted: bool,
    },
    Speaking {
        active: bool,
    },
    StartScreenShare,
    StopScreenShare {
        share_id: String,
    },
    WatchScreenShare {
        share_id: String,
    },
    UnwatchScreenShare {
        share_id: String,
    },
    StartCamera,
    StopCamera {
        camera_id: String,
    },
    WatchCamera {
        camera_id: String,
    },
    UnwatchCamera {
        camera_id: String,
    },
    E2eeKeyPackage {
        version: u64,
        package: Vec<u8>,
    },
    E2eeWelcome {
        version: u64,
        members: Vec<String>,
        welcome: Vec<u8>,
    },
    Leave,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum VoiceEvent {
    Offer {
        sdp: String,
    },
    ScreenCapabilities {
        screen: ScreenCapabilities,
    },
    ScreenState {
        share: Option<ScreenShare>,
        watching: Option<String>,
    },
    ScreenError {
        message: String,
    },
    CameraCapabilities {
        camera: CameraCapabilities,
    },
    CameraState {
        cameras: Vec<CameraInfo>,
        watching: Option<String>,
    },
    CameraError {
        message: String,
    },
    E2eeCapabilities {
        supported: bool,
    },
    E2eeRoster {
        version: u64,
        members: Vec<E2eeMember>,
        leader: Option<String>,
    },
    E2eeKeyPackage {
        version: u64,
        member_id: String,
        package: Vec<u8>,
    },
    E2eeWelcome {
        version: u64,
        from: String,
        members: Vec<String>,
        welcome: Vec<u8>,
    },
    E2eeError {
        message: String,
    },
    ListenerQuality {
        quality: media_stats::ListenerQuality,
    },
    /// Worst screen viewer's receiver-report quality for the member's own share.
    ScreenQuality {
        quality: media_stats::ListenerQuality,
    },
    Ended {
        message: String,
    },
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn current_version_describes_this_binary() {
        let version = ServerVersion::current();
        assert_eq!(version.server_version, APP_VERSION);
        assert_eq!(version.protocol_version, PROTOCOL_VERSION);
        assert_eq!(
            version.minimum_client_protocol,
            MINIMUM_CLIENT_PROTOCOL_VERSION
        );
        assert_eq!(version.minimum_client_version, APP_VERSION);
        assert_eq!(version.build, build_id().map(str::to_owned));
    }

    #[test]
    fn compatibility_reports_both_update_directions() {
        let version = ServerVersion {
            server_version: "0.8.0".into(),
            protocol_version: 2,
            minimum_client_protocol: 2,
            minimum_client_version: "0.8.0".into(),
            build: None,
        };
        let client = version.compatibility(1, Some("0.7.0"));
        assert!(matches!(client, Compatibility::ClientUpdateRequired(_)));
        assert!(client.message().unwrap().contains("Voice 0.7.0"));
        assert!(client.message().unwrap().contains("protocol 2"));

        let old_server = ServerVersion {
            server_version: "0.7.0".into(),
            protocol_version: 1,
            minimum_client_protocol: 1,
            minimum_client_version: "0.7.0".into(),
            build: None,
        };
        let server = old_server.compatibility(2, Some("0.8.0"));
        assert!(matches!(server, Compatibility::ServerUpdateRequired(_)));
        assert!(server.message().unwrap().contains("update the server"));

        assert_eq!(
            old_server.compatibility(1, Some("0.7.0")),
            Compatibility::Compatible
        );
        assert_eq!(
            old_server.compatibility(1, Some("0.8.0")),
            Compatibility::Compatible
        );
        assert!(matches!(
            old_server.compatibility(1, Some("0.6.0")),
            Compatibility::ClientUpdateRequired(_)
        ));
        assert!(matches!(
            old_server.compatibility(1, Some("invalid")),
            Compatibility::ClientUpdateRequired(_)
        ));
    }
}
