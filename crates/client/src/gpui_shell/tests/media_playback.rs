use super::*;

#[gpui::test]
fn member_gain_clamps_emits_and_is_scoped_by_server(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
    let other = Origin::parse("https://other.example").unwrap();
    state.update(cx, |state, cx| {
        assert_eq!(state.member_gain(&origin, "bob"), 1.0);
        state.set_member_gain(origin.clone(), "bob".into(), 9.0, cx);
        assert_eq!(state.member_gain(&origin, "bob"), 2.0);
        assert_eq!(state.member_gain(&other, "bob"), 1.0);
        assert!(matches!(
            receiver.try_recv(),
            Ok(Command::SetMemberGain(cmd_origin, member, gain))
                if cmd_origin == origin && member == "bob" && gain == 2.0
        ));
        state.set_member_gain(origin.clone(), "bob".into(), 0.0, cx);
        assert_eq!(state.member_gain(&origin, "bob"), 0.0);
        state.set_member_gain(origin.clone(), "bob".into(), f32::NAN, cx);
        assert_eq!(state.member_gain(&origin, "bob"), 1.0);
    });
}

#[test]
fn slider_pointer_maps_to_zero_one_and_two_gain() {
    assert_eq!(slider_gain_from_x(10.0, 10.0, 100.0), 0.0);
    assert!((slider_gain_from_x(60.0, 10.0, 100.0) - 1.0).abs() < 1e-6);
    assert_eq!(slider_gain_from_x(110.0, 10.0, 100.0), 2.0);
    assert_eq!(slider_gain_from_x(5.0, 10.0, 100.0), 0.0);
    assert_eq!(slider_gain_from_x(200.0, 10.0, 100.0), 2.0);
    assert_eq!(slider_gain_from_x(10.0, 10.0, 0.0), 1.0);
}

#[test]
fn media_slider_fraction_clamps_and_formats_time() {
    assert_eq!(slider_fraction_from_x(10.0, 10.0, 100.0), 0.0);
    assert_eq!(slider_fraction_from_x(60.0, 10.0, 100.0), 0.5);
    assert_eq!(slider_fraction_from_x(110.0, 10.0, 100.0), 1.0);
    assert_eq!(slider_fraction_from_x(200.0, 10.0, 100.0), 1.0);
    assert_eq!(slider_fraction_from_x(60.0, 10.0, 0.0), 0.0);
    assert_eq!(format_media_time(0), "0:00");
    assert_eq!(format_media_time(65_000), "1:05");
    assert_eq!(format_media_time(3_661_000), "1:01:01");
}

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

static FAKE_AUDIO_STOPS: AtomicUsize = AtomicUsize::new(0);
static FAKE_AUDIO_FINISHED: AtomicBool = AtomicBool::new(false);

struct FakeAudioControl;

impl media::AudioControl for FakeAudioControl {
    fn pause(&self) {}
    fn resume(&self) {}
    fn stop(&self) {
        FAKE_AUDIO_STOPS.fetch_add(1, Ordering::SeqCst);
    }
    fn finished(&self) -> bool {
        FAKE_AUDIO_FINISHED.load(Ordering::SeqCst)
    }
    fn take_error(&self) -> Option<String> {
        None
    }
}

fn fake_audio_start(_bytes: Vec<u8>, _volume: f32) -> Result<Box<dyn media::AudioControl>, String> {
    Ok(Box::new(FakeAudioControl))
}

static FAKE_SLIDER_DURATION_MS: AtomicU64 = AtomicU64::new(10_000);
static FAKE_SLIDER_POSITION_MS: AtomicU64 = AtomicU64::new(2_500);
static FAKE_SLIDER_SEEK_MS: AtomicU64 = AtomicU64::new(u64::MAX);
static FAKE_SLIDER_VOLUME_BITS: AtomicU32 = AtomicU32::new(0);

struct SliderAudioControl;

