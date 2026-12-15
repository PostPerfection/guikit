//! Video preview drawn inside the app window, plus the tauri commands the page
//! drives it with. Each platform supplies its own host behind `attach`.
//!
//! Every command that talks to the player is `(async)`, which is what keeps its
//! body off the app's main thread: a plain tauri command runs inline on the
//! thread that dispatches the webview's IPC, and that is the thread the surface
//! renders on. libmpv forbids a call that waits on its core from the thread
//! driving the render context, and breaking that rule freezes both threads for
//! good, because the core hands the decoder's buffer allocation to the render
//! thread while the render thread waits for the core.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

use postkit::audio_levels::ChannelLevel;
use postkit::composited_preview::{render_grok_preview_stretches, render_mpv_preview_stretches};
use postkit::content_keys::ContentKeys;
use postkit::grok_player::{
    DecodeScale as GrokDecodeScale, GrokPlayer, SubtitleSlot as GrokSubtitleSlot,
};
use postkit::mpv_render::{MpvRenderPlayer, OsdAssOverlay};
use postkit::pipeline::EncodeRunOptions;
use postkit::timeline::{join_subtitles, mpv_edl_uri, render_black, render_sound, Timeline};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};

mod image_sequence;
use image_sequence::{direct_dpx_frames, ImageSequence};

mod overlays;
use overlays::{overlay_drawing, OsdRectangle, OverlayDrawing};
pub use overlays::{
    overlay_rectangles, ContentRectangle, OverlayRectangle, PreviewCrop, PreviewOverlays,
    SourceSize,
};

#[cfg(feature = "g2g")]
mod g2g;

mod player;
pub use player::{Backend, PlayState, Player};

pub mod player_controls;
pub mod screening_runner;
use screening_runner::PreviewRunnerPlayer;

mod timeline_preview;
use timeline_preview::{
    follow_grok_timeline, refuse_misplaced_options, remove_work_path, render_black_codestreams,
    render_stretches, timeline_backend, GrokTimelineRun, LoadedTimeline, StretchRender,
    TimelineFrames, TimelinePlayback, TimelinePlayer, TimelineRenderProgress,
    TIMELINE_RENDER_PROGRESS_EVENT,
};

/// The OSD overlay the QC drawings occupy. Ids belong to the libmpv client, so
/// this one is the app's alone.
const QC_OVERLAY_ID: i64 = 1;
/// Where mpv drew the picture on the surface it last rendered: the size of that
/// surface, and the bars it left around the picture.
const OSD_WIDTH_PROPERTY: &str = "osd-dimensions/w";
const OSD_HEIGHT_PROPERTY: &str = "osd-dimensions/h";
const OSD_MARGIN_LEFT_PROPERTY: &str = "osd-dimensions/ml";
const OSD_MARGIN_TOP_PROPERTY: &str = "osd-dimensions/mt";
const OSD_MARGIN_RIGHT_PROPERTY: &str = "osd-dimensions/mr";
const OSD_MARGIN_BOTTOM_PROPERTY: &str = "osd-dimensions/mb";
/// Options handed to the libavcodec decoder when it opens.
const DECODER_OPTIONS_PROPERTY: &str = "vd-lavc-o";
/// The file mpv currently has loaded, which a decode scale change reloads.
const PATH_PROPERTY: &str = "path";
const PAUSE_PROPERTY: &str = "pause";
/// The picture size the demuxer reports for the current video track, which is
/// what the container declares rather than what came out of the decoder.
const SOURCE_WIDTH_PROPERTY: &str = "current-tracks/video/demux-w";
const SOURCE_HEIGHT_PROPERTY: &str = "current-tracks/video/demux-h";
/// The size of the frame the decoder emitted, which the decode scale shrinks
/// only where the decoder implements lowres.
const DECODED_WIDTH_PROPERTY: &str = "video-params/w";
const DECODED_HEIGHT_PROPERTY: &str = "video-params/h";
// the frame size after mpv's video filters, the decoded size while there are none
const FILTERED_WIDTH_PROPERTY: &str = "video-out-params/w";
const FILTERED_HEIGHT_PROPERTY: &str = "video-out-params/h";
// mpv replaces a filter added under a label it already has
const PICTURE_FILTERS_LABEL: &str = "@picturefilters";
const HARDWARE_DECODING_PROPERTY: &str = "hwdec";
const HARDWARE_DECODING_OFF: &str = "no";
const HARDWARE_DECODING_COPY: &str = "auto-copy-safe";
const NO_PICTURE_FILTERS_ON_GROK: &str = "the grok player has no picture filter chain";
/// How many tracks the loaded file has, all types counted together.
const TRACK_COUNT_PROPERTY: &str = "track-list/count";
/// The external subtitle files a reload has to load again, as a per-file option.
const SUBTITLE_FILES_OPTION: &str = "sub-files";
/// mpv's list separator, which the option value above is joined with.
#[cfg(target_os = "windows")]
const SUBTITLE_FILE_SEPARATOR: &str = ";";
#[cfg(not(target_os = "windows"))]
const SUBTITLE_FILE_SEPARATOR: &str = ":";
/// `sub-add` flag that loads a file without selecting it, so each track lands in
/// the slot chosen for it rather than in whichever one mpv prefers.
const ADD_TRACK_UNSELECTED: &str = "auto";

const DROPPED_FRAMES_FIELD: &str = "dropped_frames";
const DELAYED_FRAMES_FIELD: &str = "delayed_frames";
const CACHE_SECONDS_FIELD: &str = "cache_seconds";
const DECODER_FPS_FIELD: &str = "decoder_fps";
const CONTAINER_FPS_FIELD: &str = "container_fps";
/// The HUD fields added to the metadata poll, and the mpv property behind each.
const HUD_COUNTER_PROPERTIES: [(&str, &str); 5] = [
    (DROPPED_FRAMES_FIELD, "frame-drop-count"),
    (DELAYED_FRAMES_FIELD, "vo-delayed-frame-count"),
    (CACHE_SECONDS_FIELD, "demuxer-cache-duration"),
    (DECODER_FPS_FIELD, "estimated-vf-fps"),
    (CONTAINER_FPS_FIELD, "container-fps"),
];

/// The metadata field the page's playlist advances on, and the mpv property
/// behind it. mpv only holds this true, paused on the last frame, because
/// postkit's player starts mpv with `keep-open` on.
const EOF_FIELD: &str = "eof";
const EOF_PROPERTY: &str = "eof-reached";
// the size of the frame mpv shows, after the picture filters when they are set
const SHOWN_FRAME_SIZE_PROPERTIES: [(&str, &str); 2] = [
    ("shown_frame_width", FILTERED_WIDTH_PROPERTY),
    ("shown_frame_height", FILTERED_HEIGHT_PROPERTY),
];
// the source channel levels the page's meter draws, null while the meter is off
const AUDIO_LEVELS_FIELD: &str = "audio_levels";
// under the app's cache folder: the timeline's sound, its joined subtitles for mpv, the black for its gaps
const TIMELINE_WORK_DIRECTORY: &str = "preview-timeline";
const TIMELINE_SOUND_FILE: &str = "timeline-sound.wav";
const TIMELINE_SUBTITLE_FILE: &str = "timeline-subtitles.srt";
const TIMELINE_BLACK_FILE: &str = "timeline-black.mkv";
const TIMELINE_BLACK_DIRECTORY: &str = "timeline-black";
// the rendered stretches, kept across loads unlike the files above
const TIMELINE_MPV_STRETCHES_DIRECTORY: &str = "timeline-stretches-mpv";
const TIMELINE_GROK_STRETCHES_DIRECTORY: &str = "timeline-stretches-grok";

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{attach, attach_under_page, EmbeddedPreview};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::{attach, EmbeddedPreview};

