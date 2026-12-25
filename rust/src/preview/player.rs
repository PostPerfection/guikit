use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use postkit::content_keys::ContentKeys;
use postkit::grok_player::{GetProcAddressFn, GrokPlayer, SourceOptions};
use serde::Deserialize;

use super::g2g::{G2gPlayer, G2gSource};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Grok,
    G2g,
}

impl Backend {
    fn name(self) -> &'static str {
        match self {
            Backend::Grok => "grok",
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
    grok: GrokPlayer,
    g2g: G2gPlayer,
    backend: Mutex<Backend>,
}

impl Default for Player {
    fn default() -> Self {
        Self::with_g2g(G2gPlayer::new())
    }
}

impl Player {
    #[cfg(target_os = "linux")]
    pub(super) unsafe fn with_gl_decode(
        get_proc_address: GetProcAddressFn,
        get_proc_address_ctx: *mut c_void,
    ) -> Self {
        // SAFETY: the caller made the GL context current
        Self::with_g2g(unsafe { G2gPlayer::with_gl_decode(get_proc_address, get_proc_address_ctx) })
    }

    fn with_g2g(g2g: G2gPlayer) -> Self {
        Player {
            grok: GrokPlayer::new(),
            g2g,
            backend: Mutex::new(Backend::G2g),
        }
    }

    #[cfg(test)]
    pub(super) fn new_silent_software() -> Result<Self, String> {
        let player = Self::default();
        // never the real sound device
        player.g2g.discard_sound();
        player.init_software()?;
        Ok(player)
    }

    pub fn grok(&self) -> &GrokPlayer {
        &self.grok
    }

    pub fn g2g(&self) -> &G2gPlayer {
        &self.g2g
    }

    pub fn active(&self) -> Backend {
        *self.backend.lock().unwrap()
    }

    // ─── render backends ───────────────────────────────────────────────────

    // deep_colour is the host's measured framebuffer depth, 10 bits or more per channel
    pub fn init_opengl(
        &self,
        get_proc_address: GetProcAddressFn,
        get_proc_address_ctx: *mut c_void,
        deep_colour: bool,
    ) -> Result<(), String> {
        self.g2g.init_opengl(get_proc_address, get_proc_address_ctx);
        self.grok
            .init_opengl(get_proc_address, get_proc_address_ctx, deep_colour)
    }

    pub fn init_software(&self) -> Result<(), String> {
        self.g2g.init_software();
        self.grok.init_software()
    }

    pub fn set_update_callback<F: Fn() + Send + Sync + 'static>(&self, callback: F) {
        let callback = Arc::new(callback);
        let for_g2g = Arc::clone(&callback);
        self.g2g.set_update_callback(move || for_g2g());
        self.grok.set_update_callback(move || callback());
    }

    pub fn wants_redraw(&self) -> bool {
        self.g2g.wants_redraw() || self.grok.wants_redraw()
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
            Backend::Grok => {
                self.grok
                    .render_opengl(framebuffer, width, height, flip_y, deep_colour)
            }
            Backend::G2g => self
                .g2g
                .render_opengl(framebuffer, width, height, flip_y, deep_colour),
        }
    }

    pub fn render_software(
        &self,
        width: usize,
        height: usize,
        target: &mut [u8],
    ) -> Result<(), String> {
        match self.active() {
            Backend::Grok => self.grok.render_software(width, height, target),
            Backend::G2g => self.g2g.render_software(width, height, target),
        }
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
        refuse_options_for_g2g(path, &options)?;
        if !Path::new(path).exists() {
            return Err(format!("File not found: {path}"));
        }
        let source = G2gSource::File {
            source: path.to_string(),
            title: None,
        };
        self.load_g2g(source, play_state)
    }

    pub fn load_package_dir(&self, path: &str, keys: Option<ContentKeys>) -> Result<(), String> {
        let options = SourceOptions {
            keys,
            ..Default::default()
        };
        if GrokPlayer::accepts(Path::new(path)) {
            return self.start_grok(path, options, PlayState::Playing);
        }
        refuse_options_for_g2g(path, &options)?;
        let source = postkit::composition_timeline::package_source(Path::new(path))?;
        let source = G2gSource::File {
            source: source.uri,
            title: source.title,
        };
        self.load_g2g(source, PlayState::Playing)
    }

    pub fn load_g2g(&self, source: G2gSource, play_state: PlayState) -> Result<(), String> {
        let path = match &source {
            G2gSource::File { source, .. } => source.clone(),
            G2gSource::ImageSequence { frames, .. } => frames[0].display().to_string(),
        };
        self.take_over(Backend::G2g, &path);
        self.grok.stop();
        self.g2g.load(source, play_state.is_paused())
    }

    fn start_grok(
        &self,
        path: &str,
        options: SourceOptions,
        play_state: PlayState,
    ) -> Result<(), String> {
        self.take_over(Backend::Grok, path);
        self.g2g.stop();
        self.grok.load_with_options(Path::new(path), options)?;
        self.grok.set_paused(play_state.is_paused());
        Ok(())
    }

    fn take_over(&self, backend: Backend, path: &str) {
        *self.backend.lock().unwrap() = backend;
        eprintln!("[preview] backend: {} for {path}", backend.name());
    }

    pub fn stop(&self) {
        self.grok.stop();
        self.g2g.stop();
    }

    // ─── transport ─────────────────────────────────────────────────────────

    pub fn play_pause(&self) {
        match self.active() {
            Backend::Grok => self.grok.play_pause(),
            Backend::G2g => self.g2g.play_pause(),
        }
    }

    pub fn seek(&self, seconds: f64) -> Result<(), String> {
        match self.active() {
            Backend::Grok => {
                self.grok.seek(seconds);
                Ok(())
            }
            Backend::G2g => self.g2g.seek(seconds),
        }
    }

    pub fn seek_absolute(&self, seconds: f64) -> Result<(), String> {
        match self.active() {
            Backend::Grok => {
                self.grok.seek_absolute(seconds);
                Ok(())
            }
            Backend::G2g => self.g2g.seek_absolute(seconds),
        }
    }

    pub fn frame_step(&self) -> Result<(), String> {
        match self.active() {
            Backend::Grok => {
                self.grok.frame_step();
                Ok(())
            }
            Backend::G2g => self.g2g.frame_step(),
        }
    }

    pub fn frame_back_step(&self) -> Result<(), String> {
        match self.active() {
            Backend::Grok => {
                self.grok.frame_back_step();
                Ok(())
            }
            Backend::G2g => self.g2g.frame_back_step(),
        }
    }

    pub fn position(&self) -> Result<f64, String> {
        let position = match self.active() {
            Backend::Grok => self.grok.position(),
            Backend::G2g => self.g2g.position(),
        };
        position.ok_or_else(|| "nothing is loaded".to_string())
    }

    pub fn duration(&self) -> Result<f64, String> {
        let duration = match self.active() {
            Backend::Grok => self.grok.duration(),
            Backend::G2g => self.g2g.duration(),
        };
        duration.ok_or_else(|| "nothing is loaded".to_string())
    }
}

fn refuse_options_for_g2g(path: &str, options: &SourceOptions) -> Result<(), String> {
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