impl media::AudioControl for SliderAudioControl {
    fn pause(&self) {}
    fn resume(&self) {}
    fn stop(&self) {}
    fn finished(&self) -> bool {
        false
    }
    fn take_error(&self) -> Option<String> {
        None
    }
    fn position(&self) -> Duration {
        Duration::from_millis(FAKE_SLIDER_POSITION_MS.load(Ordering::SeqCst))
    }
    fn duration(&self) -> Option<Duration> {
        Some(Duration::from_millis(
            FAKE_SLIDER_DURATION_MS.load(Ordering::SeqCst),
        ))
    }
    fn seek(&self, position: Duration) {
        let ms = position.as_millis() as u64;
        FAKE_SLIDER_SEEK_MS.store(ms, Ordering::SeqCst);
        FAKE_SLIDER_POSITION_MS.store(ms, Ordering::SeqCst);
    }
    fn set_volume(&self, volume: f32) {
        FAKE_SLIDER_VOLUME_BITS.store(volume.to_bits(), Ordering::SeqCst);
    }
}

fn slider_audio_start(
    _bytes: Vec<u8>,
    volume: f32,
) -> Result<Box<dyn media::AudioControl>, String> {
    FAKE_SLIDER_VOLUME_BITS.store(volume.to_bits(), Ordering::SeqCst);
    Ok(Box::new(SliderAudioControl))
}

fn failing_audio_start(
    _bytes: Vec<u8>,
    _volume: f32,
) -> Result<Box<dyn media::AudioControl>, String> {
    Err("No audio output".to_owned())
}

struct AsyncErrorAudio;

impl media::AudioControl for AsyncErrorAudio {
    fn pause(&self) {}
    fn resume(&self) {}
    fn stop(&self) {}
    fn finished(&self) -> bool {
        true
    }
    fn take_error(&self) -> Option<String> {
        Some("Audio device lost".to_owned())
    }
}

fn async_error_audio_start(
    _bytes: Vec<u8>,
    _volume: f32,
) -> Result<Box<dyn media::AudioControl>, String> {
    Ok(Box::new(AsyncErrorAudio))
}

fn fake_video_open(
    _path: &std::path::Path,
    _keep: Arc<media::TempVideoFile>,
) -> Result<media::OpenVideo, String> {
    Ok(media::OpenVideo::default())
}

fn failing_video_open(
    _path: &std::path::Path,
    _keep: Arc<media::TempVideoFile>,
) -> Result<media::OpenVideo, String> {
    Err("No video player".to_owned())
}

fn exiting_video_open(
    _path: &std::path::Path,
    _keep: Arc<media::TempVideoFile>,
) -> Result<media::OpenVideo, String> {
    Ok(media::OpenVideo::errored(
        "The default video player failed.",
    ))
}

static HELD_VIDEO: std::sync::Mutex<Option<Arc<media::TempVideoFile>>> =
    std::sync::Mutex::new(None);

fn holding_video_open(
    _path: &std::path::Path,
    keep: Arc<media::TempVideoFile>,
) -> Result<media::OpenVideo, String> {
    *HELD_VIDEO.lock().unwrap() = Some(keep);
    Ok(media::OpenVideo::default())
}

fn test_webm() -> Vec<u8> {
    b"\x1a\x45\xdf\xa3webm".to_vec()
}

#[gpui::test]
fn image_fetch_is_same_origin_decoded_and_failures_degrade(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let mut evil = test_attachment("evil", AttachmentKind::Image);
    evil.url = "https://evil.example/image.png".into();
    let image_one = test_attachment("img1", AttachmentKind::Image);
    let image_two = test_attachment("img2", AttachmentKind::Image);
    state.update(cx, |state, _cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                attached_text_message(
                    1,
                    "general",
                    "",
                    vec![image_one.clone(), image_two.clone(), evil.clone()],
                    None,
                ),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        flush_commands(&mut receiver);
        state.ensure_attachment_images();
    });
    let mut fetched = HashSet::new();
    while let Ok(command) = receiver.try_recv() {
        match command {
            Command::FetchAttachment {
                origin: command_origin,
                attachment_id,
                kind,
                url,
            } => {
                assert!(command_origin == origin);
                assert_eq!(kind, AttachmentKind::Image);
                assert!(url.starts_with('/'));
                fetched.insert(attachment_id);
            }
            _ => panic!("unexpected command while prefetching images"),
        }
    }
    assert_eq!(fetched.len(), 2);
    assert!(!fetched.contains("evil"));
    let evil_key = attachment_media_key(&origin, "evil");
    assert!(state.read_with(cx, |state, _| {
        state.media_image_failed.contains(&evil_key)
    }));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "img1".into(),
                kind: AttachmentKind::Image,
                result: Ok(tiny_attachment_png()),
            },
            cx,
        );
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "img2".into(),
                kind: AttachmentKind::Image,
                result: Ok(b"not a png".to_vec()),
            },
            cx,
        );
    });
    cx.run_until_parked();
    state.update(cx, |state, _cx| {
        let rows = state.attachment_rows(
            &origin,
            &[image_one.clone(), image_two.clone(), evil.clone()],
        );
        assert!(rows[0].image.is_some());
        assert!(!rows[0].image_failed);
        assert!(rows[1].image.is_none());
        assert!(rows[1].image_failed);
        assert!(rows[2].image_failed);
    });
}

