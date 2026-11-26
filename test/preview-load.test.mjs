// What previewFile and previewDcp ask the backend for, with the real module and
// the stubbed bridge. `node --test test/`.
import assert from 'node:assert/strict';
import { register } from 'node:module';
import test from 'node:test';

register('./tauri-core-hooks.mjs', import.meta.url);

const bridge = await import('./tauri-core-stub.mjs');
const preview = await import('../src/preview.js');

const PACKAGE = '/films/Film_FTR';
const PICTURE = '/films/Film_FTR/picture.mxf';
const VERSION_FILE_CPL = '/films/Film_VF/CPL_vf.xml';
const ORIGINAL_VERSION = '/films/Film_OV';
const CONTENT_KEYS = { kdm: '/keys/film.kdm.xml', recipient_key: '/keys/recipient.pem', keys: null };

const status = { textContent: '', title: '' };
globalThis.document = { getElementById: (id) => (id === 'status-text' ? status : null) };

function loadsAskedFor(load) {
  bridge.forgetInvocations();
  const loaded = load();
  preview.stopScrubberPolling();
  return { loaded, invocations: bridge.invocations.filter(([command]) => command.startsWith('preview_load')) };
}

test('a package load carries the content keys it is given', async () => {
  const { loaded, invocations } = loadsAskedFor(() => preview.previewDcp(PACKAGE, CONTENT_KEYS));
  assert.deepEqual(invocations, [['preview_load_dcp', { dirPath: PACKAGE, contentKeys: CONTENT_KEYS }]]);
  assert.equal(await loaded, true);
});

test('a package load given no keys sends null', () => {
  const { invocations } = loadsAskedFor(() => preview.previewDcp(PACKAGE));
  assert.deepEqual(invocations, [['preview_load_dcp', { dirPath: PACKAGE, contentKeys: null }]]);
});

test('a file load carries its content keys or null', () => {
  assert.deepEqual(loadsAskedFor(() => preview.previewFile(PICTURE, CONTENT_KEYS)).invocations, [
    ['preview_load', { filePath: PICTURE, contentKeys: CONTENT_KEYS, otherPackages: [], imageSequenceFps: null, playState: 'playing' }],
  ]);
  assert.deepEqual(loadsAskedFor(() => preview.previewFile(PICTURE)).invocations, [
    ['preview_load', { filePath: PICTURE, contentKeys: null, otherPackages: [], imageSequenceFps: null, playState: 'playing' }],
  ]);
});

test('a file load asked to start paused tells the backend so', () => {
  assert.deepEqual(loadsAskedFor(() => preview.previewFile(PICTURE, null, [], { paused: true })).invocations, [
    ['preview_load', { filePath: PICTURE, contentKeys: null, otherPackages: [], imageSequenceFps: null, playState: 'paused' }],
  ]);
});

test('an image sequence load carries the frame rate to play it at', () => {
  const fps = { numerator: 24000, denominator: 1001 };
  assert.deepEqual(loadsAskedFor(() => preview.previewFile(PICTURE, null, [], { imageSequenceFps: fps })).invocations, [
    ['preview_load', { filePath: PICTURE, contentKeys: null, otherPackages: [], imageSequenceFps: fps, playState: 'playing' }],
  ]);
});

test('a version file load carries the packages its original version is in', () => {
  assert.deepEqual(loadsAskedFor(() => preview.previewFile(VERSION_FILE_CPL, null, [ORIGINAL_VERSION])).invocations, [
    ['preview_load', { filePath: VERSION_FILE_CPL, contentKeys: null, otherPackages: [ORIGINAL_VERSION], imageSequenceFps: null, playState: 'playing' }],
  ]);
});

test('a refused load resolves false and says why', async () => {
  bridge.refuseWith('preview_load_dcp', 'KDM/keys do not cover picture KeyId 1234');
  const { loaded } = loadsAskedFor(() => preview.previewDcp(PACKAGE, CONTENT_KEYS));
  assert.equal(await loaded, false);
  assert.equal(status.textContent, 'Preview failed: KDM/keys do not cover picture KeyId 1234');
  bridge.forgetRefusals();
});

test('asking whether a path needs keys invokes its own command', async () => {
  bridge.forgetInvocations();
  bridge.answerWith('preview_needs_content_keys', true);
  assert.equal(await preview.previewNeedsContentKeys(PACKAGE), true);
  assert.deepEqual(bridge.invocations, [['preview_needs_content_keys', { path: PACKAGE }]]);
});
