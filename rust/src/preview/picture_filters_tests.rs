use super::end_of_file_tests::{overlay_is_drawn, overlay_state, write_clip};
use super::grok_fixture::wait_until;
use super::{poll_metadata, Player, PreviewCrop, PreviewOverlays, PreviewPlayer};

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
    let player = Player::new_silent_software().unwrap();
    player.load_source(&clip.to_string_lossy(), None).unwrap();
    let g2g = player.g2g();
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