#[gpui::test]
fn audio_slider_seeks_clamps_volume_and_exposes_progress(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let audio = test_attachment("slider-a", AttachmentKind::Audio);
    FAKE_SLIDER_DURATION_MS.store(10_000, Ordering::SeqCst);
    FAKE_SLIDER_POSITION_MS.store(2_500, Ordering::SeqCst);
    FAKE_SLIDER_SEEK_MS.store(u64::MAX, Ordering::SeqCst);
    FAKE_SLIDER_VOLUME_BITS.store(0, Ordering::SeqCst);
    state.update(cx, |state, cx| {
        state.audio_starter = slider_audio_start;
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![audio.clone()], None),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        flush_commands(&mut receiver);
        state.ensure_attachment_images();
        state.set_attachment_audio_volume(&origin, "slider-a", 0.25, cx);
        assert!(
            receiver.try_recv().is_err(),
            "changing volume must not fetch audio"
        );
        state.toggle_attachment_audio(origin.clone(), audio.clone(), cx);
        state.set_attachment_audio_volume(&origin, "slider-a", 0.5, cx);
    });
    match receiver.try_recv() {
        Ok(Command::FetchAttachment { attachment_id, .. }) => {
            assert_eq!(attachment_id, "slider-a");
        }
        _ => panic!("expected explicit audio fetch"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "slider-a".into(),
                kind: AttachmentKind::Audio,
                result: Ok(b"slider-audio".to_vec()),
            },
            cx,
        );
        let rows = state.attachment_rows(&origin, std::slice::from_ref(&audio));
        assert_eq!(rows[0].audio_duration_ms, Some(10_000));
        assert_eq!(rows[0].audio_position_ms, Some(2_500));
        assert_eq!(rows[0].audio_volume, 0.5);
        assert_eq!(
            f32::from_bits(FAKE_SLIDER_VOLUME_BITS.load(Ordering::SeqCst)),
            0.5
        );
        assert!(
            state.periodic_tick(cx),
            "playing audio must keep redrawing the time slider"
        );
        state.seek_attachment_audio(&origin, "slider-a", 0.5, cx);
        let rows = state.attachment_rows(&origin, std::slice::from_ref(&audio));
        assert_eq!(rows[0].audio_position_ms, Some(5_000));
        state.set_attachment_audio_volume(&origin, "slider-a", 1.7, cx);
        assert_eq!(
            f32::from_bits(FAKE_SLIDER_VOLUME_BITS.load(Ordering::SeqCst)),
            1.0
        );
        state.set_attachment_audio_volume(&origin, "slider-a", 0.35, cx);
        let rows = state.attachment_rows(&origin, std::slice::from_ref(&audio));
        assert_eq!(rows[0].audio_volume, 0.35);
    });
    assert_eq!(FAKE_SLIDER_SEEK_MS.load(Ordering::SeqCst), 5_000);
    assert_eq!(
        f32::from_bits(FAKE_SLIDER_VOLUME_BITS.load(Ordering::SeqCst)),
        0.35
    );
}

#[cfg(debug_assertions)]
struct MediaTestView(Entity<ShellState>);

#[cfg(debug_assertions)]
impl Render for MediaTestView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}

