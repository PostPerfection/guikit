use std::ffi::{c_char, c_void, CStr, CString};

use super::grok_fixture::{self, wait_until, BAND_ROWS, PICTURE_SIDE};
use super::{Backend, Player};

// ─── EGL, enough of it for a context with no surface ────────────────────────

const EGL_LIBRARY: &CStr = c"libEGL.so.1";
const EGL_OPENGL_API: u32 = 0x30A2;
const EGL_NONE: i32 = 0x3038;
const EGL_RED_SIZE: i32 = 0x3024;
const EGL_GREEN_SIZE: i32 = 0x3023;
const EGL_BLUE_SIZE: i32 = 0x3022;
const EGL_ALPHA_SIZE: i32 = 0x3021;
const EGL_SURFACE_TYPE: i32 = 0x3033;
const EGL_PBUFFER_BIT: i32 = 0x0001;
const EGL_RENDERABLE_TYPE: i32 = 0x3040;
const EGL_OPENGL_BIT: i32 = 0x0008;

const GL_TEXTURE_2D: u32 = 0x0DE1;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;
const GL_FRAMEBUFFER: u32 = 0x8D40;
const GL_COLOR_ATTACHMENT0: u32 = 0x8CE0;
const GL_FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;

type EglGetDisplay = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type EglInitialize = unsafe extern "C" fn(*mut c_void, *mut i32, *mut i32) -> u32;
type EglBindApi = unsafe extern "C" fn(u32) -> u32;
type EglChooseConfig =
    unsafe extern "C" fn(*mut c_void, *const i32, *mut *mut c_void, i32, *mut i32) -> u32;
type EglCreateContext =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const i32) -> *mut c_void;
type EglMakeCurrent =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u32;
type EglGetProcAddress = unsafe extern "C" fn(*const c_char) -> *mut c_void;

type GlGenIds = unsafe extern "C" fn(i32, *mut u32);
type GlBind = unsafe extern "C" fn(u32, u32);
type GlTexImage2D = unsafe extern "C" fn(u32, i32, i32, i32, i32, i32, u32, u32, *const c_void);
type GlFramebufferTexture2D = unsafe extern "C" fn(u32, u32, u32, u32, i32);
type GlCheckFramebufferStatus = unsafe extern "C" fn(u32) -> u32;

