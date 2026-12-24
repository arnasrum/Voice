use std::{sync::Arc, time::Duration};

use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::TcpStream,
    sync::mpsc,
    task::JoinHandle,
    time::{self, Instant},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{
        Error, Message,
        client::IntoClientRequest,
        http::{HeaderName, HeaderValue, StatusCode, header::AUTHORIZATION},
        protocol::WebSocketConfig,
    },
};
use url::Url;
use voice_protocol::{
    CLIENT_VERSION_HEADER, Channel, ErrorResponse, PROTOCOL_HEADER, PROTOCOL_VERSION, TextEvent,
    TextRequest,
};

use crate::api::Origin;

pub enum Command {
    Reconnect,
    Request { epoch: u64, request: TextRequest },
}

pub enum Update {
    Connected { epoch: u64, channels: Vec<Channel> },
    Disconnected(String),
    Event(TextEvent),
    MembershipUnknown,
    MembershipLost,
}

pub struct Event {
    pub origin: Arc<Origin>,
    pub generation: u64,
    pub update: Update,
}

pub struct Session {
    pub generation: u64,
    commands: mpsc::UnboundedSender<Command>,
    task: JoinHandle<()>,
}

impl Session {
    pub fn start(
        origin: Arc<Origin>,
        token: &str,
        generation: u64,
        events: mpsc::UnboundedSender<Event>,
    ) -> Self {
        let (commands, requests) = mpsc::unbounded_channel();
        let endpoint = origin.text_endpoint();
        let authorization =
            HeaderValue::try_from(format!("Bearer {token}"))
                .ok()
                .map(|mut header| {
                    header.set_sensitive(true);
                    header
                });
        let updates = Updates {
            origin,
            generation,
            events,
        };
        let task = tokio::spawn(run(endpoint, authorization, requests, updates));
        Self {
            generation,
            commands,
            task,
        }
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Updates {
    origin: Arc<Origin>,
    generation: u64,
    events: mpsc::UnboundedSender<Event>,
}

impl Updates {
    fn send(&self, update: Update) -> bool {
        self.events
            .send(Event {
                origin: Arc::clone(&self.origin),
                generation: self.generation,
                update,
            })
            .is_ok()
    }
}

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(8);
const PING_INTERVAL: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(25);
const CLOSED: Failure = Failure::Offline("Text connection closed.");
const STALLED: Failure = Failure::Offline("Text connection did not respond in time.");
const UNEXPECTED: Failure = Failure::Offline("The server sent an unexpected text response.");

enum Failure {
    Offline(&'static str),
    Compatibility(String),
    MembershipUnknown,
    MembershipLost,
}

async fn run(
    endpoint: Url,
    authorization: Option<HeaderValue>,
    mut requests: mpsc::UnboundedReceiver<Command>,
    updates: Updates,
) {
    let mut epoch = 0;
    let mut backoff = BACKOFF_MIN;
    loop {
        let failure = match time::timeout(IO_TIMEOUT, open(&endpoint, authorization.as_ref())).await
        {
            Ok(Ok((mut socket, channels))) => {
                epoch += 1;
                if !updates.send(Update::Connected { epoch, channels }) {
                    return;
                }
                let start = Instant::now();
                let Some(failure) = exchange(&mut socket, epoch, &mut requests, &updates).await
                else {
                    return;
                };
                if start.elapsed() >= BACKOFF_MAX {
                    backoff = BACKOFF_MIN;
                }
                failure
            }
            Ok(Err(failure)) => failure,
            Err(_) => STALLED,
        };
        let message = match failure {
            Failure::Offline(message) => message.to_owned(),
            Failure::Compatibility(message) => {
                let _ = updates.send(Update::Disconnected(message));
                return;
            }
            Failure::MembershipUnknown => {
                let _ = updates.send(Update::MembershipUnknown);
                return;
            }
            Failure::MembershipLost => {
                let _ = updates.send(Update::MembershipLost);
                return;
            }
        };
        if !updates.send(Update::Disconnected(message)) {
            return;
        }
        let delay = time::sleep(backoff);
        tokio::pin!(delay);
        loop {
            tokio::select! {
                _ = &mut delay => break,
                command = requests.recv() => match command {
                    Some(Command::Reconnect) => break,
                    // A request from a closed connection never goes out on the next one.
                    Some(Command::Request { .. }) => {},
                    None => return,
                },
            }
        }
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

async fn open(
    endpoint: &Url,
    authorization: Option<&HeaderValue>,
) -> Result<(Socket, Vec<Channel>), Failure> {
    let mut request = endpoint
        .as_str()
        .into_client_request()
        .map_err(|_| UNEXPECTED)?;
    request
        .headers_mut()
        .insert(AUTHORIZATION, authorization.ok_or(UNEXPECTED)?.clone());
    request.headers_mut().insert(
        HeaderName::from_static(PROTOCOL_HEADER),
        HeaderValue::from_str(&PROTOCOL_VERSION.to_string()).map_err(|_| UNEXPECTED)?,
    );
    request.headers_mut().insert(
        HeaderName::from_static(CLIENT_VERSION_HEADER),
        HeaderValue::from_static(env!("CARGO_PKG_VERSION")),
    );
    let config = WebSocketConfig::default()
        .max_message_size(Some(4 * 1024 * 1024))
        .max_frame_size(Some(4 * 1024 * 1024));
    // The async connector performs one upgrade without following redirects. Rustls
    // verifies the hostname and certificate against system trust roots.
    let (mut socket, _) = connect_async_with_config(request, Some(config), false)
        .await
        .map_err(|error| match error {
            Error::Http(response) => match response.status() {
                StatusCode::UNAUTHORIZED => Failure::MembershipUnknown,
                StatusCode::GONE => Failure::MembershipLost,
                StatusCode::UPGRADE_REQUIRED => {
                    let message = response
                        .body()
                        .as_deref()
                        .and_then(|body| serde_json::from_slice::<ErrorResponse>(body).ok())
                        .map(|error| error.message)
                        .filter(|message| !message.is_empty())
                        .unwrap_or_else(|| {
                            "This server requires a different Voice version. Update Voice or ask the host to update the server.".to_owned()
                        });
                    Failure::Compatibility(message)
                }
                _ => Failure::Offline("The server refused the text connection."),
            },
            _ => Failure::Offline("Could not connect to text securely. Check the server address, certificate, and your connection."),
        })?;
    while let Some(frame) = socket.next().await {
        match frame.map_err(|_| CLOSED)? {
            Message::Text(text) => {
                return match decode(&text)? {
                    TextEvent::Channels { channels } => Ok((socket, channels)),
                    TextEvent::MembershipRemoved => Err(Failure::MembershipLost),
                    _ => Err(UNEXPECTED),
                };
            }
            Message::Ping(_) => socket.flush().await.map_err(|_| CLOSED)?,
            Message::Pong(_) => {}
            Message::Close(_) => break,
            _ => return Err(UNEXPECTED),
        }
    }
    Err(CLOSED)
}

async fn exchange(
    socket: &mut Socket,
    epoch: u64,
    requests: &mut mpsc::UnboundedReceiver<Command>,
    updates: &Updates,
) -> Option<Failure> {
    let mut heartbeat = time::interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    heartbeat.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let idle = time::sleep(IDLE_TIMEOUT);
    tokio::pin!(idle);
    loop {
        tokio::select! {
            _ = &mut idle => return Some(STALLED),
            _ = heartbeat.tick() => {
                if let Err(failure) = write(socket, Message::Ping(Default::default())).await {
                    return Some(failure);
                }
            }
            command = requests.recv() => match command? {
                Command::Request { epoch: expected, request } if expected == epoch => {
                    let Ok(body) = serde_json::to_string(&request) else { return Some(UNEXPECTED) };
                    if let Err(failure) = write(socket, Message::Text(body.into())).await {
                        return Some(failure);
                    }
                }
                _ => {},
            },
            frame = socket.next() => {
                idle.as_mut().reset(Instant::now() + IDLE_TIMEOUT);
                match frame {
                    Some(Ok(Message::Text(text))) => match decode(&text) {
                        Ok(TextEvent::MembershipRemoved) => return Some(Failure::MembershipLost),
                        Ok(event) => if !updates.send(Update::Event(event)) { return None; },
                        Err(failure) => return Some(failure),
                    },
                    Some(Ok(Message::Ping(_))) => match time::timeout(IO_TIMEOUT, socket.flush()).await {
                        Ok(Ok(())) => {},
                        Ok(Err(_)) => return Some(CLOSED),
                        Err(_) => return Some(STALLED),
                    },
                    Some(Ok(Message::Pong(_))) => {},
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return Some(CLOSED),
                    Some(Ok(_)) => return Some(UNEXPECTED),
                }
            }
        }
    }
}

fn decode(text: &str) -> Result<TextEvent, Failure> {
    serde_json::from_str(text).map_err(|_| UNEXPECTED)
}

async fn write(socket: &mut Socket, frame: Message) -> Result<(), Failure> {
    time::timeout(IO_TIMEOUT, socket.send(frame))
        .await
        .map_err(|_| STALLED)?
        .map_err(|_| CLOSED)
}