#[cfg(debug_assertions)]
#[gpui::test]
fn rendered_mp4_plays_and_replays_inline_without_opening_another_window(
    cx: &mut gpui::TestAppContext,
) {
    cx.executor().allow_parking(); // libmpv wakes the app from its worker thread.
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let mp4 = |id| Attachment {
        media_type: "video/mp4".into(),
        name: "inline.mp4".into(),
        ..test_attachment(id, AttachmentKind::Video)
    };
    let audio = test_attachment("dm-audio", AttachmentKind::Audio);
    let origin = state.update(cx, |state, cx| {
        state.video_opener = |_, _| panic!("MP4 must not use the system player");
        state.servers[0].theme = Some(ServerTheme {
            accent: "#000000".into(),
            background: "#ffffff".into(),
            surface: "#ffffff".into(),
            text: "#000000".into(),
        });
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        state.select_channel("general".into(), cx);
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![mp4("inline-clip")], None),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        flush_commands(&mut commands);
        state.servers[0].origin.clone()
    });
    let window = cx.add_window(|_, _| MediaTestView(state.clone()));
    let mut view = gpui::VisualTestContext::from_window(*window, cx);
    let click = |view: &mut gpui::VisualTestContext, selector| {
        let at = view
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing rendered control {selector}"))
            .center();
        view.simulate_mouse_move(at, None, gpui::Modifiers::none());
        view.simulate_click(at, gpui::Modifiers::none());
    };
    view.run_until_parked();
    assert!(
        commands.try_recv().is_err(),
        "rendering must not fetch the MP4"
    );
    assert!(view.debug_bounds("inline-mp4-player").is_none());
    let play = |view: &mut gpui::VisualTestContext,
                commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
                selector,
                id| {
        click(view, selector);
        assert!(
            matches!(
                commands.try_recv(),
                Ok(Command::FetchAttachment { kind: AttachmentKind::Video, attachment_id, .. })
                    if attachment_id == id
            ),
            "Play must fetch {id}"
        );
    };
    play(
        &mut view,
        &mut commands,
        "video-play-0-1-inline-clip",
        "inline-clip",
    );
    let fetch_complete = |cx: &mut gpui::TestAppContext, id: &str| {
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: id.into(),
                    kind: AttachmentKind::Video,
                    result: Ok(include_bytes!("../../../tests/fixtures/inline.mp4").to_vec()),
                },
                cx,
            );
        });
    };
    fetch_complete(cx, "inline-clip");
    let wait_for = |view: &mut gpui::VisualTestContext, stage, ready: &mut dyn FnMut() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            view.run_until_parked();
            if ready() {
                break;
            }
            assert!(Instant::now() < deadline, "MP4 failed to reach {stage}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let shows_red = |cx: &gpui::TestAppContext| {
        state.read_with(cx, |state, app| {
            state.inline_video.as_ref().is_some_and(|(_, player)| {
                let player = player.read(app);
                assert_eq!(player.error, None);
                let center = ((video::HEIGHT / 2 * video::WIDTH + video::WIDTH / 2) * 4) as usize;
                player
                    .frame
                    .as_ref()
                    .is_some_and(|frame| frame.as_bytes(0).unwrap()[center + 2] > 180)
            })
        })
    };
    wait_for(&mut view, "first red frame", &mut || shows_red(cx));
    let frame = view.debug_bounds("inline-video-frame").unwrap();
    assert!(frame.size.width >= px(240.0) && frame.size.height > px(0.0));
    for selector in ["video-seek", "video-volume"] {
        let slider = view.debug_bounds(selector).unwrap();
        assert!(
            slider.bottom() <= frame.top(),
            "{selector} overlaps the video frame"
        );
    }
    let button = view.debug_bounds("inline-video-toggle").unwrap();
    let viewport = view.update(|window, _| {
        let center = button.center().scale(window.scale_factor());
        assert!(
            window.painted_quads().iter().any(|quad| {
                quad.bounds.contains(&center)
                    && quad.content_mask.bounds.contains(&center)
                    && quad.background == col(Palette::DEFAULT.surface).into()
            }),
            "the MP4 button needs an opaque surface independent of the server's theme"
        );
        window.viewport_size()
    });
    click(&mut view, "inline-video-toggle");
    let player = state.read_with(cx, |state, _| {
        state.inline_video.as_ref().unwrap().1.clone()
    });
    player.read_with(cx, |player, _| {
        assert!(
            player.paused,
            "Pause click did not pause the video (button: {button:?}, frame: {frame:?}, viewport: {viewport:?}, active: {}, error: {:?})",
            player.playing.is_some(),
            player.error
        );
    });
    wait_for(&mut view, "known seek duration", &mut || {
        player.read_with(cx, |player, _| player.duration.is_some())
    });
    click(&mut view, "video-volume");
    click(&mut view, "video-seek");
    wait_for(&mut view, "volume and seek updates", &mut || {
        player.read_with(cx, |player, _| {
            assert_eq!(player.error, None);
            player.paused
                && (player.volume - 0.5).abs() < 0.025
                && (player.position - 0.6).abs() < 0.12
        })
    });
    click(&mut view, "inline-video-toggle");
    player.read_with(cx, |player, _| assert!(!player.paused));
    wait_for(&mut view, "end of video after Resume", &mut || {
        player.read_with(cx, |player, _| {
            assert_eq!(player.error, None);
            player.playing.is_none()
        })
    });
    assert!(view.debug_bounds("video-seek").is_some());
    assert!(view.debug_bounds("video-volume").is_some());
    let last_frame = player.read_with(cx, |player, _| player.frame.as_ref().unwrap().id);
    click(&mut view, "inline-video-toggle");
    wait_for(&mut view, "new frame after Replay", &mut || {
        player.read_with(cx, |player, _| {
            assert_eq!(player.error, None);
            (player.volume - 0.5).abs() < 0.025
                && player
                    .frame
                    .as_ref()
                    .is_some_and(|frame| frame.id != last_frame)
        })
    });
    assert!(
        commands.try_recv().is_err(),
        "pause/resume/replay must not fetch again"
    );
    let path = player.read_with(cx, |player, _| player.temp.path().to_path_buf());
    drop(player);
    state.update(cx, |state, cx| {
        state.open_dm_view(cx);
        state.select_dm(0, "c-bob".into(), cx);
        state.servers[0].chat.direct.open = Some(DirectChat {
            messages: BTreeMap::from([(
                2,
                attached_direct_message(2, "", vec![mp4("dm-clip"), audio.clone()], None),
            )]),
            loaded: true,
            ..DirectChat::new("c-bob".into())
        });
    });
    wait_for(
        &mut view,
        "temporary video cleanup on navigation",
        &mut || !path.exists(),
    );
    assert!(view.debug_bounds("inline-mp4-player").is_none());

    flush_commands(&mut commands);
    play(
        &mut view,
        &mut commands,
        "video-play-0-2-dm-clip",
        "dm-clip",
    );
    state.update(cx, |state, cx| {
        state.toggle_attachment_audio(origin.clone(), audio.clone(), cx)
    });
    fetch_complete(cx, "dm-clip");
    view.run_until_parked();
    assert!(
        view.debug_bounds("inline-mp4-player").is_none(),
        "a superseded fetch must not start video"
    );

    flush_commands(&mut commands);
    play(
        &mut view,
        &mut commands,
        "video-play-0-2-dm-clip",
        "dm-clip",
    );
    fetch_complete(cx, "dm-clip");
    wait_for(
        &mut view,
        "inline playback in the direct conversation",
        &mut || {
            state.read_with(cx, |state, app| {
                state.inline_video.as_ref().is_some_and(|(_, player)| {
                    let player = player.read(app);
                    assert_eq!(player.error, None);
                    player.frame.is_some()
                })
            })
        },
    );
    assert!(view.debug_bounds("inline-video-frame").is_some());
    state.update(cx, |state, cx| {
        state.toggle_attachment_audio(origin.clone(), audio, cx)
    });
    view.run_until_parked();
    assert!(
        view.debug_bounds("inline-mp4-player").is_none(),
        "starting audio must stop inline video"
    );
}