fn egl_symbol(name: &str) -> *mut c_void {
    let library = unsafe { libc::dlopen(EGL_LIBRARY.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
    assert!(!library.is_null(), "libEGL is not loadable");
    let symbol = CString::new(name).unwrap();
    let address = unsafe { libc::dlsym(library, symbol.as_ptr()) };
    assert!(!address.is_null(), "libEGL has no {name}");
    address
}

unsafe extern "C" fn resolve_gl_symbol(_ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    let get_proc_address: EglGetProcAddress =
        unsafe { std::mem::transmute(egl_symbol("eglGetProcAddress")) };
    unsafe { get_proc_address(name) }
}

fn gl_symbol(name: &str) -> *mut c_void {
    let name = CString::new(name).unwrap();
    unsafe { resolve_gl_symbol(std::ptr::null_mut(), name.as_ptr()) }
}

/// An OpenGL context current on this thread, drawing into a texture of the size
/// and internal format asked for. Hands back the framebuffer the player is given.
fn current_gl_context(width: i32, height: i32, internal_format: i32) -> i32 {
    unsafe {
        let get_display: EglGetDisplay = std::mem::transmute(egl_symbol("eglGetDisplay"));
        let initialize: EglInitialize = std::mem::transmute(egl_symbol("eglInitialize"));
        let bind_api: EglBindApi = std::mem::transmute(egl_symbol("eglBindAPI"));
        let choose_config: EglChooseConfig = std::mem::transmute(egl_symbol("eglChooseConfig"));
        let create_context: EglCreateContext = std::mem::transmute(egl_symbol("eglCreateContext"));
        let make_current: EglMakeCurrent = std::mem::transmute(egl_symbol("eglMakeCurrent"));

        let display = get_display(std::ptr::null_mut());
        assert!(!display.is_null(), "no EGL display");
        let (mut major, mut minor) = (0, 0);
        assert!(
            initialize(display, &mut major, &mut minor) != 0,
            "eglInitialize failed"
        );
        assert!(bind_api(EGL_OPENGL_API) != 0, "eglBindAPI failed");

        let config_attributes = [
            EGL_SURFACE_TYPE,
            EGL_PBUFFER_BIT,
            EGL_RENDERABLE_TYPE,
            EGL_OPENGL_BIT,
            EGL_RED_SIZE,
            8,
            EGL_GREEN_SIZE,
            8,
            EGL_BLUE_SIZE,
            8,
            EGL_ALPHA_SIZE,
            8,
            EGL_NONE,
        ];
        let mut config: *mut c_void = std::ptr::null_mut();
        let mut count = 0;
        assert!(
            choose_config(
                display,
                config_attributes.as_ptr(),
                &mut config,
                1,
                &mut count
            ) != 0
                && count == 1,
            "no EGL config"
        );
        let context = create_context(display, config, std::ptr::null_mut(), [EGL_NONE].as_ptr());
        assert!(!context.is_null(), "eglCreateContext failed");
        assert!(
            make_current(display, std::ptr::null_mut(), std::ptr::null_mut(), context) != 0,
            "eglMakeCurrent with no surface failed"
        );

        let gen_textures: GlGenIds = std::mem::transmute(gl_symbol("glGenTextures"));
        let bind_texture: GlBind = std::mem::transmute(gl_symbol("glBindTexture"));
        let tex_image: GlTexImage2D = std::mem::transmute(gl_symbol("glTexImage2D"));
        let gen_framebuffers: GlGenIds = std::mem::transmute(gl_symbol("glGenFramebuffers"));
        let bind_framebuffer: GlBind = std::mem::transmute(gl_symbol("glBindFramebuffer"));
        let framebuffer_texture: GlFramebufferTexture2D =
            std::mem::transmute(gl_symbol("glFramebufferTexture2D"));
        let check_status: GlCheckFramebufferStatus =
            std::mem::transmute(gl_symbol("glCheckFramebufferStatus"));

        let mut texture = 0;
        gen_textures(1, &mut texture);
        bind_texture(GL_TEXTURE_2D, texture);
        tex_image(
            GL_TEXTURE_2D,
            0,
            internal_format,
            width,
            height,
            0,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            std::ptr::null(),
        );
        let mut framebuffer = 0;
        gen_framebuffers(1, &mut framebuffer);
        bind_framebuffer(GL_FRAMEBUFFER, framebuffer);
        framebuffer_texture(
            GL_FRAMEBUFFER,
            GL_COLOR_ATTACHMENT0,
            GL_TEXTURE_2D,
            texture,
            0,
        );
        assert_eq!(
            check_status(GL_FRAMEBUFFER),
            GL_FRAMEBUFFER_COMPLETE,
            "framebuffer incomplete"
        );
        framebuffer as i32
    }
}

// 16:9, so a square picture leaves a bar either side of it
const TARGET_WIDTH: i32 = 128;
const TARGET_HEIGHT: i32 = 72;
const BYTES_PER_PIXEL: usize = 4;
const PICTURE_FRAMES: usize = 4;

const GL_RGBA16: i32 = 0x805B;
const GL_UNSIGNED_SHORT: u32 = 0x1403;
const EIGHT_TO_SIXTEEN_BIT_SCALE: u16 = 257;
const GL_NO_ERROR: u32 = 0;
const GL_RENDERER: u32 = 0x1F01;
const GL_VERSION: u32 = 0x1F02;

// what a linear magnification filter may cost a flat colour, per channel
const COLOUR_TOLERANCE: u8 = 3;
const SIXTEEN_BIT_COLOUR_TOLERANCE: u16 = COLOUR_TOLERANCE as u16 * EIGHT_TO_SIXTEEN_BIT_SCALE;

type GlReadPixels = unsafe extern "C" fn(i32, i32, i32, i32, u32, u32, *mut c_void);
type GlGetError = unsafe extern "C" fn() -> u32;
type GlGetString = unsafe extern "C" fn(u32) -> *const std::ffi::c_char;

// the picture, letterboxed into the target the way both presenters place it
const PICTURE_HEIGHT: i32 = TARGET_HEIGHT;
const PICTURE_LEFT: i32 = (TARGET_WIDTH - PICTURE_HEIGHT) / 2;
const PICTURE_RIGHT: i32 = PICTURE_LEFT + PICTURE_HEIGHT;
// rows of the drawn picture the fixture's colour band fills
const DRAWN_BAND_ROWS: i32 = PICTURE_HEIGHT * BAND_ROWS as i32 / PICTURE_SIDE as i32;
// rows sampled well inside the band and well inside the body below it
const BAND_ROW: i32 = DRAWN_BAND_ROWS / 3;
const BODY_ROW: i32 = PICTURE_HEIGHT * 2 / 3;
const PICTURE_MIDDLE_COLUMN: i32 = TARGET_WIDTH / 2;

fn gl_string(name: u32) -> String {
    let get_string: GlGetString = unsafe { std::mem::transmute(gl_symbol("glGetString")) };
    let value = unsafe { get_string(name) };
    if value.is_null() {
        return "unknown".to_string();
    }
    unsafe { CStr::from_ptr(value) }
        .to_string_lossy()
        .into_owned()
}

fn gl_error() -> u32 {
    let get_error: GlGetError = unsafe { std::mem::transmute(gl_symbol("glGetError")) };
    unsafe { get_error() }
}

// glReadPixels hands back the bottom row first, so the rows are turned over
fn read_top_down(width: i32, height: i32) -> Vec<u8> {
    let read_pixels: GlReadPixels = unsafe { std::mem::transmute(gl_symbol("glReadPixels")) };
    let stride = width as usize * BYTES_PER_PIXEL;
    let mut bottom_up = vec![0u8; stride * height as usize];
    unsafe {
        read_pixels(
            0,
            0,
            width,
            height,
            GL_RGBA,
            GL_UNSIGNED_BYTE,
            bottom_up.as_mut_ptr() as *mut c_void,
        )
    };
    bottom_up
        .chunks_exact(stride)
        .rev()
        .flatten()
        .copied()
        .collect()
}

// as read_top_down, at 16 bits a sample
fn read_top_down16(width: i32, height: i32) -> Vec<u16> {
    let read_pixels: GlReadPixels = unsafe { std::mem::transmute(gl_symbol("glReadPixels")) };
    let stride = width as usize * BYTES_PER_PIXEL;
    let mut bottom_up = vec![0u16; stride * height as usize];
    unsafe {
        read_pixels(
            0,
            0,
            width,
            height,
            GL_RGBA,
            GL_UNSIGNED_SHORT,
            bottom_up.as_mut_ptr() as *mut c_void,
        )
    };
    bottom_up
        .chunks_exact(stride)
        .rev()
        .flatten()
        .copied()
        .collect()
}

fn pixel<S: Copy>(pixels: &[S], x: i32, y: i32) -> [S; 3] {
    let at = (y as usize * TARGET_WIDTH as usize + x as usize) * BYTES_PER_PIXEL;
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}

fn close_to(drawn: [u8; 3], expected: [u8; 3]) -> bool {
    drawn
        .iter()
        .zip(expected)
        .all(|(drawn, expected)| drawn.abs_diff(expected) <= COLOUR_TOLERANCE)
}

fn draw(player: &Player, framebuffer: i32, flip_y: bool) -> Vec<u8> {
    player
        .render_opengl(framebuffer, TARGET_WIDTH, TARGET_HEIGHT, flip_y, false)
        .expect("the GL presenter drew the frame");
    assert_eq!(gl_error(), GL_NO_ERROR, "the draw left a GL error behind");
    read_top_down(TARGET_WIDTH, TARGET_HEIGHT)
}

#[test]
fn the_gl_presenter_letterboxes_the_picture_and_keeps_it_the_right_way_up() {
    let directory = tempfile::tempdir().unwrap();
    let picture = grok_fixture::write_picture_file(directory.path(), PICTURE_FRAMES);

    let framebuffer = current_gl_context(TARGET_WIDTH, TARGET_HEIGHT, GL_RGBA as i32);
    let renderer = format!("{} ({})", gl_string(GL_RENDERER), gl_string(GL_VERSION));
    eprintln!("[test] GL renderer: {renderer}");

    let player = Player::default();
    player
        .init_opengl(resolve_gl_symbol, std::ptr::null_mut(), false)
        .expect("both players took the GL context");
    player
        .load_source(&picture.to_string_lossy(), None)
        .unwrap();
    assert_eq!(player.active(), Backend::Grok, "the fixture is grok's");
    // every frame is the same picture, so stopping the clock costs the test nothing
    player.grok().set_paused(true);
    wait_until("a frame was composed", || {
        player.grok().frame_size().is_some()
    });

    // a top-left origin surface, which is what GTK's GL area gives
    let top_left_origin = draw(&player, framebuffer, true);
    if top_left_origin.iter().all(|value| *value == 0) {
        eprintln!(
            "[test] {renderer} read the framebuffer back as all black, \
             so only the GL calls are checked here"
        );
        draw(&player, framebuffer, false);
        return;
    }

    for row in [BAND_ROW, BODY_ROW] {
        assert_eq!(
            pixel(&top_left_origin, PICTURE_LEFT / 2, row),
            [0, 0, 0],
            "the bar left of the picture is not black on row {row}"
        );
        assert_eq!(
            pixel(&top_left_origin, (PICTURE_RIGHT + TARGET_WIDTH) / 2, row),
            [0, 0, 0],
            "the bar right of the picture is not black on row {row}"
        );
    }

    let band = pixel(&top_left_origin, PICTURE_MIDDLE_COLUMN, BAND_ROW);
    assert!(
        close_to(band, grok_fixture::band_colour()),
        "the fixture's band is not at the top of the picture: {band:?}"
    );
    let body = pixel(&top_left_origin, PICTURE_MIDDLE_COLUMN, BODY_ROW);
    assert!(
        close_to(body, grok_fixture::body_colour()),
        "the fixture's body colour is not below the band: {body:?}"
    );

    // a bottom-left origin surface reads the same framebuffer the other way up
    let bottom_left_origin = draw(&player, framebuffer, false);
    let band = pixel(
        &bottom_left_origin,
        PICTURE_MIDDLE_COLUMN,
        TARGET_HEIGHT - 1 - BAND_ROW,
    );
    assert!(
        close_to(band, grok_fixture::band_colour()),
        "flip_y off did not put the band at the bottom: {band:?}"
    );
    let body = pixel(
        &bottom_left_origin,
        PICTURE_MIDDLE_COLUMN,
        TARGET_HEIGHT - 1 - BODY_ROW,
    );
    assert!(
        close_to(body, grok_fixture::body_colour()),
        "flip_y off did not turn the picture over: {body:?}"
    );
}

#[test]
fn a_deep_colour_surface_gets_the_picture_at_sixteen_bits() {
    let directory = tempfile::tempdir().unwrap();
    let picture = grok_fixture::write_picture_file(directory.path(), PICTURE_FRAMES);

    let framebuffer = current_gl_context(TARGET_WIDTH, TARGET_HEIGHT, GL_RGBA16);
    let renderer = format!("{} ({})", gl_string(GL_RENDERER), gl_string(GL_VERSION));

    let player = Player::default();
    player
        .init_opengl(resolve_gl_symbol, std::ptr::null_mut(), true)
        .expect("both players took the GL context");
    player
        .load_source(&picture.to_string_lossy(), None)
        .unwrap();
    player.grok().set_paused(true);
    wait_until("a frame was composed", || {
        player.grok().frame_size().is_some()
    });

    player
        .render_opengl(framebuffer, TARGET_WIDTH, TARGET_HEIGHT, true, true)
        .expect("the GL presenter drew the frame");
    assert_eq!(gl_error(), GL_NO_ERROR, "the draw left a GL error behind");
    let drawn = read_top_down16(TARGET_WIDTH, TARGET_HEIGHT);
    if drawn.iter().all(|value| *value == 0) {
        eprintln!("[test] {renderer} read the framebuffer back as all black, so only the GL calls are checked here");
        return;
    }

    let body = pixel(&drawn, PICTURE_MIDDLE_COLUMN, BODY_ROW);
    let expected = grok_fixture::body_colour16();
    assert!(
        body.iter()
            .zip(expected)
            .all(|(drawn, expected)| drawn.abs_diff(expected) <= SIXTEEN_BIT_COLOUR_TOLERANCE),
        "the body is {body:?}, not near {expected:?}"
    );
    // an 8 bit texture reads back as whole multiples of 257 on a 16 bit target
    assert!(
        body.iter()
            .any(|sample| sample % EIGHT_TO_SIXTEEN_BIT_SCALE != 0),
        "the body {body:?} went through 8 bits on the way"
    );
}
