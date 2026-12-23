//! Local transcript history: retention, recovery, export.
use super::*;

/// The saved history as last viewed, valid while the file keeps its stamp.
pub(super) type HistoryCache = Option<(Option<FileStamp>, Vec<HistoryItem>)>;
pub(super) type FileStamp = (SystemTime, u64);

/// Runs an operation that may change the history files.
pub(super) fn with_history_lock<T>(
    history_lock: &Mutex<HistoryCache>,
    operation: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let mut cache = history_lock.lock().map_err(|error| error.to_string())?;
    *cache = None;
    operation()
}

/// What the user may see now. Viewing never writes: expired entries are only
/// hidden here, and a damaged file is left for the next change to recover.
pub(super) fn load_history_for_settings(
    app: &AppHandle,
    settings: &Settings,
    history_lock: &Mutex<HistoryCache>,
) -> Result<Vec<HistoryItem>, String> {
    let path = history_path(app)?;
    let mut cache = history_lock.lock().map_err(|error| error.to_string())?;
    Ok(view_history(&mut cache, &path, settings))
}

fn view_history(cache: &mut HistoryCache, path: &Path, settings: &Settings) -> Vec<HistoryItem> {
    let stamp = fs::metadata(path)
        .and_then(|metadata| Ok((metadata.modified()?, metadata.len())))
        .ok();
    if cache.as_ref().is_none_or(|(cached, _)| *cached != stamp) {
        let saved = [path.to_path_buf(), history_backup_path(path)]
            .iter()
            .find_map(|path| read_history_file(path).ok().flatten());
        *cache = Some((stamp, saved.unwrap_or_default()));
    }
    let history = cache.iter().flat_map(|(_, history)| history.clone());
    apply_history_retention(history.collect(), settings, Utc::now())
}

/// Deletes entries the retention settings no longer allow.
pub(super) fn purge_history(
    app: &AppHandle,
    history_lock: &Mutex<HistoryCache>,
    settings: &Settings,
) -> Result<(), String> {
    let path = history_path(app)?;
    with_history_lock(history_lock, || purge_history_file(&path, settings))
}

fn purge_history_file(path: &Path, settings: &Settings) -> Result<(), String> {
    let history = read_history_with_recovery(path)?;
    let original_len = history.len();
    let history = apply_history_retention(history, settings, Utc::now());
    if history.len() != original_len {
        write_history(path, &history)?;
    }
    Ok(())
}

pub(super) fn append_history(
    app: &AppHandle,
    history_lock: &Mutex<HistoryCache>,
    item: HistoryItem,
) -> Result<(), String> {
    let settings = load_settings(app)?;
    with_history_lock(history_lock, || {
        let path = history_path(app)?;
        let mut history = read_history_with_recovery(&path)?;
        history.insert(0, item);
        let history = apply_history_retention(history, &settings, Utc::now());
        write_history(&path, &history)
    })
}

/// Replaces one entry's final text; the raw transcript is never changed.
pub(super) fn edit_history_item(
    path: &Path,
    id: &str,
    new_text: impl FnOnce(&HistoryItem) -> String,
) -> Result<HistoryItem, String> {
    let mut history = read_history_with_recovery(path)?;
    let item = history
        .iter_mut()
        .find(|item| item.id == id)
        .ok_or("That history entry no longer exists.")?;
    let text = new_text(item);
    if text.trim().is_empty() {
        return Err("The transcript would be empty, so it was not changed.".to_string());
    }
    item.final_transcript = text;
    let updated = item.clone();
    write_history(path, &history)?;
    Ok(updated)
}

pub(super) fn apply_history_retention(
    mut history: Vec<HistoryItem>,
    settings: &Settings,
    now: DateTime<Utc>,
) -> Vec<HistoryItem> {
    history.sort_by_key(|item| std::cmp::Reverse(item.created_at));
    if settings.history_retention_days > 0 {
        let cutoff = now - ChronoDuration::days(settings.history_retention_days as i64);
        history.retain(|item| item.created_at >= cutoff);
    }
    history.truncate(history_limit(settings));
    history
}

pub(super) fn history_limit(settings: &Settings) -> usize {
    settings.max_history_entries.clamp(1, MAX_HISTORY_ENTRIES)
}

pub(super) fn history_as_markdown(history: &[HistoryItem]) -> String {
    let mut output = String::from("# VibeVoice History Export\n\n");
    for item in history {
        output.push_str(&format!("## {}\n\n", item.created_at.to_rfc3339()));
        output.push_str(&format!("- Insert status: `{}`\n", item.insert_status));
        output.push_str(&format!(
            "- Duration: {}\n",
            item.duration_ms
                .map(|duration| format!("{duration} ms"))
                .unwrap_or_else(|| "not recorded".to_string())
        ));
        output.push_str(&format!(
            "- Error: {}\n\n",
            item.error.as_deref().unwrap_or("none")
        ));
        output.push_str("### Final transcript\n\n");
        output.push_str(&item.final_transcript);
        output.push_str("\n\n");
        if !item.raw_transcript.trim().is_empty() && item.raw_transcript != item.final_transcript {
            output.push_str("### Raw transcript\n\n");
            output.push_str(&item.raw_transcript);
            output.push_str("\n\n");
        }
    }
    output
}

pub(super) fn history_backup_path(path: &Path) -> PathBuf {
    path.with_extension("json.bak")
}

