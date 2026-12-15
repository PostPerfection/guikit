use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use postkit::content_keys::ContentKeys;
use postkit::grok_player::{GetProcAddressFn, GrokPlayer, SourceOptions};
use postkit::mpv_render::{MpvRenderPlayer, NativeDisplay};
use serde::Deserialize;

#[cfg(feature = "g2g")]
use super::g2g::{g2g_chosen, G2gPlayer, G2gSource};
use super::{yes_or_no, FRAME_BACK_STEP, FRAME_STEP, PAUSE_PROPERTY};

const FORCED_TITLE_PROPERTY: &str = "force-media-title";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Mpv,
    Grok,
    #[cfg(feature = "g2g")]
    G2g,
}

impl Backend {
    fn name(self) -> &'static str {
        match self {
            Backend::Mpv => "mpv",
            Backend::Grok => "grok",
            #[cfg(feature = "g2g")]
            Backend::G2g => "g2g",
        }
    }
}

// whether a source starts playing or paused once it loads
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PlayState {
    Playing,
    Paused,
}

impl PlayState {
    pub fn is_paused(self) -> bool {
        self == PlayState::Paused
    }
}

pub struct Player {
    mpv: MpvRenderPlayer,
    grok: GrokPlayer,
    // general-purpose playback unless GUIKIT_PLAYER=mpv is set
    #[cfg(feature = "g2g")]
    g2g: Option<G2gPlayer>,
    backend: Mutex<Backend>,
}

impl Player {
    pub fn new() -> Result<Self, String> {
        Self::with_g2g(
            #[cfg(feature = "g2g")]
            g2g_chosen().then(G2gPlayer::new),
        )
    }

    fn with_g2g(#[cfg(feature = "g2g")] g2g: Option<G2gPlayer>) -> Result<Self, String> {
        load_cuda_kernels_eagerly();
        Ok(Player {
            mpv: MpvRenderPlayer::new()?,
            grok: GrokPlayer::new(),
            #[cfg(feature = "g2g")]
            g2g,
            backend: Mutex::new(Backend::Mpv),
        })
    }

    #[cfg(all(test, feature = "g2g"))]
    pub(super) fn new_on_g2g() -> Result<Self, String> {
        let g2g = G2gPlayer::new();
        // never the real sound device
        g2g.discard_sound();
        let player = Self::with_g2g(Some(g2g))?;
        // the loads stop mpv first, which needs its core
        player.init_software()?;
        Ok(player)
    }

    pub fn mpv(&self) -> &MpvRenderPlayer {
        &self.mpv
    }

    pub fn grok(&self) -> &GrokPlayer {
        &self.grok
    }

    pub fn active(&self) -> Backend {
        *self.backend.lock().unwrap()
    }

    #[cfg(feature = "g2g")]
    pub fn active_g2g(&self) -> Option<&G2gPlayer> {
        self.g2g.as_ref().filter(|_| self.active() == Backend::G2g)
    }

    #[cfg(feature = "g2g")]
    pub fn chosen_g2g(&self) -> Option<&G2gPlayer> {
        self.g2g.as_ref()
    }

    #[cfg(feature = "g2g")]
    fn g2g_player(&self) -> &G2gPlayer {
        self.g2g
            .as_ref()
            .expect("the g2g backend is only taken over when g2g was chosen")
    }

    // ─── render backends ───────────────────────────────────────────────────

    pub fn is_initialized(&self) -> bool {
        self.mpv.is_initialized()
    }

    // deep_colour is the host's measured framebuffer depth, 10 bits or more per channel
    pub fn init_opengl(
        &self,
        get_proc_address: GetProcAddressFn,
        get_proc_address_ctx: *mut c_void,
        native_display: Option<NativeDisplay>,
        deep_colour: bool,
    ) -> Result<(), String> {
        self.mpv
            .init_opengl(get_proc_address, get_proc_address_ctx, native_display)?;
        #[cfg(feature = "g2g")]
        if let Some(g2g) = &self.g2g {
            g2g.init_opengl(get_proc_address, get_proc_address_ctx);
        }
        self.grok
            .init_opengl(get_proc_address, get_proc_address_ctx, deep_colour)
    }

    pub fn init_software(&self) -> Result<(), String> {
        self.mpv.init_software()?;
        #[cfg(feature = "g2g")]
        if let Some(g2g) = &self.g2g {
            g2g.init_software();
        }
        self.grok.init_software()
    }

