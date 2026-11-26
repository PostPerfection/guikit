# GUI Kit

Shared code for the PostPerfection wizard GUIs, frontend and native.

- `src/preview.js`: preview player and scrubber
- `src/playlist.js`: the queue that plays packages one after another
- `src/jobs.js`: the Jobs panel, the backend's jobs and an app's second source
- `src/library.js`: the Library panel, one row per composition of the packages an app lists
- `src/keys.js`: the Keys panel, one row per KDM an app holds
- `src/time-format.js`: durations from a frame count and edit rate, and RFC 3339 dates in local time
- `src/builds-in-flight.js`: the titles of the builds a window has queued or running
- `src/drag-label.js`: a one line asset name as the drag image in place of the whole row
- `src/shortcuts.js`: keyboard shortcut handling and the shortcuts dialog
- `src/access-keys.js`: the Alt+letter on each view button, the letters actions in both apps share, and the keys an open menu or dialog takes
- `src/shared-shortcuts.js`: the Ctrl chords both apps bind, the finished-build row and Ctrl+1 to Ctrl+9 in sidebar order
- `src/project.js`: project files (save, save as, open), the unsaved draft, the recent list and the window title
- `src/properties-layout.js`: the project view's Properties width handle, and the preview docked above the assets while that view shows
- `src/preview-resize.js`: the drag handle that sets the preview's picture height
- `src/preview-target.js`: what the Preview button plays, the asset or package last picked, else the package the last build wrote, and whether the button is on
- `src/loudness-panel.js` and `src/loudness-chart.js`: the Measure button, the levels it reads and the short-term loudness and true peak chart in a wizard's Audio fieldset
- `src/sidecar-progress.js`: the percent a wizard CLI prints under `--progress`, read off its stderr while the command runs
- `src/audio-map-matrix.js`: the channel mapping grid, one row per source channel and its lanes wrapped six to a line
- `src/base.css`: the shared stylesheet
- `rust/`: the `guikit` crate, holding the native side of the preview
- `startup/`: the `guikit-startup` crate, the process setup every desktop app runs first. `prefer_shared_memory_webkit_frames_on_nvidia` sets `WEBKIT_DMABUF_RENDERER_FORCE_SHM=1` on a Linux box with an NVIDIA GPU unless one of WebKit's renderer variables is already set, and `fork_terminal_guard` keeps the terminal usable after the app exits. It depends on libc alone, so an app that links neither the preview nor tauri's unstable features can take it
- `test/`: the headless harness for the playlist queue, the transport bar and the
  Jobs panel

## The guikit crate

`rust/src/preview` hosts the video output inside the app window and exposes the
tauri commands the page drives it with. `attach` has a per-platform
implementation (`linux.rs`, `macos.rs`, `windows.rs`); only linux is written,
the others return an error saying so.

An app registers the commands from `guikit::preview` in its
`tauri::generate_handler!` list and manages the state in `setup`:

```rust
app.manage(guikit::preview::create_player(app, "main"));
```

Playback is the only path, so an app needs grok plus the FFmpeg 8.1.3 LGPL
libraries and libmpv from a PostPerfection/ffmpeg-mpv-builds release at build
time, with `PKG_CONFIG_PATH` (Linux, macOS) or `FFMPEG_DIR` and `MPV_LIB_DIR`
(Windows) pointing at them. When `attach` fails the app still starts, with
`preview_is_embedded` reporting false so the page hides the preview.

An app that plays in a window of its own creates that window at setup with
`guikit::startup::create_player_window(app, &window, "player.html")`, which
starts hidden with a transparent webview, and manages
`guikit::preview::create_player_under_page(app, label)` for it, which puts the
video under the page instead of over it (Linux only). The page in that window
keeps its body transparent, calls `initFullPageSurface()` from `preview.js` so
the video fills it, and `initLiveTransport()` to wire the transport ids in its
own markup with every control enabled, since the window only shows while
something plays. The main page calls `initPreview()` with no `#preview-panel`
and runs the same transport against the same player.

The crate depends on postkit by git url. Both wizards redirect that to their
own `extern/postkit` submodule with a `[patch]` in their gui `Cargo.toml`, so a
build compiles postkit once.

## Preview backends

postkit's `GrokPlayer` takes supported JPEG 2000 sources such as picture
track MXFs, CPLs, packages and directories of codestreams. Other sources go
to `g2g-player` by default. Set `GUIKIT_PLAYER=mpv` before launching the app
to use libmpv for those sources, or disable guikit's default Cargo features
when building with libmpv and Grok.

`preview_load` and `preview_load_dcp` log the choice as
`[preview] backend: grok|g2g|mpv for <path>`. Every other command follows the
backend the load picked.

An encrypted package plays on grok when its load is given the content keys.
`previewDcp(dirPath, contentKeys)` and `previewFile(filePath, contentKeys)` take
`{ kdm, recipient_key, keys }`, the paths to a KDM and the recipient's private
key or to a dcpwizard KEYS.json, or null for none, and both resolve to whether
the load worked. `previewNeedsContentKeys(path)` is true for an encrypted DCP
directory, CPL or picture MXF, so an app can ask for the keys before it loads.
Keys given with a source played by g2g or libmpv fail the load. An app registers
`preview_needs_content_keys` beside the other commands.

