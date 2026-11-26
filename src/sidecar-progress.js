// the lines postkit's ProgressLines prints to a wizard CLI's stderr under --progress
const PROGRESS_LINE = /^progress (hashes|frames|copy|encode|transcode|burnin) (\d+) (\d+)\s*$/;
const WHOLE_PERCENT = 100;

const STAGE_LABELS = {
  hashes: "Checking hashes",
  frames: "Scanning frames",
  copy: "Copying and verifying",
  encode: "Encoding",
  transcode: "Transcoding",
  burnin: "Burning in subtitles",
};

export function parseSidecarProgress(line) {
  const match = PROGRESS_LINE.exec(line);
  if (!match) return null;
  return { stage: match[1], done: Number(match[2]), total: Number(match[3]) };
}

export function sidecarProgressDisplay({ stage, done, total }) {
  const percent = total > 0 ? Math.floor((done * WHOLE_PERCENT) / total) : WHOLE_PERCENT;
  return { percent, text: `${STAGE_LABELS[stage]} ${percent}%` };
}

// command is a tauri shell Command
export function runWithProgress(command, onProgress) {
  return new Promise((resolve, reject) => {
    const stdout = [];
    const stderr = [];
    command.stdout.on("data", (line) => stdout.push(line));
    command.stderr.on("data", (line) => {
      const progress = parseSidecarProgress(line);
      if (progress) onProgress(sidecarProgressDisplay(progress));
      else stderr.push(line);
    });
    command.on("error", (error) => stderr.push(`${error}\n`));
    command.on("close", ({ code }) => resolve({ code, stdout: stdout.join(""), stderr: stderr.join("") }));
    command.spawn().catch(reject);
  });
}
