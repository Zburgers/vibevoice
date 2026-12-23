//! Speech recognition: model choice, whisper-cli process control, metrics.
use super::*;

const PROCESS_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// One time allowance shared by every engine run a recording needs.
#[derive(Clone, Copy)]
pub(super) struct TimeBudget {
    total: Duration,
    deadline: Instant,
}

impl TimeBudget {
    pub(super) fn starting_now(total: Duration) -> Self {
        Self {
            total,
            deadline: Instant::now() + total,
        }
    }

    pub(super) fn from_settings(settings: &Settings) -> Self {
        Self::starting_now(Duration::from_secs(
            settings.transcription_timeout_seconds.clamp(
                MIN_TRANSCRIPTION_TIMEOUT_SECONDS,
                MAX_TRANSCRIPTION_TIMEOUT_SECONDS,
            ),
        ))
    }

    pub(super) fn is_spent(&self) -> bool {
        Instant::now() >= self.deadline
    }

    pub(super) fn timeout_message(&self) -> String {
        format!(
            "Transcription timed out after {} seconds.",
            self.total.as_secs()
        )
    }
}

pub(super) fn transcribe(
    settings: &Settings,
    audio_path: &Path,
    output_prefix: &Path,
    audio_ms: u64,
    budget: TimeBudget,
    cancel: &AtomicBool,
    shutdown: &AtomicBool,
) -> Result<(String, TranscriptionMetrics), String> {
    let started = Instant::now();
    let paths = resolve_engine_paths(settings)?;
    let fast_model = preferred_fast_model(settings, audio_ms);
    let mut fast_model_fallback = false;
    if let Some(fast_model) = fast_model {
        fast_model_fallback = is_known_broken_fast_model(&fast_model);
        if !fast_model_fallback {
            match transcribe_with_model(
                settings,
                &paths.whisper_binary,
                &fast_model,
                "tiny.en",
                &[],
                audio_path,
                output_prefix,
                budget,
                cancel,
                shutdown,
            ) {
                Ok((transcript, metrics)) if !transcript.trim().is_empty() => {
                    return Ok((transcript, metrics));
                }
                _ if cancel.load(Ordering::Acquire) || shutdown.load(Ordering::Acquire) => {
                    return Err("Transcription cancelled.".into());
                }
                result => {
                    // An empty result says something about this audio, not
                    // about the model, so only an error marks it as broken.
                    if result.is_err() {
                        remember_broken_fast_model(&fast_model);
                    }
                    fast_model_fallback = true;
                }
            }
        }
    }
    let (transcript, mut metrics) = transcribe_with_model(
        settings,
        &paths.whisper_binary,
        &paths.model,
        &model_diagnostic_name(&paths.model),
        &[],
        audio_path,
        output_prefix,
        budget,
        cancel,
        shutdown,
    )?;
    metrics.transcription_ms = started.elapsed().as_millis() as u64;
    metrics.fast_model_fallback = fast_model_fallback;
    if fast_model_fallback {
        metrics.cpu_time_ms = None;
        metrics.average_cpu_percent = None;
        metrics.peak_memory_mb = None;
    }
    Ok((transcript, metrics))
}

pub(super) type FastModelFingerprint = (PathBuf, u64, Option<SystemTime>);
pub(super) static BROKEN_FAST_MODELS: OnceLock<Mutex<HashSet<FastModelFingerprint>>> =
    OnceLock::new();

pub(super) fn fast_model_fingerprint(path: &Path) -> Option<FastModelFingerprint> {
    let metadata = fs::metadata(path).ok()?;
    Some((path.to_path_buf(), metadata.len(), metadata.modified().ok()))
}

pub(super) fn is_known_broken_fast_model(path: &Path) -> bool {
    fast_model_fingerprint(path).is_some_and(|fingerprint| {
        BROKEN_FAST_MODELS
            .get_or_init(Default::default)
            .lock()
            .is_ok_and(|broken| broken.contains(&fingerprint))
    })
}

pub(super) fn remember_broken_fast_model(path: &Path) {
    if let Some(fingerprint) = fast_model_fingerprint(path) {
        if let Ok(mut broken) = BROKEN_FAST_MODELS.get_or_init(Default::default).lock() {
            broken.insert(fingerprint);
        }
    }
}