A version file CPL takes some of its assets from its original version.
`previewFile(filePath, contentKeys, otherPackages)` takes the package
directories to search after the CPL's own, `[]` by default, and the load goes
to grok only when those packages complete the composition. Its last argument,
`{ paused }`, false by default, makes the source open paused instead of
playing, on either backend.

grok decodes with the JPEG 2000 codec rather than through libavcodec, draws the
QC overlays and the subtitles into the frame it composes, and starts playing on
load the way mpv's `loadfile` does. All three players render into the same GL
framebuffer, and the surface renders whichever one is loaded.

## Timeline preview

`guikit::preview::load_timeline_preview(app, state, timeline, options)` plays a
postkit `Timeline` and returns `{ picture_only }`, which is false. Each app
wraps it in its own `preview_load_timeline` command, because the build options
and the fitting of each clip are the app's. `options` is the app's
`EncodeRunOptions` with every clip fitted the way the build fits it, given
exactly when `postkit::timeline::preview_renders_any_stretch` holds: a clip
above layer 0, or a still or image sequence on layer 0. A load given options it
does not need, or missing ones it does, is refused.

Each stretch holding such a clip is rendered before playback by the build's
compositor, at a raster no wider than 2048, and what the build refuses the
preview refuses with the same message. The other stretches play their layer 0 clip, and a gap in layer 0 plays
black. JPEG 2000 clips play on grok one after another in start order, each with
its range and the timeline's sound and subtitles from its place, and a rendered
stretch plays as a directory of codestreams between them. A gap plays black on
grok from a directory of codestreams: one black still encoded once per load and
hard linked once per frame of the longest gap. Any other clips play on mpv as one
`edl://` source with the sound, the subtitle, postkit's ffv1 black for the gaps
and an MJPEG file for each rendered stretch. A mix of the two players is
refused. The sound, subtitles and black go in `preview-timeline` in the app's
cache folder and are removed with the timeline. The rendered stretches go in
its `timeline-stretches-mpv` and `timeline-stretches-grok` subfolders, kept
across loads, and a load deletes the ones its timeline does not use.

While a stretch renders, the backend emits `timeline-render-progress` with
`{ frames_rendered, total_frames, seconds_left }`, counting only the frames this
load renders. `seconds_left` is null until a frame is done. `preview_stop`, any
new load, and `preview_cancel_timeline_render` cancel the render, and the
cancelled load loads nothing.

On the page, `previewTimeline(timeline, request, compositionName, { paused })`
invokes the app's `preview_load_timeline` with `{ timeline, request, playState }`,
the request being whatever the app's command takes and `playState` the
`guikit::preview::PlayState` the command passes on to `load_timeline_preview`,
`paused` when `paused` is true. It titles the panel "Preview:
compositionName timeline". It writes "Rendering layers: N of M frames, about S s
left" to `#status-text` while the render runs and clears it when the load
settles. It resolves to `{ pictureOnly }`, or to null once the failure is
reported or a newer load, `stopPreview` or `cancelTimelineRender()` replaced it,
in which case nothing is reported. An app calls `cancelTimelineRender()` on a
timeline edit and registers `preview_cancel_timeline_render` beside the other
commands.

While a timeline is loaded the position, duration and both seeks are in
timeline seconds, and `preview_get_metadata` adds `timeline_position` and
`timeline_clip_index`, the layer 0 clip under the position, which is null in a
gap.

## Player controls

`guikit::preview::player_controls` has the screening controls for the grok
player: `preview_set_picture` (brightness 0 to 4, masks in percent per edge,
scaling `fit`, `fill` or `native`), `preview_set_sound_device`,
`preview_set_sound_layout` (`stereo`, `fivePointOne`, `sevenPointOne`,
`automatic`), `preview_set_sound_delay` in milliseconds,
`preview_set_subtitle_presentation` (offset in percent of the frame height and
an optional `RRGGBB` colour), `preview_set_stereo_output` (`leftEye`, `rightEye`, `sideBySide` or
`topAndBottom` for a 3D source, the two both-eye modes decoding twice the
pictures) with `preview_stereo_output` reading it back, `preview_set_display_profile` (a monitor ICC
profile path for DCP pictures, or null for the built-in sRGB, refused naming
the file and why when the player cannot use it) and `preview_sound_devices`.
`preview_set_sound_source` (`atmos` or `main`) picks the track a package with
both plays, switched while it plays and kept for the session but never saved.
The panel's Source select takes its value from the metadata's `sound_source` and
is enabled only while `atmos_available` is true.
The grok player keeps them through loads and stops. A file mpv plays is left alone, which each command
reports as `mpvFileUnchanged`. Their argument types are serde structs an app can
keep in its own settings file. dcpscreen and both wizards register them.

## Screening playlists

`guikit::preview::screening_runner::ScreeningRunner` plays a postkit
`ScreeningPlaylist` on the preview player. An app manages
`ScreeningRunner::new(app_handle)` after the `PreviewPlayer`, and its thread
ticks the current run every 100 ms. `start(playlist, first_row, lookup)` loads
the first row and returns the state, `stop()` ends the run and leaves the player
alone, and `state()` is the `RunnerState` the page polls, or `None` before the
first run: `activity` (`playing`, `holding`, `finished`, `stopped`), the
current and next row with their titles, `stillImage` while an intermission
holds one, `secondsToNextStart` and the errors so far. `lookup(package, cplId)`
returns the CPL path, content keys and the packages a version file takes its
original version's assets from, and is called when the row loads or queues, so
a KDM ingested during the show counts.

