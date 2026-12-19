import assert from 'node:assert/strict';
import test from 'node:test';

import {
  DISPLAY_PROFILE_COMMAND,
  displayProfileText,
  notApplicableReasons,
  playerControlCommands,
  playerControlsFromFields,
  playerControlsFromPreferences,
  soundDeviceChoices,
  soundSourceSelection,
} from '../src/player-controls.js';

const PROFILE = '/usr/share/color/icc/booth.icc';
const SAVED_DEVICE = 'HDMI';

const FIELDS = {
  brightness: '1.25',
  maskTop: '10',
  maskBottom: '0',
  maskLeft: '2.5',
  maskRight: '0',
  scaling: 'fill',
  screen: 'scope',
  soundDevice: '',
  soundLayout: 'fivePointOne',
  soundDelayMilliseconds: '-40.4',
  subtitleOffsetPercent: '8',
  subtitleColourOverridden: false,
  subtitleColour: '#ffcc00',
  displayProfile: '',
  stereo: 'sideBySide',
  levelMeter: false,
};

test('a preferences file without the controls gives the player defaults, and stored ones are kept', () => {
  const defaults = playerControlsFromPreferences({ gpu: true });
  assert.deepEqual(defaults, {
    playerPicture: {
      brightness: 1,
      masksPercent: { top: 0, bottom: 0, left: 0, right: 0 },
      scaling: 'fit',
      screen: 'output',
    },
    playerSound: { device: null, layout: 'stereo', delayMilliseconds: 0 },
    playerSubtitles: { offsetPercent: 0, colour: null },
    playerDisplayProfile: null,
    playerStereo: 'leftEye',
    playerLevelMeter: false,
  });

  const stored = playerControlsFromPreferences({ gpu: true, playerDisplayProfile: PROFILE, playerStereo: 'rightEye' });
  assert.equal(stored.playerDisplayProfile, PROFILE);
  assert.equal(stored.playerStereo, 'rightEye');
  assert.equal(stored.gpu, undefined, 'only the controls are taken');
});

test('a stored control missing a newer field gets the default for that field', () => {
  const masksPercent = { top: 5, bottom: 0, left: 0, right: 0 };
  const stored = playerControlsFromPreferences({ playerPicture: { brightness: 2, masksPercent, scaling: 'fill' } });
  assert.deepEqual(stored.playerPicture, { brightness: 2, masksPercent, scaling: 'fill', screen: 'output' });
});

test('the fields read as the controls the commands take', () => {
  assert.deepEqual(playerControlsFromFields(FIELDS), {
    playerPicture: {
      brightness: 1.25,
      masksPercent: { top: 10, bottom: 0, left: 2.5, right: 0 },
      scaling: 'fill',
      screen: 'scope',
    },
    playerSound: { device: null, layout: 'fivePointOne', delayMilliseconds: -40 },
    playerSubtitles: { offsetPercent: 8, colour: null },
    playerDisplayProfile: null,
    playerStereo: 'sideBySide',
    playerLevelMeter: false,
  });

  const overridden = playerControlsFromFields({ ...FIELDS, subtitleColourOverridden: true, displayProfile: PROFILE });
  assert.equal(overridden.playerSubtitles.colour, '#ffcc00');
  assert.equal(overridden.playerDisplayProfile, PROFILE);
});

test('nothing applied yet sends every control, after that only what changed', () => {
  const controls = playerControlsFromFields(FIELDS);
  assert.deepEqual(
    playerControlCommands(null, controls).map(([command]) => command),
    [
      'preview_set_picture',
      'preview_set_sound_device',
      'preview_set_sound_layout',
      'preview_set_sound_delay',
      'preview_set_subtitle_presentation',
      'preview_set_stereo_output',
      DISPLAY_PROFILE_COMMAND,
      'preview_set_level_meter',
    ],
  );

  const delayed = playerControlsFromFields({ ...FIELDS, soundDelayMilliseconds: '120' });
  assert.deepEqual(playerControlCommands(controls, delayed), [['preview_set_sound_delay', { milliseconds: 120 }]]);
  assert.deepEqual(playerControlCommands(controls, controls), []);

  const metered = playerControlsFromFields({ ...FIELDS, levelMeter: true });
  assert.deepEqual(playerControlCommands(controls, metered), [['preview_set_level_meter', { enabled: true }]]);
});

test('a saved sound device the system no longer lists stays a choice', () => {
  assert.deepEqual(soundDeviceChoices(['Speakers'], SAVED_DEVICE), [
    { name: 'Speakers', label: 'Speakers' },
    { name: SAVED_DEVICE, label: `${SAVED_DEVICE} (not connected)` },
  ]);
  assert.deepEqual(soundDeviceChoices([SAVED_DEVICE], SAVED_DEVICE), [{ name: SAVED_DEVICE, label: SAVED_DEVICE }]);
});

test('the profile shows as its file name, or the built-in sRGB without one', () => {
  assert.equal(displayProfileText(PROFILE), 'booth.icc');
  assert.equal(displayProfileText('C:\\Profiles\\booth.icm'), 'booth.icm');
  assert.equal(displayProfileText(null), 'Built-in sRGB');
});

test('an IMF picture marks the monitor profile and 3D not applicable', () => {
  const reasons = notApplicableReasons({ kind: 'imf' });
  assert.equal(reasons.panel, null);
  assert.match(reasons.displayProfile, /Not applicable to IMF/);
  assert.match(reasons.stereo, /Not applicable to IMF/);
});

test('a file on g2g marks the whole panel not applicable', () => {
  assert.match(notApplicableReasons({ kind: 'g2gFile' }).panel, /JPEG 2000 playback only/);
});

test('3D applies to a stereoscopic DCP only, and everything applies with nothing loaded', () => {
  assert.deepEqual(notApplicableReasons({ kind: 'dcp', stereoscopic: true }), {
    panel: null,
    displayProfile: null,
    stereo: null,
  });
  const mono = notApplicableReasons({ kind: 'dcp', stereoscopic: false });
  assert.equal(mono.displayProfile, null);
  assert.match(mono.stereo, /one eye/);
  assert.deepEqual(notApplicableReasons({ kind: 'nothing' }), { panel: null, displayProfile: null, stereo: null });
});

test('the Source select follows the sound the metadata names while every reel carries Atmos', () => {
  assert.deepEqual(soundSourceSelection({ sound_source: 'atmos', atmos_available: true }), {
    value: 'atmos',
    disabled: false,
  });
  assert.deepEqual(soundSourceSelection({ sound_source: 'main', atmos_available: true }), {
    value: 'main',
    disabled: false,
  });
});

test('the Source select shows Main sound and is disabled without Atmos, with no sound and on g2g', () => {
  const fixedOnTheMainSound = { value: 'main', disabled: true };
  assert.deepEqual(soundSourceSelection({ sound_source: 'main', atmos_available: false }), fixedOnTheMainSound);
  assert.deepEqual(soundSourceSelection({ sound_source: null, atmos_available: false }), fixedOnTheMainSound);
  assert.deepEqual(soundSourceSelection({ position: 1.5 }), fixedOnTheMainSound);
});