#[cfg(debug_assertions)]
#[gpui::test]
fn rendered_audio_sliders_are_visible_and_volume_works_before_play(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let audio = test_attachment("idle-audio", AttachmentKind::Audio);
    let origin = state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.select_channel("general".into(), cx);
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![audio.clone()], None),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        state.servers[0].origin.clone()
    });
    let window = cx.add_window(|_, _| MediaTestView(state.clone()));
    let mut view = gpui::VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    flush_commands(&mut receiver);
    let time = view.debug_bounds("audio-seek-1-idle-audio").unwrap();
    let volume = view.debug_bounds("audio-volume-1-idle-audio").unwrap();
    for point in [time.center(), volume.center()] {
        view.simulate_mouse_move(point, None, gpui::Modifiers::none());
        view.simulate_click(point, gpui::Modifiers::none());
    }
    assert!(receiver.try_recv().is_err(), "sliders must not fetch audio");
    state.update(cx, |state, cx| {
        assert_eq!(
            state.attachment_rows(&origin, std::slice::from_ref(&audio))[0].audio_volume,
            0.5
        );
        state.toggle_attachment_audio(origin.clone(), audio.clone(), cx);
    });
    view.run_until_parked();
    assert_eq!(view.debug_bounds("audio-seek-1-idle-audio"), Some(time));
    assert_eq!(view.debug_bounds("audio-volume-1-idle-audio"), Some(volume));
}