A composition row plays its `inFrame` to `outFrame` range when it has one, and
a composition row that follows a composition row with no start time, or with
one the current row ends after, is queued on the grok player with
`queue_next_with_options` and takes over without a gap at the current row's out
point. An intermission row stops the player
and holds for its length, and a start time still ahead stops the player and
holds black until it arrives. A row that fails to load is skipped and reported
in `errors`, and a source the runner did not load ends the run. The log lines
start with `[playlist]`. After `start` the page calls
`enablePreviewTransport()` from `preview.js`, since the load did not come from
the page.

## Preview transport

The transport bar is the app's own markup, wired by element id and every button
optional: `timeline-scrubber` with `timeline-playhead` inside it,
`timeline-position` and `timeline-duration`, `timeline-play-btn`,
`timeline-start-btn`, `timeline-skip-back-btn`, `timeline-skip-forward-btn`,
`timeline-frame-back-btn` and `timeline-frame-forward-btn`. The skip buttons move
by the exported `PREVIEW_SEEK_SECONDS` and take their tooltip from it, so an app
binding the same jump to a key labels it from that constant rather than its own.

`previewPlayPause`, `previewSeek(seconds)`, `previewSeekAbsolute(seconds)`,
`previewFrameStepBack()` and `previewFrameStepForward()` are also exported for an
app's shortcuts. Both frame steps pause playback, and need
`preview_frame_back_step` and `preview_frame_step` registered beside the other
commands. `loadKeepingTransport(load)` calls `load({ paused })` with whether the
preview is paused now, and the load passes it on, so the new picture opens
paused or playing the way the replaced one was. `previewSeekOnceLoaded(seconds)`
sends the absolute seek again every 100 ms, up to 100 times, while the player
refuses it, which mpv does from a load until the new file is open. A seek
right after a load goes through it.

## Preview QC controls

`preview.js` builds a control strip under the picture, so an app needs no
markup of its own for it: safe area (95% or 90%), aspect mask (1.85, 1.90,
2.39), centre cross, rule of thirds, crop, decode resolution, subtitles,
captions, and the counters. It sits below `#preview-surface` so the native
preview view cannot cover it. An app only has to register `preview_set_overlays`,
`preview_set_decode_scale`, `preview_set_subtitle_file` and
`preview_set_subtitle_visibility` beside the other commands.

A CPL the grok player loads fills both subtitle slots with its own subtitle and
closed caption tracks. `preview_set_subtitle_language` shows a slot's track in
another language the composition has, and the compositions after it keep that
language when they have it. The languages are in the metadata's
`subtitle_track` and `caption_track`.

Crop, Sub and CC start disabled, because they have nothing to show until the
page hands them one. `setPreviewCrop({ left, right, top, bottom })` gives the
crop overlay the pixels the job takes off each edge of the source picture, and
`setPreviewCrop(null)` takes it away. `setPreviewSubtitleFile(path)` and
`setPreviewCaptionFile(path)` load a file into the primary and secondary
subtitle slots, the secondary one rendering at the top of the frame, and null
drops the track. Both backends have those two slots. mpv takes what libass
reads natively, SRT, ASS or SSA and WebVTT, and grok takes SRT, ASS or SSA, so
the wizards convert their subtitle XML to SRT first. The clip has to be loaded
before the track goes on it, and loading another clip drops both tracks.

On mpv the overlays are one ASS overlay on the OSD. `overlay_drawing` builds it
from a `PreviewOverlays` struct as one dialogue event per overlay, each a filled
path in the source picture's own pixels, and `preview_set_overlays` installs it
through postkit's `set_osd_overlay`. On grok the same struct becomes filled
rectangles through `overlay_rectangles`, in those same source pixels, and
`set_overlay` hands them to the compositor, which draws them into the frame.
Nothing goes through a video filter any
more: libass composites the drawings, so no frame passes through the CPU for
them and switching one on is not a filter reconfiguration, which is what used to
clear mpv's `eof-reached` under the playlist and cost frame rate while playing.

mpv stretches an overlay's PlayRes canvas over the whole rendered surface, black
bars included. So the canvas is the surface's shape written in source pixels and
the drawing is shifted onto where the picture sits, both worked out from
`osd-dimensions`, which is what puts a 95% safe area on 95% of the picture
rather than 95% of the panel. The preview surface is a full-width box of a fixed
height, so that shift is the normal case, not an edge one.

The picture size everything is measured against is
`current-tracks/video/demux-w` and `demux-h`, what the container declares,
rather than the decoded frame: libavcodec's `lowres` shrinks only the decoders
that implement it, so at Half a JPEG 2000 frame comes back half size and an h264
frame comes back whole. A source that reports no demuxer size falls back to
`video-params/w` and `h` multiplied by the decode scale, which is that same
assumption. The player keeps the last size it read, because a reload leaves a
moment where mpv reports none and the page sends the overlays again inside it.
The crop is the one overlay the page gives in pixels, off each edge of the source
picture, and it is drawn in those same pixels.

