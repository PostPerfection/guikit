use std::path::Path;

#[tauri::command(async)]
pub fn measure_sound_file(
    sound: String,
    progress: tauri::ipc::Channel<u8>,
) -> Result<postkit::loudness::SoundLevels, String> {
    postkit::loudness::measure_sound_levels(Path::new(&sound), |percent| {
        if let Err(error) = progress.send(percent) {
            eprintln!("[measure] {error}");
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tauri::ipc::InvokeResponseBody;

    #[test]
    fn a_wav_reports_percents_up_to_100_and_its_levels() {
        let directory = tempfile::tempdir().unwrap();
        let sound = directory.path().join("tone.wav");
        let finished = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("sine=frequency=997:sample_rate=48000:duration=4")
            .args(["-c:a", "pcm_s24le"])
            .arg(&sound)
            .output()
            .expect("ffmpeg");
        assert!(
            finished.status.success(),
            "{}",
            String::from_utf8_lossy(&finished.stderr)
        );

        let sent = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::clone(&sent);
        let progress = tauri::ipc::Channel::new(move |body| {
            let InvokeResponseBody::Json(json) = body else {
                panic!("progress is sent as json");
            };
            received.lock().unwrap().push(json.parse::<u8>().unwrap());
            Ok(())
        });
        let levels = measure_sound_file(sound.to_string_lossy().into_owned(), progress).unwrap();
        let percents = sent.lock().unwrap().clone();
        assert!(percents.is_sorted(), "{percents:?}");
        assert_eq!(percents.last(), Some(&100), "{percents:?}");
        assert!(levels.integrated_lufs.is_finite() && levels.leq_m_db.is_finite());
    }
}
