//! The QC overlays drawn over playback, as filled rectangles in the source
//! picture's own pixels, which grok and g2g-player composite into the frames
//! they show.

use serde::Deserialize;

#[derive(Clone, Copy)]
struct OverlayInk {
    colour: [u8; 3],
    alpha: u8,
}

const WHITE: [u8; 3] = [255, 255, 255];
const BLACK: [u8; 3] = [0, 0, 0];
const RED: [u8; 3] = [255, 0, 0];
const LIGHT_GREY: [u8; 3] = [192, 192, 192];

const SAFE_AREA_INK: OverlayInk = OverlayInk {
    colour: WHITE,
    alpha: 204,
};
const ASPECT_MASK_INK: OverlayInk = OverlayInk {
    colour: BLACK,
    alpha: 153,
};
const CENTRE_CROSS_INK: OverlayInk = OverlayInk {
    colour: WHITE,
    alpha: 204,
};
const THIRDS_GRID_INK: OverlayInk = OverlayInk {
    colour: WHITE,
    alpha: 102,
};
const CROP_BAND_INK: OverlayInk = OverlayInk {
    colour: RED,
    alpha: 89,
};
const CROP_OUTLINE_INK: OverlayInk = OverlayInk {
    colour: RED,
    alpha: 229,
};
const CONTENT_OUTLINE_INK: OverlayInk = OverlayInk {
    colour: RED,
    alpha: 229,
};
const PICTURE_EDGE_INK: OverlayInk = OverlayInk {
    colour: LIGHT_GREY,
    alpha: 204,
};

// pixels of the source picture at full resolution, not of the rendered surface
pub use postkit::grok_player::OverlayRectangle;

impl OverlayInk {
    fn filled(self, x: i64, y: i64, width: i64, height: i64) -> OverlayRectangle {
        OverlayRectangle {
            x,
            y,
            width,
            height,
            colour: self.colour,
            alpha: self.alpha,
        }
    }
}

/// Line widths in source pixels, so a line is as thick against the picture as it
/// was when the same overlays were drawn by a video filter.
const SAFE_AREA_THICKNESS: i64 = 2;
const CENTRE_CROSS_THICKNESS: i64 = 2;
const THIRDS_GRID_THICKNESS: i64 = 1;
const CROP_OUTLINE_THICKNESS: i64 = 2;
const CONTENT_OUTLINE_THICKNESS: i64 = 2;

/// A mask band thinner than this is the target aspect meeting the picture's own,
/// which wants no band at all.
const SMALLEST_MASK_BAND_PIXELS: f64 = 1.0;

/// The picture size the container declares, which every drawing is measured
/// against. Built only by reading it off the player, so it is never zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SourceSize {
    width: f64,
    height: f64,
}

impl SourceSize {
    pub fn new(width: f64, height: f64) -> Option<Self> {
        if width > 0.0 && height > 0.0 {
            Some(SourceSize { width, height })
        } else {
            None
        }
    }
}

/// What the page asked to see. All off is the default, and draws nothing.
#[derive(Clone, Copy, Default, Deserialize)]
pub struct PreviewOverlays {
    pub safe_area_percent: Option<u8>,
    pub aspect_mask: Option<f64>,
    pub centre_cross: bool,
    pub thirds_grid: bool,
    pub crop: Option<PreviewCrop>,
    pub crop_visible: bool,
    pub content_outline: Option<ContentRectangle>,
}

impl PreviewOverlays {
    /// Whether anything at all is switched on, which is what saves reading the
    /// picture's size and place on every metadata poll.
    pub fn any(&self) -> bool {
        self.safe_area_percent.is_some()
            || self.aspect_mask.is_some()
            || self.centre_cross
            || self.thirds_grid
            || (self.crop.is_some() && self.crop_visible)
            || self.content_outline.is_some()
    }
}