pub(super) fn read_history_file(path: &Path) -> Result<Option<Vec<HistoryItem>>, String> {
    match fs::read_to_string(path) {
        Ok(content) => serde_json::from_str(&content)
            .map(Some)
            .map_err(|error| format!("Could not parse {}: {error}", path.display())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Could not read {}: {error}", path.display())),
    }
}

pub(super) fn preserve_corrupt_history(path: &Path) -> Result<PathBuf, String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let preserved = parent.join(format!(
        "history.corrupt-{}-{}.json",
        Utc::now().format("%Y%m%d-%H%M%S%.3f"),
        Uuid::new_v4()
    ));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| -> io::Result<()> {
        let mut source = fs::File::open(path)?;
        let mut destination = options.open(&preserved)?;
        io::copy(&mut source, &mut destination)?;
        destination.sync_all()
    })();
    result
        .map(|_| preserved)
        .map_err(|error| format!("Could not preserve corrupt history: {error}"))
}

/// Returns true only for the exact `history.corrupt-*.json` recovery
/// contract: same directory as `history.json`, regular files whose name
/// starts with `history.corrupt-` and ends with `.json`. Unrelated files
/// (different prefix/suffix, subdirectories, symlinks to elsewhere) never
/// match.
pub(super) fn is_corrupt_history_copy(file_name: &str) -> bool {
    file_name.starts_with("history.corrupt-") && file_name.ends_with(".json")
}

pub(super) fn remove_corrupt_history_copies(path: &Path) -> Result<(), String> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let entries =
        fs::read_dir(parent).map_err(|error| format!("Could not list history dir: {error}"))?;
    for entry in entries {
        let entry = entry.map_err(|error| format!("Could not read history dir: {error}"))?;
        let file_type = entry
            .file_type()
            .map_err(|error| format!("Could not inspect history entry: {error}"))?;
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if is_corrupt_history_copy(&name) {
            fs::remove_file(entry.path()).map_err(|error| {
                format!(
                    "Could not remove corrupt history copy {}: {error}",
                    entry.path().display()
                )
            })?;
        }
    }
    Ok(())
}

pub(super) fn read_history_with_recovery(path: &Path) -> Result<Vec<HistoryItem>, String> {
    match read_history_file(path) {
        Ok(Some(history)) => return Ok(history),
        Ok(None) => {}
        Err(error) => match preserve_corrupt_history(path) {
            Ok(preserved) => eprintln!(
                "{error}. Preserved the unreadable file at {}.",
                preserved.display()
            ),
            Err(preserve_error) => eprintln!("{error}. {preserve_error}"),
        },
    }

    let backup = history_backup_path(path);
    match read_history_file(&backup) {
        Ok(Some(history)) => {
            write_history(path, &history)?;
            return Ok(history);
        }
        Ok(None) => {}
        Err(error) => eprintln!("{error}. Starting with an empty history."),
    }

    let history = Vec::new();
    write_history(path, &history)?;
    Ok(history)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, age_days: i64) -> HistoryItem {
        HistoryItem {
            id: id.to_string(),
            created_at: Utc::now() - ChronoDuration::days(age_days),
            raw_transcript: "um raw".to_string(),
            final_transcript: id.to_string(),
            duration_ms: None,
            insert_status: "copied".to_string(),
            error: None,
            insertion_report: InsertionReport::default(),
        }
    }

    fn with_history(items: &[HistoryItem], test: impl FnOnce(&Path)) {
        let root = std::env::temp_dir().join(format!("vibevoice-history-{}", Uuid::new_v4()));
        let path = root.join("history.json");
        write_history(&path, items).unwrap();
        test(&path);
        fs::remove_dir_all(root).unwrap();
    }

    fn directory_contents(path: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut files: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .map(|path| (path.clone(), fs::read(path).unwrap()))
            .collect();
        files.sort();
        files
    }

    #[test]
    fn viewing_filters_by_retention_and_never_writes() {
        with_history(&[item("new", 0), item("old", 10)], |path| {
            let mut cache = None;
            let all = Settings::default();
            let week = Settings {
                history_retention_days: 7,
                ..Settings::default()
            };
            type Damage = fn(&Path);
            let damages: [Damage; 3] = [
                |_| {},
                |path| fs::write(path, b"{truncated").unwrap(),
                |path| fs::remove_file(path).unwrap(),
            ];
            for damage in damages {
                damage(path);
                let before = directory_contents(path);
                assert_eq!(view_history(&mut cache, path, &week).len(), 1);
                assert_eq!(view_history(&mut cache, path, &all).len(), 2);
                assert_eq!(directory_contents(path), before);
            }

            purge_history_file(path, &week).unwrap();
            for file in [path, &history_backup_path(path)] {
                assert_eq!(read_history_file(file).unwrap().unwrap().len(), 1);
            }
            assert_eq!(view_history(&mut cache, path, &all).len(), 1);
        });
    }

    #[test]
    fn editing_updates_the_file_and_backup_or_changes_nothing() {
        with_history(&[item("a", 0), item("b", 1)], |path| {
            let updated = edit_history_item(path, "a", |_| "edited".into()).unwrap();
            assert_eq!(updated.raw_transcript, "um raw");
            for file in [path, &history_backup_path(path)] {
                let saved = read_history_file(file).unwrap().unwrap();
                assert_eq!(saved.len(), 2);
                assert_eq!(saved[0].final_transcript, "edited");
            }

            let before = directory_contents(path);
            assert!(edit_history_item(path, "gone", |_| "text".into()).is_err());
            assert!(edit_history_item(path, "a", |_| " ".into()).is_err());
            assert_eq!(directory_contents(path), before);
        });
    }
}