#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
pub use windows::{attach, EmbeddedPreview};

/// The preview surface, or the reason there is none. Playback commands hand
/// that reason back to the page rather than failing silently.
enum PreviewSurface {
    Embedded(EmbeddedPreview),
    Unavailable(String),
}

/// The player and what the page has set on it that mpv itself does not keep for
/// us: the decode scale, the subtitle files a reload has to load again, the size
/// of the picture the overlays are measured against, the overlays the page asked
/// for and the drawing they are on the player as.
pub struct PreviewPlayer {
    surface: PreviewSurface,
    decode_scale: Mutex<DecodeScale>,
    subtitle_tracks: Mutex<SubtitleTracks>,
    source_size: Mutex<Option<SourceSize>>,
    overlays: Mutex<PreviewOverlays>,
    drawn_overlay: Mutex<Option<OverlayDrawing>>,
    sent_rectangles: Mutex<Option<Vec<OverlayRectangle>>>,
    stereo_output: Mutex<player_controls::StereoMode>,
    picture_filters: Mutex<Option<Vec<String>>>,
    hardware_decoding_before_filters: Mutex<Option<String>>,
    timeline: Mutex<Option<LoadedTimeline>>,
    image_sequence: Mutex<Option<ImageSequence>>,
    timeline_generation: AtomicU64,
    // held through a timeline load, so two renders never write one cache folder
    timeline_load: Mutex<()>,
    // the cancel flag of the newest timeline load
    timeline_render_cancel: Mutex<Arc<AtomicBool>>,
}

impl PreviewPlayer {
    fn new(surface: PreviewSurface) -> Self {
        PreviewPlayer {
            surface,
            decode_scale: Mutex::new(DecodeScale::default()),
            subtitle_tracks: Mutex::new(SubtitleTracks::default()),
            source_size: Mutex::new(None),
            overlays: Mutex::new(PreviewOverlays::default()),
            drawn_overlay: Mutex::new(None),
            sent_rectangles: Mutex::new(None),
            stereo_output: Mutex::new(player_controls::StereoMode::default()),
            picture_filters: Mutex::new(None),
            hardware_decoding_before_filters: Mutex::new(None),
            timeline: Mutex::new(None),
            image_sequence: Mutex::new(None),
            timeline_generation: AtomicU64::new(0),
            timeline_load: Mutex::new(()),
            timeline_render_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
        }
    }

    /// The size the overlays measure against, read again every time so a reloaded
    /// track is measured as itself. mpv reports no size at all for the moment a
    /// reload takes, and the page sends the overlays inside it, so the last size
    /// read stands until another one arrives.
    fn source_size(&self, player: &MpvRenderPlayer) -> Option<SourceSize> {
        let decode_scale = *self.decode_scale.lock().unwrap();
        let read = if self.picture_filters_set() {
            read_size(player, FILTERED_WIDTH_PROPERTY, FILTERED_HEIGHT_PROPERTY)
        } else {
            read_source_size(player, decode_scale)
        };
        let mut remembered = self.source_size.lock().unwrap();
        if let Some(size) = read {
            *remembered = Some(size);
        }
        *remembered
    }

    fn player(&self) -> Result<&Player, String> {
        match &self.surface {
            PreviewSurface::Embedded(preview) => Ok(preview.player()),
            PreviewSurface::Unavailable(reason) => Err(reason.clone()),
        }
    }

    /// Ends grok playback, and with it any device decode batch, so the process can exit
    /// without waiting on the plugin's callbacks. Called from the app's exit handler.
    pub fn shutdown(&self) {
        if let Ok(player) = self.player() {
            player.grok().shutdown();
        }
    }

    pub fn mpv_version(&self) -> String {
        self.player()
            .and_then(|player| player.mpv().get_property_string("mpv-version"))
            .unwrap_or_else(|_| postkit::mpv_render::client_api_version())
    }

    /// Loading or stopping takes mpv's external subtitle tracks with it, so the
    /// track ids held here would name tracks that no longer exist, and the size
    /// held here would be another file's.
    fn forget_loaded_file(&self, mpv: &MpvRenderPlayer) -> Result<(), String> {
        *self.subtitle_tracks.lock().unwrap() = SubtitleTracks::default();
        *self.source_size.lock().unwrap() = None;
        *self.image_sequence.lock().unwrap() = None;
        // mpv keeps its video filters across loads
        set_picture_filters(mpv, self, None)
    }

    fn picture_filters_set(&self) -> bool {
        self.picture_filters.lock().unwrap().is_some()
    }
}

/// Put the video surface on the app's window. Failure leaves the app running
/// with playback disabled, so it never stops the app from starting.
pub fn create_player(app: &tauri::App, window_label: &str) -> PreviewPlayer {
    create_player_with(app, window_label, attach)
}

// for a window whose page draws over the video, made by create_player_window
#[cfg(target_os = "linux")]
pub fn create_player_under_page(app: &tauri::App, window_label: &str) -> PreviewPlayer {
    create_player_with(app, window_label, attach_under_page)
}

fn create_player_with(
    app: &tauri::App,
    window_label: &str,
    attach: fn(&tauri::Window) -> Result<EmbeddedPreview, String>,
) -> PreviewPlayer {
    let Some(window) = app.get_window(window_label) else {
        return PreviewPlayer::new(PreviewSurface::Unavailable(format!(
            "no window labelled {window_label}"
        )));
    };
    match attach(&window) {
        Ok(preview) => PreviewPlayer::new(PreviewSurface::Embedded(preview)),
        Err(error) => {
            eprintln!("[preview] embedded playback unavailable: {error}");
            PreviewPlayer::new(PreviewSurface::Unavailable(error))
        }
    }
}

