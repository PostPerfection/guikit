//! The end-of-file flag the page's playlist advances on, read off a real player.
//!
//! A two-reel package written by postkit's ASSETMAP and CPL writers around
//! ffmpeg clips is played to its end on g2g-player.

use std::path::Path;
use std::time::{Duration, Instant};

use postkit::packaging::{ns, AssetMap, AssetMapAsset, DcpCpl, DcpCplReel};

use super::{
    poll_metadata, Backend, ContentRectangle, Player, PreviewCrop, PreviewOverlays, PreviewPlayer,
    PreviewSurface,
};

/// Picture file name, asset uuid and clip length in seconds, per reel.
const REELS: [(&str, &str, u32); 2] = [
    ("reel1.mxf", "11111111-1111-1111-1111-111111111111", 1),
    ("reel2.mxf", "22222222-2222-2222-2222-222222222222", 1),
];
const FRAMES_PER_SECOND: u32 = 24;
const CLIP_WIDTH: usize = 320;
const CLIP_HEIGHT: usize = 180;
/// How far off the duration the position may sit once playback stops, which
/// leaves room for a frame either way.
const POSITION_TOLERANCE_SECONDS: f64 = 0.2;
/// How far a resumed package has to get for playback to have restarted.
const RESUMED_POSITION_SECONDS: f64 = 0.1;
const BEFORE_THE_FIRST_REEL_ENDS_SECONDS: f64 = 0.9;
/// How far a single frame step may move, a couple of frames at the clip rate.
const STEP_TOLERANCE_SECONDS: f64 = 2.0 / FRAMES_PER_SECOND as f64;
const PLAYBACK_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(10);

