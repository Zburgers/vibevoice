//! Transcribes finished phrases while the user is still speaking, so that only
//! the last phrase is left to do when they stop.
use super::*;
use std::io::{Seek, SeekFrom};

const POLL_INTERVAL: Duration = Duration::from_millis(200);
const FRAMES_PER_SECOND: usize = 50;
const QUIETEST_LEVEL_DB: f32 = -80.0;
/// Speech must stand this far above the background before pauses are trusted.
const MIN_SPEECH_RANGE_DB: f32 = 15.0;
/// Silence kept on each side of a cut.
const EDGE_FRAMES: usize = FRAMES_PER_SECOND / 4;
/// Encoder positions per second of audio, and in Whisper's full 30 s window.
const ENCODER_RATE: usize = 50;
const FULL_ENCODER_WINDOW: usize = 1500;
/// Spare window after a phrase. 128 made Whisper repeat whole sentences.
const ENCODER_MARGIN: usize = 400;
/// Without a usable pause for this long, stop looking and leave the rest for the end.
const MAX_PENDING_SECONDS: usize = 120;

#[derive(Clone, Copy)]
pub(super) struct SplitRules {
    pub(super) min_phrase_seconds: usize,
    /// Whisper works in 30 s windows; staying inside one avoids a second pass.
    pub(super) max_phrase_seconds: usize,
    pub(super) min_pause_ms: usize,
}

pub(super) const SPLIT_RULES: SplitRules = SplitRules {
    min_phrase_seconds: 10,
    max_phrase_seconds: 28,
    min_pause_ms: 500,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Cut {
    /// Sample where the finished phrase ends.
    end: usize,
    /// Sample where the next phrase starts; the silence in between is dropped.
    resume: usize,
    silence_below_db: f32,
}

fn frame_levels_db(samples: &[i16], sample_rate: u32) -> Vec<f32> {
    let frame = (sample_rate as usize / FRAMES_PER_SECOND).max(1);
    samples
        .chunks_exact(frame)
        .map(|frame| {
            let power = frame.iter().map(|&s| (s as f32).powi(2)).sum::<f32>() / frame.len() as f32;
            (10.0 * (power / 32768.0_f32.powi(2)).max(1e-12).log10()).max(QUIETEST_LEVEL_DB)
        })
        .collect()
}

/// The last real pause that leaves a phrase of useful length before it.
pub(super) fn find_cut(samples: &[i16], sample_rate: u32, rules: &SplitRules) -> Option<Cut> {
    let min_frames = rules.min_phrase_seconds * FRAMES_PER_SECOND;
    let max_frames = rules.max_phrase_seconds * FRAMES_PER_SECOND;
    let min_pause = rules.min_pause_ms * FRAMES_PER_SECOND / 1000;
    let levels = frame_levels_db(samples, sample_rate);
    if levels.len() < min_frames {
        return None;
    }
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    let background = sorted[sorted.len() / 10];
    let speech = sorted[sorted.len() * 95 / 100];
    let range = speech - background;
    if range < MIN_SPEECH_RANGE_DB {
        return None;
    }
    let silence_below_db = (background + 0.3 * range).max(speech - 35.0);

    let frame = (sample_rate as usize / FRAMES_PER_SECOND).max(1);
    let mut best = None;
    let mut start = 0;
    while start < levels.len() {
        let length = levels[start..]
            .iter()
            .take_while(|&&level| level < silence_below_db)
            .count();
        let end = start + (length / 2).min(EDGE_FRAMES);
        if length >= min_pause && end >= min_frames {
            if best.is_some() && end > max_frames {
                break;
            }
            best = Some(Cut {
                end: end * frame,
                resume: (start + length - (length / 2).min(EDGE_FRAMES)) * frame,
                silence_below_db,
            });
        }
        start += length + 1;
    }
    best
}

/// Errs towards `true`: a missed word costs more than one needless engine run.
fn has_speech(samples: &[i16], sample_rate: u32, silence_below_db: f32) -> bool {
    frame_levels_db(samples, sample_rate)
        .windows(3)
        .any(|frames| frames.iter().all(|&level| level >= silence_below_db))
}

/// Whisper ends every clip with a full stop, even one cut mid-sentence. When
/// the next phrase carries on in lower case, that stop is not real.
pub(super) fn join_phrases<'a>(phrases: impl IntoIterator<Item = &'a str>) -> String {
    let mut joined = String::new();
    for phrase in phrases {
        let phrase = phrase.split_whitespace().collect::<Vec<_>>().join(" ");
        if phrase.is_empty() {
            continue;
        }
        if phrase.starts_with(char::is_lowercase) {
            joined.truncate(joined.trim_end_matches('.').len());
        }
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(&phrase);
    }
    joined
}

