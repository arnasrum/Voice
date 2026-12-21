use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct JoinRequest {
    pub invite: String,
    pub display_name: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Home {
    pub server_name: String,
    pub membership: Membership,
    pub channels: Vec<Channel>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Membership {
    pub id: String,
    pub display_name: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    pub kind: ChannelKind,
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