pub(super) fn model_diagnostic_name(path: &Path) -> String {
    if is_standard_base_model(path) {
        "base.en".into()
    } else {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

pub(super) fn preferred_fast_model(settings: &Settings, audio_ms: u64) -> Option<PathBuf> {
    let selected_model_is_standard =
        explicit_path(&settings.model_path).is_none_or(|path| is_standard_base_model(&path));
    if settings.model_strategy != ModelStrategy::Auto
        || !selected_model_is_standard
        || audio_ms > FAST_MODEL_MAX_AUDIO_MS
    {
        return None;
    }
    explicit_path(&settings.fast_model_path).filter(|path| path.is_file())
}

pub(super) fn is_standard_base_model(path: &Path) -> bool {
    // The setup scripts, and "Verify model" when it accepts their copy, use the
    // plain name. Its exact size tells it apart from most other models.
    if path.file_name().is_some_and(|name| name == MODEL_FILE_NAME) {
        return fs::metadata(path).is_ok_and(|file| file.len() == whisper_update::MODEL_SIZE);
    }
    let Some(models_dir) = path.parent() else {
        return false;
    };
    let Some(component_dir) = models_dir.parent() else {
        return false;
    };
    path.file_name().is_some_and(|name| {
        name.to_string_lossy() == format!("ggml-base.en-{}.bin", whisper_update::MODEL_SHA)
    }) && models_dir
        .file_name()
        .is_some_and(|name| name.to_string_lossy() == "models")
        && component_dir
            .file_name()
            .is_some_and(|name| name.to_string_lossy() == "whisper-components")
}

#[allow(clippy::too_many_arguments)]
pub(super) fn transcribe_with_model(
    settings: &Settings,
    whisper_binary: &Path,
    model: &Path,
    model_variant: &str,
    decode_args: &[String],
    audio_path: &Path,
    output_prefix: &Path,
    budget: TimeBudget,
    cancel: &AtomicBool,
    shutdown: &AtomicBool,
) -> Result<(String, TranscriptionMetrics), String> {
    match fs::remove_file(output_prefix.with_extension("txt")) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(format!("Could not clear previous transcript: {error}")),
    }
    let mut command = Command::new(whisper_binary);
    let available = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let threads = performance::thread_count(settings.transcription_threads, available);
    command
        // Request sleeping workers on OpenMP runtimes that support this hint.
        // Keep the model, beam search and fallback behavior unchanged.
        .env("OMP_WAIT_POLICY", "PASSIVE")
        .arg("-t")
        .arg(threads.to_string())
        .arg("-m")
        .arg(model)
        .arg("-f")
        .arg(audio_path)
        // Do not add `-nt`: without timestamps Whisper cuts long audio every
        // 30 s, mid-word, and drops whole passages. `-otxt` never prints them.
        .args(["-otxt", "-np"])
        .args(decode_args)
        .arg("-of")
        .arg(output_prefix)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let started = Instant::now();
    let (status, usage) =
        run_process_with_deadline_measured(&mut command, budget, cancel, shutdown)?;
    if !status.success() {
        return Err(format!("Transcription failed with status {status}"));
    }
    let transcript = fs::read_to_string(output_prefix.with_extension("txt"))
        .map_err(|error| format!("Transcript file missing: {error}"))?;
    let transcription_ms = started.elapsed().as_millis() as u64;
    Ok((
        // Line breaks only mark Whisper's internal segments, often mid-sentence,
        // and the marker is what it writes for silence.
        join_phrases([transcript.replace("[BLANK_AUDIO]", "").as_str()]),
        TranscriptionMetrics {
            audio_ms: 0,
            transcription_ms,
            session_ms: 0,
            preprocessing_ms: 0,
            postprocess_ms: 0,
            insertion_ms: 0,
            stop_to_insert_ms: 0,
            model_variant: model_variant.to_string(),
            fast_model_fallback: false,
            threads,
            cpu_time_ms: usage.cpu_time_ms,
            average_cpu_percent: performance::cpu_percent(
                usage.cpu_time_ms,
                transcription_ms,
                available,
            ),
            peak_memory_mb: usage.peak_memory_mb,
        },
    ))
}

pub(super) fn configure_process_group(command: &mut Command) {
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            if libc::setpgid(0, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
}

#[cfg(all(test, unix))]
pub(super) fn run_process_with_deadline(
    command: &mut Command,
    timeout: Duration,
    cancel: &AtomicBool,
    shutdown: &AtomicBool,
) -> Result<ExitStatus, String> {
    let budget = TimeBudget::starting_now(timeout);
    run_process_with_deadline_measured(command, budget, cancel, shutdown).map(|(status, _)| status)
}

pub(super) fn run_process_with_deadline_measured(
    command: &mut Command,
    budget: TimeBudget,
    cancel: &AtomicBool,
    shutdown: &AtomicBool,
) -> Result<(ExitStatus, ProcessUsage), String> {
    if shutdown.load(Ordering::Acquire) || cancel.load(Ordering::Relaxed) {
        return Err("Transcription cancelled.".to_string());
    }
    if budget.is_spent() {
        return Err(budget.timeout_message());
    }
    configure_process_group(command);
    let mut child = command
        .spawn()
        .map_err(|error| format!("Transcription failed to start: {error}"))?;
    loop {
        if cancel.load(Ordering::Relaxed) || shutdown.load(Ordering::Acquire) {
            let cleanup = terminate_process_tree(&mut child);
            return Err(process_stop_message("Transcription cancelled.", cleanup));
        }
        match child.try_wait() {
            Ok(Some(status)) => return Ok((status, performance::process_usage(&child))),
            Ok(None) if budget.is_spent() => {
                let cleanup = terminate_process_tree(&mut child);
                return Err(process_stop_message(&budget.timeout_message(), cleanup));
            }
            Ok(None) => thread::sleep(PROCESS_POLL_INTERVAL),
            Err(error) => {
                let cleanup = terminate_process_tree(&mut child);
                return Err(process_stop_message(
                    &format!("Transcription status check failed: {error}"),
                    cleanup,
                ));
            }
        }
    }
}

pub(super) fn process_stop_message(message: &str, cleanup: Option<String>) -> String {
    cleanup.map_or_else(|| message.to_string(), |error| format!("{message} {error}"))
}

pub(super) fn terminate_process_tree(child: &mut Child) -> Option<String> {
    let mut errors = Vec::new();

    #[cfg(unix)]
    {
        let process_group = -(child.id() as i32);
        if unsafe { libc::kill(process_group, libc::SIGKILL) } != 0 {
            errors.push(format!(
                "could not stop process group: {}",
                io::Error::last_os_error()
            ));
            if let Err(error) = child.kill() {
                errors.push(format!("could not stop process: {error}"));
            }
        }
    }

    #[cfg(windows)]
    {
        let pid = child.id().to_string();
        let mut taskkill = Command::new("taskkill");
        configure_command(&mut taskkill);
        match taskkill.args(["/PID", &pid, "/T", "/F"]).status() {
            Ok(status) if status.success() => {}
            Ok(status) => errors.push(format!("taskkill exited with status {status}")),
            Err(error) => errors.push(format!("could not stop process tree: {error}")),
        }
        if let Err(error) = child.kill() {
            errors.push(format!("could not stop process: {error}"));
        }
    }

    #[cfg(not(any(unix, windows)))]
    if let Err(error) = child.kill() {
        errors.push(format!("could not stop process: {error}"));
    }

    if let Err(error) = child.wait() {
        errors.push(format!("could not reap process: {error}"));
    }
    (!errors.is_empty()).then(|| errors.join("; "))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A `whisper-cli` stand-in. `$model`, `$prefix` and `$root` are set when
    /// a model's script body runs; every run is appended to `$root/calls`.
    struct MockEngine {
        root: PathBuf,
        settings: Settings,
    }

    impl MockEngine {
        fn new(tiny: &str, base: &str) -> Self {
            let root = std::env::temp_dir().join(format!("vv-asr-{}", Uuid::new_v4()));
            let models = root.join("whisper-components/models");
            fs::create_dir_all(&models).unwrap();
            let base_model = models.join(format!("ggml-base.en-{}.bin", whisper_update::MODEL_SHA));
            let tiny_model = root.join("tiny.en.bin");
            let engine = root.join("whisper-cli");
            fs::write(&base_model, b"base").unwrap();
            fs::write(&tiny_model, b"tiny").unwrap();
            fs::write(root.join("audio.wav"), b"audio").unwrap();
            fs::write(
                &engine,
                format!(
                    r#"#!/bin/sh
root='{}'
while [ $# -gt 0 ]; do
  case "$1" in
    -m) model=$2; shift 2 ;;
    -of) prefix=$2; shift 2 ;;
    -nt) echo "drops passages of long audio" > "$root/calls"; exit 9 ;;
    *) shift ;;
  esac
done
case "$model" in
  *tiny.en.bin) echo tiny >> "$root/calls"; {tiny} ;;
  *) echo base >> "$root/calls"; {base} ;;
esac
"#,
                    root.display()
                ),
            )
            .unwrap();
            fs::set_permissions(&engine, fs::Permissions::from_mode(0o755)).unwrap();
            let settings = Settings {
                whisper_binary_path: engine.display().to_string(),
                model_path: base_model.display().to_string(),
                fast_model_path: tiny_model.display().to_string(),
                model_strategy: ModelStrategy::Auto,
                ..Settings::default()
            };
            Self { root, settings }
        }

        fn transcribe(&self, budget: Duration) -> Result<(String, TranscriptionMetrics), String> {
            transcribe(
                &self.settings,
                &self.root.join("audio.wav"),
                &self.root.join("result"),
                2_000,
                TimeBudget::starting_now(budget),
                &AtomicBool::new(false),
                &AtomicBool::new(false),
            )
        }

        fn calls(&self) -> Vec<String> {
            fs::read_to_string(self.root.join("calls"))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect()
        }
    }

    impl Drop for MockEngine {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn empty_fast_result_falls_back_once_without_disabling_the_fast_model() {
        let engine = MockEngine::new(
            r#"if [ -e "$root/heard" ]; then printf 'tiny text' > "$prefix.txt"; else printf ' [BLANK_AUDIO]\n' > "$prefix.txt"; fi"#,
            r#"printf 'base text' > "$prefix.txt""#,
        );
        let (text, metrics) = engine.transcribe(Duration::from_secs(30)).unwrap();
        assert_eq!(text, "base text");
        assert_eq!(metrics.model_variant, "base.en");
        assert!(metrics.fast_model_fallback);

        fs::write(engine.root.join("heard"), b"").unwrap();
        let (text, metrics) = engine.transcribe(Duration::from_secs(30)).unwrap();
        assert_eq!(text, "tiny text");
        assert_eq!(metrics.model_variant, "tiny.en");
        assert!(!metrics.fast_model_fallback);
        assert_eq!(engine.calls(), ["tiny", "base", "tiny"]);
    }

    #[test]
    fn fast_attempt_and_base_fallback_share_one_time_budget() {
        let engine = MockEngine::new("sleep 1.5; exit 7", "sleep 30");
        let started = Instant::now();
        let error = engine.transcribe(Duration::from_secs(2)).unwrap_err();
        assert!(error.contains("timed out after 2 seconds"), "{error}");
        assert!(
            started.elapsed() < Duration::from_millis(3_400),
            "the fallback received a fresh budget: {:?}",
            started.elapsed()
        );
        assert_eq!(engine.calls(), ["tiny", "base"]);
    }

    #[test]
    fn spent_budget_never_starts_the_fallback() {
        let engine = MockEngine::new("sleep 30", "sleep 30");
        let error = engine.transcribe(Duration::from_millis(500)).unwrap_err();
        assert!(error.contains("timed out"), "{error}");
        assert_eq!(engine.calls(), ["tiny"]);
    }

    #[test]
    fn verified_setup_model_keeps_the_fast_model_enabled() {
        let engine = MockEngine::new("exit 1", "exit 1");
        let setup_model = engine.root.join(MODEL_FILE_NAME);
        let settings = Settings {
            model_path: setup_model.display().to_string(),
            ..engine.settings.clone()
        };
        fs::write(&setup_model, b"some other model").unwrap();
        assert_eq!(preferred_fast_model(&settings, 2_000), None);
        fs::File::create(&setup_model)
            .and_then(|file| file.set_len(whisper_update::MODEL_SIZE))
            .unwrap();
        assert!(preferred_fast_model(&settings, 2_000).is_some());
        assert_eq!(model_diagnostic_name(&setup_model), "base.en");
    }
}