// the part of the placeholder left on screen by the viewport and the page's scrolling containers
#[derive(Clone, Copy, Default, Deserialize)]
pub struct SurfaceClip {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Report where the page's video placeholder sits, in CSS pixels from the
/// top-left of the webview, so the embedded surface can be moved to match.
#[tauri::command]
pub fn preview_set_surface(
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    clip: SurfaceClip,
    visible: bool,
    state: tauri::State<'_, PreviewPlayer>,
) {
    if let PreviewSurface::Embedded(preview) = &state.surface {
        preview.set_surface(x, y, width, height, clip, visible);
    }
}

/// True when the video surface came up, which is what tells the page to report
/// its placeholder position and to show the preview panel at all.
#[tauri::command]
pub fn preview_is_embedded(state: tauri::State<'_, PreviewPlayer>) -> bool {
    matches!(&state.surface, PreviewSurface::Embedded(_))
}

// the files the content keys come from, named the way export requests name them
#[derive(Deserialize)]
pub struct ContentKeyPaths {
    kdm: Option<String>,
    recipient_key: Option<String>,
    keys: Option<String>,
}

fn resolve_content_keys(paths: Option<ContentKeyPaths>) -> Result<Option<ContentKeys>, String> {
    let Some(paths) = paths else {
        return Ok(None);
    };
    ContentKeys::from_options(
        paths.kdm.as_deref().map(Path::new),
        paths.recipient_key.as_deref().map(Path::new),
        paths.keys.as_deref().map(Path::new),
    )
}

#[tauri::command(async)]
pub fn preview_load(
    file_path: String,
    content_keys: Option<ContentKeyPaths>,
    other_packages: Vec<PathBuf>,
    image_sequence_fps: Option<postkit::encode::FrameRate>,
    play_state: PlayState,
    state: tauri::State<'_, PreviewPlayer>,
) -> Result<(), String> {
    state.cancel_timeline_render();
    let keys = resolve_content_keys(content_keys)?;
    let player = state.player()?;
    let path = Path::new(&file_path);
    if let Some(fps) = image_sequence_fps {
        if path.is_dir()
            && postkit::encode::detect_input_type(path) == postkit::encode::InputType::ImageSequence
        {
            let cancel = state.start_timeline_render();
            let sequence = ImageSequence::from_directory(path, fps)?;
            return state.load_unless_cancelled(&cancel, || {
                state.clear_timeline();
                load_image_sequence(player, &state, sequence, play_state)
            });
        }
    }
    state.clear_timeline();
    state.forget_loaded_file(player.mpv())?;
    send_decode_scale_to_grok(player, &state);
    player.load_source_with_packages(&file_path, keys, &other_packages, play_state)
}

fn load_image_sequence(
    player: &Player,
    state: &PreviewPlayer,
    sequence: ImageSequence,
    play_state: PlayState,
) -> Result<(), String> {
    state.forget_loaded_file(player.mpv())?;
    #[cfg(feature = "g2g")]
    if player.chosen_g2g().is_some() {
        return player.load_g2g(sequence.g2g_source(), play_state);
    }
    let mut file_options =
        reload_file_options(play_state.is_paused(), None, &SubtitleTracks::default());
    sequence.append_file_options(&mut file_options);
    player.load_mpv_uri(&sequence.uri(), &file_options)?;
    *state.image_sequence.lock().unwrap() = Some(sequence);
    Ok(())
}

#[derive(Serialize)]
pub struct TimelinePreview {
    // the page shows a picture-only hint while this is true
    picture_only: bool,
}

pub fn load_timeline_preview(
    app: &tauri::AppHandle,
    state: &PreviewPlayer,
    timeline: Timeline,
    options: Option<EncodeRunOptions>,
    play_state: PlayState,
) -> Result<TimelinePreview, String> {
    let player = state.player()?;
    let work_dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| format!("no cache folder to write the timeline's sound into: {e}"))?
        .join(TIMELINE_WORK_DIRECTORY);
    let mut emit_progress = |progress: TimelineRenderProgress| {
        if let Err(error) = app.emit(TIMELINE_RENDER_PROGRESS_EVENT, progress) {
            eprintln!("[timeline] {error}");
        }
    };
    let grok_generation = load_timeline(
        player,
        state,
        timeline,
        options.as_ref(),
        play_state,
        &work_dir,
        &mut emit_progress,
    )?;
    if let Some(generation) = grok_generation {
        follow_grok_timeline(app.clone(), generation);
    }
    Ok(TimelinePreview {
        picture_only: false,
    })
}

#[tauri::command(async)]
pub fn preview_cancel_timeline_render(state: tauri::State<'_, PreviewPlayer>) {
    state.cancel_timeline_render();
}

// the generation the grok timeline's ticker follows, None on mpv
fn load_timeline(
    player: &Player,
    state: &PreviewPlayer,
    timeline: Timeline,
    options: Option<&EncodeRunOptions>,
    play_state: PlayState,
    work_dir: &Path,
    on_progress: &mut dyn FnMut(TimelineRenderProgress),
) -> Result<Option<u64>, String> {
    let cancel = state.start_timeline_render();
    let _one_load_at_a_time = state.timeline_load.lock().unwrap();
    state.clear_timeline();
    timeline.check()?;
    let backend = timeline_backend(&timeline)?;
    refuse_misplaced_options(&timeline, options)?;
    let used_stretches = options.map(|_| match backend {
        Backend::Grok => TIMELINE_GROK_STRETCHES_DIRECTORY,
        Backend::Mpv => TIMELINE_MPV_STRETCHES_DIRECTORY,
        #[cfg(feature = "g2g")]
        Backend::G2g => unreachable!("timeline_backend picks grok or mpv"),
    });
    for stretches in [
        TIMELINE_MPV_STRETCHES_DIRECTORY,
        TIMELINE_GROK_STRETCHES_DIRECTORY,
    ] {
        if used_stretches != Some(stretches) {
            remove_work_path(&work_dir.join(stretches))?;
        }
    }
    let render = options.map(|options| StretchRender {
        options,
        on_progress,
    });
    if backend == Backend::Grok {
        let generation = load_grok_timeline(
            state,
            timeline,
            work_dir,
            render,
            &cancel,
            play_state,
            &PreviewRunnerPlayer(state),
        )?;
        return Ok(Some(generation));
    }
    load_mpv_timeline(
        player, state, &timeline, work_dir, render, &cancel, play_state,
    )?;
    Ok(None)
}

fn load_grok_timeline(
    state: &PreviewPlayer,
    timeline: Timeline,
    work_dir: &Path,
    render: Option<StretchRender>,
    cancel: &Arc<AtomicBool>,
    play_state: PlayState,
    player: &impl TimelinePlayer,
) -> Result<u64, String> {
    postkit::timeline::refuse_two_subtitle_sources(&timeline)?;
    std::fs::create_dir_all(work_dir)
        .map_err(|e| format!("cannot create {}: {e}", work_dir.display()))?;
    let rendered = render_stretches(render, cancel, |options, on_progress| {
        render_grok_preview_stretches(
            &timeline,
            options,
            &work_dir.join(TIMELINE_GROK_STRETCHES_DIRECTORY),
            cancel,
            on_progress,
        )
    })?;
    let sound_file = work_dir.join(TIMELINE_SOUND_FILE);
    let sound = render_sound(&timeline, &sound_file)?;
    let black_dir = work_dir.join(TIMELINE_BLACK_DIRECTORY);
    let black = render_black_codestreams(&timeline, &black_dir)?;
    state.load_unless_cancelled(cancel, || {
        let run = GrokTimelineRun::start(
            timeline,
            sound,
            black.as_deref(),
            &rendered,
            play_state,
            player,
        )?;
        Ok(state.install_timeline(TimelinePlayback::Grok(run), vec![sound_file, black_dir]))
    })
}

