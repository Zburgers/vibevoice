//! Microphone capture for each platform.
use super::*;

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn default_input_device_available() -> bool {
    cpal::default_host().default_input_device().is_some()
}

#[cfg(target_os = "linux")]
pub(super) fn default_input_device_available() -> bool {
    recorder_command().is_some()
}

pub(super) fn start_audio_capture(
    audio_path: PathBuf,
    output_prefix: PathBuf,
) -> Result<RecordingSession, String> {
    start_audio_capture_impl(audio_path, output_prefix)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn start_audio_capture_impl(
    audio_path: PathBuf,
    output_prefix: PathBuf,
) -> Result<RecordingSession, String> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "No default microphone input device found.".to_string())?;
    let supported_config = device
        .default_input_config()
        .map_err(|error| format!("Microphone config unavailable: {error}"))?;
    let sample_format = supported_config.sample_format();
    let config: cpal::StreamConfig = supported_config.into();
    let channels = config.channels as usize;
    let sample_rate = config.sample_rate.0;
    let mic_level = Arc::new(AtomicU32::new(0));
    let stream_failed = Arc::new(AtomicBool::new(false));
    let on_stream_error = || {
        let stream_failed = Arc::clone(&stream_failed);
        move |error: cpal::StreamError| {
            if ends_capture(&error) {
                stream_failed.store(true, Ordering::Release);
            }
            audio_stream_error_impl(error);
        }
    };
    let spectrum = empty_spectrum();
    let writer_spectrum = Arc::clone(&spectrum);
    let (writer_tx, writer_rx) = AudioQueue::new(64);
    let writer_failed = writer_tx.failed_flag();
    let writer_path = audio_path.clone();
    let writer_thread = thread::spawn(move || -> Result<(), String> {
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&writer_path, spec)
            .map_err(|error| format!("Could not create WAV file: {error}"))?;
        let mut analyzer = SpectrumAnalyzer::new(sample_rate, writer_spectrum);
        while let Ok(message) = writer_rx.recv() {
            match message {
                AudioWriterMessage::Samples(samples) => {
                    for &sample in &samples {
                        writer
                            .write_sample(sample)
                            .map_err(|error| format!("Could not write WAV sample: {error}"))?;
                    }
                    analyzer.push(&samples);
                }
                AudioWriterMessage::Stop => break,
            }
        }
        writer
            .finalize()
            .map_err(|error| format!("Could not finalize WAV file: {error}"))?;
        if writer_failed.load(Ordering::Acquire) {
            return Err("Recording could not keep up with storage. Audio was incomplete; please record again.".into());
        }
        Ok(())
    });

    let stream_result = match sample_format {
        SampleFormat::F32 => {
            let stream_tx = writer_tx.clone();
            let stream_level = Arc::clone(&mic_level);
            device.build_input_stream(
                &config,
                move |data: &[f32], _| {
                    write_mono_samples(data, channels, &stream_tx, &stream_level, f32_to_i16)
                },
                on_stream_error(),
                None,
            )
        }
        SampleFormat::I16 => {
            let stream_tx = writer_tx.clone();
            let stream_level = Arc::clone(&mic_level);
            device.build_input_stream(
                &config,
                move |data: &[i16], _| {
                    write_mono_samples(data, channels, &stream_tx, &stream_level, |sample| sample)
                },
                on_stream_error(),
                None,
            )
        }
        SampleFormat::U16 => {
            let stream_tx = writer_tx.clone();
            let stream_level = Arc::clone(&mic_level);
            device.build_input_stream(
                &config,
                move |data: &[u16], _| {
                    write_mono_samples(data, channels, &stream_tx, &stream_level, u16_to_i16)
                },
                on_stream_error(),
                None,
            )
        }
        _ => Err(cpal::BuildStreamError::StreamConfigNotSupported),
    };
    let stream = match stream_result {
        Ok(stream) => stream,
        Err(error) => {
            writer_tx.stop();
            let _ = writer_thread.join();
            let _ = fs::remove_file(&audio_path);
            return Err(format!(
                "Could not open microphone stream ({sample_format:?}): {error}"
            ));
        }
    };

    Ok(RecordingSession {
        audio_path,
        output_prefix,
        started: Instant::now(),
        started_at: Utc::now(),
        stream: Some(stream),
        writer_tx,
        writer_thread: Some(writer_thread),
        stream_failed,
        mic_level,
        spectrum,
        live: None,
        interrupted: false,
    })
}

