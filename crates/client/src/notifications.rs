use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};

use gpui::{App, SharedString, SystemNotification, SystemNotificationResponse, Window};
use serde::{Deserialize, Serialize};
use voice_protocol::{ChannelSummary, DirectConversation};

use crate::api::Origin;

pub const APP_NAME: &str = "Voice";
const EXCERPT_CHARS: usize = 160;
const TRACKER_CAPACITY: usize = 1024;
const DOCK_BADGE_LIMIT: u32 = 99;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationLevel {
    All,
    #[default]
    MentionsAndDms,
    Muted,
}

impl NotificationLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All messages",
            Self::MentionsAndDms => "Mentions and DMs",
            Self::Muted => "Muted",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ConversationTarget {
    Channel(String),
    Direct(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerNotificationPreferences {
    #[serde(default)]
    pub level: NotificationLevel,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub channels: BTreeMap<String, NotificationLevel>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub directs: BTreeMap<String, NotificationLevel>,
}

impl ServerNotificationPreferences {
    fn is_empty(&self) -> bool {
        self.level == NotificationLevel::default()
            && self.channels.is_empty()
            && self.directs.is_empty()
    }

    fn override_level(&self, target: &ConversationTarget) -> Option<NotificationLevel> {
        match target {
            ConversationTarget::Channel(id) => self.channels.get(id),
            ConversationTarget::Direct(id) => self.directs.get(id),
        }
        .copied()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationPreferences {
    #[serde(default)]
    pub servers: BTreeMap<String, ServerNotificationPreferences>,
}

impl NotificationPreferences {
    fn server_level_for(&self, origin: &str) -> NotificationLevel {
        self.servers
            .get(origin)
            .map_or_else(NotificationLevel::default, |server| server.level)
    }

    fn override_level_for(
        &self,
        origin: &str,
        target: &ConversationTarget,
    ) -> Option<NotificationLevel> {
        self.servers
            .get(origin)
            .and_then(|server| server.override_level(target))
    }

    fn effective_level_for(&self, origin: &str, target: &ConversationTarget) -> NotificationLevel {
        self.override_level_for(origin, target)
            .unwrap_or_else(|| self.server_level_for(origin))
    }

    pub fn server_level(&self, origin: &Origin) -> NotificationLevel {
        self.server_level_for(origin.as_str())
    }

    pub fn set_server_level(&mut self, origin: &Origin, level: NotificationLevel) {
        if level == NotificationLevel::default() {
            if let Some(server) = self.servers.get_mut(origin.as_str()) {
                server.level = level;
                if server.is_empty() {
                    self.servers.remove(origin.as_str());
                }
            }
            return;
        }
        self.servers
            .entry(origin.as_str().to_owned())
            .or_default()
            .level = level;
    }

    pub fn conversation_override(
        &self,
        origin: &Origin,
        target: &ConversationTarget,
    ) -> Option<NotificationLevel> {
        self.override_level_for(origin.as_str(), target)
    }

    #[cfg(test)]
    pub fn effective_level(
        &self,
        origin: &Origin,
        target: &ConversationTarget,
    ) -> NotificationLevel {
        self.effective_level_for(origin.as_str(), target)
    }

    pub fn set_conversation_level(
        &mut self,
        origin: &Origin,
        target: &ConversationTarget,
        level: NotificationLevel,
    ) {
        let server = self.servers.entry(origin.as_str().to_owned()).or_default();
        match target {
            ConversationTarget::Channel(id) => server.channels.insert(id.clone(), level),
            ConversationTarget::Direct(id) => server.directs.insert(id.clone(), level),
        };
    }

    pub fn clear_conversation_level(&mut self, origin: &Origin, target: &ConversationTarget) {
        let Some(server) = self.servers.get_mut(origin.as_str()) else {
            return;
        };
        match target {
            ConversationTarget::Channel(id) => server.channels.remove(id),
            ConversationTarget::Direct(id) => server.directs.remove(id),
        };
        if server.is_empty() {
            self.servers.remove(origin.as_str());
        }
    }

    pub fn migrate_origin(&mut self, old: &Origin, new: &Origin) {
        if let Some(preferences) = self.servers.remove(old.as_str()) {
            self.servers.insert(new.as_str().to_owned(), preferences);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub enum NotificationPermission {
    #[default]
    NotDetermined,
    Authorized,
    Provisional,
    Denied,
    Unavailable,
}

impl NotificationPermission {
    pub fn can_deliver(self) -> bool {
        matches!(self, Self::Authorized | Self::Provisional)
    }
}

pub struct PermissionState {
    slot: Arc<Mutex<NotificationPermission>>,
}

impl PermissionState {
    pub fn new() -> Self {
        Self {
            slot: Arc::new(Mutex::new(platform::initial_permission())),
        }
    }

    pub fn current(&self) -> NotificationPermission {
        *self
            .slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn refresh(&self) {
        platform::refresh_permission(&self.slot);
    }

    pub fn request(&self) {
        platform::request_permission(&self.slot);
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ptr::NonNull;
    use std::sync::{Arc, Mutex};

    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2::runtime::Bool;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::{NSBundle, NSError, NSString};
    use objc2_user_notifications::{
        UNAuthorizationOptions, UNAuthorizationStatus, UNNotificationSettings,
        UNUserNotificationCenter,
    };

    use super::NotificationPermission;

    fn in_app_bundle() -> bool {
        let bundle = NSBundle::mainBundle();
        bundle.bundleIdentifier().is_some()
            && bundle
                .bundleURL()
                .path()
                .is_some_and(|path| path.to_string().ends_with(".app"))
    }

    pub(super) fn initial_permission() -> NotificationPermission {
        if in_app_bundle() {
            NotificationPermission::NotDetermined
        } else {
            NotificationPermission::Unavailable
        }
    }

    fn store(slot: &Arc<Mutex<NotificationPermission>>, permission: NotificationPermission) {
        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = permission;
    }

    fn permission_from_status(status: UNAuthorizationStatus) -> NotificationPermission {
        if status == UNAuthorizationStatus::Authorized || status == UNAuthorizationStatus::Ephemeral
        {
            NotificationPermission::Authorized
        } else if status == UNAuthorizationStatus::Provisional {
            NotificationPermission::Provisional
        } else if status == UNAuthorizationStatus::Denied {
            NotificationPermission::Denied
        } else if status == UNAuthorizationStatus::NotDetermined {
            NotificationPermission::NotDetermined
        } else {
            NotificationPermission::Unavailable
        }
    }

    pub(super) fn refresh_permission(slot: &Arc<Mutex<NotificationPermission>>) {
        if !in_app_bundle() {
            store(slot, NotificationPermission::Unavailable);
            return;
        }
        let slot = slot.clone();
        let completion = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
            // SAFETY: the notification center passes a valid settings object to its handler.
            let status = unsafe { settings.as_ref() }.authorizationStatus();
            store(&slot, permission_from_status(status));
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .getNotificationSettingsWithCompletionHandler(&completion);
    }

    pub(super) fn request_permission(slot: &Arc<Mutex<NotificationPermission>>) {
        if !in_app_bundle() {
            store(slot, NotificationPermission::Unavailable);
            return;
        }
        let slot = slot.clone();
        let completion = RcBlock::new(move |granted: Bool, error: *mut NSError| {
            let permission = if error.is_null() && granted.as_bool() {
                NotificationPermission::Authorized
            } else if error.is_null() {
                NotificationPermission::Denied
            } else {
                NotificationPermission::Unavailable
            };
            store(&slot, permission);
        });
        UNUserNotificationCenter::currentNotificationCenter()
            .requestAuthorizationWithOptions_completionHandler(
                UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
                &completion,
            );
    }

    pub(super) fn set_dock_badge(label: Option<&str>) {
        if !in_app_bundle() {
            return;
        }
        let Some(main_thread) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(main_thread);
        let tile = app.dockTile();
        let badge = label.map(NSString::from_str);
        tile.setBadgeLabel(badge.as_deref());
        tile.display();
    }
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
mod platform {
    use std::sync::{Arc, Mutex};

    use super::NotificationPermission;

    // Desktop notification services on Linux and Windows have no app-level
    // authorization prompt; GPUI posts to the platform service.
    pub(super) fn initial_permission() -> NotificationPermission {
        NotificationPermission::Authorized
    }

    pub(super) fn refresh_permission(slot: &Arc<Mutex<NotificationPermission>>) {
        store(slot, NotificationPermission::Authorized);
    }

    pub(super) fn request_permission(slot: &Arc<Mutex<NotificationPermission>>) {
        store(slot, NotificationPermission::Authorized);
    }

    pub(super) fn set_dock_badge(_: Option<&str>) {}

    fn store(slot: &Arc<Mutex<NotificationPermission>>, permission: NotificationPermission) {
        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = permission;
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
mod platform {
    use std::sync::{Arc, Mutex};

    use super::NotificationPermission;

    pub(super) fn initial_permission() -> NotificationPermission {
        NotificationPermission::Unavailable
    }

    pub(super) fn refresh_permission(_: &Arc<Mutex<NotificationPermission>>) {}

    pub(super) fn request_permission(_: &Arc<Mutex<NotificationPermission>>) {}

    pub(super) fn set_dock_badge(_: Option<&str>) {}
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IncomingNotification {
    pub origin: String,
    pub server_name: String,
    pub target: ConversationTarget,
    /// Channel name for channels, or the other participant's name for DMs.
    pub conversation_name: String,
    pub message_id: i64,
    pub author_id: String,
    pub author_name: String,
    pub body: String,
    /// True when the message mentions the current membership.
    pub mentions_self: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationContext {
    pub self_id: String,
    pub app_active: bool,
    /// The conversation currently open, if any.
    pub selected: Option<ConversationTarget>,
    /// False when the membership is removed, signed out, or the server is offline/loading.
    pub membership_active: bool,
    /// False for missing channels and unavailable or removed direct conversations.
    pub target_available: bool,
    pub channel_archived: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuppressionReason {
    OwnMessage,
    MembershipUnavailable,
    TargetUnavailable,
    ArchivedChannel,
    Muted,
    NotMentioned,
    ConversationSelected,
    Duplicate,
    PermissionDenied,
    PermissionUnavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotificationCandidate {
    pub origin: String,
    pub target: ConversationTarget,
    pub message_id: i64,
    pub title: String,
    pub body: String,
    pub tag: String,
    pub mentions_self: bool,
}

impl NotificationCandidate {
    pub fn delivery_key(&self) -> DeliveryKey {
        DeliveryKey {
            origin: self.origin.clone(),
            target: self.target.clone(),
            message_id: self.message_id,
        }
    }

    pub fn system_notification(&self) -> SystemNotification {
        SystemNotification {
            tag: SharedString::from(self.tag.clone()),
            title: SharedString::from(self.title.clone()),
            body: SharedString::from(self.body.clone()),
            actions: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DeliveryKey {
    pub origin: String,
    pub target: ConversationTarget,
    pub message_id: i64,
}

#[derive(Debug)]
pub struct DeliveryTracker {
    seen: HashSet<DeliveryKey>,
    order: VecDeque<DeliveryKey>,
    capacity: usize,
}

impl DeliveryTracker {
    pub fn new(capacity: usize) -> Self {
        Self {
            seen: HashSet::new(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    /// Returns true the first time a key is seen, false for duplicates.
    pub fn record(&mut self, key: DeliveryKey) -> bool {
        if !self.seen.insert(key.clone()) {
            return false;
        }
        self.order.push_back(key);
        while self.order.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.seen.remove(&oldest);
            }
        }
        true
    }
}

impl Default for DeliveryTracker {
    fn default() -> Self {
        Self::new(TRACKER_CAPACITY)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FocusRequest {
    pub origin: String,
    pub target: ConversationTarget,
}

impl FocusRequest {
    pub fn tag(&self) -> String {
        let (kind, id) = match &self.target {
            ConversationTarget::Channel(id) => ("channel", id),
            ConversationTarget::Direct(id) => ("dm", id),
        };
        format!("voice|{}|{kind}|{id}", self.origin)
    }

    pub fn from_tag(tag: &str) -> Option<Self> {
        let mut parts = tag.splitn(4, '|');
        if parts.next()? != "voice" {
            return None;
        }
        let origin = parts.next()?;
        let kind = parts.next()?;
        let id = parts.next()?;
        if origin.is_empty() || id.is_empty() {
            return None;
        }
        let target = match kind {
            "channel" => ConversationTarget::Channel(id.to_owned()),
            "dm" => ConversationTarget::Direct(id.to_owned()),
            _ => return None,
        };
        Some(Self {
            origin: origin.to_owned(),
            target,
        })
    }
}

pub fn focus_request_from_response(response: &SystemNotificationResponse) -> Option<FocusRequest> {
    FocusRequest::from_tag(&response.tag)
}

pub fn evaluate_notification(
    event: &IncomingNotification,
    context: &NotificationContext,
    preferences: &NotificationPreferences,
) -> Result<NotificationCandidate, SuppressionReason> {
    if event.author_id == context.self_id {
        return Err(SuppressionReason::OwnMessage);
    }
    if !context.membership_active {
        return Err(SuppressionReason::MembershipUnavailable);
    }
    if !context.target_available {
        return Err(SuppressionReason::TargetUnavailable);
    }
    let is_channel = matches!(&event.target, ConversationTarget::Channel(_));
    if is_channel && context.channel_archived {
        return Err(SuppressionReason::ArchivedChannel);
    }
    let level = preferences.effective_level_for(&event.origin, &event.target);
    if level == NotificationLevel::Muted {
        return Err(SuppressionReason::Muted);
    }
    if is_channel && !event.mentions_self && level != NotificationLevel::All {
        return Err(SuppressionReason::NotMentioned);
    }
    if context.app_active && context.selected.as_ref() == Some(&event.target) {
        return Err(SuppressionReason::ConversationSelected);
    }

    let tag = FocusRequest {
        origin: event.origin.clone(),
        target: event.target.clone(),
    }
    .tag();
    Ok(NotificationCandidate {
        origin: event.origin.clone(),
        target: event.target.clone(),
        message_id: event.message_id,
        title: notification_title(event),
        body: excerpt(&event.body),
        tag,
        mentions_self: event.mentions_self,
    })
}

pub struct NotificationManager {
    preferences: NotificationPreferences,
    tracker: DeliveryTracker,
    permission: PermissionState,
}

impl NotificationManager {
    pub fn new(preferences: NotificationPreferences) -> Self {
        Self {
            preferences,
            tracker: DeliveryTracker::default(),
            permission: PermissionState::new(),
        }
    }

    pub fn preferences(&self) -> &NotificationPreferences {
        &self.preferences
    }

    pub fn set_preferences(&mut self, preferences: NotificationPreferences) {
        self.preferences = preferences;
    }

    pub fn permission(&self) -> NotificationPermission {
        self.permission.current()
    }

    #[cfg(test)]
    pub fn set_permission_for_test(&mut self, permission: NotificationPermission) {
        *self
            .permission
            .slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = permission;
    }

    pub fn refresh_permission(&self) {
        self.permission.refresh();
    }

    pub fn request_permission(&self) {
        self.permission.request();
    }

    pub fn evaluate(
        &mut self,
        event: &IncomingNotification,
        context: &NotificationContext,
    ) -> Result<NotificationCandidate, SuppressionReason> {
        let candidate = evaluate_notification(event, context, &self.preferences)?;
        if !self.tracker.record(candidate.delivery_key()) {
            return Err(SuppressionReason::Duplicate);
        }
        Ok(candidate)
    }

    /// Evaluates suppression, records the delivery, and posts through GPUI's
    /// system notification wrapper unless the OS permission is denied or
    /// unavailable. A not-determined permission asks the OS and attempts the
    /// notification; denied/unavailable installs stay fully usable.
    pub fn deliver(
        &mut self,
        app: &mut App,
        event: &IncomingNotification,
        context: &NotificationContext,
    ) -> Result<NotificationCandidate, SuppressionReason> {
        let candidate = self.evaluate(event, context)?;
        let permission = self.permission.current();
        if permission.can_deliver() {
            app.show_system_notification(candidate.system_notification());
            return Ok(candidate);
        }
        match permission {
            NotificationPermission::Denied => Err(SuppressionReason::PermissionDenied),
            NotificationPermission::Unavailable => Err(SuppressionReason::PermissionUnavailable),
            NotificationPermission::NotDetermined => {
                self.permission.request();
                app.show_system_notification(candidate.system_notification());
                Ok(candidate)
            }
            NotificationPermission::Authorized | NotificationPermission::Provisional => {
                unreachable!()
            }
        }
    }
}

fn notification_title(event: &IncomingNotification) -> String {
    let author = if event.author_name.is_empty() {
        "Someone"
    } else {
        event.author_name.as_str()
    };
    match &event.target {
        ConversationTarget::Channel(_) => {
            let channel = if event.conversation_name.is_empty() {
                "channel"
            } else {
                event.conversation_name.as_str()
            };
            if event.server_name.is_empty() {
                format!("{author} in #{channel}")
            } else {
                format!("{author} in #{channel} · {}", event.server_name)
            }
        }
        ConversationTarget::Direct(_) => {
            if event.server_name.is_empty() {
                author.to_owned()
            } else {
                format!("{author} · {}", event.server_name)
            }
        }
    }
}

fn excerpt(body: &str) -> String {
    body.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(EXCERPT_CHARS)
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UnreadCounts {
    pub unread: u32,
    pub mentions: u32,
}

impl UnreadCounts {
    pub fn from_summaries<'a>(
        channels: impl IntoIterator<Item = &'a ChannelSummary>,
        conversations: impl IntoIterator<Item = &'a DirectConversation>,
    ) -> Self {
        let mut counts = Self::default();
        for summary in channels {
            counts.unread = counts.unread.saturating_add(summary.unread_count);
            counts.mentions = counts.mentions.saturating_add(summary.mention_count);
        }
        for conversation in conversations {
            if !conversation.available {
                continue;
            }
            counts.unread = counts.unread.saturating_add(conversation.unread_count);
            counts.mentions = counts.mentions.saturating_add(conversation.mention_count);
        }
        counts
    }

    pub fn saturating_add(self, other: Self) -> Self {
        Self {
            unread: self.unread.saturating_add(other.unread),
            mentions: self.mentions.saturating_add(other.mentions),
        }
    }

    pub fn total(counts: impl IntoIterator<Item = Self>) -> Self {
        counts
            .into_iter()
            .fold(Self::default(), Self::saturating_add)
    }

    pub fn badge_state(self) -> BadgeState {
        let unread = self.unread;
        let mentions = self.mentions;
        let title = match (unread, mentions) {
            (0, 0) => APP_NAME.to_owned(),
            (unread, 0) => format!("{APP_NAME} ({unread} unread)"),
            (0, mentions) => format!("{APP_NAME} ({})", mention_count(mentions)),
            (unread, mentions) => {
                format!("{APP_NAME} ({unread} unread, {})", mention_count(mentions))
            }
        };
        let dock_badge = if unread == 0 {
            None
        } else if unread > DOCK_BADGE_LIMIT {
            Some(format!("{DOCK_BADGE_LIMIT}+"))
        } else {
            Some(unread.to_string())
        };
        BadgeState { title, dock_badge }
    }
}

fn mention_count(count: u32) -> String {
    if count == 1 {
        "1 mention".to_owned()
    } else {
        format!("{count} mentions")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadgeState {
    pub title: String,
    pub dock_badge: Option<String>,
}

impl Default for BadgeState {
    fn default() -> Self {
        UnreadCounts::default().badge_state()
    }
}

/// Updates the window title and (on macOS) the dock badge. Clearing happens
/// when the counts drop to zero.
pub fn apply_badge_state(window: &mut Window, state: &BadgeState) {
    window.set_window_title(&state.title);
    platform::set_dock_badge(state.dock_badge.as_deref());
}

#[cfg(test)]
mod tests {
    use super::*;
    use voice_protocol::Membership;

    fn origin() -> Origin {
        Origin::parse("https://voice.example").unwrap()
    }

    fn channel_event(id: i64, channel_id: &str, mentions_self: bool) -> IncomingNotification {
        IncomingNotification {
            origin: "https://voice.example/".to_owned(),
            server_name: "Example".to_owned(),
            target: ConversationTarget::Channel(channel_id.to_owned()),
            conversation_name: "general".to_owned(),
            message_id: id,
            author_id: "bob".to_owned(),
            author_name: "Bob".to_owned(),
            body: "  hello\n  world  ".to_owned(),
            mentions_self,
        }
    }

    fn direct_event(id: i64, conversation_id: &str) -> IncomingNotification {
        IncomingNotification {
            origin: "https://voice.example/".to_owned(),
            server_name: "Example".to_owned(),
            target: ConversationTarget::Direct(conversation_id.to_owned()),
            conversation_name: "Carol".to_owned(),
            message_id: id,
            author_id: "carol".to_owned(),
            author_name: "Carol".to_owned(),
            body: "hi there".to_owned(),
            mentions_self: false,
        }
    }

    fn context() -> NotificationContext {
        NotificationContext {
            self_id: "me".to_owned(),
            app_active: false,
            selected: None,
            membership_active: true,
            target_available: true,
            channel_archived: false,
        }
    }

    #[test]
    fn server_and_conversation_levels_follow_overrides() {
        let origin = origin();
        let channel = ConversationTarget::Channel("general".to_owned());
        let direct = ConversationTarget::Direct("dm-1".to_owned());
        let mut preferences = NotificationPreferences::default();
        assert_eq!(
            preferences.server_level(&origin),
            NotificationLevel::MentionsAndDms
        );
        assert_eq!(
            preferences.effective_level(&origin, &channel),
            NotificationLevel::MentionsAndDms
        );
        assert_eq!(preferences.conversation_override(&origin, &channel), None);

        preferences.set_server_level(&origin, NotificationLevel::All);
        assert_eq!(
            preferences.effective_level(&origin, &channel),
            NotificationLevel::All
        );
        preferences.set_conversation_level(&origin, &channel, NotificationLevel::Muted);
        assert_eq!(
            preferences.conversation_override(&origin, &channel),
            Some(NotificationLevel::Muted)
        );
        assert_eq!(
            preferences.effective_level(&origin, &channel),
            NotificationLevel::Muted
        );
        assert_eq!(
            preferences.effective_level(&origin, &direct),
            NotificationLevel::All
        );

        preferences.clear_conversation_level(&origin, &channel);
        assert_eq!(
            preferences.effective_level(&origin, &channel),
            NotificationLevel::All
        );

        preferences.set_conversation_level(&origin, &direct, NotificationLevel::Muted);
        preferences.set_server_level(&origin, NotificationLevel::MentionsAndDms);
        assert_eq!(
            preferences.effective_level(&origin, &direct),
            NotificationLevel::Muted
        );
        preferences.clear_conversation_level(&origin, &direct);
        assert!(preferences.servers.is_empty());
    }

    #[test]
    fn own_messages_archived_channels_missing_memberships_and_dms_are_suppressed() {
        let preferences = NotificationPreferences::default();
        let channel = channel_event(1, "general", true);
        let mut context = context();

        let own = IncomingNotification {
            author_id: "me".to_owned(),
            ..channel.clone()
        };
        assert_eq!(
            evaluate_notification(&own, &context, &preferences),
            Err(SuppressionReason::OwnMessage)
        );

        context.membership_active = false;
        assert_eq!(
            evaluate_notification(&channel, &context, &preferences),
            Err(SuppressionReason::MembershipUnavailable)
        );
        context.membership_active = true;

        context.target_available = false;
        assert_eq!(
            evaluate_notification(&channel, &context, &preferences),
            Err(SuppressionReason::TargetUnavailable)
        );
        context.target_available = true;

        context.channel_archived = true;
        assert_eq!(
            evaluate_notification(&channel, &context, &preferences),
            Err(SuppressionReason::ArchivedChannel)
        );
        assert!(
            evaluate_notification(&direct_event(2, "dm-1"), &context, &preferences).is_ok(),
            "archived channel state does not suppress a DM"
        );
        context.channel_archived = false;

        let direct = direct_event(3, "dm-1");
        context.target_available = false;
        assert_eq!(
            evaluate_notification(&direct, &context, &preferences),
            Err(SuppressionReason::TargetUnavailable)
        );
    }

    #[test]
    fn levels_control_unmentioned_mentions_and_direct_messages() {
        let origin = origin();
        let channel = ConversationTarget::Channel("general".to_owned());
        let direct = ConversationTarget::Direct("dm-1".to_owned());
        let mut preferences = NotificationPreferences::default();
        let context = context();

        assert_eq!(
            evaluate_notification(&channel_event(1, "general", false), &context, &preferences),
            Err(SuppressionReason::NotMentioned)
        );
        assert!(
            evaluate_notification(&channel_event(2, "general", true), &context, &preferences)
                .is_ok()
        );
        assert!(evaluate_notification(&direct_event(3, "dm-1"), &context, &preferences).is_ok());

        preferences.set_server_level(&origin, NotificationLevel::All);
        assert!(
            evaluate_notification(&channel_event(4, "general", false), &context, &preferences)
                .is_ok()
        );

        preferences.set_server_level(&origin, NotificationLevel::Muted);
        assert_eq!(
            evaluate_notification(&channel_event(5, "general", true), &context, &preferences),
            Err(SuppressionReason::Muted)
        );
        assert_eq!(
            evaluate_notification(&direct_event(6, "dm-1"), &context, &preferences),
            Err(SuppressionReason::Muted)
        );

        preferences.set_server_level(&origin, NotificationLevel::All);
        preferences.set_conversation_level(&origin, &direct, NotificationLevel::Muted);
        preferences.set_conversation_level(&origin, &channel, NotificationLevel::All);
        assert_eq!(
            evaluate_notification(&direct_event(7, "dm-1"), &context, &preferences),
            Err(SuppressionReason::Muted)
        );
        assert!(
            evaluate_notification(&channel_event(8, "general", false), &context, &preferences)
                .is_ok()
        );

        preferences.set_conversation_level(&origin, &channel, NotificationLevel::Muted);
        assert_eq!(
            evaluate_notification(&channel_event(9, "general", true), &context, &preferences),
            Err(SuppressionReason::Muted)
        );
    }

    #[test]
    fn active_selected_conversation_is_suppressed_but_inactive_or_unselected_notifies() {
        let preferences = NotificationPreferences::default();
        let event = channel_event(1, "general", true);
        let mut context = context();
        context.app_active = true;
        context.selected = Some(ConversationTarget::Channel("general".to_owned()));
        assert_eq!(
            evaluate_notification(&event, &context, &preferences),
            Err(SuppressionReason::ConversationSelected)
        );

        context.app_active = false;
        assert!(evaluate_notification(&event, &context, &preferences).is_ok());

        context.app_active = true;
        context.selected = Some(ConversationTarget::Channel("other".to_owned()));
        assert!(evaluate_notification(&event, &context, &preferences).is_ok());

        let direct = direct_event(2, "dm-1");
        context.selected = Some(ConversationTarget::Direct("dm-1".to_owned()));
        assert_eq!(
            evaluate_notification(&direct, &context, &preferences),
            Err(SuppressionReason::ConversationSelected)
        );
    }

    #[test]
    fn duplicate_deliveries_are_suppressed_and_suppressed_events_are_not_recorded() {
        let mut manager = NotificationManager::new(NotificationPreferences::default());
        let event = channel_event(10, "general", true);
        let mut context = context();
        context.app_active = true;
        context.selected = Some(ConversationTarget::Channel("general".to_owned()));
        assert_eq!(
            manager.evaluate(&event, &context).map(|_| ()),
            Err(SuppressionReason::ConversationSelected)
        );

        context.selected = None;
        let first = manager.evaluate(&event, &context).unwrap();
        assert_eq!(first.message_id, 10);
        assert_eq!(
            manager.evaluate(&event, &context).map(|_| ()),
            Err(SuppressionReason::Duplicate)
        );

        let next_message = channel_event(11, "general", true);
        assert!(manager.evaluate(&next_message, &context).is_ok());

        let other_channel = channel_event(10, "random", true);
        assert!(manager.evaluate(&other_channel, &context).is_ok());

        let mut other_origin = channel_event(10, "general", true);
        other_origin.origin = "https://other.example/".to_owned();
        assert!(manager.evaluate(&other_origin, &context).is_ok());
    }

    #[test]
    fn candidate_copy_tag_and_focus_round_trip() {
        let preferences = NotificationPreferences::default();
        let context = context();
        let channel = channel_event(42, "general", true);
        let candidate = evaluate_notification(&channel, &context, &preferences).unwrap();
        assert_eq!(candidate.title, "Bob in #general · Example");
        assert_eq!(candidate.body, "hello world");
        assert_eq!(
            FocusRequest::from_tag(&candidate.tag),
            Some(FocusRequest {
                origin: "https://voice.example/".to_owned(),
                target: ConversationTarget::Channel("general".to_owned()),
            })
        );

        let direct = direct_event(43, "dm-1");
        let candidate = evaluate_notification(&direct, &context, &preferences).unwrap();
        assert_eq!(candidate.title, "Carol · Example");
        assert_eq!(
            FocusRequest::from_tag(&candidate.tag),
            Some(FocusRequest {
                origin: "https://voice.example/".to_owned(),
                target: ConversationTarget::Direct("dm-1".to_owned()),
            })
        );
        assert_eq!(FocusRequest::from_tag("other|x|channel|y"), None);
        assert_eq!(FocusRequest::from_tag("voice|x|unknown|y"), None);
        assert_eq!(FocusRequest::from_tag("voice|x|channel|"), None);
    }

    #[cfg(any(target_os = "linux", target_os = "windows"))]
    #[test]
    fn desktop_notifications_are_available_without_permission_prompt() {
        assert_eq!(
            NotificationManager::new(NotificationPreferences::default()).permission(),
            NotificationPermission::Authorized
        );
    }

    #[test]
    fn permission_states_gate_delivery() {
        assert!(NotificationPermission::Authorized.can_deliver());
        assert!(NotificationPermission::Provisional.can_deliver());
        assert!(!NotificationPermission::NotDetermined.can_deliver());
        assert!(!NotificationPermission::Denied.can_deliver());
        assert!(!NotificationPermission::Unavailable.can_deliver());
    }

    fn membership(id: &str) -> Membership {
        Membership {
            id: id.to_owned(),
            display_name: "Member".to_owned(),
            username: None,
            is_admin: false,
            avatar: None,
        }
    }

    fn summary(channel_id: &str, unread: u32, mentions: u32) -> ChannelSummary {
        ChannelSummary {
            channel_id: channel_id.to_owned(),
            latest_message_id: None,
            latest_mention_id: None,
            last_read_message_id: None,
            unread_count: unread,
            mention_count: mentions,
        }
    }

    fn conversation(id: &str, available: bool, unread: u32, mentions: u32) -> DirectConversation {
        DirectConversation {
            id: id.to_owned(),
            member: membership("other"),
            available,
            last_message: None,
            last_read_message_id: None,
            unread_count: unread,
            mention_count: mentions,
        }
    }

    #[test]
    fn unread_counts_aggregate_channel_summaries_and_available_dms() {
        let channels = [summary("a", 2, 1), summary("b", 3, 0)];
        let conversations = [
            conversation("dm-1", true, 4, 0),
            conversation("dm-2", false, 10, 10),
        ];
        let server = UnreadCounts::from_summaries(&channels, &conversations);
        assert_eq!(
            server,
            UnreadCounts {
                unread: 9,
                mentions: 1
            }
        );
        let totals = UnreadCounts::total([
            server,
            UnreadCounts {
                unread: u32::MAX,
                mentions: 2,
            },
        ]);
        assert_eq!(totals.unread, u32::MAX);
        assert_eq!(totals.mentions, 3);
    }

    #[test]
    fn badge_state_reports_unread_and_mentions_and_clears() {
        let cleared = UnreadCounts::default().badge_state();
        assert_eq!(cleared.title, "Voice");
        assert_eq!(cleared.dock_badge, None);
        assert_eq!(BadgeState::default(), cleared);

        let unread = UnreadCounts {
            unread: 3,
            mentions: 0,
        }
        .badge_state();
        assert_eq!(unread.title, "Voice (3 unread)");
        assert_eq!(unread.dock_badge.as_deref(), Some("3"));

        let mention = UnreadCounts {
            unread: 3,
            mentions: 1,
        }
        .badge_state();
        assert_eq!(mention.title, "Voice (3 unread, 1 mention)");
        assert_eq!(mention.dock_badge.as_deref(), Some("3"));

        let many = UnreadCounts {
            unread: 5,
            mentions: 2,
        }
        .badge_state();
        assert_eq!(many.title, "Voice (5 unread, 2 mentions)");

        let capped = UnreadCounts {
            unread: 120,
            mentions: 0,
        }
        .badge_state();
        assert_eq!(capped.title, "Voice (120 unread)");
        assert_eq!(capped.dock_badge.as_deref(), Some("99+"));
    }

    #[test]
    fn level_labels_are_user_facing() {
        assert_eq!(NotificationLevel::All.label(), "All messages");
        assert_eq!(
            NotificationLevel::MentionsAndDms.label(),
            "Mentions and DMs"
        );
        assert_eq!(NotificationLevel::Muted.label(), "Muted");
    }
}