fn load_mpv_timeline(
    player: &Player,
    state: &PreviewPlayer,
    timeline: &Timeline,
    work_dir: &Path,
    render: Option<StretchRender>,
    cancel: &Arc<AtomicBool>,
    play_state: PlayState,
) -> Result<(), String> {
    postkit::timeline::refuse_two_subtitle_sources(timeline)?;
    if let Some(frames) = direct_dpx_frames(timeline, render.as_ref().map(|render| render.options))?
    {
        let sound = match &timeline.sound {
            postkit::timeline::SoundTrack::Override(sound) => Some(sound.as_path()),
            postkit::timeline::SoundTrack::PerClip => None,
        };
        let sequence = ImageSequence::new(&frames, timeline.fps, sound)?;
        return state.load_unless_cancelled(cancel, || {
            load_image_sequence(player, state, sequence, play_state)?;
            state.install_timeline(
                TimelinePlayback::Mpv(TimelineFrames::of(timeline)),
                Vec::new(),
            );
            Ok(())
        });
    }
    std::fs::create_dir_all(work_dir)
        .map_err(|e| format!("cannot create {}: {e}", work_dir.display()))?;
    let rendered = render_stretches(render, cancel, |options, on_progress| {
        render_mpv_preview_stretches(
            timeline,
            options,
            &work_dir.join(TIMELINE_MPV_STRETCHES_DIRECTORY),
            cancel,
            on_progress,
        )
    })?;
    let sound_file = work_dir.join(TIMELINE_SOUND_FILE);
    let subtitle_file = work_dir.join(TIMELINE_SUBTITLE_FILE);
    let black_file = work_dir.join(TIMELINE_BLACK_FILE);
    let sound = render_sound(timeline, &sound_file)?;
    let black = render_black(timeline, &black_file)?;
    let subtitle = match &timeline.subtitle {
        Some(subtitle) => Some(subtitle.clone()),
        None => join_subtitles(timeline, &subtitle_file)?,
    };
    let uri = mpv_edl_uri(timeline, sound.as_deref(), black.as_deref(), &rendered)?;
    state.load_unless_cancelled(cancel, || {
        state.forget_loaded_file(player.mpv())?;
        let file_options = {
            let mut tracks = state.subtitle_tracks.lock().unwrap();
            tracks.subtitle.file_path = subtitle.as_ref().map(|path| path.display().to_string());
            reload_file_options(play_state.is_paused(), None, &tracks)
        };
        #[cfg(feature = "g2g")]
        if let Some(g2g) = player.chosen_g2g() {
            let source = g2g::G2gSource::File {
                source: uri.clone(),
                title: None,
            };
            player.load_g2g(source, play_state)?;
            if let Some(subtitle) = &subtitle {
                g2g.set_subtitle_file(SubtitleTrackSlot::Subtitle, Some(subtitle))?;
            }
        } else {
            player.load_mpv_uri(&uri, &file_options)?;
        }
        #[cfg(not(feature = "g2g"))]
        player.load_mpv_uri(&uri, &file_options)?;
        state.install_timeline(
            TimelinePlayback::Mpv(TimelineFrames::of(timeline)),
            vec![sound_file, subtitle_file, black_file],
        );
        Ok(())
    })
}

// a source the grok player does not take plays on mpv, where content keys do not apply
#[tauri::command(async)]
pub fn preview_needs_content_keys(path: String) -> Result<bool, String> {
    let source = Path::new(&path);
    if !GrokPlayer::accepts(source) {
        return Ok(false);
    }
    match postkit::preview::resolve_picture(source) {
        Ok(resolved) => Ok(resolved.encrypted),
        // a directory of bare codestreams names no CPL
        Err(postkit::preview::PreviewError::Resolve(_)) => Ok(false),
        Err(error) => Err(error.to_string()),
    }
}

// a scale set while mpv was on screen never reached grok
fn send_decode_scale_to_grok(player: &Player, state: &PreviewPlayer) {
    let scale = *state.decode_scale.lock().unwrap();
    player.grok().set_decode_scale(scale.grok_decode_scale());
}

#[tauri::command(async)]
pub fn preview_play_pause(state: tauri::State<'_, PreviewPlayer>) -> Result<(), String> {
    state.player()?.play_pause()
}

#[tauri::command(async)]
pub fn preview_seek(seconds: f64, state: tauri::State<'_, PreviewPlayer>) -> Result<(), String> {
    if let Some(sought) = state.with_grok_timeline(|run, player| run.seek_by(seconds, player)) {
        return sought;
    }
    state.player()?.seek(seconds)
}

#[tauri::command(async)]
pub fn preview_seek_absolute(
    seconds: f64,
    state: tauri::State<'_, PreviewPlayer>,
) -> Result<(), String> {
    if let Some(sought) = state.with_grok_timeline(|run, player| run.seek(seconds, player)) {
        return sought;
    }
    state.player()?.seek_absolute(seconds)
}

/// mpv's frame steps, which both pause playback.
const FRAME_STEP: &str = "frame-step";
const FRAME_BACK_STEP: &str = "frame-back-step";

#[tauri::command(async)]
pub fn preview_frame_step(state: tauri::State<'_, PreviewPlayer>) -> Result<(), String> {
    state.player()?.frame_step()
}

#[tauri::command(async)]
pub fn preview_frame_back_step(state: tauri::State<'_, PreviewPlayer>) -> Result<(), String> {
    state.player()?.frame_back_step()
}

#[tauri::command(async)]
pub fn preview_stop(state: tauri::State<'_, PreviewPlayer>) -> Result<(), String> {
    stop_preview(&state)
}

fn stop_preview(state: &PreviewPlayer) -> Result<(), String> {
    state.cancel_timeline_render();
    let player = state.player()?;
    state.clear_timeline();
    state.forget_loaded_file(player.mpv())?;
    player.stop()
}

#[tauri::command(async)]
pub fn preview_get_position(state: tauri::State<'_, PreviewPlayer>) -> Result<f64, String> {
    let player = state.player()?;
    match state.timeline_position(player)? {
        Some(position) => position
            .seconds
            .ok_or_else(|| "nothing is loaded".to_string()),
        None => player.position(),
    }
}

#[tauri::command(async)]
pub fn preview_get_duration(state: tauri::State<'_, PreviewPlayer>) -> Result<f64, String> {
    if let Some(duration) = state.timeline_duration() {
        return Ok(duration);
    }
    state.player()?.duration()
}

/// Playback position, the HUD counters and the end-of-file flag as one JSON
/// object, polled by the page every quarter second.
///
/// The poll is also where the overlays follow the picture: nothing tells the page
/// when a load or a resized surface has moved it under them.
#[tauri::command(async)]
pub fn preview_get_metadata(state: tauri::State<'_, PreviewPlayer>) -> Result<String, String> {
    poll_metadata(state.player()?, &state)
}

fn poll_metadata(player: &Player, state: &PreviewPlayer) -> Result<String, String> {
    let metadata = backend_metadata(player, state)?;
    with_extra_fields(&metadata, &state.timeline_fields(player)?)
}

fn backend_metadata(player: &Player, state: &PreviewPlayer) -> Result<String, String> {
    #[cfg(feature = "g2g")]
    if let Some(g2g) = player.active_g2g() {
        g2g.apply_overlays(state);
        return g2g.metadata_json();
    }
    if player.active() == Backend::Grok {
        apply_grok_overlays(player.grok(), state);
        let levels = audio_levels_json(player.grok().audio_levels())?;
        return with_extra_fields(
            &player.grok().metadata_json(),
            &[(AUDIO_LEVELS_FIELD, levels)],
        );
    }
    apply_overlays(player.mpv(), state)?;
    player_metadata(player.mpv())
}

fn audio_levels_json(levels: Option<Vec<ChannelLevel>>) -> Result<String, String> {
    serde_json::to_string(&levels).map_err(|error| error.to_string())
}

fn player_metadata(player: &MpvRenderPlayer) -> Result<String, String> {
    let mut fields: Vec<(&str, String)> = HUD_COUNTER_PROPERTIES
        .iter()
        .map(|(field, property)| (*field, json_number(player.get_property_f64(property).ok())))
        .collect();
    fields.extend(
        SHOWN_FRAME_SIZE_PROPERTIES
            .iter()
            .map(|(field, property)| (*field, json_number(player.get_property_f64(property).ok()))),
    );
    fields.push((
        EOF_FIELD,
        json_bool(player.get_property_bool(EOF_PROPERTY).ok()),
    ));
    fields.push((
        AUDIO_LEVELS_FIELD,
        audio_levels_json(player.audio_levels())?,
    ));
    with_extra_fields(&player.get_metadata()?, &fields)
}