#[gpui::test]
fn audio_fetches_only_on_click_play_pause_stops_other_and_reports_errors(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let audio_one = test_attachment("a1", AttachmentKind::Audio);
    let audio_two = test_attachment("a2", AttachmentKind::Audio);
    let audio_three = test_attachment("a3", AttachmentKind::Audio);
    let audio_four = test_attachment("a4", AttachmentKind::Audio);
    FAKE_AUDIO_STOPS.store(0, Ordering::SeqCst);
    FAKE_AUDIO_FINISHED.store(false, Ordering::SeqCst);
    state.update(cx, |state, cx| {
        state.audio_starter = fake_audio_start;
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                attached_text_message(
                    1,
                    "general",
                    "",
                    vec![
                        audio_one.clone(),
                        audio_two.clone(),
                        audio_three.clone(),
                        audio_four.clone(),
                    ],
                    None,
                ),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        flush_commands(&mut receiver);
        state.ensure_attachment_images();
        assert!(
            receiver.try_recv().is_err(),
            "audio must not fetch until clicked"
        );
        assert!(state.media_audio_bytes.is_empty());
        state.toggle_attachment_audio(origin.clone(), audio_one.clone(), cx);
        assert!(state.audio_playback.is_none());
        assert!(
            state
                .media_pending
                .contains(&attachment_media_key(&origin, "a1"))
        );
    });
    match receiver.try_recv() {
        Ok(Command::FetchAttachment {
            origin: command_origin,
            attachment_id,
            kind,
            ..
        }) => {
            assert!(command_origin == origin);
            assert_eq!(attachment_id, "a1");
            assert_eq!(kind, AttachmentKind::Audio);
        }
        _ => panic!("expected explicit audio fetch"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "a1".into(),
                kind: AttachmentKind::Audio,
                result: Ok(b"audio-one".to_vec()),
            },
            cx,
        );
        assert_eq!(
            state
                .audio_playback
                .as_ref()
                .map(|active| active.key.as_str()),
            Some(attachment_media_key(&origin, "a1").as_str())
        );
        state.toggle_attachment_audio(origin.clone(), audio_one.clone(), cx);
        assert!(
            state
                .audio_playback
                .as_ref()
                .is_some_and(|active| active.paused)
        );
        state.toggle_attachment_audio(origin.clone(), audio_one.clone(), cx);
        assert!(
            state
                .audio_playback
                .as_ref()
                .is_some_and(|active| !active.paused)
        );
        state.toggle_attachment_audio(origin.clone(), audio_two.clone(), cx);
        assert!(state.audio_playback.is_none());
        assert!(
            state
                .media_pending
                .contains(&attachment_media_key(&origin, "a2"))
        );
    });
    assert_eq!(FAKE_AUDIO_STOPS.load(Ordering::SeqCst), 1);
    match receiver.try_recv() {
        Ok(Command::FetchAttachment { attachment_id, .. }) => assert_eq!(attachment_id, "a2"),
        _ => panic!("expected second audio fetch"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "a2".into(),
                kind: AttachmentKind::Audio,
                result: Ok(b"audio-two".to_vec()),
            },
            cx,
        );
        assert_eq!(
            state
                .audio_playback
                .as_ref()
                .map(|active| active.key.as_str()),
            Some(attachment_media_key(&origin, "a2").as_str())
        );
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "a3".into(),
                kind: AttachmentKind::Audio,
                result: Ok(b"audio-three".to_vec()),
            },
            cx,
        );
        assert_eq!(
            state
                .audio_playback
                .as_ref()
                .map(|active| active.key.as_str()),
            Some(attachment_media_key(&origin, "a2").as_str()),
            "arriving audio bytes must not autoplay"
        );
        state.audio_starter = failing_audio_start;
        state.toggle_attachment_audio(origin.clone(), audio_three.clone(), cx);
        assert!(state.audio_playback.is_none());
        let key = attachment_media_key(&origin, "a3");
        assert_eq!(
            state.media_errors.get(&key).map(String::as_str),
            Some("No audio output")
        );
        state.toggle_attachment_audio(origin.clone(), audio_four.clone(), cx);
    });
    match receiver.try_recv() {
        Ok(Command::FetchAttachment { attachment_id, .. }) => assert_eq!(attachment_id, "a4"),
        _ => panic!("expected fourth audio fetch"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentFetched {
                origin,
                attachment_id: "a4".into(),
                kind: AttachmentKind::Audio,
                result: Err(AttachmentError::Rejected("Audio expired".into())),
            },
            cx,
        );
    });
    state.read_with(cx, |state, _| {
        assert_eq!(
            state
                .media_errors
                .get(&attachment_media_key(&state.servers[0].origin, "a4"))
                .map(String::as_str),
            Some("Audio expired")
        );
        assert!(state.audio_requested.is_none());
        assert!(state.media_pending.is_empty());
    });
}

