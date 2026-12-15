use std::path::{Path, PathBuf};

use postkit::encode::{
    detect_image_format, find_source_frames, FrameRange, FrameRate, ImageFormat,
};
use postkit::pipeline::EncodeRunOptions;
use postkit::timeline::{ClipSound, SoundTrack, Timeline};

use super::g2g::G2gSource;

pub(super) fn image_sequence_source_in(
    directory: &Path,
    fps: FrameRate,
) -> Result<G2gSource, String> {
    image_sequence_source(sequence_files(directory)?, fps, None)
}

pub(super) fn image_sequence_source(
    frames: Vec<PathBuf>,
    fps: FrameRate,
    sound: Option<&Path>,
) -> Result<G2gSource, String> {
    let Some(first) = frames.first() else {
        return Err("The image sequence contains no frames".to_string());
    };
    if fps.numerator == 0 || fps.denominator == 0 {
        return Err("The image sequence needs a positive frame rate".to_string());
    }
    let format = detect_image_format(first);
    if frames
        .iter()
        .any(|frame| detect_image_format(frame) != format)
    {
        return Err("Preview needs one image format throughout the sequence".to_string());
    }
    let sound = sound
        .map(|path| {
            std::path::absolute(path).map_err(|e| format!("Cannot resolve {}: {e}", path.display()))
        })
        .transpose()?;
    Ok(G2gSource::ImageSequence {
        frames,
        frames_per_second: (fps.numerator, fps.denominator),
        sound,
    })
}

fn sequence_files(directory: &Path) -> Result<Vec<PathBuf>, String> {
    let directory = std::path::absolute(directory)
        .map_err(|e| format!("Cannot resolve {}: {e}", directory.display()))?;
    find_source_frames(&directory).map_err(|e| format!("Cannot list {}: {e}", directory.display()))
}

pub(super) fn direct_dpx_frames(
    timeline: &Timeline,
    options: Option<&EncodeRunOptions>,
) -> Result<Option<Vec<PathBuf>>, String> {
    let Some(options) = options else {
        return Ok(None);
    };
    if timeline.subtitle.is_some()
        || options.extra_picture_filter.is_some()
        || options.subtitle_burn.is_some()
        || (options.source_colour != Default::default())
        || timeline.clips.iter().any(|clip| {
            clip.layer != 0
                || !clip.picture.is_dir()
                || clip.subtitle.is_some()
                || clip.source_colour != Default::default()
                || (matches!(&timeline.sound, SoundTrack::PerClip) && clip.sound != ClipSound::None)
        })
        || !timeline.base_gaps().is_empty()
    {
        return Ok(None);
    }

    let mut frames = Vec::new();
    let mut raster = None;
    for (_, clip) in timeline.base_clips() {
        let source = sequence_files(&clip.picture)?;
        if source.is_empty()
            || source
                .iter()
                .any(|path| detect_image_format(path) != ImageFormat::Dpx)
        {
            return Ok(None);
        }
        let size = postkit::encode::source_raster(&source[0])?;
        let processing = if clip.picture_processing.is_identity() {
            &options.picture
        } else {
            &clip.picture_processing
        };
        if raster.is_some_and(|raster| raster != size)
            || !processing.plan(size.0, size.1)?.is_identity()
        {
            return Ok(None);
        }
        raster = Some(size);
        let range = FrameRange {
            first_frame: clip.in_frame,
            frame_count: clip.out_frame - clip.in_frame,
        };
        frames.extend_from_slice(range.window_of(&source)?);
    }
    Ok((!frames.is_empty()).then_some(frames))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use postkit::timeline::{Clip, TIMELINE_FORMAT_VERSION};

    pub(crate) fn write_dpx_shot(directory: &Path, name: &str, frames: u64) -> PathBuf {
        let shot = directory.join(name);
        std::fs::create_dir(&shot).unwrap();
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc=s=64x48:r=24"])
            .args(["-frames:v", &frames.to_string()])
            .args(["-threads:v", "1", "-pix_fmt", "gbrp10le"])
            .arg(shot.join("Frame %02d.dpx"))
            .output()
            .unwrap();
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
        shot
    }

    #[test]
    fn a_dpx_timeline_keeps_the_cut_order_and_uses_its_stereo_override() {
        let directory = tempfile::tempdir().unwrap();
        let mut clips = Vec::new();
        let mut expected = Vec::new();
        for index in 0..5 {
            let picture = write_dpx_shot(directory.path(), &format!("Shot {index}"), 3);
            expected.extend([picture.join("Frame 02.dpx"), picture.join("Frame 03.dpx")]);
            clips.push(Clip {
                picture,
                start: index * 2,
                layer: 0,
                opacity: 1.0,
                in_frame: 1,
                out_frame: 3,
                sound: ClipSound::None,
                subtitle: None,
                source_colour: Default::default(),
                picture_processing: Default::default(),
            });
        }
        clips.reverse();
        let sound = directory.path().join("Stereo, mix.wav");
        let timeline = Timeline {
            version: TIMELINE_FORMAT_VERSION,
            fps: FrameRate::whole(24),
            clips,
            sound: SoundTrack::Override(sound.clone()),
            subtitle: None,
            reel_starts: Vec::new(),
        };
        timeline.check().unwrap();
        let options = EncodeRunOptions::default();
        let frames = direct_dpx_frames(&timeline, Some(&options))
            .unwrap()
            .unwrap();
        assert_eq!(frames, expected);

        let G2gSource::ImageSequence {
            frames,
            frames_per_second,
            sound: sequence_sound,
        } = image_sequence_source(frames, timeline.fps, Some(&sound)).unwrap()
        else {
            panic!("an image sequence source");
        };
        assert_eq!(frames, expected);
        assert_eq!(frames_per_second, (24, 1));
        assert_eq!(sequence_sound, Some(sound.clone()));

        let mut with_gap = timeline;
        with_gap.clips[0].start += 1;
        assert!(direct_dpx_frames(&with_gap, Some(&options))
            .unwrap()
            .is_none());
    }
}