`setPreviewPictureFilters(filters)` runs a list of ffmpeg filter strings on the
picture mpv plays, as one lavfi graph under the `@picturefilters` label, so a
wizard can show the frame its build writes: the crop, rotation, scale and the
container with its bands. `null` takes the graph off, and loading or stopping
takes it off too, so the wizard sends it again for each source. While it is set
the overlays are measured against `video-out-params/w` and `h`, the filtered
frame, and the crop overlay is not drawn, since the frame has the crop taken
off already. The graph takes software frames only, so while it is set a
hardware decoder runs in its copy mode (`hwdec` `auto-copy-safe`), and the
`hwdec` value from before comes back when the graph comes off. A player on
`hwdec` `no` stays as it is. The grok player has no filter chain and refuses a
list. `previewTakesPictureFilters(path)` is false for a source grok would
play. An app registers `preview_set_picture_filters` and
`preview_takes_picture_filters` beside the other commands.

`preview_get_metadata` installs the overlay again whenever the picture or the
surface has moved under it, since nothing tells the page when either happens: a
load, a resized window and a decode scale change all move it. The drawing
already on the player is remembered, so a poll that finds nothing moved sends
nothing.

`preview_set_decode_scale` takes `full`, `half` or `quarter`. On mpv that is
libavcodec's `lowres` at 0, 1 or 2 through `vd-lavc-o`. The decoder reads lowres
when it opens, so the command reloads the current file at the position and pause
state it had. Other codecs honour lowres only where their decoder implements it,
which h264, HEVC and ProRes do not, and the control is offered for them all the
same. On grok it is the number of DWT levels discarded, which needs no reload.
Either way JPEG 2000 reaches half and quarter by discarding levels, so a reduced
scale costs a fraction of a full decode.

That reload takes the external subtitle tracks with it, and a `sub-add` sent
straight after a `loadfile` is refused because the file is not loaded yet. So
the reload carries the subtitle files as per-file options instead, `sub-files`
with `sid` and `secondary-sid`, which puts the same files back under the same
ids they had.

