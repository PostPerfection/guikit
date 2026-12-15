use super::grok_fixture::wait_until;
use super::overlay_placement_tests::write_solid_clip;
use super::{Backend, Player};

const CLIP_COLOUR: [u8; 3] = [0xc0, 0x20, 0x40];
// yuv420p rounds each channel a few codes off the colour it was written from
const COLOUR_TOLERANCE: u8 = 10;
const SURFACE_SIDE: usize = 400;
const BYTES_PER_PIXEL: usize = 4;
const IN_THE_TOP_BAR: (usize, usize) = (SURFACE_SIDE / 2, SURFACE_SIDE / 10);
const IN_THE_PICTURE: (usize, usize) = (SURFACE_SIDE / 2, SURFACE_SIDE / 2);

fn pixel(pixels: &[u8], (x, y): (usize, usize)) -> [u8; 3] {
    let at = (y * SURFACE_SIDE + x) * BYTES_PER_PIXEL;
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}

#[test]
fn the_g2g_software_render_shows_the_picture_between_bars() {
    let directory = tempfile::tempdir().unwrap();
    let clip = directory.path().join("coloured.mp4");
    let [red, green, blue] = CLIP_COLOUR;
    write_solid_clip(&clip, &format!("0x{red:02x}{green:02x}{blue:02x}"));
    let player = Player::new_silent_software().unwrap();
    player.load_source(&clip.to_string_lossy(), None).unwrap();
    assert_eq!(player.active(), Backend::G2g);

    let mut pixels = vec![0u8; SURFACE_SIDE * SURFACE_SIDE * BYTES_PER_PIXEL];
    wait_until("the clip's picture was rendered", || {
        player
            .render_software(SURFACE_SIDE, SURFACE_SIDE, &mut pixels)
            .unwrap();
        pixel(&pixels, IN_THE_PICTURE)
            .iter()
            .zip(CLIP_COLOUR)
            .all(|(shown, expected)| shown.abs_diff(expected) <= COLOUR_TOLERANCE)
    });
    assert_eq!(pixel(&pixels, IN_THE_TOP_BAR), [0, 0, 0]);
}
