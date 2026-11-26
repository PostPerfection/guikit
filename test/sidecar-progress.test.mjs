import assert from 'node:assert/strict';
import test from 'node:test';

import { parseSidecarProgress, runWithProgress, sidecarProgressDisplay } from '../src/sidecar-progress.js';

test('a progress line from the shell plugin, newline and all, parses', () => {
  assert.deepEqual(parseSidecarProgress('progress hashes 1048576 20000000000\n'), {
    stage: 'hashes',
    done: 1048576,
    total: 20000000000,
  });
});

test('any other stderr line is left for the results', () => {
  assert.equal(parseSidecarProgress('ERROR hash mismatch for picture.mxf\n'), null);
  assert.equal(parseSidecarProgress('progress audio 1 2\n'), null);
  assert.equal(parseSidecarProgress('the progress hashes 1 2 line\n'), null);
});

test('the hash check shows its stage and whole percent', () => {
  assert.deepEqual(sidecarProgressDisplay({ stage: 'hashes', done: 999, total: 1000 }), {
    percent: 99,
    text: 'Checking hashes 99%',
  });
});

test('the frame scan shows its stage and whole percent', () => {
  assert.deepEqual(sidecarProgressDisplay({ stage: 'frames', done: 24, total: 48 }), {
    percent: 50,
    text: 'Scanning frames 50%',
  });
});

test('the drive copy shows its stage and whole percent', () => {
  assert.deepEqual(sidecarProgressDisplay(parseSidecarProgress('progress copy 1 4\n')), {
    percent: 25,
    text: 'Copying and verifying 25%',
  });
});

test('a stage with nothing to read is complete', () => {
  assert.equal(sidecarProgressDisplay({ stage: 'frames', done: 0, total: 0 }).percent, 100);
});

test('an ffmpeg stage shows its name and whole percent', () => {
  assert.deepEqual(sidecarProgressDisplay(parseSidecarProgress('progress burnin 1500000 6000000\n')), {
    percent: 25,
    text: 'Burning in subtitles 25%',
  });
});

function fakeCommand() {
  const listeners = { stdout: new Map(), stderr: new Map(), command: new Map() };
  const on = (map) => (event, listener) => map.set(event, listener);
  return {
    stdout: { on: on(listeners.stdout) },
    stderr: { on: on(listeners.stderr) },
    on: on(listeners.command),
    spawn: async () => ({}),
    print: (stream, line) => listeners[stream].get('data')(line),
    exit: (code) => listeners.command.get('close')({ code }),
  };
}

test('a run passes progress on and keeps the other output for the result', async () => {
  const command = fakeCommand();
  const shown = [];
  const finished = runWithProgress(command, (display) => shown.push(display.text));
  command.print('stderr', 'progress transcode 1 2\n');
  command.print('stderr', 'ffmpeg warning\n');
  command.print('stdout', 'Transcoded 48 frames\n');
  command.print('stderr', 'progress transcode 2 2\n');
  command.exit(0);

  assert.deepEqual(await finished, { code: 0, stdout: 'Transcoded 48 frames\n', stderr: 'ffmpeg warning\n' });
  assert.deepEqual(shown, ['Transcoding 50%', 'Transcoding 100%']);
});