/// Greedy decoding, over a window sized to the phrase instead of 30 s.
fn phrase_decode_args(samples: usize, sample_rate: u32) -> Vec<String> {
    let mut args = vec!["-bs".to_string(), "1".to_string()];
    let window = samples * ENCODER_RATE / sample_rate.max(1) as usize + ENCODER_MARGIN;
    let window = window.next_multiple_of(64);
    if window < FULL_ENCODER_WINDOW {
        args.extend(["-ac".to_string(), window.to_string()]);
    }
    args
}

/// Whether some run of at least four words is immediately said again, which is
/// how a shortened window goes wrong.
fn repeats_itself(text: &str) -> bool {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|word| word.chars().filter(|c| c.is_alphanumeric()).collect())
        .map(|word: String| word.to_lowercase())
        .collect();
    (4..=words.len() / 2).any(|length| {
        words
            .windows(2 * length)
            .any(|pair| pair[..length] == pair[length..])
    })
}

pub(super) fn transcribe_samples(
    settings: &Settings,
    directory: &Path,
    samples: &[i16],
    sample_rate: u32,
    budget: TimeBudget,
    cancel: &AtomicBool,
    shutdown: &AtomicBool,
) -> Result<(String, TranscriptionMetrics), String> {
    // The recording name lets startup cleanup reclaim this file after a crash.
    let prefix = directory.join(new_recording_stem());
    let audio = prefix.with_extension("wav");
    let result = write_wav(&audio, samples, sample_rate).and_then(|()| {
        let paths = resolve_engine_paths(settings)?;
        let run = |decode_args: &[String]| {
            transcribe_with_model(
                settings,
                &paths.whisper_binary,
                &paths.model,
                &model_diagnostic_name(&paths.model),
                decode_args,
                &audio,
                &prefix,
                budget,
                cancel,
                shutdown,
            )
        };
        let quick = run(&phrase_decode_args(samples.len(), sample_rate))?;
        if repeats_itself(&quick.0) {
            return run(&[]);
        }
        Ok(quick)
    });
    let _ = fs::remove_file(&audio);
    let _ = fs::remove_file(prefix.with_extension("txt"));
    result
}

pub(super) fn write_wav(path: &Path, samples: &[i16], sample_rate: u32) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let write = || {
        let mut writer = hound::WavWriter::create(path, spec)?;
        for &sample in samples {
            writer.write_sample(sample)?;
        }
        writer.finalize()
    };
    write().map_err(|error: hound::Error| format!("Could not write audio: {error}"))
}

#[derive(Default)]
pub(super) struct FinishedPhrases {
    texts: Vec<String>,
    /// Samples of the recording that `texts` already covers.
    covered: usize,
    silence_below_db: f32,
    metrics: TranscriptionMetrics,
}

/// Owns the background worker. Dropping it kills a running engine, so
/// cancelling, shutting down or discarding a recording needs no extra step.
pub(super) struct LiveTranscriber {
    recording_stopped: Arc<AtomicBool>,
    abandon: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<Result<FinishedPhrases, String>>>,
}

impl LiveTranscriber {
    pub(super) fn start(settings: Settings, audio_path: PathBuf) -> Self {
        let recording_stopped = Arc::new(AtomicBool::new(false));
        let abandon = Arc::new(AtomicBool::new(false));
        let worker = thread::spawn({
            let (stopped, abandon) = (Arc::clone(&recording_stopped), Arc::clone(&abandon));
            move || transcribe_while_recording(&settings, &audio_path, &stopped, &abandon)
        });
        Self {
            recording_stopped,
            abandon,
            worker: Some(worker),
        }
    }