#[tauri::command(async)]
pub fn preview_load_dcp(
    dir_path: String,
    content_keys: Option<ContentKeyPaths>,
    state: tauri::State<'_, PreviewPlayer>,
) -> Result<(), String> {
    state.cancel_timeline_render();
    let keys = resolve_content_keys(content_keys)?;
    let player = state.player()?;
    state.clear_timeline();
    state.forget_loaded_file(player.mpv())?;
    send_decode_scale_to_grok(player, &state);
    player.load_package_dir(&dir_path, keys)
}

/// Draw the requested QC overlays over playback, or none of them.
#[tauri::command(async)]
pub fn preview_set_overlays(
    overlays: PreviewOverlays,
    state: tauri::State<'_, PreviewPlayer>,
) -> Result<(), String> {
    install_overlays(overlays, state.player()?, &state)
}

fn install_overlays(
    overlays: PreviewOverlays,
    player: &Player,
    state: &PreviewPlayer,
) -> Result<(), String> {
    *state.overlays.lock().unwrap() = overlays;
    #[cfg(feature = "g2g")]
    if let Some(g2g) = player.active_g2g() {
        g2g.apply_overlays(state);
        return Ok(());
    }
    if player.active() == Backend::Grok {
        apply_grok_overlays(player.grok(), state);
        return Ok(());
    }
    apply_overlays(player.mpv(), state)
}

// grok draws these into the frame it composes
fn apply_grok_overlays(player: &GrokPlayer, state: &PreviewPlayer) {
    let overlays = state.overlays.lock().unwrap();
    let mut sent = state.sent_rectangles.lock().unwrap();
    if !overlays.any() && sent.is_none() {
        return;
    }
    let Some(source) = grok_source_size(player) else {
        return;
    };
    let rectangles = overlay_rectangles(&overlays, source);
    let wanted = (!rectangles.is_empty()).then_some(rectangles);
    if *sent == wanted {
        return;
    }
    player.set_overlay(wanted.clone().unwrap_or_default());
    *sent = wanted;
}

fn grok_source_size(player: &GrokPlayer) -> Option<SourceSize> {
    let (width, height) = player.source_size()?;
    SourceSize::new(f64::from(width), f64::from(height))
}

/// Put the overlays the page asked for on the player, measured against the
/// picture and where it sits on the surface as they are now. The drawing already
/// installed is remembered, so a poll that finds nothing moved sends nothing.
fn apply_overlays(player: &MpvRenderPlayer, state: &PreviewPlayer) -> Result<(), String> {
    let mut overlays = *state.overlays.lock().unwrap();
    // the filtered frame has had the crop taken off already
    if state.picture_filters_set() {
        overlays.crop_visible = false;
    }
    let mut drawn = state.drawn_overlay.lock().unwrap();
    if !overlays.any() && drawn.is_none() {
        return Ok(());
    }
    let wanted = overlay_drawing(
        &overlays,
        state.source_size(player),
        read_osd_rectangle(player),
    );
    if *drawn == wanted {
        return Ok(());
    }
    player.set_osd_overlay(
        QC_OVERLAY_ID,
        wanted.as_ref().map(|drawing| OsdAssOverlay {
            events: &drawing.events,
            play_res_x: drawing.play_res_x,
            play_res_y: drawing.play_res_y,
        }),
    )?;
    *drawn = wanted;
    Ok(())
}

// the build's ffmpeg filters, to show the frame the build writes
#[tauri::command(async)]
pub fn preview_set_picture_filters(
    filters: Option<Vec<String>>,
    state: tauri::State<'_, PreviewPlayer>,
) -> Result<(), String> {
    let player = state.player()?;
    if player.active() == Backend::Grok {
        return match filters {
            Some(_) => Err(NO_PICTURE_FILTERS_ON_GROK.to_string()),
            None => Ok(()),
        };
    }
    #[cfg(feature = "g2g")]
    if let Some(g2g) = player.active_g2g() {
        g2g.set_picture_filters(filters.as_deref())?;
        g2g.apply_overlays(&state);
        return Ok(());
    }
    set_picture_filters(player.mpv(), &state, filters)?;
    apply_overlays(player.mpv(), &state)
}

// grok has no filter chain
#[tauri::command(async)]
pub fn preview_takes_picture_filters(path: String) -> bool {
    !GrokPlayer::accepts(Path::new(&path))
}

// an empty chain is a source already at the build's raster
fn set_picture_filters(
    player: &MpvRenderPlayer,
    state: &PreviewPlayer,
    filters: Option<Vec<String>>,
) -> Result<(), String> {
    let mut installed = state.picture_filters.lock().unwrap();
    let wanted_graph = filters.as_ref().filter(|chain| !chain.is_empty());
    let installed_graph = installed.as_ref().is_some_and(|chain| !chain.is_empty());
    match wanted_graph {
        Some(chain) if installed_graph => {
            player.command(&["vf", "add", &picture_filter_entry(chain)])?
        }
        Some(chain) => add_first_picture_filters(player, state, chain)?,
        None if installed_graph => {
            player.command(&["vf", "remove", PICTURE_FILTERS_LABEL])?;
            restore_hardware_decoding(player, state)?;
        }
        None => {}
    }
    *installed = filters;
    Ok(())
}

// mpv's lavfi graph takes software frames only
fn add_first_picture_filters(
    player: &MpvRenderPlayer,
    state: &PreviewPlayer,
    chain: &[String],
) -> Result<(), String> {
    let hardware_decoding = player.get_property_string(HARDWARE_DECODING_PROPERTY)?;
    if hardware_decoding != HARDWARE_DECODING_OFF {
        player.set_property(HARDWARE_DECODING_PROPERTY, HARDWARE_DECODING_COPY)?;
    }
    *state.hardware_decoding_before_filters.lock().unwrap() = Some(hardware_decoding);
    let added = player.command(&["vf", "add", &picture_filter_entry(chain)]);
    if added.is_err() {
        restore_hardware_decoding(player, state)?;
    }
    added
}

fn restore_hardware_decoding(
    player: &MpvRenderPlayer,
    state: &PreviewPlayer,
) -> Result<(), String> {
    let hardware_decoding = state
        .hardware_decoding_before_filters
        .lock()
        .unwrap()
        .take()
        .ok_or("the picture filters went on without recording the hwdec they replaced")?;
    player.set_property(HARDWARE_DECODING_PROPERTY, &hardware_decoding)
}

// mpv reads everything between the brackets as one lavfi graph
fn picture_filter_entry(chain: &[String]) -> String {
    format!("{PICTURE_FILTERS_LABEL}:lavfi=[{}]", chain.join(","))
}

/// Where mpv put the picture on the surface, which it only knows once it has
/// rendered a frame there.
fn read_osd_rectangle(player: &MpvRenderPlayer) -> Option<OsdRectangle> {
    Some(OsdRectangle {
        width: player.get_property_f64(OSD_WIDTH_PROPERTY).ok()?,
        height: player.get_property_f64(OSD_HEIGHT_PROPERTY).ok()?,
        margin_left: player.get_property_f64(OSD_MARGIN_LEFT_PROPERTY).ok()?,
        margin_top: player.get_property_f64(OSD_MARGIN_TOP_PROPERTY).ok()?,
        margin_right: player.get_property_f64(OSD_MARGIN_RIGHT_PROPERTY).ok()?,
        margin_bottom: player.get_property_f64(OSD_MARGIN_BOTTOM_PROPERTY).ok()?,
    })
}