`preview_get_metadata` carries the counters beside position and duration:
`dropped_frames` (mpv `frame-drop-count`), `delayed_frames`
(`vo-delayed-frame-count`), `cache_seconds` (`demuxer-cache-duration`),
``decoder_fps` (`estimated-vf-fps`) and `container_fps` (`container-fps`), and
`shown_frame_width` and `shown_frame_height` (`video-out-params/w` and `h`), the
frame mpv shows after any picture filters. Each
is null until the backend has a value for it, and grok leaves `cache_seconds`
null always. The scrubber poll reads them, so the HUD costs no second timer.

It also carries `eof`, which is what the playlist advances on. Both backends
hold it true paused on the last frame: mpv because postkit starts it with
`keep-open` on, grok because it stops there.

## Playlist

`playlist.js` plays queued packages one after another, for the session only:
nothing is written down and there is no file format.
`initPlaylist(container, options)` renders the panel into an element the app
supplies, and `addToPlaylist(directory, title)` queues a DCP or IMP directory as
the last row. The title is what to call the row, for an app queueing a package
the user picked by name; leave it out and the directory's name stands in until
the package plays.

`options.loadPackage` is the app's own loader for a package directory, async or
not, and rows play through it instead of `previewDcp` when it is given. A wizard
has one already: it attaches the packaged subtitle and caption tracks and clears
the crop overlay, none of which a bare `previewDcp` knows about, so a queued row
would otherwise play with the crop of whatever came before it drawn over it and
no timed text. The loader has to pass the directory it is given through
unchanged, because that string is what tells the queue's own loads apart from the
app's. It may leave the package playing or paused, either way round.

A row shows its position, its title, and buttons to move it up or down or take
it out. Clicking a row plays the queue from there, and the row playing carries a
marker. The title is whatever the row was queued under until the package plays,
and mpv's composition title after that, which the metadata poll reports as
`filename`.

Taking a row out that is not the one playing changes nothing else. Taking out the
row playing stops the player, and when that was the last row the panel goes too,
through `closePreview`, so no package keeps playing behind a hidden panel. A
queue that has let go of playback takes nothing with it: the rows are just rows
then, and removing them leaves whatever the app is previewing alone.

The queue rides on the scrubber's metadata poll rather than a timer of its own:
`watchPreviewMetadata` hands it every poll, and it loads the next row when the
poll reports `eof`. That decision is latched: the first poll reporting the end of
the row playing makes it, and no later poll can unmake it or make it twice, since
a property change elsewhere can clear mpv's `eof-reached` while the row still
sits on its last frame. mpv is paused on that frame and the pause outlives the
load, so the new row is started with one `preview_play_pause` once the poll shows
it loaded, unless it is playing already, which a loader of the app's own may have
seen to. A manual pause never advances the queue, because `eof-reached` is only
true at the end of the file. On the last row, or with nothing queued, the end of
a package is what it was before, and a row queued after that end waits to be
clicked.

`watchPreviewLoads` reports every load `previewFile` and `previewDcp` are asked
for. The queue compares each one against the directory it just handed over, and
anything else means the app loaded something of its own: the rows stay rendered,
the marker goes, and no end of file advances anything until a row is clicked
again.

## Timeline editor

`timeline-editor.js` is an editable timeline of clips for a wizard's project
view. The app owns the model and saves it. The editor draws it, and hands the
whole model back after every edit:

```js
{
  fps: [numerator, denominator],
  clips: [{ picture, frames, start, layer, opacity, inFrame, outFrame, sound: { kind, asset }, subtitle }],
  sound,       // asset id of a WAV spanning the timeline, or null
  subtitle,    // asset id of a subtitle file timed against the timeline, or null
  reelStarts,  // timeline frames, sorted, never 0
}
```

`picture`, `sound.asset`, `subtitle` and the timeline's `sound` and `subtitle`
are the app's asset ids, and the app maps them to paths. `frames` is the
source's frame count, and `outFrame` is exclusive. `start` is the timeline frame
the clip starts at. Layer 0 is the picture, with gaps that play black and
silent, and higher layers composite over it bottom to top at their `opacity`,
0 to 1. Two clips on one layer never overlap. A clip's `sound.kind` is
`'embedded'` (the audio inside the picture file), `'file'` (the WAV in
`sound.asset`) or `'none'`. A clip above layer 0 is always `'none'`, and so is
a clip with `noAudioStream`, which `withNoAudioStream` sets once the probe
finds no audio in the source. The
timeline's `sound` replaces every clip's sound when it is set. This is the GUI
side of postkit's version 2 `Timeline`, and `timelineWire` in
`composition-timeline.js` writes it as postkit's JSON.

`initTimelineEditor(container, options)` renders into an element the app
supplies. The options are all required:

- `fps`, the rate of the empty timeline the editor starts with.
- `reelWord`, what the app calls a reel, `'reel'` or `'segment'`, used on the
  Split button and the marker titles.
- `assetName(assetId)`, the label for a span.
- `assetKind(assetId)`, `'picture'`, `'sound'` or `'subtitle'`.
- `sourceLength(assetId)`, a Promise of the source's length (a frame count or a still), which the app
  probes.
- `noAudioStream(assetId)`, true when the probe found no audio in the source,
  so a clip dropped from it has no sound.
- `onChange(model)`, called with a copy of the whole model after every edit.
- `previewShowsClipSource()`, true while the preview shows a clip's source.
- `previewClipSource(timelineFrame, { paused })`, a Promise of whether it loaded the source
  of the layer 0 clip under the frame, unless already shown, and sought it to
  the source frame there, opening it paused when `paused` is true.
- `playTimeline(model, { paused })`, a Promise of `previewTimeline`'s answer for
  the model.
- `seekTimeline(seconds)`, a seek in the loaded timeline, awaited after the
  load, `previewSeekOnceLoaded` in both wizards.
- `loadKeepingTransport(load)`, the export of `preview.js`.
- `pickClipSource(assetId)` and `unpickClipSource(assetId)`, called with the
  picture of a clicked clip, the second on a Ctrl or Cmd click, so the app's
  Preview button can play that source.

`setTimeline(model)` replaces the model and re-renders, for project open and
restore, and reports nothing. `getTimeline()` returns a copy.
`setPlayhead(timelineFrame)` moves the playhead line and leaves the rest of the
markup alone, so the app can call it from the metadata poll.
`setReelStarts(frames)` takes the reel starts the app's split fields produce,
drops 0 and duplicates, sorts them and reports the result through `onChange`.

The edits are exported as functions that return a new model and leave the one
they are given alone: `addClip(model, clip)` (appends), `removeClip(model, index)`,
`moveClipTo(model, index, start, layer)`, `setClipOpacity(model, index, opacity)`,
`setClipRange(model, index, inFrame, outFrame)`, `splitReelAt(model, frame)` and
`removeReelStart(model, frame)`. `moveClipTo` sets the sound to `'none'` when a
clip leaves layer 0, and back to `'embedded'` at full opacity when it returns.
`totalFrames(model)` is the furthest clip end, `clipStarts(model)` the starts,
`layerEnd(model, layer)` the furthest end on one layer,
`layersOf(model)` the layers holding a clip plus layer 0, bottom first, and
`baseClipsInOrder(model)` the layer 0 clips as `{ index, clip }` in start order.
`clipAtFrame(model, frame)` returns the layer 0 clip there as
`{ index, frameInClip }`, or null in a gap or past either end, `frameInClip`
counting from the clip's start, so the source frame is `inFrame + frameInClip`.
A clip index that is not there throws a `RangeError`. So do `setClipRange` for
an in point below 0, at or past the out point, or an out point past `frames`,
`setClipOpacity` outside 0 to 1, and `addClip`, `moveClipTo` and `setClipRange`
for a clip that would overlap another on its layer, naming both.
`splitReelAt` ignores 0 and a frame already listed and keeps the list sorted.
`withReelStartsInsideTimeline(model)` drops every reel start at or past
`totalFrames(model)`, the bound postkit's `Timeline` checks, and `removeClip`,
`moveClipTo` and `setClipRange` apply it to what they return. `setTimeline` does not, since a
clip not probed yet has 0 frames.

The editor draws a ruler in `framesToTimecode` at the timeline's rate, with
reel start markers and a playhead line, over the tracks. There is one picture
row per layer in use, the top layer first, labelled "Layer N" above layer 0's
"Picture", and an empty row above the top layer to drag or drop a clip onto.
Each clip sits at its start, as wide as its kept length and labelled with the
source's name, and a gap is empty track. Sound has a span under each layer 0
clip reading the WAV's name, "embedded" or "no sound", or one span across
everything when the timeline's `sound` is set. Subtitle is the same for
subtitles, with an empty span under a clip that has none, and a clip above
layer 0 gets a subtitle span in the row's lower half. A dropped sound or
subtitle span has a ✕ that takes it off again, which puts a clip's sound back
to embedded.

Assets come in by drag and drop. The drop's `text/plain` data is the asset id,
parsed as an integer as the wizards' assets lists set it, and an asset only
lands on its own kind of track. A picture becomes a new clip on the row it is
dropped on, from source frame 0 to the length `sourceLength` resolves:
dropped on a clip it starts where that clip ends, on empty track at the frame
under the pointer, and on the row's label after the row's last clip. On empty
track the new clip snaps to a clip edge or the playhead the way a dragged clip
does. A drop
that would overlap a clip changes nothing. A sound dropped over a clip becomes
that clip's sound file, and one dropped on the track's label, or anywhere on
the track when the timeline's `sound` is set or there are no clips, becomes the
timeline's `sound`. A subtitle works the same on its track.

A clip drags with the pointer along its row to a new start and onto another
row to change its layer. Its start or end snaps to another clip's edge or the
playhead within 6 pixels. The release applies `moveClipTo`, and a move that
would overlap leaves the timeline as it was.

Clicking a clip selects it and seeks to the frame under the pointer. The
selected clip gets In and Out fields in `HH:MM:SS:FF` source timecode,
non-drop at the rate rounded to whole frames, Set in from playhead, Set out
from playhead, a Start field in timeline timecode, an Opacity field in percent
for a clip above layer 0, and Remove. A value typed in that does not parse or
that the edit refuses changes nothing, and the field shows the clip's own value
again. Clicking the ruler seeks.

The Play whole timeline box in the toolbar picks what a seek loads. It starts
unticked for each page load, and is disabled while the timeline has no clips.
Ticked, a seek loads the whole timeline through `playTimeline` and seeks it to
the playhead, and once it is loaded a seek only seeks it. Unticked, a seek goes
to `previewClipSource`. Either way a seek loads nothing while the preview shows
neither the timeline nor a clip's source. Ticking or unticking the box while the
preview shows the other one swaps it at the playhead. A seek's load and a swap
both go through `loadKeepingTransport`. `playsWholeTimeline()` returns the box's
state, and `playTimelineFromPlayhead()` loads the whole timeline, seeks it to the playhead
and resolves to whether it loaded, for an app's Preview button.

Split reel here (Split segment here with
`reelWord: 'segment'`) adds a reel start at the playhead, and clicking a marker
removes it. The − and + buttons zoom the tracks and ruler between 1 and 20
times the view's width, and the track labels stay in view while it scrolls.
There is no keyboard control.

`test/timeline-editor.test.mjs` drives the editor headless with a fake container
and made-up click, change and drop events.

### The timeline in a project

`composition-timeline.js` holds what both wizards do with the model around the
editor. Its functions take the model and return a new one, and the ones that
need an asset take `assetById(assetId)` returning `{ id, type, path, fps, frames }`
with `type` `'video'`, `'audio'` or `'subtitle'`.

- `emptyTimeline(fps)`, and `DEFAULT_TIMELINE_FPS`, 24.
- `withImportedAsset(timeline, asset)` puts a video on layer 0 where the last
  layer 0 clip ends, as a clip of its whole source, and an audio or subtitle on the timeline's `sound` or `subtitle` while
  that is empty and no clip has its own. `withUnplacedAssetsFilled(timeline,
  assets)` gives every asset not on the timeline the same rule, taking only the
  first video and only onto an empty timeline.
- `withProbedFrames(timeline, assetId, frames)` fills the frame count of the
  clips placed before their source was probed, and moves the layer 0 clips after
  each one along by its length, since it was 0 frames long until then.
  `withFirstClipRate` sets the timeline's `fps` to the first clip's probed rate.
- `withReelStartingClipsPlaced(composition)` turns a composition's
  `reelStartingClipIndices`, which a project file upgrade leaves, into reel
  starts at those clips once every clip has its frame count, and drops the list.
- `withoutAsset(timeline, assetId)` takes an asset off every track, and
  `timelineWithKnownAssets(composition, assetsById, notRestored)` takes off
  every asset id a reopened project file does not list, pushing
  `"<composition name> clip 2 sound"` and the like onto `notRestored`.
- `firstSoundAsset` and `firstSubtitleAsset`, the timeline's own or the first
  clip's.
- `clipIndexShowing(timeline, picturePath, likelyIndex, assetById)`, the clip a
  preview of that file shows, `likelyIndex` winning when the file is on the
  timeline twice and the earliest start otherwise, and
  `clipPreviewSubtitle(timeline, clipIndex)`, the subtitle asset to show over it.
- `reelSpans(timeline, assetById)`, one `{ frames, picture, sound, subtitle }`
  per reel with the assets of the layer 0 clip it starts in, `picture` null for
  a reel that starts in a gap.
- `timelineWire(timeline, assetById)`, postkit's `Timeline` JSON with paths for
  asset ids, the form both wizards' `submit_job` takes.
- `splitTimecodeFrames(spec, editRate)` reads a comma separated list of
  `HH:MM:SS` or `HH:MM:SS:FF` into frames, null while one does not parse, and
  `splitTimecodeSpec` writes it back. `withSplitAtFrames` makes those the reel
  starts of a one-clip timeline.
- `parseFrameRate('24000/1001')`, `sourceFrameCount(seconds, rate)` and
  `ffprobeVideoInfo(json)`, which reads ffprobe's `-show_streams -show_format`
  output into `{ width, height, fps, duration, frames, hasAudio, ... }`.
- `TIMELINE_KIND_BY_ASSET_TYPE` maps an asset type to the editor's track.

`test/composition-timeline.test.mjs` covers it.

## Jobs

`jobs.js` renders the Jobs table both wizards show. The app keeps the markup and
hands the elements over:

```js
initJobsPanel({ tableBody, statusBadge, refreshButton, pollIntervalMs, extraRows });
```

`tableBody` is the `<tbody>`, `statusBadge` the element the source status is
written to, `refreshButton` gets a click handler when it is given, and
`pollIntervalMs` replaces the three second poll. The table is the same six
columns in every app, so the header row is
`<tr><th>ID</th><th>Source</th><th>Job</th><th>State</th><th>Progress</th><th></th></tr>`
and the "No jobs" placeholder spans all six. `refreshJobs()`,
`startJobsPolling()` and `stopJobsPolling()` are exported for the app to call on
a view switch.

The rows always include the backend's own jobs, read from `list_jobs`,
cancelled with `cancel_job` and reordered with `move_job`, which is postkit's
`JobInfo` and the job registry under it. They read `gui` in the Source column. A
job's message becomes the row's title attribute, and only a running or queued
row gets a ✕ button. A queued row with a `move` gets ⤒ (Run next), ↑ (Earlier)
and ↓ (Later) before it, `btn-move-top`, `btn-move-up` and `btn-move-down`,
except that the first queued row of its source has no ⤒ or ↑ and the last no ↓.

`extraRows` is an app's second source of jobs, an async function returning
`{ source, status, rows }`. `source` names those rows in the Source column,
`status` goes in the badge, and each row is
`{ id, label, state, progress, message, cancel, move }` with `cancel` an async
function the ✕ button calls. `move(beforeId)` is optional and puts the job before
the row with that id, or at the front of the queue for `null`. Later is the next
queued row moving before this one. dcpwizard lists and cancels its batch
daemon's jobs through it. With no hook the badge reads "Ready".

`test/playlist.test.mjs` drives the queue headless, with `test/preview-stub.mjs`
standing in for the player, and `test/transport.test.mjs` and
`test/jobs.test.mjs` click the transport buttons and the panel's buttons with
`test/tauri-core-stub.mjs` standing in for the tauri bridge:
`node --test 'test/*.test.mjs'`, no dependencies and nothing to build. That is the
whole JS test suite, and CI runs it beside the syntax check.

## Library

`library.js` renders the table of DCPs dcpscreen shows. The app keeps the
markup and hands the elements over:

```js
initLibraryPanel({ tableBody, statusBadge, refreshButton, load, actions });
```

`load` is an async function returning `{ status, packages }`. `status` goes in
the badge, and each package is `{ directory, title, standard, compositions,
verdict }` with `standard` `Interop` or `SMPTE`, each composition
`{ id, title, durationFrames, editRate: [n, d], encrypted }` and `verdict`
`{ state, errorCount, verifiedAt }`. The table has one row per composition in
seven columns: package, composition, duration as HH:MM:SS, standard, 🔒 for an
encrypted composition, the verdict lowercased with the error count after
`failed` and `verifiedAt` as its title, and the buttons. The "No packages"
placeholder spans all seven. Play (`btn-play`) calls
`actions.play(package, composition)`, Verify (`btn-verify`) and Remove
(`btn-remove`) call `actions.verify(package)` and `actions.remove(package)` and
are left out while the verdict is `Verifying`. An app whose actions include
`addToPlaylist(package, composition)` gets an Add to playlist button
(`btn-add-to-playlist`) after Play on every row. Each action is followed by
`refreshLibrary()`, which is exported for the app to call too.

## Keys

`keys.js` renders the table of KDMs dcpscreen holds:

```js
initKeysPanel({ tableBody, statusBadge, ingestButton, load, actions });
```

`load` is an async function returning `{ status, kdms }`, each KDM
`{ path, cplId, contentTitle, notValidBefore, notValidAfter, fit }` with the two
dates RFC 3339 and `fit` one of `Valid`, `NotYetValid`, `Expired` and
`WrongRecipient`. The six columns are content title, CPL id, the window as both
dates in local time without seconds, the fit as `valid`, `not yet valid`,
`expired` or `wrong recipient`, the file name with the full path as its title,
and a Remove button (`btn-remove`) calling `actions.remove(kdm)`. The "No KDMs"
placeholder spans all six. `ingestButton` calls `actions.ingest()`, which opens
the app's own file dialog. Both are followed by `refreshKeys()`, also exported.

## Loudness panel

`initLoudnessPanel({ measureSound, soundMissing })` from `loudness-panel.js`
reads these elements by id: `prop-loudness` (the target, `lufs=-23` or
`leqm=85`), `prop-measure-sound`, `prop-gain-to-target`, `prop-audio-gain`,
`prop-loudness-source`, `prop-loudness-delivered`, `prop-loudness-steps`,
`prop-loudness-chart` and `prop-loudness-curves`. `measureSound(onProgress)` is
an async function returning postkit's `SoundMeasurement`, and it passes each
postkit `SoundMeasurementProgress` to `onProgress`, usually through a tauri
`Channel`. While it runs, the steps line lists each finished step on the sound
and the source line shows the percent of the reading done. `soundMissing`
returns the sentence to show when there is no sound to measure, or null.

`initLoudnessToolPanel({ measureSoundFile })` runs the Tools loudness panel,
with the elements `loud-input`, `loud-measure` and `loud-results`.
`measureSoundFile(path, onPercent)` usually invokes `measure_sound_file` from
`sound_file_levels.rs` with a tauri `Channel`, which reads a WAV or a PCM MXF
once and returns postkit's `SoundLevels`. The results box shows the percent read
while it runs, then the integrated loudness, Leq(m), true peak and range.

The chart draws the mix's short-term loudness in the text colour and, under
it, a checkbox for Mix and one for each channel that is not silent all the way
through. A ticked channel draws its own curve in `--channel-colour-1` to
`--channel-colour-8`, given out in channel order to the channels with sound.
A ninth channel with sound gets no checkbox and is named in a line under the
others. The ticks are kept by channel name across measurements. Ticking Channel
peaks adds a dashed line per ticked channel with its true peak in dBTP for each
100 ms, on the same axis, which shows a transient or the LFE that loudness
weighting hides. Pointing at the chart draws a cursor and writes the time and
the value of every drawn curve under the chart.

## CLI progress

A wizard CLI run with `--progress` prints `progress <stage> <done> <total>` to
stderr, one line per whole percent, through postkit's `ProgressLines`. The
stages are hashes, frames, copy, encode, transcode and burnin.
`runWithProgress(command, onProgress)` from `sidecar-progress.js` takes a tauri
shell `Command`, passes `{ percent, text }` for each progress line to
`onProgress`, and resolves to `{ code, stdout, stderr }` with the progress lines
left out.

## Project files

`project.js` saves the wizard's form as a project file, keeps an unsaved draft
in the app data folder and lists recent projects. `initProjects(options)` sets
it up. Opening a file or restoring the draft looks for every absolute path in
the form, and a path that is gone is searched for again under the project
file's folder. `options.outputFields` names top level keys holding files a build
writes, which are left alone. `options.textFields` names keys holding typed
text, such as a title, which are left alone at any depth so a value starting
with `/` is not taken for a path.

New project (`newProject`, Ctrl+N on `btn-new-project`) asks "Discard unsaved
changes?" when the form differs from the open project file, or from
`options.defaults` with none open. It then asks where to save `Untitled.<ext>`,
starting in the open project's folder, else in `options.defaultProjectFolder()`.
On a pick it restores `options.defaults`, calls `options.setProjectTitle(stem)`
and `options.setOutputFolder(folder)` with the file's name and folder, and saves
the file there.

`saveProjectBesidePackage` writes `<package>.<ext>` beside a built package and
saves the open project file too when it is a different file.

The draft carries a top level `draftOf` with the open project's path. A restored
draft makes that path the open project again, so the window title reads
`<app> - Film.<ext> (draft)` and Save writes there. Saved project files never
carry `draftOf`, and reading one ignores it.

A file or draft saved at an older version runs each step of
`options.projectFileMigrations` from its version up to
`options.projectFileVersion`. A step is `(form, upgradeNotes) => form`. Each
sentence it pushes onto `upgradeNotes` follows the opened or restored status as
a sentence of its own, after the paths not found.

`initProjects` also opens a project file the app was launched with. It invokes
the `take_launch_project_path` command, which returns the path or null and tells
the backend the page is ready, and opens that path. It listens for the
`open-project-file` event, with the path as payload, and opens each one it gets,
which is how macOS hands over a file opened while the app runs. The app's
backend has to provide both. Opening a project clears the draft.

`test/project.test.mjs` drives it with `test/tauri-plugins-stub.mjs` standing in
for the dialog and fs plugins and the tauri bridge.

## Consumers

[dcpwizard](https://github.com/PostPerfection/dcpwizard) and
[imfwizard](https://github.com/PostPerfection/imfwizard) vendor this repo as an
`extern/guikit` submodule, import the JS from it with relative ES imports out of
their own `gui/src`, and depend on the crate by path at
`../../extern/guikit/rust`.

Each app keeps its own `style.css` for the rules that are genuinely app
specific, loaded after `base.css`.

`timeline.js` is deliberately not here. The DCP reel model and the IMF segment
model use disjoint field names from their Rust backends, so the two copies stay
in their own repos.

## Pin discipline

Every change here is immediately followed by a submodule pin bump commit in both
dcpwizard and imfwizard. Do not leave a guikit commit unpinned. The wizards must
never sit on a floating submodule reference.

## dcpdoctor

dcpdoctor is not a submodule consumer. It vendors `shortcuts.js` by plain `cp`.
When that file changes here, copy it across by hand.

## License

AGPL-3.0. See [LICENSE](LICENSE).
