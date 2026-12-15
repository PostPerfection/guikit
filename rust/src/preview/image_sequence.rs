use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use postkit::encode::{
    detect_image_format, find_source_frames, FrameRange, FrameRate, ImageFormat,
};
use postkit::pipeline::EncodeRunOptions;
use postkit::timeline::{ClipSound, SoundTrack, Timeline};
use tempfile::NamedTempFile;

pub(super) struct ImageSequence {
    list: NamedTempFile,
    fps: FrameRate,
    sound: Option<PathBuf>,
    frames: Vec<PathBuf>,
}

impl ImageSequence {
    pub(super) fn from_directory(directory: &Path, fps: FrameRate) -> Result<Self, String> {
        let frames = sequence_files(directory)?;
        Self::new(&frames, fps, None)
    }

    pub(super) fn new(
        frames: &[PathBuf],
        fps: FrameRate,
        sound: Option<&Path>,
    ) -> Result<Self, String> {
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

        let mut list =
            NamedTempFile::new().map_err(|e| format!("Cannot create frame list: {e}"))?;
        let mut writer = BufWriter::new(list.as_file_mut());
        for frame in frames {
            match frame.to_str() {
                Some(path) if !path.contains(['\r', '\n']) => {
                    writeln!(writer, "{path}")
                        .map_err(|e| format!("Cannot write frame list: {e}"))?;
                }
                _ => return Err(format!("Cannot list {} for preview", frame.display())),
            }
        }
        writer
            .flush()
            .map_err(|e| format!("Cannot write frame list: {e}"))?;
        drop(writer);
        let sound = sound
            .map(|path| {
                std::path::absolute(path)
                    .map_err(|e| format!("Cannot resolve {}: {e}", path.display()))
            })
            .transpose()?;
        Ok(Self {
            list,
            fps,
            sound,
            frames: frames.to_vec(),
        })
    }

    #[cfg(feature = "g2g")]
    pub(super) fn g2g_source(self) -> super::g2g::G2gSource {
        super::g2g::G2gSource::ImageSequence {
            frames: self.frames,
            frames_per_second: (self.fps.numerator, self.fps.denominator),
            sound: self.sound,
        }
    }

    pub(super) fn uri(&self) -> String {
        format!("mf://@{}", self.list.path().display())
    }

    pub(super) fn append_file_options(&self, options: &mut String) {
        let fps = self.fps.as_f64();
        options.push_str(&format!(",mf-fps={fps}"));
        if let Some(sound) = &self.sound {
            let duration = self.frames.len() as f64 / fps;
            let sound = sound.to_string_lossy();
            // mpv reads %length% before an option value as its length, which lets the value hold commas
            options.push_str(&format!(
                ",end={duration},audio-files-append=%{}%{sound}",
                sound.len()
            ));
        }
    }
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

        let sequence = ImageSequence::new(&frames, timeline.fps, Some(&sound)).unwrap();
        let list = std::fs::read_to_string(sequence.list.path()).unwrap();
        assert_eq!(
            list.lines().map(PathBuf::from).collect::<Vec<_>>(),
            expected
        );
        let mut file_options = String::from("pause=yes");
        sequence.append_file_options(&mut file_options);
        assert!(file_options.contains(",mf-fps=24,end="));
        assert!(file_options.ends_with(sound.to_str().unwrap()));

        let mut with_gap = timeline;
        with_gap.clips[0].start += 1;
        assert!(direct_dpx_frames(&with_gap, Some(&options))
            .unwrap()
            .is_none());
    }
}
