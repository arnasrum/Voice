use super::*;

// ffmpeg -f lavfi -i smptebars=size=320x180:rate=15 -frames:v 1 -an -c:v libvpx -pix_fmt yuv420p -f ivf bars.ivf
// Strip the 32-byte IVF header and 12-byte frame header, then prepend the VP8 RTP start byte (0x10).
const BARS: &[u8] = include_bytes!("bars-320x180.vp8-rtp");

#[tokio::test]
#[ignore = "requires disposable PostgreSQL, a running local server and TLS proxy, and a native viewer"]
async fn native_desktop_watches_vp8_pattern() -> Result<()> {
    let url = std::env::var("VOICE_NATIVE_WATCH_DATABASE_URL")
        .context("set VOICE_NATIVE_WATCH_DATABASE_URL to the local server's disposable database")?;
    let store = Store::connect(&url).await?;
    let room_name = format!("VP8 Bars {}", &Uuid::new_v4().simple().to_string()[..8]);
    let room = store.create_channel(&room_name, ChannelKind::Voice).await?;
    let member = member(&store, "color-bars").await?;
    let mut publisher =
        Client::join("127.0.0.1:18080".parse()?, &member, &room.id, Some(PUBLISH)).await?;
    publisher.request(VoiceRequest::SetMuted { muted: true })?;
    publisher.request(VoiceRequest::StartScreenShare)?;
    let share = publisher.share().await?;
    assert_eq!(share.member_id, member.id);
    let sender = publisher.screen_sender.clone().context("not a publisher")?;
    let invite = Secret::generate().map_err(|err| anyhow::anyhow!("test invite: {err}"))?;
    let invite_id = store.create_invite(&invite.digest, 1).await?;
    eprintln!(
        "For the next 120s: use a disposable desktop profile, join https://localhost:18443 (certificate must cover localhost) with one-time invite {}, join voice room '{room_name}', then Watch {}. Expect static color bars at 16:9; try Stop watching and Watch again, then leave it open to see the share end.",
        invite.value, share.display_name,
    );
    let result = async {
        let mut pace = time::interval(Duration::from_micros(66_667));
        pace.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        let end = time::sleep(Duration::from_secs(120));
        tokio::pin!(end);
        let mut requested = false;
        loop {
            tokio::select! {
                _ = &mut end => break,
                _ = pace.tick() => {
                    publisher.video_packet(&share.id, Bytes::from_static(BARS), true).await?;
                    publisher.timestamp = publisher.timestamp.wrapping_add(6000);
                }
                report = sender.read_rtcp() => {
                    if !requested && report?.0.iter().any(|packet| packet.as_any().is::<PictureLossIndication>()) {
                        eprintln!("Viewer keyframe request received; check the native video pane.");
                        requested = true;
                    }
                }
                incoming = publisher.events.recv() => match incoming {
                    Some(VoiceEvent::ScreenState { share: None, .. }) => anyhow::bail!("share stopped before the fixture finished"),
                    Some(VoiceEvent::Ended { message } | VoiceEvent::ScreenError { message }) => anyhow::bail!("{message}"),
                    Some(_) => {}
                    None => anyhow::bail!("publisher signaling closed"),
                }
            }
        }
        publisher.request(VoiceRequest::StopScreenShare { share_id: share.id })?;
        publisher.cleared().await?;
        anyhow::ensure!(requested, "no viewer requested a keyframe");
        Ok(())
    }
    .await;
    store.revoke_invite(invite_id).await?;
    result
}