#[cfg(target_os = "linux")]
pub(super) fn start_audio_capture_impl(
    audio_path: PathBuf,
    output_prefix: PathBuf,
) -> Result<RecordingSession, String> {
    let (command, args) = recorder_command().ok_or_else(|| {
        "No supported Linux audio recorder found. Install pw-record, arecord, or ffmpeg."
            .to_string()
    })?;
    let mut recorder = Command::new(command);
    configure_command(&mut recorder);
    // Isolate the recorder in its own process group (#51) so shutdown can
    // terminate the whole tree (recorder plus any grandchildren) without
    // touching VibeVoice itself. Mirrors the transcription path.
    configure_process_group(&mut recorder);
    recorder
        .args(args)
        .arg(&audio_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = spawn_tied_to_app(recorder)
        .map_err(|error| format!("Audio recorder failed to start: {error}"))?;

    Ok(RecordingSession {
        audio_path,
        output_prefix,
        started: Instant::now(),
        started_at: Utc::now(),
        recorder_process: child,
        mic_level: Arc::new(AtomicU32::new(0)),
        spectrum: empty_spectrum(),
        live: None,
        interrupted: false,
    })
}

/// Starts a process that is told to stop when the app dies for any reason, so
/// a crash cannot leave the microphone recording. Linux sends that signal when
/// the starting *thread* ends, hence one thread that lives as long as the app.
#[cfg(target_os = "linux")]
fn spawn_tied_to_app(mut command: Command) -> std::io::Result<Child> {
    use std::{os::unix::process::CommandExt, sync::mpsc, sync::OnceLock};
    type Job = (Command, mpsc::Sender<std::io::Result<Child>>);
    static STARTER: OnceLock<mpsc::Sender<Job>> = OnceLock::new();

    unsafe {
        command.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGINT) == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
    let starter = STARTER.get_or_init(|| {
        let (jobs, queue) = mpsc::channel::<Job>();
        thread::spawn(move || {
            for (mut command, reply) in queue {
                let _ = reply.send(command.spawn());
            }
        });
        jobs
    });
    let (reply, result) = mpsc::channel();
    let gone = || std::io::Error::other("The recorder starter stopped.");
    starter.send((command, reply)).map_err(|_| gone())?;
    result.recv().map_err(|_| gone())?
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn audio_stream_error_impl(error: cpal::StreamError) {
    eprintln!("VibeVoice audio stream error: {error}");
}

/// WASAPI ends its worker on any error; CoreAudio only when the device is gone.
#[cfg(any(target_os = "windows", target_os = "macos"))]
fn ends_capture(error: &cpal::StreamError) -> bool {
    cfg!(target_os = "windows") || matches!(error, cpal::StreamError::DeviceNotAvailable)
}

/// Whether capture ended without the user asking, for example because the
/// microphone was unplugged. Remembered so the result can say so.
pub(super) fn detect_interruption(session: &mut RecordingSession) -> bool {
    #[cfg(target_os = "linux")]
    let ended = matches!(session.recorder_process.try_wait(), Ok(Some(_)));
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    let ended = session.stream_failed.load(Ordering::Acquire) || session.writer_tx.has_failed();
    session.interrupted |= ended;
    ended
}

/// A recorder that died could not finish its WAV header, which hides every
/// sample already on disk. Replace the file with what is really there; live
/// transcription may still have the old one open.
#[cfg(target_os = "linux")]
pub(super) fn salvage_interrupted_audio(audio_path: &Path) -> Result<(), String> {
    let samples = meter::open_live_wav(audio_path).and_then(|(mut file, sample_rate)| {
        let mut samples = Vec::new();
        read_new_samples(&mut file, &mut samples).ok()?;
        (!samples.is_empty()).then_some((samples, sample_rate))
    });
    let (samples, sample_rate) = samples.ok_or(
        "Recording stopped before any audio was captured. Check the microphone, then try again.",
    )?;
    let repaired = audio_path.with_file_name(format!("{}.wav", new_recording_stem()));
    write_wav(&repaired, &samples, sample_rate)?;
    fs::rename(&repaired, audio_path)
        .map_err(|error| format!("Could not repair the interrupted recording: {error}"))
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn start_recording_stream(session: &RecordingSession) -> Result<(), String> {
    session
        .stream
        .as_ref()
        .ok_or_else(|| "Microphone stream is already stopped.".to_string())?
        .play()
        .map_err(|error| format!("Recording failed to start: {error}"))
}

pub(super) fn stop_audio_capture(session: &mut RecordingSession) -> Result<(), String> {
    stop_audio_capture_impl(session)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn stop_audio_capture_impl(session: &mut RecordingSession) -> Result<(), String> {
    // Drop joins the native callback worker before the writer's Stop sentinel.
    // Pause alone does not establish callback completion; late samples could
    // otherwise arrive behind Stop and be discarded.
    drop(session.stream.take());
    session.writer_tx.stop();
    if let Some(writer_thread) = session.writer_thread.take() {
        writer_thread
            .join()
            .map_err(|_| "Audio writer thread panicked.".to_string())??;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn stop_audio_capture_impl(session: &mut RecordingSession) -> Result<(), String> {
    stop_linux_recorder(&mut session.recorder_process)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn write_mono_samples<T, F>(
    data: &[T],
    channels: usize,
    writer_tx: &AudioQueue,
    mic_level: &Arc<AtomicU32>,
    convert: F,
) where
    T: Copy,
    F: Fn(T) -> i16,
{
    if channels == 0 || writer_tx.has_failed() {
        return;
    }
    let mut output = Vec::with_capacity(data.len() / channels.max(1));
    let mut peak = 0_u32;
    for frame in data.chunks(channels) {
        let sum = frame
            .iter()
            .map(|sample| convert(*sample) as i32)
            .sum::<i32>();
        let mono = (sum / frame.len() as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        peak = peak.max(mono.unsigned_abs() as u32);
        output.push(mono);
    }
    mic_level.store(
        ((peak as f32 / i16::MAX as f32) * 1000.0) as u32,
        Ordering::Relaxed,
    );
    writer_tx.push(output);
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn f32_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn u16_to_i16(sample: u16) -> i16 {
    (sample as i32 - 32768).clamp(i16::MIN as i32, i16::MAX as i32) as i16
}

#[cfg(target_os = "linux")]
pub(super) fn recorder_name() -> Option<String> {
    recorder_command().map(|(name, _)| name.to_string())
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn recorder_name() -> Option<String> {
    Some("cpal".to_string())
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn input_device_name() -> Option<String> {
    cpal::default_host()
        .default_input_device()
        .and_then(|device| device.name().ok())
}

#[cfg(target_os = "linux")]
pub(super) fn input_device_name() -> Option<String> {
    recorder_name().map(|recorder| format!("System default via {recorder}"))
}

#[cfg(target_os = "linux")]
pub(super) fn recorder_command() -> Option<(&'static str, &'static [&'static str])> {
    if command_exists("pw-record") {
        Some((
            "pw-record",
            &["--rate", "16000", "--channels", "1", "--format", "s16"],
        ))
    } else if command_exists("arecord") {
        Some((
            "arecord",
            &["-q", "-c", "1", "-r", "16000", "-f", "S16_LE", "-t", "wav"],
        ))
    } else if command_exists("ffmpeg") {
        Some((
            "ffmpeg",
            &[
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "pulse",
                "-i",
                "default",
                "-ac",
                "1",
                "-ar",
                "16000",
            ],
        ))
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
pub(super) fn stop_linux_recorder(child: &mut Child) -> Result<(), String> {
    // Graceful stop first so the recorder can finalize the WAV header, then
    // force-kill the whole process group so an unresponsive (SIGINT-ignoring)
    // recorder — and any grandchildren — can never survive shutdown (#51).
    // The child is always reaped (`wait`) on every path, leaving no zombie.
    let pid = child.id() as i32;
    unsafe {
        let _ = libc::kill(pid, libc::SIGINT);
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if child
            .try_wait()
            .map_err(|error| error.to_string())?
            .is_some()
        {
            // The leader exited gracefully, but forked grandchildren may still
            // be alive in the recorder's private process group (see
            // `start_audio_capture_impl`). Sweep the group best-effort so no
            // recorder descendant survives shutdown; ESRCH (group already
            // gone) is the expected common case and is ignored.
            unsafe {
                let _ = libc::kill(-pid, libc::SIGKILL);
            }
            return Ok(());
        }
        thread::sleep(Duration::from_millis(2));
    }
    if let Some(cleanup_error) = terminate_process_tree(child) {
        return Err(format!("Failed to stop recorder. {cleanup_error}"));
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn session(script: &str, audio_path: PathBuf) -> RecordingSession {
        let mut command = Command::new("sh");
        configure_process_group(&mut command);
        RecordingSession {
            output_prefix: audio_path.with_extension(""),
            audio_path,
            started: Instant::now(),
            started_at: Utc::now(),
            recorder_process: command.args(["-c", script]).spawn().unwrap(),
            mic_level: Arc::new(AtomicU32::new(0)),
            spectrum: empty_spectrum(),
            live: None,
            interrupted: false,
        }
    }

    #[test]
    fn a_dead_recorder_is_noticed_and_its_unfinished_audio_is_kept() {
        let path = std::env::temp_dir().join(format!("vv-dead-recorder-{}.wav", Uuid::new_v4()));
        write_wav(&path, &[1_000; 16_000], 16_000).unwrap();
        let mut bytes = fs::read(&path).unwrap();
        bytes[40..44].fill(0);
        bytes.push(7);
        fs::write(&path, bytes).unwrap();
        assert_eq!(recording_audio_duration_ms(&path).unwrap(), 0);

        let mut session = session("sleep 0.1; exit 1", path.clone());
        assert!(!detect_interruption(&mut session));
        let deadline = Instant::now() + Duration::from_secs(5);
        while !detect_interruption(&mut session) {
            assert!(Instant::now() < deadline, "dead recorder went unnoticed");
            thread::sleep(Duration::from_millis(10));
        }
        assert!(session.interrupted);
        stop_audio_capture(&mut session).unwrap();
        salvage_interrupted_audio(&path).unwrap();
        assert_eq!(recording_audio_duration_ms(&path).unwrap(), 1_000);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_recorder_that_captured_nothing_points_at_the_microphone() {
        let path = std::env::temp_dir().join(format!("vv-no-audio-{}.wav", Uuid::new_v4()));
        assert!(salvage_interrupted_audio(&path)
            .unwrap_err()
            .contains("Check the microphone"));
    }

    #[test]
    fn the_recorder_outlives_the_thread_that_asked_for_it() {
        let mut child = thread::spawn(|| {
            let mut command = Command::new("sleep");
            command.arg("30");
            spawn_tied_to_app(command).unwrap()
        })
        .join()
        .unwrap();
        thread::sleep(Duration::from_millis(200));
        let ended = child.try_wait().unwrap();
        let _ = child.kill();
        let _ = child.wait();
        assert!(ended.is_none(), "{ended:?}");
    }

    #[test]
    fn a_recorder_that_exits_promptly_is_not_waited_on() {
        // Best of several, so a busy machine cannot fail this.
        let fastest = (0..5)
            .map(|_| {
                let script = "trap 'exit 0' INT; while :; do sleep 0.01; done";
                let mut session = session(script, PathBuf::from("unused.wav"));
                thread::sleep(Duration::from_millis(100));
                let started = Instant::now();
                stop_audio_capture(&mut session).unwrap();
                started.elapsed()
            })
            .min()
            .unwrap();
        assert!(fastest < Duration::from_millis(90), "{fastest:?}");
    }
}