    /// The worker naps between looks at the recording; do not wait that out.
    fn wake(&self) {
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
    }

    /// Wait for the phrase in progress, if any, and hand over what is done.
    fn finish(
        mut self,
        budget: TimeBudget,
        cancel: &AtomicBool,
        shutdown: &AtomicBool,
    ) -> Result<FinishedPhrases, String> {
        self.recording_stopped.store(true, Ordering::Release);
        self.wake();
        while self.worker.as_ref().is_some_and(|w| !w.is_finished()) {
            if cancel.load(Ordering::Acquire) || shutdown.load(Ordering::Acquire) {
                return Err("Transcription cancelled.".into());
            }
            if budget.is_spent() {
                return Err(budget.timeout_message());
            }
            thread::sleep(Duration::from_millis(5));
        }
        match self.worker.take().map(thread::JoinHandle::join) {
            Some(Ok(result)) => result,
            _ => Err("Live transcription stopped unexpectedly.".into()),
        }
    }
}

impl Drop for LiveTranscriber {
    fn drop(&mut self) {
        self.abandon.store(true, Ordering::Release);
        self.wake();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn transcribe_while_recording(
    settings: &Settings,
    audio_path: &Path,
    stopped: &AtomicBool,
    abandon: &AtomicBool,
) -> Result<FinishedPhrases, String> {
    let directory = audio_path.parent().unwrap_or(Path::new("."));
    let mut done = FinishedPhrases::default();
    let mut wav = None;
    let mut pending = Vec::new();
    while !stopped.load(Ordering::Acquire) && !abandon.load(Ordering::Acquire) {
        if wav.is_none() {
            wav = meter::open_live_wav(audio_path);
        }
        let mut cut = None;
        if let Some((file, sample_rate)) = wav.as_mut() {
            read_new_samples(file, &mut pending)?;
            cut = find_cut(&pending, *sample_rate, &SPLIT_RULES).map(|cut| (cut, *sample_rate));
            if cut.is_none() && pending.len() > MAX_PENDING_SECONDS * *sample_rate as usize {
                break;
            }
        }
        let Some((cut, sample_rate)) = cut else {
            thread::park_timeout(POLL_INTERVAL);
            continue;
        };
        let (text, metrics) = transcribe_samples(
            settings,
            directory,
            &pending[..cut.end],
            sample_rate,
            TimeBudget::from_settings(settings),
            abandon,
            abandon,
        )?;
        if text.trim().is_empty() {
            return Err("A spoken phrase produced no text.".into());
        }
        done.texts.push(text);
        done.covered += cut.resume;
        done.silence_below_db = cut.silence_below_db;
        done.metrics = metrics;
        pending.drain(..cut.resume);
    }
    Ok(done)
}

/// Read whole samples only; a half-written one is left for the next call.
pub(super) fn read_new_samples(file: &mut fs::File, samples: &mut Vec<i16>) -> Result<(), String> {
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .and_then(|_| file.seek(SeekFrom::Current(-((bytes.len() % 2) as i64))))
        .map_err(|error| format!("Could not read the recording: {error}"))?;
    samples.extend(
        bytes
            .as_chunks()
            .0
            .iter()
            .map(|pair| i16::from_le_bytes(*pair)),
    );
    Ok(())
}

/// Transcribe a stopped recording, using the phrases finished while it ran.
/// Any trouble with those falls back to the whole file.
#[allow(clippy::too_many_arguments)]
pub(super) fn transcribe_recording(
    settings: &Settings,
    live: Option<LiveTranscriber>,
    audio_path: &Path,
    output_prefix: &Path,
    audio_ms: u64,
    cancel: &AtomicBool,
    shutdown: &AtomicBool,
) -> Result<(String, TranscriptionMetrics), String> {
    let started = Instant::now();
    let budget = TimeBudget::from_settings(settings);
    if let Some(live) = live {
        let joined = live.finish(budget, cancel, shutdown).and_then(|done| {
            if done.covered == 0 {
                return Ok(None);
            }
            finish_tail(settings, done, audio_path, budget, cancel, shutdown).map(Some)
        });
        match joined {
            Ok(Some((text, mut metrics))) => {
                metrics.transcription_ms = started.elapsed().as_millis() as u64;
                return Ok((text, metrics));
            }
            Ok(None) => {}
            Err(error) => {
                eprintln!("Live transcription discarded, using the whole recording: {error}")
            }
        }
    }
    let (text, mut metrics) = transcribe(
        settings,
        audio_path,
        output_prefix,
        audio_ms,
        budget,
        cancel,
        shutdown,
    )?;
    metrics.transcription_ms = started.elapsed().as_millis() as u64;
    Ok((text, metrics))
}

fn finish_tail(
    settings: &Settings,
    done: FinishedPhrases,
    audio_path: &Path,
    budget: TimeBudget,
    cancel: &AtomicBool,
    shutdown: &AtomicBool,
) -> Result<(String, TranscriptionMetrics), String> {
    let invalid = |error: hound::Error| format!("Recorded audio is invalid: {error}");
    let mut reader = hound::WavReader::open(audio_path).map_err(invalid)?;
    let sample_rate = reader.spec().sample_rate;
    if (reader.duration() as usize) < done.covered {
        return Err("The saved recording is shorter than what was transcribed.".into());
    }
    reader
        .seek(done.covered as u32)
        .map_err(|e| invalid(e.into()))?;
    let tail = reader
        .samples()
        .collect::<Result<Vec<i16>, _>>()
        .map_err(invalid)?;
    let finished = done.texts.iter().map(String::as_str);
    if !has_speech(&tail, sample_rate, done.silence_below_db) {
        return Ok((join_phrases(finished), done.metrics));
    }
    let directory = audio_path.parent().unwrap_or(Path::new("."));
    let (text, metrics) = transcribe_samples(
        settings,
        directory,
        &tail,
        sample_rate,
        budget,
        cancel,
        shutdown,
    )?;
    Ok((join_phrases(finished.chain([text.as_str()])), metrics))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 16_000;

    /// `(seconds, is_speech)` spans: a tone with word-like dips over faint noise.
    fn audio(spans: &[(f32, bool)]) -> Vec<i16> {
        let mut noise = 1_u32;
        spans
            .iter()
            .flat_map(|&(seconds, speech)| {
                (0..(seconds * RATE as f32) as usize).map(move |i| (i, speech))
            })
            .map(|(i, speech)| {
                noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let hiss = (noise >> 28) as f32 - 7.5;
                let t = i as f32 / RATE as f32;
                // 150 ms gaps every 600 ms stand in for the gaps between words.
                let voiced = speech && t % 0.6 < 0.45;
                let tone = (t * 220.0 * std::f32::consts::TAU).sin() * 6_000.0;
                (hiss + if voiced { tone } else { 0.0 }) as i16
            })
            .collect()
    }

    fn seconds(samples: usize) -> f32 {
        samples as f32 / RATE as f32
    }

    #[test]
    fn cuts_inside_the_pause_and_never_between_words() {
        let samples = audio(&[(12.0, true), (1.0, false), (3.0, true)]);
        let cut = find_cut(&samples, RATE, &SPLIT_RULES).unwrap();
        assert!((12.0..13.0).contains(&seconds(cut.end)), "{cut:?}");
        assert!((12.0..=13.0).contains(&seconds(cut.resume)), "{cut:?}");
        assert!(cut.resume > cut.end, "a long pause is not transcribed");

        assert_eq!(find_cut(&audio(&[(25.0, true)]), RATE, &SPLIT_RULES), None);
    }

    #[test]
    fn leaves_short_silent_and_noisy_recordings_alone() {
        for spans in [
            &[(8.0, true), (1.0, false)][..],
            &[(4.0, true), (1.0, false), (4.0, true)],
            &[(20.0, false)],
        ] {
            assert_eq!(
                find_cut(&audio(spans), RATE, &SPLIT_RULES),
                None,
                "{spans:?}"
            );
        }
        let mut noisy = audio(&[(12.0, true), (1.0, false), (3.0, true)]);
        let loud = audio(&[(20.0, false)]);
        for (sample, hiss) in noisy.iter_mut().zip(loud) {
            *sample = sample.saturating_add(hiss * 600);
        }
        assert_eq!(find_cut(&noisy, RATE, &SPLIT_RULES), None);
    }

    #[test]
    fn takes_the_last_pause_that_still_fits_one_whisper_window() {
        let phrase = [(11.0, true), (0.8, false)];
        let samples = audio(&[phrase, phrase, phrase].concat());
        let cut = find_cut(&samples, RATE, &SPLIT_RULES).unwrap();
        assert!((22.8..23.6).contains(&seconds(cut.end)), "{cut:?}");

        let samples = audio(&[(35.0, true), (0.8, false), (11.0, true), (0.8, false)]);
        let cut = find_cut(&samples, RATE, &SPLIT_RULES).unwrap();
        assert!((35.0..35.8).contains(&seconds(cut.end)), "{cut:?}");
    }

    #[test]
    fn a_silent_tail_is_skipped_but_a_quiet_word_is_not() {
        let samples = audio(&[(12.0, true), (1.0, false)]);
        let level = find_cut(&samples, RATE, &SPLIT_RULES)
            .unwrap()
            .silence_below_db;
        assert!(!has_speech(&audio(&[(2.0, false)]), RATE, level));
        let quiet: Vec<i16> = audio(&[(0.3, true)]).iter().map(|s| s / 8).collect();
        assert!(has_speech(&quiet, RATE, level));
    }

    #[test]
    fn repeated_sentences_are_spotted_but_normal_speech_is_not() {
        assert!(repeats_itself(
            "Let us begin with that, his commentary. \"Let us begin with that, his commentary\""
        ));
        assert!(!repeats_itself(
            "It was very, very good, and it was very late."
        ));
        assert!(!repeats_itself(""));
    }

    #[test]
    fn the_window_covers_the_phrase_and_never_exceeds_whispers_own() {
        let args = |seconds: usize| phrase_decode_args(seconds * RATE as usize, RATE);
        assert_eq!(args(5), ["-bs", "1", "-ac", "704"]);
        assert_eq!(args(22), ["-bs", "1"]);
    }

    #[test]
    fn phrases_join_with_single_spaces() {
        assert_eq!(
            join_phrases([" Hello there.\n", "", " How are\n you? "]),
            "Hello there. How are you?"
        );
        assert_eq!(
            join_phrases(["They saw the king.", "and left. Then", "Rain fell."]),
            "They saw the king and left. Then Rain fell."
        );
    }

    #[cfg(unix)]
    mod with_mock_engine {
        use super::*;

        /// Answers with the clip length in whole seconds, and logs start and
        /// end of every run so overlapping engines would be visible.
        const ANSWER: &str =
            r#"size=$(wc -c < "$audio"); echo "s$(( (size + 16000) / 32000 ))" > "$prefix.txt""#;

        struct Recording {
            root: PathBuf,
            settings: Settings,
        }

        impl Recording {
            fn new(engine_body: &str) -> Self {
                let root = std::env::temp_dir().join(format!("vv-live-{}", Uuid::new_v4()));
                fs::create_dir_all(&root).unwrap();
                fs::write(root.join("model.bin"), b"model").unwrap();
                let engine = root.join("whisper-cli");
                fs::write(
                    &engine,
                    format!(
                        r#"#!/bin/sh
root='{}'
while [ $# -gt 0 ]; do
  case "$1" in
    -f) audio=$2; shift 2 ;;
    -of) prefix=$2; shift 2 ;;
    *) shift ;;
  esac
done
echo "start $$" >> "$root/calls"
{engine_body}
echo "end $$" >> "$root/calls"
"#,
                        root.display()
                    ),
                )
                .unwrap();
                fs::set_permissions(&engine, fs::Permissions::from_mode(0o755)).unwrap();
                let settings = Settings {
                    whisper_binary_path: engine.display().to_string(),
                    model_path: root.join("model.bin").display().to_string(),
                    ..Settings::default()
                };
                Self { root, settings }
            }

            fn wav(&self) -> PathBuf {
                self.root.join("recording.wav")
            }

            fn start(&self, spans: &[(f32, bool)]) -> LiveTranscriber {
                write_wav(&self.wav(), &audio(spans), RATE).unwrap();
                LiveTranscriber::start(self.settings.clone(), self.wav())
            }

            /// Append like a recorder would, then finalize like a stop does.
            fn append(&self, spans: &[(f32, bool)]) {
                let mut writer = hound::WavWriter::append(self.wav()).unwrap();
                for sample in audio(spans) {
                    writer.write_sample(sample).unwrap();
                }
                writer.finalize().unwrap();
            }

            fn finish(&self, live: LiveTranscriber) -> Result<String, String> {
                transcribe_recording(
                    &self.settings,
                    Some(live),
                    &self.wav(),
                    &self.root.join("recording"),
                    60_000,
                    &AtomicBool::new(false),
                    &AtomicBool::new(false),
                )
                .map(|(text, _)| text)
            }

            fn calls(&self) -> Vec<String> {
                fs::read_to_string(self.root.join("calls"))
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_string)
                    .collect()
            }

            fn wait_for_calls(&self, count: usize) {
                let deadline = Instant::now() + Duration::from_secs(20);
                while self.calls().len() < count {
                    assert!(Instant::now() < deadline, "engine never ran");
                    thread::sleep(Duration::from_millis(10));
                }
            }

            fn leftovers(&self) -> usize {
                fs::read_dir(&self.root)
                    .unwrap()
                    .filter(|entry| {
                        let name = entry.as_ref().unwrap().file_name();
                        name.to_string_lossy().starts_with("recording-")
                    })
                    .count()
            }
        }