#[gpui::test]
fn media_expiry_drops_cards_audio_and_video_temp_files_in_both_views(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let channel_video = test_attachment("cv", AttachmentKind::Video);
    let channel_image = test_attachment("ci", AttachmentKind::Image);
    let channel_audio = test_attachment("ca", AttachmentKind::Audio);
    let direct_video = test_attachment("dv", AttachmentKind::Video);
    let direct_image = test_attachment("di", AttachmentKind::Image);
    let direct_audio = test_attachment("da", AttachmentKind::Audio);
    state.update(cx, |state, cx| {
        state.audio_starter = fake_audio_start;
        state.video_opener = fake_video_open;
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                attached_text_message(
                    1,
                    "general",
                    "",
                    vec![
                        channel_video.clone(),
                        channel_image.clone(),
                        channel_audio.clone(),
                    ],
                    Some(0),
                ),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        state.servers[0].chat.direct.open = Some(DirectChat {
            messages: BTreeMap::from([(
                2,
                attached_direct_message(
                    2,
                    "",
                    vec![
                        direct_video.clone(),
                        direct_image.clone(),
                        direct_audio.clone(),
                    ],
                    Some(0),
                ),
            )]),
            loaded: true,
            ..DirectChat::new("c-bob".into())
        });
        flush_commands(&mut receiver);
        state.play_attachment_video(origin.clone(), channel_video.clone(), cx);
        state.play_attachment_video(origin.clone(), direct_video.clone(), cx);
        assert_eq!(state.media_pending.len(), 2);
    });
    let mut video_fetches = 0;
    while let Ok(command) = receiver.try_recv() {
        if let Command::FetchAttachment {
            kind: AttachmentKind::Video,
            ..
        } = command
        {
            video_fetches += 1;
        }
    }
    assert_eq!(video_fetches, 2);
    let png = tiny_attachment_png();
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "cv".into(),
                kind: AttachmentKind::Video,
                result: Ok(test_webm()),
            },
            cx,
        );
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "dv".into(),
                kind: AttachmentKind::Video,
                result: Ok(test_webm()),
            },
            cx,
        );
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "ci".into(),
                kind: AttachmentKind::Image,
                result: Ok(png),
            },
            cx,
        );
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "di".into(),
                kind: AttachmentKind::Image,
                result: Ok(tiny_attachment_png()),
            },
            cx,
        );
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "ca".into(),
                kind: AttachmentKind::Audio,
                result: Ok(b"audio".to_vec()),
            },
            cx,
        );
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "da".into(),
                kind: AttachmentKind::Audio,
                result: Ok(b"audio".to_vec()),
            },
            cx,
        );
        state.toggle_attachment_audio(origin.clone(), channel_audio.clone(), cx);
        assert!(state.audio_playback.is_some());
    });
    cx.run_until_parked();
    let paths: Vec<_> = state.read_with(cx, |state, _| {
        assert_eq!(state.media_images.len(), 2);
        assert_eq!(state.media_audio_bytes.len(), 2);
        assert_eq!(state.video_playbacks.len(), 2);
        state
            .video_playbacks
            .values()
            .map(|playback| playback.temp.path().to_path_buf())
            .collect()
    });
    assert!(paths.iter().all(|path| path.exists()));
    state.update(cx, |state, _cx| {
        assert!(state.expire_pending_all());
        assert!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .unwrap()
                .messages
                .is_empty()
        );
        assert!(
            state.servers[0]
                .chat
                .direct
                .open
                .as_ref()
                .unwrap()
                .messages
                .is_empty()
        );
        assert!(state.media_images.is_empty());
        assert!(state.media_audio_bytes.is_empty());
        assert!(state.video_playbacks.is_empty());
        assert!(state.media_pending.is_empty());
        assert!(state.audio_playback.is_none());
    });
    assert!(paths.iter().all(|path| !path.exists()));

    // A video opener failure is reported beside the card and leaves no temp.
    let failed_video = test_attachment("vf", AttachmentKind::Video);
    state.update(cx, |state, cx| {
        state.video_opener = failing_video_open;
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                3,
                attached_text_message(3, "general", "", vec![failed_video.clone()], None),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "vf".into(),
                kind: AttachmentKind::Video,
                result: Ok(test_webm()),
            },
            cx,
        );
    });
    cx.run_until_parked();
    let key = attachment_media_key(&origin, "vf");
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.media_errors.get(&key).map(String::as_str),
            Some("No video player")
        );
        assert!(!state.video_playbacks.contains_key(&key));
    });
}