fn read_source_size(player: &MpvRenderPlayer, decode_scale: DecodeScale) -> Option<SourceSize> {
    resolve_source_size(
        read_size(player, SOURCE_WIDTH_PROPERTY, SOURCE_HEIGHT_PROPERTY),
        read_size(player, DECODED_WIDTH_PROPERTY, DECODED_HEIGHT_PROPERTY),
        decode_scale,
    )
}

/// The size the crop is measured against: what the container declares, which no
/// decode scale changes, or the decoded frame where it declares nothing.
fn resolve_source_size(
    demuxed: Option<SourceSize>,
    decoded: Option<SourceSize>,
    decode_scale: DecodeScale,
) -> Option<SourceSize> {
    if demuxed.is_some() {
        return demuxed;
    }
    // nothing declared for this source, so take the decoded frame as having
    // been shrunk by the decode scale, which only holds for a decoder that
    // implements lowres
    decoded?.scaled_by(decode_scale.frame_divisor())
}

fn read_size(
    player: &MpvRenderPlayer,
    width_property: &str,
    height_property: &str,
) -> Option<SourceSize> {
    let width = player.get_property_f64(width_property).ok()?;
    let height = player.get_property_f64(height_property).ok()?;
    SourceSize::new(width, height)
}

/// How much of the picture the decoder reconstructs. JPEG 2000 drops DWT levels
/// to reach half and quarter, so each step costs a fraction of a full decode.
#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecodeScale {
    #[default]
    Full,
    Half,
    Quarter,
}

impl DecodeScale {
    /// libavcodec's `lowres` level, which halves each dimension per step.
    fn lowres_level(self) -> u32 {
        match self {
            DecodeScale::Full => 0,
            DecodeScale::Half => 1,
            DecodeScale::Quarter => 2,
        }
    }

    fn decoder_option_value(self) -> String {
        format!("lowres={}", self.lowres_level())
    }

    /// What a decoder that implements lowres makes the frame smaller by.
    fn frame_divisor(self) -> f64 {
        f64::from(1u32 << self.lowres_level())
    }

    #[cfg(feature = "g2g")]
    fn g2g_lowres(self) -> g2g_player::Lowres {
        match self {
            DecodeScale::Full => g2g_player::Lowres::Full,
            DecodeScale::Half => g2g_player::Lowres::Half,
            DecodeScale::Quarter => g2g_player::Lowres::Quarter,
        }
    }

    // grok drops the same number of DWT levels lowres names
    fn grok_decode_scale(self) -> GrokDecodeScale {
        match self {
            DecodeScale::Full => GrokDecodeScale::Full,
            DecodeScale::Half => GrokDecodeScale::Half,
            DecodeScale::Quarter => GrokDecodeScale::Quarter,
        }
    }
}

#[tauri::command(async)]
pub fn preview_set_decode_scale(
    scale: DecodeScale,
    state: tauri::State<'_, PreviewPlayer>,
) -> Result<(), String> {
    let player = state.player()?;
    *state.decode_scale.lock().unwrap() = scale;
    if player.active() == Backend::Grok {
        player.grok().set_decode_scale(scale.grok_decode_scale());
        return Ok(());
    }
    #[cfg(feature = "g2g")]
    if let Some(g2g) = player.active_g2g() {
        return g2g.set_decode_scale(scale.g2g_lowres());
    }
    let mpv = player.mpv();
    mpv.set_property(DECODER_OPTIONS_PROPERTY, &scale.decoder_option_value())?;
    // lowres is read when the decoder opens, so the file has to be loaded again
    let Ok(path) = mpv.get_property_string(PATH_PROPERTY) else {
        return Ok(());
    };
    let paused = mpv.get_property_bool(PAUSE_PROPERTY).unwrap_or(true);
    let tracks = state.subtitle_tracks.lock().unwrap();
    let mut file_options = reload_file_options(paused, mpv.get_position().ok(), &tracks);
    if let Some(sequence) = state.image_sequence.lock().unwrap().as_ref() {
        sequence.append_file_options(&mut file_options);
    }
    mpv.command(&["loadfile", &path, "replace", "0", &file_options])
}

/// The per-file options the reload carries. The subtitle files ride along with
/// it because a `sub-add` sent straight after a `loadfile` is refused, the file
/// not being loaded yet, and mpv hands the same ids back to the same files as
/// long as the list keeps its order.
fn reload_file_options(paused: bool, position: Option<f64>, tracks: &SubtitleTracks) -> String {
    let mut options = format!("{PAUSE_PROPERTY}={}", yes_or_no(paused));
    if let Some(position) = position {
        options.push_str(&format!(",start={position}"));
    }
    let files: Vec<&str> = SUBTITLE_TRACK_SLOTS
        .iter()
        .filter_map(|slot| slot.state_in(tracks).file_path.as_deref())
        .collect();
    if !files.is_empty() {
        options.push_str(&format!(
            ",{SUBTITLE_FILES_OPTION}={}",
            files.join(SUBTITLE_FILE_SEPARATOR)
        ));
    }
    for slot in SUBTITLE_TRACK_SLOTS {
        if let Some(track_id) = slot.state_in(tracks).track_id {
            options.push_str(&format!(",{}={track_id}", slot.selection_property()));
        }
    }
    options
}

fn yes_or_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

/// mpv's two subtitle slots. The secondary one renders at the top of the frame,
/// which is where a caption track belongs while a subtitle track holds the
/// bottom.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubtitleTrackSlot {
    Subtitle,
    Caption,
}

/// Both slots, in the order their files are handed to mpv, which is the order it
/// numbers the tracks in.
const SUBTITLE_TRACK_SLOTS: [SubtitleTrackSlot; 2] =
    [SubtitleTrackSlot::Subtitle, SubtitleTrackSlot::Caption];

impl SubtitleTrackSlot {
    fn selection_property(self) -> &'static str {
        match self {
            SubtitleTrackSlot::Subtitle => "sid",
            SubtitleTrackSlot::Caption => "secondary-sid",
        }
    }

    fn visibility_property(self) -> &'static str {
        match self {
            SubtitleTrackSlot::Subtitle => "sub-visibility",
            SubtitleTrackSlot::Caption => "secondary-sub-visibility",
        }
    }

    fn state_in(self, tracks: &SubtitleTracks) -> &SubtitleTrackState {
        match self {
            SubtitleTrackSlot::Subtitle => &tracks.subtitle,
            SubtitleTrackSlot::Caption => &tracks.caption,
        }
    }

    fn state_in_mut(self, tracks: &mut SubtitleTracks) -> &mut SubtitleTrackState {
        match self {
            SubtitleTrackSlot::Subtitle => &mut tracks.subtitle,
            SubtitleTrackSlot::Caption => &mut tracks.caption,
        }
    }

    fn grok_slot(self) -> GrokSubtitleSlot {
        match self {
            SubtitleTrackSlot::Subtitle => GrokSubtitleSlot::Subtitle,
            SubtitleTrackSlot::Caption => GrokSubtitleSlot::Caption,
        }
    }

    #[cfg(feature = "g2g")]
    fn g2g_slot(self) -> g2g_player::SubtitleSlot {
        match self {
            SubtitleTrackSlot::Subtitle => g2g_player::SubtitleSlot::Subtitle,
            SubtitleTrackSlot::Caption => g2g_player::SubtitleSlot::Caption,
        }
    }
}