        impl Drop for Recording {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.root);
            }
        }

        #[test]
        fn only_the_tail_is_left_at_stop_and_runs_never_overlap() {
            let recording = Recording::new(&format!("sleep 0.2; {ANSWER}"));
            let live = recording.start(&[(12.0, true), (1.0, false)]);
            recording.wait_for_calls(2);
            recording.append(&[(3.0, true)]);
            assert_eq!(recording.finish(live).unwrap(), "s12 s3");
            let calls = recording.calls();
            assert_eq!(calls.len(), 4, "{calls:?}");
            for run in calls.chunks(2) {
                assert_eq!(run[0].replace("start", "end"), run[1]);
            }
            assert_eq!(recording.leftovers(), 0);
        }

        #[test]
        fn a_short_recording_runs_the_engine_once() {
            let recording = Recording::new(ANSWER);
            let live = recording.start(&[(4.0, true), (1.0, false)]);
            thread::sleep(POLL_INTERVAL * 2);
            assert!(recording.calls().is_empty());
            assert_eq!(recording.finish(live).unwrap(), "s5");
            assert_eq!(recording.calls().len(), 2);
        }

        #[test]
        fn a_failed_phrase_falls_back_to_the_whole_recording() {
            let recording = Recording::new(&format!(
                r#"[ "$(wc -l < "$root/calls")" -eq 1 ] && exit 3; {ANSWER}"#
            ));
            let live = recording.start(&[(12.0, true), (1.0, false)]);
            recording.wait_for_calls(1);
            recording.append(&[(3.0, true)]);
            assert_eq!(recording.finish(live).unwrap(), "s16");
            assert_eq!(recording.leftovers(), 0);
        }

        #[test]
        fn a_repeating_phrase_is_redone_with_normal_settings() {
            let recording = Recording::new(
                r#"text="one two three four"
[ "$(wc -l < "$root/calls")" -eq 1 ] && text="$text $text"
echo "$text" > "$prefix.txt""#,
            );
            let live = recording.start(&[(12.0, true), (1.0, false)]);
            recording.wait_for_calls(4);
            assert_eq!(recording.finish(live).unwrap(), "one two three four");
            assert_eq!(recording.calls().len(), 4);
        }

        #[test]
        fn discarding_a_recording_kills_the_running_engine() {
            let recording = Recording::new("sleep 30");
            let live = recording.start(&[(12.0, true), (1.0, false)]);
            recording.wait_for_calls(1);
            let pid: i32 = recording.calls()[0]["start ".len()..].parse().unwrap();
            let started = Instant::now();
            drop(live);
            assert!(started.elapsed() < Duration::from_secs(5));
            assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "engine {pid} survived");
            assert_eq!(recording.leftovers(), 0);
        }

        #[test]
        fn cancelling_after_stop_ends_the_phrase_in_progress() {
            let recording = Recording::new("sleep 30");
            let live = recording.start(&[(12.0, true), (1.0, false)]);
            recording.wait_for_calls(1);
            let error = transcribe_recording(
                &recording.settings,
                Some(live),
                &recording.wav(),
                &recording.root.join("recording"),
                13_000,
                &AtomicBool::new(true),
                &AtomicBool::new(false),
            )
            .unwrap_err();
            assert!(error.contains("cancelled"), "{error}");
            assert_eq!(recording.calls().len(), 1);
        }
    }

    /// Whole-file against live, on a simulated clock: engine runs are real and
    /// timed, waiting for speech is not. See benchmarks/README.md.
    #[test]
    #[ignore = "needs VV_BENCH_MANIFEST, VV_BENCH_OUT and a local Whisper engine"]
    fn long_dictation_benchmark() {
        let manifest = PathBuf::from(std::env::var("VV_BENCH_MANIFEST").unwrap());
        let json: serde_json::Value =
            serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        let mut out = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(std::env::var("VV_BENCH_OUT").unwrap())
            .unwrap();
        let only = std::env::var("VV_BENCH_SECONDS")
            .ok()
            .map(|only| only.parse::<u64>().unwrap());
        let settings = Settings::default();
        let idle = AtomicBool::new(false);
        let run = |samples: &[i16], rate: u32| {
            let started = Instant::now();
            let budget = TimeBudget::from_settings(&settings);
            let directory = std::env::temp_dir();
            let (text, _) =
                transcribe_samples(&settings, &directory, samples, rate, budget, &idle, &idle)
                    .unwrap();
            (text, started.elapsed().as_secs_f64())
        };
        for sample in json["samples"].as_array().unwrap() {
            let length = &sample["duration_bucket_s"];
            if only.is_some_and(|only| length.as_u64() != Some(only)) {
                continue;
            }
            let path = manifest.with_file_name(sample["audio_path"].as_str().unwrap());
            let mut reader = hound::WavReader::open(&path).unwrap();
            let rate = reader.spec().sample_rate;
            let audio: Vec<i16> = reader.samples().map(Result::unwrap).collect();
            let started = Instant::now();
            let prefix = std::env::temp_dir().join(new_recording_stem());
            let budget = TimeBudget::from_settings(&settings);
            let (text, _) =
                transcribe(&settings, &path, &prefix, u64::MAX, budget, &idle, &idle).unwrap();
            let whole = (text, started.elapsed().as_secs_f64());
            let _ = fs::remove_file(prefix.with_extension("txt"));

            let (mut now, mut covered, mut level) = (0.0, 0, None);
            let mut texts = Vec::new();
            let stop = audio.len() as f64 / rate as f64;
            while now < stop {
                let heard = (now * rate as f64) as usize;
                let pending = &audio[covered.min(heard)..heard];
                if let Some(cut) = find_cut(pending, rate, &SPLIT_RULES) {
                    let (text, took) = run(&pending[..cut.end], rate);
                    texts.push(text);
                    covered += cut.resume;
                    level = Some(cut.silence_below_db);
                    now += took;
                } else {
                    now += POLL_INTERVAL.as_secs_f64();
                }
            }
            let live = if let Some(level) = level {
                let tail = &audio[covered..];
                let mut wait = now - stop;
                if has_speech(tail, rate, level) {
                    let (text, took) = run(tail, rate);
                    texts.push(text);
                    wait += took;
                }
                (join_phrases(texts.iter().map(String::as_str)), wait)
            } else {
                whole.clone()
            };
            for (mode, (text, seconds)) in [("whole", whole), ("live", live)] {
                let line = serde_json::json!({
                    "id": sample["id"], "length_s": length, "mode": mode,
                    "stop_to_text_s": seconds, "phrases": texts.len(), "text": text,
                });
                writeln!(out, "{line}").unwrap();
            }
        }
    }
}