#[gpui::test]
fn launched_video_temp_file_keeps_living_until_player_releases_it(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let video = test_attachment("looped", AttachmentKind::Video);
    state.update(cx, |state, _cx| {
        state.video_opener = holding_video_open;
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![video.clone()], None),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        flush_commands(&mut receiver);
    });
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "looped".into(),
                kind: AttachmentKind::Video,
                result: Ok(test_webm()),
            },
            cx,
        );
    });
    cx.run_until_parked();
    let path = state.read_with(cx, |state, _| {
        let key = attachment_media_key(&origin, "looped");
        assert!(state.video_playbacks.contains_key(&key));
        state.video_playbacks[&key].temp.path().to_path_buf()
    });
    assert!(path.exists());
    state.update(cx, |state, _cx| {
        state.servers[0]
            .chat
            .conversation
            .as_mut()
            .unwrap()
            .messages
            .clear();
        state.prune_media_state();
        assert!(state.video_playbacks.is_empty());
    });
    assert!(
        path.exists(),
        "the launched player keeps the temp file alive after leaving the conversation"
    );
    HELD_VIDEO.lock().unwrap().take();
    assert!(!path.exists());
}

#[gpui::test]
fn async_audio_and_video_player_failures_are_polled(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let audio = test_attachment("aa", AttachmentKind::Audio);
    let video = test_attachment("av", AttachmentKind::Video);
    state.update(cx, |state, _cx| {
        state.audio_starter = async_error_audio_start;
        state.video_opener = exiting_video_open;
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![audio.clone(), video.clone()], None),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        flush_commands(&mut receiver);
    });
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "aa".into(),
                kind: AttachmentKind::Audio,
                result: Ok(b"audio".to_vec()),
            },
            cx,
        );
        state.apply(
            Reply::AttachmentFetched {
                origin: origin.clone(),
                attachment_id: "av".into(),
                kind: AttachmentKind::Video,
                result: Ok(test_webm()),
            },
            cx,
        );
    });
    cx.run_until_parked();
    let video_path = state.read_with(cx, |state, _| {
        let key = attachment_media_key(&origin, "av");
        assert!(state.video_playbacks.contains_key(&key));
        state.video_playbacks[&key].temp.path().to_path_buf()
    });
    assert!(video_path.exists());
    state.update(cx, |state, cx| {
        state.toggle_attachment_audio(origin.clone(), audio.clone(), cx);
        assert!(state.audio_playback.is_some());
        assert!(state.periodic_tick(cx));
        assert!(state.audio_playback.is_none());
        assert_eq!(
            state
                .media_errors
                .get(&attachment_media_key(&origin, "aa"))
                .map(String::as_str),
            Some("Audio device lost")
        );
        assert_eq!(
            state
                .media_errors
                .get(&attachment_media_key(&origin, "av"))
                .map(String::as_str),
            Some("The default video player failed.")
        );
        assert!(state.video_playbacks.is_empty());
    });
    assert!(!video_path.exists());
}