#[derive(Default)]
struct SubtitleTracks {
    subtitle: SubtitleTrackState,
    caption: SubtitleTrackState,
}

#[derive(Default)]
struct SubtitleTrackState {
    file_path: Option<String>,
    /// mpv's id for the loaded file, which `sub-remove` and the slot's selection
    /// property both name it by.
    track_id: Option<i64>,
}

/// Load a subtitle file into one of mpv's subtitle slots, or drop what is in it
/// by passing no path. Only the formats libass reads natively work: SRT, ASS or
/// SSA and WebVTT, so a wizard converts its subtitle XML to SRT first. A file
/// has to be playing, since the track is added to it.
#[tauri::command(async)]
pub fn preview_set_subtitle_file(
    track: SubtitleTrackSlot,
    file_path: Option<String>,
    state: tauri::State<'_, PreviewPlayer>,
) -> Result<(), String> {
    let player = state.player()?;
    if player.active() == Backend::Grok {
        return player
            .grok()
            .set_subtitle_file(track.grok_slot(), file_path.as_deref().map(Path::new));
    }
    #[cfg(feature = "g2g")]
    if let Some(g2g) = player.active_g2g() {
        g2g.set_subtitle_file(track, file_path.as_deref().map(Path::new))?;
        // a file loaded into a slot toggled off earlier shows nothing
        if file_path.is_some() {
            g2g.set_subtitle_visibility(track, true);
        }
        return Ok(());
    }
    let mpv = player.mpv();
    let mut tracks = state.subtitle_tracks.lock().unwrap();
    track.state_in_mut(&mut tracks).file_path = file_path.clone();
    reload_subtitle_tracks(mpv, &mut tracks)?;
    if file_path.is_none() {
        return Ok(());
    }
    // the slot may have been toggled off earlier, and a file loaded into a
    // hidden slot shows nothing
    set_track_visibility(mpv, track, true)
}

/// Render or hide one of the subtitle slots, which leaves the track loaded.
#[tauri::command(async)]
pub fn preview_set_subtitle_visibility(
    track: SubtitleTrackSlot,
    visible: bool,
    state: tauri::State<'_, PreviewPlayer>,
) -> Result<(), String> {
    let player = state.player()?;
    if player.active() == Backend::Grok {
        player
            .grok()
            .set_subtitle_visibility(track.grok_slot(), visible);
        return Ok(());
    }
    #[cfg(feature = "g2g")]
    if let Some(g2g) = player.active_g2g() {
        g2g.set_subtitle_visibility(track, visible);
        return Ok(());
    }
    set_track_visibility(player.mpv(), track, visible)
}

// the choice carries over to the compositions that follow
#[tauri::command(async)]
pub fn preview_set_subtitle_language(
    track: SubtitleTrackSlot,
    language: String,
    state: tauri::State<'_, PreviewPlayer>,
) -> Result<(), String> {
    let player = state.player()?;
    if player.active() != Backend::Grok {
        return Err("only a composition the grok player plays has subtitle languages".to_string());
    }
    player
        .grok()
        .set_subtitle_language(track.grok_slot(), &language)
}

fn set_track_visibility(
    player: &MpvRenderPlayer,
    track: SubtitleTrackSlot,
    visible: bool,
) -> Result<(), String> {
    player.set_property(track.visibility_property(), yes_or_no(visible))
}

/// Take every loaded track off mpv and add the wanted ones back in slot order,
/// so the ids mpv hands out follow that order however the page got here.
fn reload_subtitle_tracks(
    player: &MpvRenderPlayer,
    tracks: &mut SubtitleTracks,
) -> Result<(), String> {
    let mut loaded: Vec<i64> = SUBTITLE_TRACK_SLOTS
        .iter()
        .filter_map(|slot| slot.state_in(tracks).track_id)
        .collect();
    // highest first, so a removal cannot renumber a track still to be removed
    loaded.sort_unstable_by(|left, right| right.cmp(left));
    for track_id in loaded {
        player.command(&["sub-remove", &track_id.to_string()])?;
    }
    for slot in SUBTITLE_TRACK_SLOTS {
        slot.state_in_mut(tracks).track_id = None;
    }
    for slot in SUBTITLE_TRACK_SLOTS {
        let Some(file_path) = slot.state_in(tracks).file_path.clone() else {
            continue;
        };
        player.command(&["sub-add", &file_path, ADD_TRACK_UNSELECTED])?;
        let track_id = added_track_id(player)?;
        player.set_property(slot.selection_property(), &track_id.to_string())?;
        slot.state_in_mut(tracks).track_id = Some(track_id);
    }
    Ok(())
}

/// The id of the track just added, which `sub-add` appends to the track list.
fn added_track_id(player: &MpvRenderPlayer) -> Result<i64, String> {
    let count = read_track_number(player, TRACK_COUNT_PROPERTY)?;
    read_track_number(player, &format!("track-list/{}/id", count - 1))
}

fn read_track_number(player: &MpvRenderPlayer, property: &str) -> Result<i64, String> {
    let value = player.get_property_string(property)?;
    value
        .parse()
        .map_err(|_| format!("property {property} is not a number: {value}"))
}

/// Append fields, already rendered as JSON values, to the metadata postkit
/// produced, which owns the position and pause fields the transport bar reads.
fn with_extra_fields(metadata_json: &str, fields: &[(&str, String)]) -> Result<String, String> {
    let base = metadata_json
        .strip_suffix('}')
        .ok_or_else(|| format!("metadata is not a JSON object: {metadata_json}"))?;
    let appended: String = fields
        .iter()
        .map(|(name, value)| format!(", \"{name}\": {value}"))
        .collect();
    Ok(format!("{base}{appended}}}"))
}

fn json_number(value: Option<f64>) -> String {
    match value {
        Some(number) if number.is_finite() => number.to_string(),
        _ => "null".to_string(),
    }
}

fn json_bool(value: Option<bool>) -> String {
    match value {
        Some(flag) => flag.to_string(),
        None => "null".to_string(),
    }
}

#[cfg(test)]
mod grok_fixture;

#[cfg(test)]
mod backend_selection_tests;

#[cfg(test)]
mod end_of_file_tests;

#[cfg(all(test, feature = "g2g"))]
mod timeline_tests;

#[cfg(all(test, feature = "g2g"))]
mod g2g_software_render_tests;

#[cfg(test)]
mod content_keys_tests;

#[cfg(test)]
mod grok_playback_tests;

#[cfg(test)]
mod display_profile_tests;

#[cfg(test)]
mod stereo_output_tests;

#[cfg(test)]
mod loaded_picture_tests;

#[cfg(test)]
mod level_meter_tests;

#[cfg(test)]
mod sound_source_tests;

#[cfg(test)]
mod overlay_placement_tests;

#[cfg(test)]
mod picture_filters_tests;

#[cfg(all(test, target_os = "linux"))]
mod grok_presenter_tests;

