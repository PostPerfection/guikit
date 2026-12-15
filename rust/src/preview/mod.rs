//! Video preview drawn inside the app window, plus the tauri commands the page
//! drives it with. Each platform supplies its own host behind `attach`.
//!
//! Every command that talks to the player is `(async)`, which is what keeps its
//! body off the app's main thread: a plain tauri command runs inline on the
//! thread that dispatches the webview's IPC, and that is the thread the surface
//! renders on.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

use postkit::audio_levels::ChannelLevel;
use postkit::composited_preview::{render_edl_preview_stretches, render_grok_preview_stretches};
use postkit::content_keys::ContentKeys;
use postkit::grok_player::{
    DecodeScale as GrokDecodeScale, GrokPlayer, SubtitleSlot as GrokSubtitleSlot,
};
use postkit::pipeline::EncodeRunOptions;
use postkit::timeline::{join_subtitles, render_black, render_sound, timeline_edl_uri, Timeline};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};

mod image_sequence;
use image_sequence::{direct_dpx_frames, image_sequence_source, image_sequence_source_in};

mod overlays;
pub use overlays::{
    overlay_rectangles, ContentRectangle, OverlayRectangle, PreviewCrop, PreviewOverlays,
    SourceSize,
};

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

const NO_PICTURE_FILTERS_ON_GROK: &str = "the grok player has no picture filter chain";
const DROPPED_FRAMES_FIELD: &str = "dropped_frames";
const DELAYED_FRAMES_FIELD: &str = "delayed_frames";
const CACHE_SECONDS_FIELD: &str = "cache_seconds";
const DECODER_FPS_FIELD: &str = "decoder_fps";
const CONTAINER_FPS_FIELD: &str = "container_fps";
/// The metadata field the page's playlist advances on.
const EOF_FIELD: &str = "eof";
// the size of the frame shown, after the picture filters when they are set
const SHOWN_FRAME_SIZE_FIELDS: [&str; 2] = ["shown_frame_width", "shown_frame_height"];
// the source channel levels the page's meter draws, null while the meter is off
const AUDIO_LEVELS_FIELD: &str = "audio_levels";
// under the app's cache folder: the timeline's sound, its joined subtitles, the black for its gaps
const TIMELINE_WORK_DIRECTORY: &str = "preview-timeline";
const TIMELINE_SOUND_FILE: &str = "timeline-sound.wav";
const TIMELINE_SUBTITLE_FILE: &str = "timeline-subtitles.srt";
const TIMELINE_BLACK_FILE: &str = "timeline-black.mkv";
const TIMELINE_BLACK_DIRECTORY: &str = "timeline-black";
// the rendered stretches, kept across loads unlike the files above
const TIMELINE_G2G_STRETCHES_DIRECTORY: &str = "timeline-stretches-g2g";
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

/// The player and what the page has set on it that the players do not keep:
/// the decode scale, the overlays the page asked for and the rectangles sent to
/// grok for them.
pub struct PreviewPlayer {
    surface: PreviewSurface,
    decode_scale: Mutex<DecodeScale>,
    overlays: Mutex<PreviewOverlays>,
    sent_rectangles: Mutex<Option<Vec<OverlayRectangle>>>,
    stereo_output: Mutex<player_controls::StereoMode>,
    timeline: Mutex<Option<LoadedTimeline>>,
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
            overlays: Mutex::new(PreviewOverlays::default()),
            sent_rectangles: Mutex::new(None),
            stereo_output: Mutex::new(player_controls::StereoMode::default()),
            timeline: Mutex::new(None),
            timeline_generation: AtomicU64::new(0),
            timeline_load: Mutex::new(()),
            timeline_render_cancel: Mutex::new(Arc::new(AtomicBool::new(false))),
        }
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
            let source = image_sequence_source_in(path, fps)?;
            return state.load_unless_cancelled(&cancel, || {
                state.clear_timeline();
                player.load_g2g(source, play_state)
            });
        }
    }
    state.clear_timeline();
    send_decode_scale_to_grok(player, &state);
    player.load_source_with_packages(&file_path, keys, &other_packages, play_state)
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

