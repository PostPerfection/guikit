//! Where the overlays land, read off the pixels g2g-player renders.
//!
//! A clip is rendered into a square surface through the software renderer, which
//! leaves the picture between bars the way the preview panel does, and the drawn
//! pixels are looked for on the picture.

use super::end_of_file_tests::overlay_state;
use super::grok_fixture::wait_until;
use super::{poll_metadata, Player, PreviewOverlays};

/// A square surface for a 16:9 clip, which puts bars above and below the picture.
const SURFACE_SIDE: usize = 400;
const BYTES_PER_PIXEL: usize = 4;
const CLIP_WIDTH: u32 = 320;
const CLIP_HEIGHT: u32 = 180;

/// How light a pixel counts as drawn on, out of 255. The overlays are drawn over
/// a black clip, so anything lit at all is the drawing.
const DRAWN_ON: u8 = 60;
/// How far off the picture's edge the outermost drawn pixel may sit, in surface
/// pixels: the picture is scaled by a fraction onto the surface.
const EDGE_TOLERANCE: usize = 2;

pub(super) fn write_solid_clip(path: &std::path::Path, colour: &str) {
    let out = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "lavfi",
            "-i",
            &format!("color=c={colour}:size={CLIP_WIDTH}x{CLIP_HEIGHT}:rate=24:duration=2"),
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

fn drawn_edges(pixels: &[u8]) -> Option<((usize, usize), (usize, usize))> {
    let mut rows: Option<(usize, usize)> = None;
    let mut columns: Option<(usize, usize)> = None;
    for row in 0..SURFACE_SIDE {
        for column in 0..SURFACE_SIDE {
            let at = (row * SURFACE_SIDE + column) * BYTES_PER_PIXEL;
            if pixels[at..at + 3].iter().all(|value| *value <= DRAWN_ON) {
                continue;
            }
            rows = Some(match rows {
                None => (row, row),
                Some((first, _)) => (first, row),
            });
            columns = Some(match columns {
                None => (column, column),
                Some((first, last)) => (first.min(column), last.max(column)),
            });
        }
    }
    Some((rows?, columns?))
}

/// The outline of the whole picture, which is the safe area at its widest, so the
/// drawn edges are the picture's edges.
fn picture_outline() -> PreviewOverlays {
    PreviewOverlays {
        safe_area_percent: Some(100),
        ..Default::default()
    }
}

fn close_enough(drawn: usize, expected: f64, what: &str) {
    let off = (drawn as f64 - expected).abs();
    assert!(
        off <= EDGE_TOLERANCE as f64,
        "{what}: drawn at {drawn}, the picture is at {expected}"
    );
}

#[test]
fn the_drawing_lands_on_the_picture_rather_than_the_whole_surface() {
    let directory = tempfile::tempdir().unwrap();
    let clip = directory.path().join("black.mp4");
    write_solid_clip(&clip, "black");
    let player = Player::new_silent_software().unwrap();
    player.load_source(&clip.to_string_lossy(), None).unwrap();
    let state = overlay_state(picture_outline());

    let mut pixels = vec![0u8; SURFACE_SIDE * SURFACE_SIDE * BYTES_PER_PIXEL];
    let mut edges = None;
    wait_until("the outline was drawn", || {
        poll_metadata(&player, &state).unwrap();
        player
            .render_software(SURFACE_SIDE, SURFACE_SIDE, &mut pixels)
            .unwrap();
        edges = drawn_edges(&pixels);
        edges.is_some()
    });
    let (rows, columns) = edges.unwrap();

    let picture_height = SURFACE_SIDE as f64 * f64::from(CLIP_HEIGHT) / f64::from(CLIP_WIDTH);
    let bar_height = (SURFACE_SIDE as f64 - picture_height) / 2.0;
    close_enough(rows.0, bar_height, "the top of the outline");
    close_enough(rows.1, bar_height + picture_height - 1.0, "the bottom");
    close_enough(columns.0, 0.0, "the left");
    close_enough(columns.1, SURFACE_SIDE as f64 - 1.0, "the right");
}