#[cfg(all(test, target_os = "linux"))]
mod render_thread_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn loaded_track(file_path: &str, track_id: i64) -> SubtitleTrackState {
        SubtitleTrackState {
            file_path: Some(file_path.to_string()),
            track_id: Some(track_id),
        }
    }

    #[test]
    fn decode_scale_maps_to_lowres_levels() {
        assert_eq!(DecodeScale::Full.decoder_option_value(), "lowres=0");
        assert_eq!(DecodeScale::Half.decoder_option_value(), "lowres=1");
        assert_eq!(DecodeScale::Quarter.decoder_option_value(), "lowres=2");
    }

    #[test]
    fn decode_scale_halves_the_frame_per_level() {
        assert_eq!(DecodeScale::Full.frame_divisor(), 1.0);
        assert_eq!(DecodeScale::Half.frame_divisor(), 2.0);
        assert_eq!(DecodeScale::Quarter.frame_divisor(), 4.0);
    }

    /// The crop the job applies, in pixels off the edges of a 1920x1080 source.
    const JOB_CROP: PreviewCrop = PreviewCrop {
        left: 200,
        right: 0,
        top: 100,
        bottom: 60,
    };

    /// The band that crop leaves on the left of an HD picture, which is the one
    /// part of the drawing a wrongly measured source size would move.
    const JOB_CROP_LEFT_BAND_ON_HD: &str = "m 0 0 l 200 0 l 200 1080 l 0 1080";

    fn crop_drawing(source_size: Option<SourceSize>) -> Option<OverlayDrawing> {
        overlay_drawing(
            &PreviewOverlays {
                crop: Some(JOB_CROP),
                crop_visible: true,
                ..Default::default()
            },
            source_size,
            None,
        )
    }

    #[test]
    fn the_crop_draws_the_same_bands_at_every_decode_scale() {
        let hd = SourceSize::new(1920.0, 1080.0);
        let on_hd = crop_drawing(hd).unwrap();
        assert!(
            on_hd.events.contains(JOB_CROP_LEFT_BAND_ON_HD),
            "{}",
            on_hd.events
        );
        // a decoder that implements lowres hands back a smaller frame at each
        // step, and one that does not hands back the same frame every time
        for (decode_scale, decoded_width, decoded_height) in [
            (DecodeScale::Full, 1920.0, 1080.0),
            (DecodeScale::Half, 960.0, 540.0),
            (DecodeScale::Half, 1920.0, 1080.0),
            (DecodeScale::Quarter, 480.0, 270.0),
            (DecodeScale::Quarter, 1920.0, 1080.0),
        ] {
            let source_size = resolve_source_size(
                hd,
                SourceSize::new(decoded_width, decoded_height),
                decode_scale,
            );
            assert!(crop_drawing(source_size) == Some(on_hd.clone()));
        }
    }

    #[test]
    fn a_source_that_declares_no_size_falls_back_to_the_decoded_frame() {
        let source_size =
            resolve_source_size(None, SourceSize::new(960.0, 540.0), DecodeScale::Half);
        let drawing = crop_drawing(source_size).unwrap();
        assert!(
            drawing.events.contains(JOB_CROP_LEFT_BAND_ON_HD),
            "{}",
            drawing.events
        );
        assert_eq!((drawing.play_res_x, drawing.play_res_y), (1920, 1080));
    }

    #[test]
    fn a_crop_is_left_out_while_nothing_reports_a_size() {
        assert!(resolve_source_size(None, None, DecodeScale::Full).is_none());
        assert!(crop_drawing(None).is_none());
    }

    #[test]
    fn a_reload_with_no_subtitles_keeps_the_position_and_pause() {
        let options = reload_file_options(true, Some(1.5), &SubtitleTracks::default());
        assert_eq!(options, "pause=yes,start=1.5");
    }

    #[test]
    fn a_reload_loads_both_subtitle_files_back_into_their_slots() {
        let tracks = SubtitleTracks {
            subtitle: loaded_track("/subtitles.srt", 1),
            caption: loaded_track("/captions.srt", 2),
        };
        let options = reload_file_options(false, Some(4.0), &tracks);
        assert_eq!(
            options,
            format!(
                "pause=no,start=4,sub-files=/subtitles.srt{SUBTITLE_FILE_SEPARATOR}/captions.srt,sid=1,secondary-sid=2"
            )
        );
    }

    #[test]
    fn a_reload_carries_a_caption_track_on_its_own() {
        let tracks = SubtitleTracks {
            caption: loaded_track("/captions.srt", 1),
            ..Default::default()
        };
        let options = reload_file_options(true, None, &tracks);
        assert_eq!(options, "pause=yes,sub-files=/captions.srt,secondary-sid=1");
    }

    #[test]
    fn a_subtitle_file_nothing_has_loaded_yet_is_left_out_of_the_reload() {
        let tracks = SubtitleTracks {
            subtitle: SubtitleTrackState {
                file_path: Some("/subtitles.srt".to_string()),
                track_id: None,
            },
            ..Default::default()
        };
        let options = reload_file_options(true, None, &tracks);
        assert_eq!(options, "pause=yes,sub-files=/subtitles.srt");
    }

    #[test]
    fn counters_are_null_until_mpv_reports_them() {
        let fields: Vec<(&str, String)> = HUD_COUNTER_PROPERTIES
            .iter()
            .map(|(field, _)| (*field, json_number(None)))
            .chain(std::iter::once((EOF_FIELD, json_bool(None))))
            .collect();
        let metadata = with_extra_fields(
            r#"{"position": null, "duration": null, "paused": null, "filename": null}"#,
            &fields,
        )
        .unwrap();
        assert_eq!(
            metadata,
            r#"{"position": null, "duration": null, "paused": null, "filename": null, "dropped_frames": null, "delayed_frames": null, "cache_seconds": null, "decoder_fps": null, "container_fps": null, "eof": null}"#
        );
    }

    #[test]
    fn counters_carry_the_values_mpv_reports() {
        let metadata = with_extra_fields(
            r#"{"position": 1.5}"#,
            &[
                ("dropped_frames", json_number(Some(3.0))),
                ("cache_seconds", json_number(Some(1.25))),
            ],
        )
        .unwrap();
        assert_eq!(
            metadata,
            r#"{"position": 1.5, "dropped_frames": 3, "cache_seconds": 1.25}"#
        );
    }

    #[test]
    fn the_end_of_file_flag_is_a_json_boolean() {
        let at_the_end =
            with_extra_fields(r#"{"position": 2}"#, &[(EOF_FIELD, json_bool(Some(true)))]).unwrap();
        assert_eq!(at_the_end, r#"{"position": 2, "eof": true}"#);
        let playing =
            with_extra_fields(r#"{"position": 1}"#, &[(EOF_FIELD, json_bool(Some(false)))])
                .unwrap();
        assert_eq!(playing, r#"{"position": 1, "eof": false}"#);
    }

    #[test]
    fn metadata_that_is_not_an_object_fails() {
        assert!(with_extra_fields("not json", &[]).is_err());
    }

    /// The commands only expand into their real bodies where a handler is built,
    /// so the app is otherwise the first place a bad signature shows up.
    #[test]
    fn every_preview_command_builds_into_a_handler() {
        let _handler: Box<dyn Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync> =
            Box::new(tauri::generate_handler![
                preview_set_surface,
                preview_is_embedded,
                preview_load,
                preview_cancel_timeline_render,
                preview_play_pause,
                preview_seek,
                preview_seek_absolute,
                preview_frame_step,
                preview_frame_back_step,
                preview_stop,
                preview_get_position,
                preview_get_duration,
                preview_get_metadata,
                preview_load_dcp,
                preview_needs_content_keys,
                preview_set_overlays,
                preview_set_decode_scale,
                preview_set_subtitle_file,
                preview_set_subtitle_visibility,
                preview_set_subtitle_language,
                preview_set_picture_filters,
                preview_takes_picture_filters,
            ]);
    }
}