// the generation the grok timeline's ticker follows, None on g2g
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
        Backend::G2g => TIMELINE_G2G_STRETCHES_DIRECTORY,
    });
    for stretches in [
        TIMELINE_G2G_STRETCHES_DIRECTORY,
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
    load_g2g_timeline(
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

fn load_g2g_timeline(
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
        let source = image_sequence_source(frames, timeline.fps, sound)?;
        return state.load_unless_cancelled(cancel, || {
            player.load_g2g(source, play_state)?;
            state.install_timeline(
                TimelinePlayback::G2g(TimelineFrames::of(timeline)),
                Vec::new(),
            );
            Ok(())
        });
    }
    std::fs::create_dir_all(work_dir)
        .map_err(|e| format!("cannot create {}: {e}", work_dir.display()))?;
    let rendered = render_stretches(render, cancel, |options, on_progress| {
        render_edl_preview_stretches(
            timeline,
            options,
            &work_dir.join(TIMELINE_G2G_STRETCHES_DIRECTORY),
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
    let uri = timeline_edl_uri(timeline, sound.as_deref(), black.as_deref(), &rendered)?;
    state.load_unless_cancelled(cancel, || {
        let source = g2g::G2gSource::File {
            source: uri,
            title: None,
        };
        player.load_g2g(source, play_state)?;
        if let Some(subtitle) = &subtitle {
            player
                .g2g()
                .set_subtitle_file(SubtitleTrackSlot::Subtitle, Some(subtitle))?;
        }
        state.install_timeline(
            TimelinePlayback::G2g(TimelineFrames::of(timeline)),
            vec![sound_file, subtitle_file, black_file],
        );
        Ok(())
    })
}

// a source the grok player does not take plays on g2g, where content keys do not apply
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

// a scale set while g2g was on screen never reached grok
fn send_decode_scale_to_grok(player: &Player, state: &PreviewPlayer) {
    let scale = *state.decode_scale.lock().unwrap();
    player.grok().set_decode_scale(scale.grok_decode_scale());
}

#[tauri::command(async)]
pub fn preview_play_pause(state: tauri::State<'_, PreviewPlayer>) -> Result<(), String> {
    state.player()?.play_pause();
    Ok(())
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
    player.stop();
    Ok(())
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
    if player.active() == Backend::G2g {
        player.g2g().apply_overlays(state);
        return player.g2g().metadata_json();
    }
    apply_grok_overlays(player.grok(), state);
    let levels = audio_levels_json(player.grok().audio_levels())?;
    with_extra_fields(
        &player.grok().metadata_json(),
        &[(AUDIO_LEVELS_FIELD, levels)],
    )
}

fn audio_levels_json(levels: Option<Vec<ChannelLevel>>) -> Result<String, String> {
    serde_json::to_string(&levels).map_err(|error| error.to_string())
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
    send_decode_scale_to_grok(player, &state);
    player.load_package_dir(&dir_path, keys)
}

/// Draw the requested QC overlays over playback, or none of them.
#[tauri::command(async)]
pub fn preview_set_overlays(
    overlays: PreviewOverlays,
    state: tauri::State<'_, PreviewPlayer>,
) -> Result<(), String> {
    install_overlays(overlays, state.player()?, &state);
    Ok(())
}

fn install_overlays(overlays: PreviewOverlays, player: &Player, state: &PreviewPlayer) {
    *state.overlays.lock().unwrap() = overlays;
    match player.active() {
        Backend::Grok => apply_grok_overlays(player.grok(), state),
        Backend::G2g => player.g2g().apply_overlays(state),
    }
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
    player.g2g().set_picture_filters(filters.as_deref())?;
    player.g2g().apply_overlays(&state);
    Ok(())
}

// grok has no filter chain
#[tauri::command(async)]
pub fn preview_takes_picture_filters(path: String) -> bool {
    !GrokPlayer::accepts(Path::new(&path))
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
    player.g2g().set_decode_scale(scale.g2g_lowres())
}
/// The two subtitle slots. The caption slot renders at the top of the frame,
/// while the subtitle slot holds the bottom.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SubtitleTrackSlot {
    Subtitle,
    Caption,
}

const SUBTITLE_TRACK_SLOTS: [SubtitleTrackSlot; 2] =
    [SubtitleTrackSlot::Subtitle, SubtitleTrackSlot::Caption];

impl SubtitleTrackSlot {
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
}

/// Load a subtitle file into one of the subtitle slots, or drop what is in it by
/// passing no path. g2g-player reads SRT, ASS or SSA, WebVTT and TTML, so a
/// wizard converts its DCP subtitle XML to SRT first.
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
    let g2g = player.g2g();
    g2g.set_subtitle_file(track, file_path.as_deref().map(Path::new))?;
    // a file loaded into a slot toggled off earlier shows nothing
    if file_path.is_some() {
        g2g.set_subtitle_visibility(track, true);
    }
    Ok(())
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
    player.g2g().set_subtitle_visibility(track, visible);
    Ok(())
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

#[cfg(test)]
mod timeline_tests;

#[cfg(test)]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_are_null_until_the_player_reports_them() {
        let fields: Vec<(&str, String)> = [
            DROPPED_FRAMES_FIELD,
            DELAYED_FRAMES_FIELD,
            CACHE_SECONDS_FIELD,
            DECODER_FPS_FIELD,
            CONTAINER_FPS_FIELD,
        ]
        .into_iter()
        .map(|field| (field, json_number(None)))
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
    fn counters_carry_the_values_the_player_reports() {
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
