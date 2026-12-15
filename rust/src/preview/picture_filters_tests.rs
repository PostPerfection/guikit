use postkit::mpv_render::MpvRenderPlayer;

use super::end_of_file_tests::{overlay_is_drawn, overlay_state, write_clip};
use super::grok_fixture::wait_until;
use super::{
    poll_metadata, set_picture_filters, Player, PreviewCrop, PreviewOverlays, PreviewPlayer,
    HARDWARE_DECODING_COPY, HARDWARE_DECODING_OFF, HARDWARE_DECODING_PROPERTY,
};

const CLIP_SECONDS: u32 = 10;
const CLIP_SIZE: (f64, f64) = (320.0, 180.0);
// a build that crops the clip, shrinks it and pads it onto a larger raster
const RASTER_SIZE: (f64, f64) = (640.0, 360.0);
const BUILD_FILTERS: [&str; 3] = [
    "crop=w=300:h=180:x=10:y=0",
    "scale=w=200:h=120:flags=lanczos",
    "pad=w=640:h=360:x=220:y=120:color=black",
];

fn crop_only() -> PreviewOverlays {
    PreviewOverlays {
        crop: Some(PreviewCrop {
            left: 10,
            right: 10,
            top: 0,
            bottom: 0,
        }),
        crop_visible: true,
        ..Default::default()
    }
}

fn shown_frame_size(player: &Player, state: &PreviewPlayer) -> (Option<f64>, Option<f64>) {
    let metadata: serde_json::Value =
        serde_json::from_str(&poll_metadata(player, state).unwrap()).unwrap();
    (
        metadata["shown_frame_width"].as_f64(),
        metadata["shown_frame_height"].as_f64(),
    )
}

fn wait_for_shown_size(player: &Player, state: &PreviewPlayer, (width, height): (f64, f64)) {
    wait_until(&format!("g2g showing a {width}x{height} frame"), || {
        shown_frame_size(player, state) == (Some(width), Some(height))
    });
}

fn build_filters() -> Vec<String> {
    BUILD_FILTERS
        .iter()
        .map(|filter| filter.to_string())
        .collect()
}

#[test]
fn the_build_filters_set_the_frame_the_overlays_measure_and_a_load_drops_them() {
    let directory = tempfile::tempdir().unwrap();
    let clip = directory.path().join("clip.mp4");
    write_clip(&clip, CLIP_SECONDS);
    let player = Player::new_on_g2g().unwrap();
    player.load_source(&clip.to_string_lossy(), None).unwrap();
    let g2g = player.chosen_g2g().unwrap();
    let state = overlay_state(crop_only());

    wait_for_shown_size(&player, &state, CLIP_SIZE);
    assert!(overlay_is_drawn(&player), "the crop was not drawn");

    g2g.set_picture_filters(Some(&build_filters())).unwrap();
    wait_for_shown_size(&player, &state, RASTER_SIZE);
    assert!(
        !overlay_is_drawn(&player),
        "the source crop was drawn over a frame that has it taken off"
    );

    g2g.set_picture_filters(None).unwrap();
    wait_for_shown_size(&player, &state, CLIP_SIZE);
    assert!(overlay_is_drawn(&player), "the crop did not come back");

    g2g.set_picture_filters(Some(&build_filters())).unwrap();
    wait_for_shown_size(&player, &state, RASTER_SIZE);
    player.load_source(&clip.to_string_lossy(), None).unwrap();
    wait_for_shown_size(&player, &state, CLIP_SIZE);
    assert!(
        overlay_is_drawn(&player),
        "the filters outlived the source they were set for"
    );
}

// the software renderer decodes in software under any hwdec value
#[test]
fn the_build_filters_copy_hardware_decoding_while_they_run() {
    let directory = tempfile::tempdir().unwrap();
    let clip = directory.path().join("clip.mp4");
    write_clip(&clip, CLIP_SECONDS);
    let player = MpvRenderPlayer::new().unwrap();
    player.init_software().unwrap();
    player.load_file(&clip.to_string_lossy()).unwrap();
    let state = overlay_state(PreviewOverlays::default());
    let hardware_decoding = || {
        player
            .get_property_string(HARDWARE_DECODING_PROPERTY)
            .unwrap()
    };

    set_picture_filters(&player, &state, Some(build_filters())).unwrap();
    assert_eq!(hardware_decoding(), HARDWARE_DECODING_OFF);
    set_picture_filters(&player, &state, None).unwrap();

    player
        .set_property(HARDWARE_DECODING_PROPERTY, "auto-safe")
        .unwrap();
    set_picture_filters(&player, &state, Some(build_filters())).unwrap();
    assert_eq!(hardware_decoding(), HARDWARE_DECODING_COPY);
    set_picture_filters(&player, &state, None).unwrap();
    assert_eq!(hardware_decoding(), "auto-safe");

    set_picture_filters(&player, &state, Some(build_filters())).unwrap();
    state.forget_loaded_file(&player).unwrap();
    assert_eq!(
        hardware_decoding(),
        "auto-safe",
        "a load left the player decoding through the copy mode"
    );
    assert!(state
        .hardware_decoding_before_filters
        .lock()
        .unwrap()
        .is_none());
}