    pub fn set_update_callback<F: Fn() + Send + Sync + 'static>(&self, callback: F) {
        let callback = Arc::new(callback);
        let for_mpv = Arc::clone(&callback);
        self.mpv.set_update_callback(move || for_mpv());
        #[cfg(feature = "g2g")]
        if let Some(g2g) = &self.g2g {
            let for_g2g = Arc::clone(&callback);
            g2g.set_update_callback(move || for_g2g());
        }
        self.grok.set_update_callback(move || callback());
    }

    // mpv's half runs whichever backend is on screen, or its core blocks
    pub fn wants_redraw(&self) -> bool {
        let mpv = self.mpv.wants_redraw();
        #[cfg(feature = "g2g")]
        if self.g2g.as_ref().is_some_and(G2gPlayer::wants_redraw) {
            return true;
        }
        self.grok.wants_redraw() || mpv
    }

    pub fn render_opengl(
        &self,
        framebuffer: i32,
        width: i32,
        height: i32,
        flip_y: bool,
        deep_colour: bool,
    ) -> Result<(), String> {
        match self.active() {
            Backend::Mpv => self
                .mpv
                .render_opengl(framebuffer, width, height, flip_y, deep_colour),
            Backend::Grok => {
                self.grok
                    .render_opengl(framebuffer, width, height, flip_y, deep_colour)
            }
            #[cfg(feature = "g2g")]
            Backend::G2g => {
                self.g2g_player()
                    .render_opengl(framebuffer, width, height, flip_y, deep_colour)
            }
        }
    }

    pub fn render_software(
        &self,
        width: usize,
        height: usize,
        target: &mut [u8],
    ) -> Result<(), String> {
        match self.active() {
            Backend::Mpv => self.mpv.render_software(width, height, target),
            Backend::Grok => self.grok.render_software(width, height, target),
            #[cfg(feature = "g2g")]
            Backend::G2g => self.g2g_player().render_software(width, height, target),
        }
    }

    pub fn report_swap(&self) {
        self.mpv.report_swap();
    }

    // ─── loading ───────────────────────────────────────────────────────────

    pub fn load_source(&self, path: &str, keys: Option<ContentKeys>) -> Result<(), String> {
        self.load_source_with_packages(path, keys, &[], PlayState::Playing)
    }

    // other_packages hold the assets a version file takes from its original version
    pub fn load_source_with_packages(
        &self,
        path: &str,
        keys: Option<ContentKeys>,
        other_packages: &[PathBuf],
        play_state: PlayState,
    ) -> Result<(), String> {
        let options = SourceOptions {
            keys,
            other_packages: other_packages.to_vec(),
            ..SourceOptions::default()
        };
        self.load_source_with_options(path, options, play_state)
    }

    pub fn load_source_with_options(
        &self,
        path: &str,
        options: SourceOptions,
        play_state: PlayState,
    ) -> Result<(), String> {
        if GrokPlayer::accepts_with_packages(Path::new(path), &options.other_packages) {
            return self.start_grok(path, options, play_state);
        }
        refuse_options_for_mpv(path, &options)?;
        if !Path::new(path).exists() {
            return Err(format!("File not found: {path}"));
        }
        #[cfg(feature = "g2g")]
        if self.g2g.is_some() {
            let source = G2gSource::File {
                source: path.to_string(),
                title: None,
            };
            return self.load_g2g(source, play_state);
        }
        let pause_option = format!("{PAUSE_PROPERTY}={}", yes_or_no(play_state.is_paused()));
        self.load_mpv_uri(path, &pause_option)
    }

    pub fn load_package_dir(&self, path: &str, keys: Option<ContentKeys>) -> Result<(), String> {
        let options = SourceOptions {
            keys,
            ..Default::default()
        };
        if GrokPlayer::accepts(Path::new(path)) {
            return self.start_grok(path, options, PlayState::Playing);
        }
        refuse_options_for_mpv(path, &options)?;
        #[cfg(feature = "g2g")]
        if self.g2g.is_some() {
            let source = postkit::mpv::package_source(Path::new(path))?;
            let source = G2gSource::File {
                source: source.uri,
                title: source.title,
            };
            return self.load_g2g(source, PlayState::Playing);
        }
        self.start_mpv(path);
        self.mpv.load_package_dir(path)
    }

    pub fn load_mpv_uri(&self, uri: &str, file_options: &str) -> Result<(), String> {
        self.start_mpv(uri);
        // clears a composition title an earlier package load forced
        self.mpv.set_property(FORCED_TITLE_PROPERTY, "")?;
        self.mpv
            .command(&["loadfile", uri, "replace", "0", file_options])
    }

    #[cfg(feature = "g2g")]
    pub fn load_g2g(&self, source: G2gSource, play_state: PlayState) -> Result<(), String> {
        let path = match &source {
            G2gSource::File { source, .. } => source.clone(),
            G2gSource::ImageSequence { frames, .. } => frames[0].display().to_string(),
        };
        self.take_over(Backend::G2g, &path);
        self.mpv.stop()?;
        self.grok.stop();
        self.g2g_player().load(source, play_state.is_paused())
    }

    fn start_grok(
        &self,
        path: &str,
        options: SourceOptions,
        play_state: PlayState,
    ) -> Result<(), String> {
        self.take_over(Backend::Grok, path);
        self.stop_g2g();
        self.mpv.stop()?;
        self.grok.load_with_options(Path::new(path), options)?;
        self.grok.set_paused(play_state.is_paused());
        Ok(())
    }

    fn start_mpv(&self, path: &str) {
        self.take_over(Backend::Mpv, path);
        self.stop_g2g();
        self.grok.stop();
    }

    fn stop_g2g(&self) {
        #[cfg(feature = "g2g")]
        if let Some(g2g) = &self.g2g {
            g2g.stop();
        }
    }

    fn take_over(&self, backend: Backend, path: &str) {
        *self.backend.lock().unwrap() = backend;
        eprintln!("[preview] backend: {} for {path}", backend.name());
    }

    pub fn stop(&self) -> Result<(), String> {
        self.grok.stop();
        self.stop_g2g();
        self.mpv.stop()
    }

    // ─── transport ─────────────────────────────────────────────────────────

    pub fn play_pause(&self) -> Result<(), String> {
        match self.active() {
            Backend::Mpv => self.mpv.play_pause(),
            Backend::Grok => {
                self.grok.play_pause();
                Ok(())
            }
            #[cfg(feature = "g2g")]
            Backend::G2g => {
                self.g2g_player().play_pause();
                Ok(())
            }
        }
    }

    pub fn seek(&self, seconds: f64) -> Result<(), String> {
        match self.active() {
            Backend::Mpv => self.mpv.seek(seconds),
            Backend::Grok => {
                self.grok.seek(seconds);
                Ok(())
            }
            #[cfg(feature = "g2g")]
            Backend::G2g => self.g2g_player().seek(seconds),
        }
    }

    pub fn seek_absolute(&self, seconds: f64) -> Result<(), String> {
        match self.active() {
            Backend::Mpv => self.mpv.seek_absolute(seconds),
            Backend::Grok => {
                self.grok.seek_absolute(seconds);
                Ok(())
            }
            #[cfg(feature = "g2g")]
            Backend::G2g => self.g2g_player().seek_absolute(seconds),
        }
    }

    pub fn frame_step(&self) -> Result<(), String> {
        match self.active() {
            Backend::Mpv => self.mpv.command(&[FRAME_STEP]),
            Backend::Grok => {
                self.grok.frame_step();
                Ok(())
            }
            #[cfg(feature = "g2g")]
            Backend::G2g => self.g2g_player().frame_step(),
        }
    }

    pub fn frame_back_step(&self) -> Result<(), String> {
        match self.active() {
            Backend::Mpv => self.mpv.command(&[FRAME_BACK_STEP]),
            Backend::Grok => {
                self.grok.frame_back_step();
                Ok(())
            }
            #[cfg(feature = "g2g")]
            Backend::G2g => self.g2g_player().frame_back_step(),
        }
    }

    pub fn position(&self) -> Result<f64, String> {
        match self.active() {
            Backend::Mpv => self.mpv.get_position(),
            Backend::Grok => self
                .grok
                .position()
                .ok_or_else(|| "nothing is loaded".to_string()),
            #[cfg(feature = "g2g")]
            Backend::G2g => self
                .g2g_player()
                .position()
                .ok_or_else(|| "nothing is loaded".to_string()),
        }
    }

    pub fn duration(&self) -> Result<f64, String> {
        match self.active() {
            Backend::Mpv => self.mpv.get_duration(),
            Backend::Grok => self
                .grok
                .duration()
                .ok_or_else(|| "nothing is loaded".to_string()),
            #[cfg(feature = "g2g")]
            Backend::G2g => self
                .g2g_player()
                .duration()
                .ok_or_else(|| "nothing is loaded".to_string()),
        }
    }
}

// mpv's hwdec probe creates the process's cuda context before the grok plugin can, and a plugin
// kernel loaded lazily at its first launch deadlocks behind the plugin's blocked host callback
fn refuse_options_for_mpv(path: &str, options: &SourceOptions) -> Result<(), String> {
    if options.keys.is_some() {
        return Err(format!(
            "{path} is not JPEG 2000 MXF essence, so content keys do not apply to it"
        ));
    }
    if options.range.is_some() {
        return Err(format!(
            "{path} is not JPEG 2000 MXF essence, so a frame range does not apply to it"
        ));
    }
    Ok(())
}

fn load_cuda_kernels_eagerly() {
    if std::env::var_os("CUDA_MODULE_LOADING").is_none() {
        std::env::set_var("CUDA_MODULE_LOADING", "EAGER");
    }
}