pub(super) fn write_clip(path: &Path, seconds: u32) {
    let out = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!(
                "testsrc=size={CLIP_WIDTH}x{CLIP_HEIGHT}:rate={FRAMES_PER_SECOND}:duration={seconds}"
            ),
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(path)
        .output()
        .expect("ffmpeg");
    assert!(
        out.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A package with a real ASSETMAP and CPL, clips standing in for the picture
/// track files.
fn write_package(dir: &Path) {
    let mut assets = vec![AssetMapAsset {
        id: "cc10cc10-0000-0000-0000-000000000000".into(),
        path: "CPL_test.xml".into(),
        ..Default::default()
    }];
    let mut reels = Vec::new();
    for (index, (name, picture_id, seconds)) in REELS.iter().enumerate() {
        write_clip(&dir.join(name), *seconds);
        assets.push(AssetMapAsset {
            id: (*picture_id).into(),
            path: (*name).into(),
            ..Default::default()
        });
        reels.push(DcpCplReel {
            reel_id: format!("aaaaaaaa-0000-0000-0000-00000000000{index}"),
            picture_id: (*picture_id).into(),
            picture_edit_rate_num: FRAMES_PER_SECOND,
            picture_edit_rate_den: 1,
            picture_duration: u64::from(seconds * FRAMES_PER_SECOND),
            picture_width: 1998,
            picture_height: 1080,
            ..Default::default()
        });
    }

    let assetmap = AssetMap {
        uuid: "bbbbbbbb-0000-0000-0000-000000000000".into(),
        namespace: ns::AM_SMPTE.into(),
        assets,
        ..Default::default()
    };
    std::fs::write(dir.join("ASSETMAP.xml"), assetmap.to_xml()).unwrap();

    let cpl = DcpCpl {
        uuid: "cc10cc10-0000-0000-0000-000000000000".into(),
        namespace: ns::CPL_SMPTE.into(),
        title: "Playlist End Test".into(),
        reels,
        ..Default::default()
    };
    std::fs::write(dir.join("CPL_test.xml"), cpl.to_xml()).unwrap();
}

fn loaded_player(dir: &Path) -> Player {
    let player = Player::new_on_g2g().unwrap();
    player
        .load_package_dir(&dir.to_string_lossy(), None)
        .unwrap();
    assert_eq!(player.active(), Backend::G2g);
    player
}

fn poll_until(
    player: &Player,
    state: &PreviewPlayer,
    mut ready: impl FnMut(&serde_json::Value) -> bool,
) -> Result<serde_json::Value, serde_json::Value> {
    let deadline = Instant::now() + PLAYBACK_TIMEOUT;
    let mut last = serde_json::Value::Null;
    while Instant::now() < deadline {
        last = serde_json::from_str(&poll_metadata(player, state).unwrap()).unwrap();
        if ready(&last) {
            return Ok(last);
        }
        std::thread::sleep(POLL_INTERVAL);
    }
    Err(last)
}

/// Play the loaded package to its end and hand back the metadata read there.
fn play_to_the_end(player: &Player, state: &PreviewPlayer) -> serde_json::Value {
    let mut played_with_the_flag_clear = false;
    let metadata = poll_until(player, state, |metadata| {
        if metadata["eof"] == false && player.position().unwrap_or(0.0) > 0.0 {
            played_with_the_flag_clear = true;
        }
        metadata["eof"] == true
    });
    assert!(
        played_with_the_flag_clear,
        "the flag never read false while the package was playing"
    );
    metadata.unwrap_or_else(|last| panic!("the package never reported eof, last read {last}"))
}

#[test]
fn a_package_played_to_its_end_reports_eof_in_the_metadata() {
    let dir = tempfile::tempdir().unwrap();
    write_package(dir.path());
    let player = loaded_player(dir.path());
    let state = overlay_state(PreviewOverlays::default());

    let metadata = play_to_the_end(&player, &state);
    assert_eq!(
        metadata["paused"], true,
        "g2g did not pause at the end: {metadata}"
    );
    let position = player.position().unwrap();
    let duration = player.duration().unwrap();
    assert!(
        (position - duration).abs() < POSITION_TOLERANCE_SECONDS,
        "stopped at {position}s of a {duration}s package"
    );
}

/// Every overlay at once, which is the most a page can ask to have drawn.
pub(super) fn every_overlay() -> PreviewOverlays {
    PreviewOverlays {
        safe_area_percent: Some(95),
        aspect_mask: Some(2.39),
        centre_cross: true,
        thirds_grid: true,
        crop: Some(PreviewCrop {
            left: 100,
            right: 100,
            top: 20,
            bottom: 20,
        }),
        crop_visible: true,
        content_outline: Some(ContentRectangle {
            x: 100,
            y: 0,
            width: 1720,
            height: 1080,
        }),
    }
}

/// The state the commands keep, with no surface behind it: the overlays are put
/// on the player the metadata poll is given, which is the player the test drives.
pub(super) fn overlay_state(overlays: PreviewOverlays) -> PreviewPlayer {
    let state = PreviewPlayer::new(PreviewSurface::Unavailable(
        "no surface in a test".to_string(),
    ));
    *state.overlays.lock().unwrap() = overlays;
    state
}

pub(super) fn overlay_is_drawn(player: &Player) -> bool {
    !player
        .chosen_g2g()
        .unwrap()
        .sent_overlay
        .lock()
        .unwrap()
        .is_empty()
}

/// Overlays going on while a package plays and coming off at the end of it, which
/// is where the page's playlist is deciding whether to advance.
#[test]
fn overlays_drawn_over_a_package_leave_the_end_of_file_flag_alone() {
    let dir = tempfile::tempdir().unwrap();
    write_package(dir.path());
    let player = loaded_player(dir.path());
    let state = overlay_state(every_overlay());

    poll_until(&player, &state, |_| overlay_is_drawn(&player))
        .unwrap_or_else(|last| panic!("no overlay was drawn over the package, last read {last}"));

    let metadata = play_to_the_end(&player, &state);
    assert_eq!(
        metadata["eof"], true,
        "the package did not report eof with the overlays on: {metadata}"
    );

    *state.overlays.lock().unwrap() = PreviewOverlays::default();
    let metadata: serde_json::Value =
        serde_json::from_str(&poll_metadata(&player, &state).unwrap()).unwrap();
    assert!(
        !overlay_is_drawn(&player),
        "the overlay stayed on the player after every overlay went off"
    );
    assert_eq!(
        metadata["eof"], true,
        "clearing the overlays at the end cleared the flag: {metadata}"
    );
}

/// What the page's playlist does at the end of a row: load the next package and
/// send one play/pause only if the metadata reports it paused.
#[test]
fn the_package_loaded_at_the_end_clears_the_flag_and_plays() {
    let dir = tempfile::tempdir().unwrap();
    write_package(dir.path());
    let player = loaded_player(dir.path());
    let state = overlay_state(PreviewOverlays::default());
    play_to_the_end(&player, &state);

    player
        .load_package_dir(&dir.path().to_string_lossy(), None)
        .unwrap();
    let metadata = poll_until(&player, &state, |metadata| metadata["eof"] == false)
        .unwrap_or_else(|last| panic!("the flag never cleared after the load, last read {last}"));
    if metadata["paused"] == true {
        player.play_pause().unwrap();
    }
    poll_until(&player, &state, |_| {
        player.position().unwrap_or(0.0) > RESUMED_POSITION_SECONDS
            && player.position().unwrap_or(f64::MAX) < BEFORE_THE_FIRST_REEL_ENDS_SECONDS
    })
    .unwrap_or_else(|last| panic!("the new load never played from its start, last read {last}"));
}

/// The two frame steps behind the transport bar's step buttons: each has to move
/// one frame and leave the player paused on the frame it moved to.
#[test]
fn a_frame_step_moves_one_frame_and_leaves_the_player_paused() {
    let dir = tempfile::tempdir().unwrap();
    write_package(dir.path());
    let player = loaded_player(dir.path());
    let state = overlay_state(PreviewOverlays::default());

    poll_until(&player, &state, |_| {
        player.position().unwrap_or(0.0) > RESUMED_POSITION_SECONDS
    })
    .unwrap_or_else(|last| panic!("the package never started playing, last read {last}"));
    player.play_pause().unwrap();
    poll_until(&player, &state, |metadata| metadata["paused"] == true)
        .unwrap_or_else(|last| panic!("play/pause did not pause, last read {last}"));
    let paused_at = player.position().unwrap();

    player.frame_step().unwrap();
    poll_until(&player, &state, |metadata| {
        player.position().unwrap_or(0.0) > paused_at && metadata["paused"] == true
    })
    .unwrap_or_else(|last| {
        panic!("the frame step did not move forward and pause, last read {last}")
    });
    let stepped_to = player.position().unwrap();
    assert!(
        stepped_to - paused_at < STEP_TOLERANCE_SECONDS,
        "one frame step ran from {paused_at}s to {stepped_to}s"
    );

    player.frame_back_step().unwrap();
    poll_until(&player, &state, |metadata| {
        player.position().unwrap_or(0.0) < stepped_to && metadata["paused"] == true
    })
    .unwrap_or_else(|last| {
        panic!("the frame step back did not move back and pause, last read {last}")
    });
    let stepped_back_to = player.position().unwrap();
    assert!(
        stepped_to - stepped_back_to < STEP_TOLERANCE_SECONDS,
        "one frame step back ran from {stepped_to}s to {stepped_back_to}s"
    );
}