/// What the job's crop takes off each edge, in source pixels.
#[derive(Clone, Copy, Deserialize)]
pub struct PreviewCrop {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

// where the content sits inside the picture, in source pixels
#[derive(Clone, Copy, Deserialize)]
pub struct ContentRectangle {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

// in drawing order, later rectangles over earlier ones
pub fn overlay_rectangles(overlays: &PreviewOverlays, source: SourceSize) -> Vec<OverlayRectangle> {
    let mut rectangles: Vec<OverlayRectangle> = Vec::new();
    // the mask is a fill, so it draws first or it covers the lines
    if let Some(aspect) = overlays.aspect_mask {
        rectangles.extend(aspect_mask_rectangles(aspect, source));
    }
    if let Some(crop) = overlays.crop.filter(|_| overlays.crop_visible) {
        rectangles.extend(crop_rectangles(crop, source));
    }
    if let Some(content) = overlays.content_outline {
        rectangles.extend(content_outline_rectangles(content, source));
    }
    if let Some(percent) = overlays.safe_area_percent {
        rectangles.extend(safe_area_rectangles(percent, source));
    }
    if overlays.centre_cross {
        rectangles.extend(centre_cross_rectangles(source));
    }
    if overlays.thirds_grid {
        rectangles.extend(thirds_grid_rectangles(source));
    }
    rectangles
}

/// A rectangle's edges as four filled bars.
fn outline_rectangles(
    ink: OverlayInk,
    x: i64,
    y: i64,
    width: i64,
    height: i64,
    thickness: i64,
) -> Vec<OverlayRectangle> {
    let sides_height = height - 2 * thickness;
    vec![
        ink.filled(x, y, width, thickness),
        ink.filled(x, y + height - thickness, width, thickness),
        ink.filled(x, y + thickness, thickness, sides_height),
        ink.filled(
            x + width - thickness,
            y + thickness,
            thickness,
            sides_height,
        ),
    ]
}

fn safe_area_rectangles(percent: u8, source: SourceSize) -> Vec<OverlayRectangle> {
    let size = f64::from(percent) / 100.0;
    outline_rectangles(
        SAFE_AREA_INK,
        rounded((source.width - source.width * size) / 2.0),
        rounded((source.height - source.height * size) / 2.0),
        rounded(source.width * size),
        rounded(source.height * size),
        SAFE_AREA_THICKNESS,
    )
}

/// The bands a target aspect leaves on the picture, as fills over it. Which pair
/// applies is arithmetic here, the picture's own size being known.
fn aspect_mask_rectangles(aspect: f64, source: SourceSize) -> Vec<OverlayRectangle> {
    let width = source.width;
    let height = source.height;
    let band_width = (width - height * aspect) / 2.0;
    let band_height = (height - width / aspect) / 2.0;
    let ink = ASPECT_MASK_INK;
    if band_width >= SMALLEST_MASK_BAND_PIXELS {
        let band = rounded(band_width);
        return vec![
            ink.filled(0, 0, band, rounded(height)),
            ink.filled(rounded(width) - band, 0, band, rounded(height)),
        ];
    }
    if band_height >= SMALLEST_MASK_BAND_PIXELS {
        let band = rounded(band_height);
        return vec![
            ink.filled(0, 0, rounded(width), band),
            ink.filled(0, rounded(height) - band, rounded(width), band),
        ];
    }
    // the target is the picture's own aspect, so there is nothing to mask
    Vec::new()
}

/// The bands the crop discards, as fills, plus an outline around what it keeps.
fn crop_rectangles(crop: PreviewCrop, source: SourceSize) -> Vec<OverlayRectangle> {
    let width = rounded(source.width);
    let height = rounded(source.height);
    let left = i64::from(crop.left);
    let right = i64::from(crop.right);
    let top = i64::from(crop.top);
    let bottom = i64::from(crop.bottom);
    let mut rectangles: Vec<OverlayRectangle> = [
        (left > 0, (0, 0, left, height)),
        (right > 0, (width - right, 0, right, height)),
        (top > 0, (0, 0, width, top)),
        (bottom > 0, (0, height - bottom, width, bottom)),
    ]
    .into_iter()
    .filter(|(cropped, _)| *cropped)
    .map(|(_, (x, y, band_width, band_height))| CROP_BAND_INK.filled(x, y, band_width, band_height))
    .collect();
    rectangles.extend(outline_rectangles(
        CROP_OUTLINE_INK,
        left,
        top,
        width - left - right,
        height - top - bottom,
        CROP_OUTLINE_THICKNESS,
    ));
    rectangles
}

// the picture edge goes first so the content's red is on top where the two meet
fn content_outline_rectangles(
    content: ContentRectangle,
    source: SourceSize,
) -> Vec<OverlayRectangle> {
    let mut rectangles = outline_rectangles(
        PICTURE_EDGE_INK,
        0,
        0,
        rounded(source.width),
        rounded(source.height),
        CONTENT_OUTLINE_THICKNESS,
    );
    rectangles.extend(outline_rectangles(
        CONTENT_OUTLINE_INK,
        i64::from(content.x),
        i64::from(content.y),
        i64::from(content.width),
        i64::from(content.height),
        CONTENT_OUTLINE_THICKNESS,
    ));
    rectangles
}

fn centre_cross_rectangles(source: SourceSize) -> Vec<OverlayRectangle> {
    let width = rounded(source.width);
    let height = rounded(source.height);
    let ink = CENTRE_CROSS_INK;
    vec![
        ink.filled(
            (width - CENTRE_CROSS_THICKNESS) / 2,
            0,
            CENTRE_CROSS_THICKNESS,
            height,
        ),
        ink.filled(
            0,
            (height - CENTRE_CROSS_THICKNESS) / 2,
            width,
            CENTRE_CROSS_THICKNESS,
        ),
    ]
}

/// The four lines that divide the picture in thirds, the picture's own edges left
/// alone.
fn thirds_grid_rectangles(source: SourceSize) -> Vec<OverlayRectangle> {
    let width = rounded(source.width);
    let height = rounded(source.height);
    let ink = THIRDS_GRID_INK;
    vec![
        ink.filled(
            rounded(source.width / 3.0),
            0,
            THIRDS_GRID_THICKNESS,
            height,
        ),
        ink.filled(
            rounded(source.width * 2.0 / 3.0),
            0,
            THIRDS_GRID_THICKNESS,
            height,
        ),
        ink.filled(
            0,
            rounded(source.height / 3.0),
            width,
            THIRDS_GRID_THICKNESS,
        ),
        ink.filled(
            0,
            rounded(source.height * 2.0 / 3.0),
            width,
            THIRDS_GRID_THICKNESS,
        ),
    ]
}

// sub-pixel placement is below what a scaled preview can show
fn rounded(value: f64) -> i64 {
    value.round() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEFT_CROP: PreviewCrop = PreviewCrop {
        left: 138,
        right: 0,
        top: 0,
        bottom: 0,
    };

    // a 1.85 picture scaled into a Scope container
    const FLAT_IN_SCOPE: ContentRectangle = ContentRectangle {
        x: 262,
        y: 0,
        width: 1524,
        height: 858,
    };

    fn scope_container() -> SourceSize {
        SourceSize::new(2048.0, 858.0).unwrap()
    }

    /// The source most of these measure against.
    fn hd_source() -> SourceSize {
        SourceSize::new(1920.0, 1080.0).unwrap()
    }

    fn rectangles(overlays: &PreviewOverlays) -> Vec<OverlayRectangle> {
        overlay_rectangles(overlays, hd_source())
    }

    fn geometry(filled: &[OverlayRectangle]) -> Vec<(i64, i64, i64, i64)> {
        filled
            .iter()
            .map(|rectangle| (rectangle.x, rectangle.y, rectangle.width, rectangle.height))
            .collect()
    }

    fn every_overlay() -> PreviewOverlays {
        PreviewOverlays {
            safe_area_percent: Some(95),
            aspect_mask: Some(2.39),
            centre_cross: true,
            thirds_grid: true,
            crop: Some(LEFT_CROP),
            crop_visible: true,
            content_outline: Some(FLAT_IN_SCOPE),
        }
    }

    #[test]
    fn nothing_on_fills_no_rectangles() {
        assert!(rectangles(&PreviewOverlays::default()).is_empty());
    }

    #[test]
    fn safe_area_is_a_centred_outline() {
        let filled = rectangles(&PreviewOverlays {
            safe_area_percent: Some(95),
            ..Default::default()
        });
        assert_eq!(
            geometry(&filled),
            [
                (48, 27, 1824, 2),
                (48, 1051, 1824, 2),
                (48, 29, 2, 1022),
                (1870, 29, 2, 1022)
            ]
        );
        assert!(filled
            .iter()
            .all(|rectangle| rectangle.colour == WHITE && rectangle.alpha == 204));
    }

    #[test]
    fn safe_area_takes_the_percent_it_is_given() {
        let filled = rectangles(&PreviewOverlays {
            safe_area_percent: Some(90),
            ..Default::default()
        });
        assert_eq!(
            geometry(&filled),
            [
                (96, 54, 1728, 2),
                (96, 1024, 1728, 2),
                (96, 56, 2, 968),
                (1822, 56, 2, 968)
            ]
        );
    }

    #[test]
    fn a_wider_target_aspect_bands_the_top_and_bottom() {
        // 2.39 on a 16:9 picture leaves (1080 - 1920/2.39) / 2 off each of them
        let filled = rectangles(&PreviewOverlays {
            aspect_mask: Some(2.39),
            ..Default::default()
        });
        assert_eq!(geometry(&filled), [(0, 0, 1920, 138), (0, 942, 1920, 138)]);
        assert!(filled
            .iter()
            .all(|rectangle| rectangle.colour == BLACK && rectangle.alpha == 153));
    }

    #[test]
    fn a_narrower_target_aspect_bands_the_sides() {
        // 1.85 on a 2048x858 picture leaves (2048 - 858*1.85) / 2 off each side
        let filled = overlay_rectangles(
            &PreviewOverlays {
                aspect_mask: Some(1.85),
                ..Default::default()
            },
            scope_container(),
        );
        assert_eq!(geometry(&filled), [(0, 0, 230, 858), (1818, 0, 230, 858)]);
    }

    #[test]
    fn a_target_aspect_the_picture_already_has_draws_nothing() {
        let flat = SourceSize::new(1998.0, 1080.0).unwrap();
        assert!(overlay_rectangles(
            &PreviewOverlays {
                aspect_mask: Some(1.85),
                ..Default::default()
            },
            flat,
        )
        .is_empty());
    }

    #[test]
    fn centre_cross_is_two_lines_through_the_middle() {
        let filled = rectangles(&PreviewOverlays {
            centre_cross: true,
            ..Default::default()
        });
        assert_eq!(geometry(&filled), [(959, 0, 2, 1080), (0, 539, 1920, 2)]);
    }

    #[test]
    fn thirds_grid_is_four_lines_at_the_thirds() {
        let filled = rectangles(&PreviewOverlays {
            thirds_grid: true,
            ..Default::default()
        });
        assert_eq!(
            geometry(&filled),
            [
                (640, 0, 1, 1080),
                (1280, 0, 1, 1080),
                (0, 360, 1920, 1),
                (0, 720, 1920, 1)
            ]
        );
        assert!(filled
            .iter()
            .all(|rectangle| rectangle.colour == WHITE && rectangle.alpha == 102));
    }

    #[test]
    fn crop_shades_the_cropped_edge_and_outlines_what_is_kept() {
        let filled = rectangles(&PreviewOverlays {
            crop: Some(LEFT_CROP),
            crop_visible: true,
            ..Default::default()
        });
        assert_eq!(
            geometry(&filled),
            [
                (0, 0, 138, 1080),
                (138, 0, 1782, 2),
                (138, 1078, 1782, 2),
                (138, 2, 2, 1076),
                (1918, 2, 2, 1076)
            ]
        );
        assert_eq!((filled[0].colour, filled[0].alpha), (RED, 89));
        assert_eq!((filled[1].colour, filled[1].alpha), (RED, 229));
    }

    #[test]
    fn crop_shades_every_edge_it_takes_pixels_off() {
        let filled = rectangles(&PreviewOverlays {
            crop: Some(PreviewCrop {
                left: 10,
                right: 20,
                top: 30,
                bottom: 40,
            }),
            crop_visible: true,
            ..Default::default()
        });
        assert_eq!(
            geometry(&filled[..4]),
            [
                (0, 0, 10, 1080),
                (1900, 0, 20, 1080),
                (0, 0, 1920, 30),
                (0, 1040, 1920, 40)
            ]
        );
    }

    #[test]
    fn a_crop_nobody_asked_to_see_draws_nothing() {
        assert!(rectangles(&PreviewOverlays {
            crop: Some(LEFT_CROP),
            crop_visible: false,
            ..Default::default()
        })
        .is_empty());
    }

    #[test]
    fn the_crop_toggle_draws_nothing_without_a_crop() {
        assert!(rectangles(&PreviewOverlays {
            crop: None,
            crop_visible: true,
            ..Default::default()
        })
        .is_empty());
    }

    #[test]
    fn content_outline_draws_the_picture_edge_then_the_content_in_red() {
        let filled = overlay_rectangles(
            &PreviewOverlays {
                content_outline: Some(FLAT_IN_SCOPE),
                ..Default::default()
            },
            scope_container(),
        );
        assert_eq!(
            geometry(&filled),
            [
                (0, 0, 2048, 2),
                (0, 856, 2048, 2),
                (0, 2, 2, 854),
                (2046, 2, 2, 854),
                (262, 0, 1524, 2),
                (262, 856, 1524, 2),
                (262, 2, 2, 854),
                (1784, 2, 2, 854)
            ]
        );
        assert_eq!((filled[0].colour, filled[0].alpha), (LIGHT_GREY, 204));
        assert_eq!((filled[4].colour, filled[4].alpha), (RED, 229));
    }

    #[test]
    fn no_content_outline_draws_nothing() {
        let overlays = PreviewOverlays {
            content_outline: None,
            ..Default::default()
        };
        assert!(!overlays.any());
        assert!(overlay_rectangles(&overlays, scope_container()).is_empty());
    }

    #[test]
    fn a_source_with_no_size_at_all_is_refused() {
        assert!(SourceSize::new(0.0, 1080.0).is_none());
        assert!(SourceSize::new(1920.0, 0.0).is_none());
    }

    #[test]
    fn every_overlay_at_once_fills_rectangles_with_the_mask_bands_first() {
        let filled = rectangles(&every_overlay());
        assert_eq!(
            geometry(&filled[..2]),
            [(0, 0, 1920, 138), (0, 942, 1920, 138)]
        );
        assert_eq!(filled[0].colour, BLACK);
        assert_eq!(filled[2].colour, RED);
    }

    #[test]
    fn the_overlays_switched_on_are_what_asks_for_a_drawing_at_all() {
        assert!(!PreviewOverlays::default().any());
        assert!(PreviewOverlays {
            thirds_grid: true,
            ..Default::default()
        }
        .any());
        // the crop needs both halves, a crop to draw and the toggle on
        assert!(!PreviewOverlays {
            crop: Some(LEFT_CROP),
            ..Default::default()
        }
        .any());
        assert!(!PreviewOverlays {
            crop_visible: true,
            ..Default::default()
        }
        .any());
        assert!(PreviewOverlays {
            content_outline: Some(FLAT_IN_SCOPE),
            ..Default::default()
        }
        .any());
    }
}
