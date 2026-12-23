//! Pure text processing between recognition and insertion.
use super::*;

pub(super) fn prepare_transcript(
    raw: &str,
    settings: &Settings,
    dictionary: &[DictionaryRule],
) -> String {
    let mode = settings.output_mode;
    let clean = clean_transcript(raw);
    let mut text = match mode {
        OutputMode::Verbatim => spoken_lines(raw).join("\n"),
        OutputMode::Clean => clean.clone(),
        OutputMode::Polished => polish_transcript(&clean),
        OutputMode::Prompt => prompt_transcript(&clean),
        OutputMode::Terminal => terminal_command(&clean),
    };
    // The added period waits for the dictionary, which may turn the last word
    // into a path, a name or a multi-line snippet.
    let adds_period = matches!(mode, OutputMode::Polished | OutputMode::Prompt)
        && text.ends_with('.')
        && !clean.ends_with('.');
    if adds_period {
        text.pop();
    }
    let line_count = text.lines().count();
    let mut text = if settings.dictionary_cleanup {
        // Commands are case-sensitive: "docker compose" must not become
        // "Docker Compose" in a shell, so rules that only change letter case
        // are skipped there.
        let rules = dictionary.iter().filter(|rule| {
            mode != OutputMode::Terminal
                || rule.spoken.to_lowercase() != rule.replacement.to_lowercase()
        });
        apply_dictionary(&text, rules)
    } else {
        text
    };
    if adds_period && text.lines().count() == line_count {
        text = finish_sentence(text);
    }
    if mode == OutputMode::Terminal {
        single_line(&text)
    } else {
        text
    }
}

/// Terminal output is only ever copied. Pasting could run a misheard command.
pub(super) fn may_auto_paste(mode: OutputMode) -> bool {
    mode != OutputMode::Terminal
}

fn single_line(text: &str) -> String {
    text.split(|c: char| (c.is_control() && c != '\t') || matches!(c, '\u{2028}' | '\u{2029}'))
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whisper's segments without timestamp rows, non-speech markers or blanks.
fn spoken_lines(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|line| !(line.starts_with('[') && line.contains("-->")))
        .map(strip_markers)
        .filter(|line| !line.is_empty())
        .collect()
}

pub(super) fn clean_transcript(raw: &str) -> String {
    spoken_lines(raw)
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// ---- Non-speech markers ----

const SOUNDS: &str = "applause beep beeping blank breathing chuckles chuckling clicking coughing \
    coughs foreign inaudible laughing laughs laughter music noise sighs silence throat typing";
const SOUND_QUALIFIERS: &str = "audio background clearing clears dramatic gentle in keyboard \
    language light loud mouse playing plays soft speaking upbeat";
/// Sounds that also name things people talk about.
const DICTATED_NAMES: &str = "beep blank music noise silence typing";
/// Words that make what follows a thing being described. Words people pause
/// after, such as "and" or "to", are not enough.
const DETERMINERS: &str = "a an each every the this";

fn listed(list: &str, word: &str) -> bool {
    list.split(' ')
        .any(|entry| entry.eq_ignore_ascii_case(word))
}

fn is_described(before: &str) -> bool {
    before
        .split_whitespace()
        .last()
        .is_some_and(|word| listed(DETERMINERS, word))
}

fn is_marker(content: &str) -> bool {
    let words = || {
        content
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
    };
    words().any(|word| listed(SOUNDS, word))
        && words().all(|word| listed(SOUNDS, word) || listed(SOUND_QUALIFIERS, word))
}

/// Removes `[BLANK_AUDIO]`, `(music)`, `*coughs*` and similar annotations.
///
/// People do dictate these words, so one is kept when it is glued to other
/// text (`play(music)`), when it is an object in the sentence ("the
/// [BLANK_AUDIO] marker"), or when it is a plain name such as "(music)" in
/// the middle of a sentence.
fn strip_markers(line: &str) -> String {
    let mut text = line
        .split(' ')
        .filter(|token| token.is_empty() || !token.chars().all(|c| matches!(c, '♪' | '♫' | '♬')))
        .collect::<Vec<_>>()
        .join(" ");
    while let Some(stripped) = strip_one_marker(&text) {
        text = stripped;
    }
    text.trim().to_string()
}

fn strip_one_marker(text: &str) -> Option<String> {
    for (start, open) in text.char_indices() {
        let close = match open {
            '[' => ']',
            '(' => ')',
            '*' => '*',
            _ => continue,
        };
        let (before, rest) = (&text[..start], &text[start + 1..]);
        let Some(length) = rest.find(close) else {
            continue;
        };
        let (content, after) = (&rest[..length], &rest[length + 1..]);
        let isolated = before.is_empty() || before.ends_with(char::is_whitespace);
        let after_words = after.trim_start_matches(['.', ',', '!', '?', ';', ':']);
        if !isolated
            || !is_marker(content)
            || !(after_words.is_empty() || after_words.starts_with(char::is_whitespace))
        {
            continue;
        }
        let before = before.trim_end();
        let at_sentence_start = before.is_empty() || ends_sentence(before);
        let is_name = open != '[' && listed(DICTATED_NAMES, content.trim());
        let is_noise = at_sentence_start || !is_described(before) && (!is_name || after.is_empty());
        if !is_noise {
            continue;
        }
        let after = if before.is_empty() || before.ends_with([',', '.', '!', '?', ';', ':']) {
            after_words
        } else {
            after
        };
        return Some(format!("{before}{after}").trim().to_string());
    }
    None
}

// ---- Polished ----

const FILLERS: &str = "um umm uh uhh uhm erm";

/// Words that are safe to collapse when doubled. Doubles that occur in correct
/// English ("that that", "had had", "is is", "in in", "very very") and content
/// words are left out on purpose.
const STUTTERS: &str = "a an and are at because but could from he I I'll I'm I've if it's just \
    let's my need of or our she should the their they they're to we we'll we're we've when with \
    would your";

pub(super) fn polish_transcript(text: &str) -> String {
    let text = capitalize_first_word(&remove_disfluencies(text, true));
    finish_sentence(text)
}

fn is_plain_word(word: &str) -> bool {
    !word.is_empty()
        && word.chars().all(char::is_alphabetic)
        && !word.chars().skip(1).any(char::is_uppercase)
}

fn capitalize(word: &str) -> String {
    let mut characters = word.chars();
    characters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(characters).collect()
    })
}

fn capitalize_first_word(text: &str) -> String {
    match text.split(' ').next() {
        Some(first) if is_plain_word(first) => capitalize(text),
        _ => text.to_string(),
    }
}

fn finish_sentence(mut text: String) -> String {
    if text.split_whitespace().last().is_some_and(is_plain_word) {
        text.push('.');
    }
    text
}

/// Splits a token into leading punctuation, core and trailing punctuation.
fn split_token(token: &str) -> (&str, &str, &str) {
    let rest = token.trim_start_matches(|c: char| !c.is_alphanumeric());
    let lead = &token[..token.len() - rest.len()];
    let core = rest.trim_end_matches(|c: char| !c.is_alphanumeric());
    (lead, core, &rest[core.len()..])
}

fn ends_sentence(text: &str) -> bool {
    text.trim_end_matches(['"', '\'', ')', ']', '”', '’'])
        .ends_with(['.', '!', '?', '…'])
}

/// Drops fillers and, in prose, doubled words. Quoted text is kept as spoken.
fn remove_disfluencies(text: &str, prose: bool) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut capitalize_next = false;
    let mut ended_with_filler = false;
    let mut quoted = false;
    for token in text.split_whitespace() {
        let was_quoted = quoted;
        quoted ^= token.matches(['"', '“', '”']).count() % 2 == 1;
        if was_quoted {
            out.push(token.to_string());
            ended_with_filler = false;
            continue;
        }
        let (lead, core, trail) = split_token(token);
        let at_start = out.last().is_none_or(|previous| ends_sentence(previous));

        let pause = trail.is_empty() || matches!(trail, "," | "." | "?" | "!" | "..." | "…" | "-");
        // "UM" is an acronym.
        let is_filler = listed(FILLERS, core) && !core.chars().all(char::is_uppercase);
        if lead.is_empty() && pause && is_filler {
            capitalize_next |= at_start && core.starts_with(char::is_uppercase);
            if let Some(previous) = out.last_mut() {
                match trail {
                    "." | "?" | "!" if !at_start => {
                        previous.truncate(previous.trim_end_matches(',').len());
                        previous.push_str(trail);
                    }
                    // Commas on both sides only set off the filler.
                    "," if previous.ends_with(',') => {
                        previous.pop();
                    }
                    _ => {}
                }
            }
            ended_with_filler = true;
            continue;
        }
        ended_with_filler = false;

        if let Some(previous) = out.last().cloned() {
            let (previous_lead, previous_core, previous_trail) = split_token(&previous);
            let same_word = previous_core == core
                || previous_core == capitalize(core)
                    && (out.len() == 1 || ends_sentence(&out[out.len() - 2]));
            if prose
                && lead.is_empty()
                && core != "i"
                && same_word
                && matches!(previous_trail, "" | "," | "-" | "..." | "…")
                && listed(STUTTERS, &core.replace('’', "'"))
            {
                out.pop();
                out.push(format!("{previous_lead}{previous_core}{trail}"));
                continue;
            }
        }

        if capitalize_next && lead.is_empty() && is_plain_word(core) {
            out.push(format!("{}{trail}", capitalize(core)));
        } else {
            out.push(token.to_string());
        }
        capitalize_next = false;
    }
    let mut result = out.join(" ");
    if ended_with_filler && result.ends_with(',') {
        result.pop();
    }
    result
}

// ---- Prompt: spoken layout ----

#[derive(Clone, Copy, PartialEq)]
enum Layout {
    NewLine,
    NewParagraph,
    Bullet,
    NumberedList,
    NextItem,
    CodeBlock,
    EndCodeBlock,
}

const LAYOUT_PHRASES: &[(&str, Layout)] = &[
    ("end code block", Layout::EndCodeBlock),
    ("next bullet point", Layout::Bullet),
    ("next bullet", Layout::Bullet),
    ("bullet point", Layout::Bullet),
    ("numbered list", Layout::NumberedList),
    ("next item", Layout::NextItem),
    ("new line", Layout::NewLine),
    ("newline", Layout::NewLine),
    ("new paragraph", Layout::NewParagraph),
    ("code block", Layout::CodeBlock),
];

struct SpokenLayout {
    layout: Layout,
    start: usize,
    end: usize,
    /// Starts a clause: first word, or follows punctuation.
    opens: bool,
    /// Ends a clause: followed by punctuation or nothing.
    closes: bool,
}

fn find_layout(tokens: &[&str]) -> Vec<SpokenLayout> {
    let mut found = Vec::new();
    let mut start = 0;
    while start < tokens.len() {
        let phrase = LAYOUT_PHRASES.iter().find_map(|(words, layout)| {
            let end = start + words.split(' ').count();
            let spoken = tokens.get(start..end)?.join(" ");
            let punctuation = spoken.get(words.len()..)?;
            (spoken[..words.len()].eq_ignore_ascii_case(words)
                && punctuation.chars().all(|c| ",.:;!?…".contains(c)))
            .then_some((*layout, end, !punctuation.is_empty()))
        });
        let Some((layout, end, punctuated)) = phrase else {
            start += 1;
            continue;
        };
        found.push(SpokenLayout {
            layout,
            start,
            end,
            opens: start == 0 || tokens[start - 1].ends_with(|c| ",.:;!?…-—–".contains(c)),
            closes: punctuated || end == tokens.len(),
        });
        start = end;
    }
    found
}

/// Polished text plus explicitly spoken layout.
///
/// A phrase is a command only when it stands alone as its own clause: it
/// starts the text or follows punctuation, and punctuation or the end of the
/// text follows it. Whisper writes the speaker's pauses as punctuation, so
/// "Fix it. New line. Then test" is a command and "add a new line item" is
/// not. People run straight on after list and code phrases, so those need only
/// start a clause when something else confirms the intent:
///
/// - "bullet point"/"next bullet": another one, or a list that is already open;
/// - "numbered list": a later "next item";
/// - "next item": always needs an open list;
/// - "code block": a later "end code block", which itself may come anywhere in
///   a clause except after "the", "an" and the like.
///
/// A code block left open is closed at the end. Anything else stays as the
/// words that were spoken, as does a transcript with nothing but commands.
fn prompt_transcript(text: &str) -> String {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut phrases = find_layout(&tokens);
    phrases.retain(|phrase| match phrase.layout {
        Layout::EndCodeBlock => !is_described(&tokens[..phrase.start].join(" ")),
        _ => phrase.opens,
    });
    let count = |layout| phrases.iter().filter(|p| p.layout == layout).count();
    let several_bullets = count(Layout::Bullet) > 1;

    let mut page = Page::default();
    let mut text_start = 0;
    for (index, phrase) in phrases.iter().enumerate() {
        let later = |layout| phrases[index + 1..].iter().any(|p| p.layout == layout);
        let is_command = match phrase.layout {
            Layout::EndCodeBlock => page.in_code,
            Layout::NewLine | Layout::NewParagraph => phrase.closes,
            _ if page.in_code => false,
            Layout::Bullet => phrase.closes || several_bullets || page.list.is_some(),
            Layout::NumberedList => phrase.closes || later(Layout::NextItem),
            Layout::NextItem => page.list.is_some(),
            Layout::CodeBlock => {
                phrase.closes && phrase.end < tokens.len() || later(Layout::EndCodeBlock)
            }
        };
        if is_command {
            let spoken = tokens[text_start..phrase.start].join(" ");
            page.write(spoken.trim_end_matches([',', '-', '—', '–', ' ']));
            page.apply(phrase.layout);
            text_start = phrase.end;
        }
    }
    page.write(&tokens[text_start..].join(" "));
    if page.has_text {
        page.finish()
    } else {
        polish_transcript(text)
    }
}

const FENCE: &str = "```";

#[derive(Default)]
struct Line {
    marker: String,
    text: String,
}

#[derive(Default)]
struct Page {
    done: Vec<Line>,
    current: Line,
    has_text: bool,
    in_code: bool,
    /// The open list's current number, or 0 for bullets.
    list: Option<usize>,
}

impl Page {
    fn write(&mut self, spoken: &str) {
        let mut text = remove_disfluencies(spoken, !self.in_code);
        if self.in_code {
            text.truncate(without_final_period(&text).len());
        } else if self.current.text.is_empty() {
            text = capitalize_first_word(&text);
        }
        if !text.is_empty() {
            if !self.current.text.is_empty() {
                self.current.text.push(' ');
            }
            self.current.text.push_str(text.trim_end_matches(','));
            self.has_text = true;
        }
    }

    fn end_line(&mut self) {
        self.done.push(std::mem::take(&mut self.current));
    }

    /// Starts a line, reusing the current one while it has no text.
    fn start_line(&mut self, marker: String) {
        if !self.current.text.is_empty() {
            self.end_line();
        }
        self.current.marker = marker;
    }

    fn start_item(&mut self, number: usize) {
        self.list = Some(number);
        self.start_line(match number {
            0 => "- ".to_string(),
            _ => format!("{number}. "),
        });
    }

    fn apply(&mut self, layout: Layout) {
        match layout {
            Layout::NewLine => {
                if self.current.text.is_empty() {
                    self.current.marker.clear();
                }
                self.end_line();
            }
            Layout::NewParagraph => {
                self.start_line(String::new());
                self.end_line();
                self.list = None;
            }
            Layout::Bullet => self.start_item(0),
            Layout::NumberedList => self.start_item(1),
            Layout::NextItem => {
                let number = self.list.unwrap_or(0);
                let is_used = !self.current.text.is_empty();
                self.start_item(number + usize::from(number > 0 && is_used));
            }
            Layout::CodeBlock | Layout::EndCodeBlock => {
                self.start_line(String::new());
                self.current.text = FENCE.to_string();
                self.end_line();
                self.in_code = layout == Layout::CodeBlock;
                self.list = None;
            }
        }
    }

    fn finish(mut self) -> String {
        if self.in_code {
            self.apply(Layout::EndCodeBlock);
        }
        self.end_line();
        while self.done.last().is_some_and(|line| line.text.is_empty()) {
            self.done.pop();
        }
        let ends_in_prose = self
            .done
            .last()
            .is_some_and(|line| line.marker.is_empty() && line.text != FENCE);
        let lines: Vec<_> = self
            .done
            .iter()
            .map(|line| format!("{}{}", line.marker, line.text))
            .collect();
        let text = lines.join("\n").trim_start().to_string();
        if ends_in_prose {
            finish_sentence(text)
        } else {
            text
        }
    }
}

// ---- Terminal ----

/// One command line, without fillers or the capital and period Whisper adds.
///
/// Spoken symbols, left alone inside quotes:
/// - "dash dash word" is `--word`, or `-- word` before a path;
/// - "dash x" is `-x` for a single character, and a "dash" inside a long flag
///   is a hyphen, as in "dash dash dry dash run";
/// - "slash" joins the words around it, but after the command itself or a flag
///   it starts a path: "cd slash etc", "vim src slash main.rs".
fn terminal_command(text: &str) -> String {
    let text = remove_disfluencies(text, false);
    let tokens: Vec<&str> = without_final_period(&text).split_whitespace().collect();
    let mut line = String::new();
    let mut quoted = false;
    let mut joins_next = true;
    let mut at = 0;
    while at < tokens.len() {
        let is_spoken = |index: usize, word: &str| {
            tokens
                .get(index)
                .is_some_and(|token| token.trim_end_matches(',').eq_ignore_ascii_case(word))
        };
        let is_name = |index: usize| {
            !is_spoken(index, "dash")
                && tokens
                    .get(index)
                    .is_some_and(|token| token.starts_with(char::is_alphanumeric))
        };
        let last_word = line.trim_end_matches(',').rsplit(' ').next().unwrap_or("");
        // The symbol, the tokens it used, and whether it joins its neighbors.
        let symbol = if quoted {
            None
        } else if is_spoken(at, "dash") && is_spoken(at + 1, "dash") {
            let is_path = |token: &&str| token.split('=').next().unwrap_or("").contains('/');
            let is_flag = is_name(at + 2) && !tokens.get(at + 2).is_some_and(is_path);
            Some(("--", 2, false, is_flag))
        } else if is_spoken(at, "dash") && is_name(at + 1) {
            let is_short = tokens[at + 1].chars().count() == 1;
            let in_flag = last_word.starts_with("--") && last_word.len() > 2;
            (is_short || in_flag).then_some(("-", 1, !is_short, true))
        } else if is_spoken(at, "slash") && !is_spoken(at + 1, "slash") && last_word != "slash" {
            let starts_path = !line.contains(' ') || last_word.starts_with('-');
            Some(("/", 1, !starts_path, true))
        } else {
            None
        };
        let (word, used, joins_last, joins) = match symbol {
            Some((symbol, used, joins_last, joins)) => {
                line.truncate(line.trim_end_matches(',').len());
                (symbol.to_string(), used, joins_last, joins)
            }
            None if at == 0 => (without_sentence_capital(tokens[0]), 1, false, false),
            None => (tokens[at].to_string(), 1, false, false),
        };
        if !joins_next && !joins_last {
            line.push(' ');
        }
        line.push_str(&word);
        quoted ^=
            word.matches('"').count() % 2 == 1 || word.starts_with('\'') != word.ends_with('\'');
        joins_next = joins;
        at += used;
    }
    line
}

fn without_final_period(text: &str) -> &str {
    match text.strip_suffix('.') {
        Some(rest) if rest.ends_with(|c: char| c.is_alphanumeric() || ")]}\"'`".contains(c)) => {
            rest
        }
        _ => text,
    }
}

fn without_sentence_capital(word: &str) -> String {
    let name_like = word
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | ','));
    let titled = word.chars().skip(1).all(|c| !c.is_uppercase());
    let shouted = word.chars().all(char::is_uppercase);
    if name_like && (titled || shouted) && word.chars().count() > 1 {
        word.to_lowercase()
    } else {
        word.to_string()
    }
}

// ---- Dictionary ----

/// One element of a rule's spoken phrase.
enum Piece {
    Word(String),
    /// Any separator Whisper may put between two words of a phrase.
    Gap,
    Literal(String),
}

struct Phrase<'a> {
    pieces: Vec<Piece>,
    length: usize,
    replacement: &'a str,
}

/// Replaces whole words and phrases in one pass over the source, so inserted
/// text is never matched again. The longest phrase wins; between rules for the
/// same phrase the one added last wins. Matches inside URLs, paths, flags and
/// identifiers are left alone.
pub(super) fn apply_dictionary<'a>(
    text: &str,
    rules: impl IntoIterator<Item = &'a DictionaryRule>,
) -> String {
    let mut phrases: Vec<Phrase> = rules
        .into_iter()
        .filter(|rule| rule.enabled && !rule.spoken.trim().is_empty())
        .map(|rule| Phrase::new(rule.spoken.trim(), &rule.replacement))
        .collect();
    phrases.reverse();
    phrases.sort_by_key(|phrase| std::cmp::Reverse(phrase.length));

    let mut output = String::with_capacity(text.len());
    let mut at = 0;
    while let Some(current) = text[at..].chars().next() {
        let matched = phrases
            .iter()
            .find_map(|phrase| phrase.match_at(text, at).map(|end| (phrase, end)));
        let Some((phrase, end)) = matched else {
            output.push(current);
            at += current.len_utf8();
            continue;
        };
        output.push_str(phrase.replacement);
        at = end;
        // A multi-line replacement is a snippet, not the end of a sentence.
        if phrase.replacement.contains('\n') {
            if let Some(rest) = text[at..].strip_prefix('.') {
                if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                    at += 1;
                }
            }
        }
    }
    output
}

impl<'a> Phrase<'a> {
    fn new(spoken: &str, replacement: &'a str) -> Self {
        let mut pieces = Vec::new();
        let mut rest = spoken;
        while !rest.is_empty() {
            let word = leading_word(rest);
            if word.is_empty() {
                let end = rest.find(is_word_char).unwrap_or(rest.len());
                let separator = &rest[..end];
                let is_gap = !pieces.is_empty()
                    && end < rest.len()
                    && separator
                        .chars()
                        .all(|c| c.is_whitespace() || c == '-' || c == ',');
                pieces.push(if is_gap {
                    Piece::Gap
                } else {
                    Piece::Literal(separator.to_string())
                });
                rest = &rest[end..];
            } else {
                pieces.push(Piece::Word(fold(word)));
                rest = &rest[word.len()..];
            }
        }
        let length = pieces
            .iter()
            .map(|piece| match piece {
                Piece::Word(text) | Piece::Literal(text) => text.chars().count(),
                Piece::Gap => 1,
            })
            .sum();
        Self {
            pieces,
            length,
            replacement,
        }
    }

    /// The end of a match of this phrase starting at byte `start`.
    fn match_at(&self, text: &str, start: usize) -> Option<usize> {
        let has_words = self
            .pieces
            .iter()
            .any(|piece| matches!(piece, Piece::Word(_)));
        if has_words && text[..start].ends_with(is_word_char) {
            return None;
        }
        let mut at = start;
        for piece in &self.pieces {
            let rest = &text[at..];
            at += match piece {
                Piece::Word(word) => {
                    let found = leading_word(rest);
                    (fold(found) == *word).then_some(found.len())?
                }
                Piece::Gap => gap_length(rest)?,
                Piece::Literal(literal) => literal_length(rest, literal)?,
            };
        }
        let whole = !has_words
            || !text[at..].starts_with(is_word_char)
                && !continues_before(&text[..start])
                && !continues_after(&text[at..]);
        whole.then_some(at)
    }
}

/// Letters, digits, `_` and combining accents.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || matches!(c, '\u{300}'..='\u{36f}')
}

fn leading_word(text: &str) -> &str {
    &text[..text.find(|c| !is_word_char(c)).unwrap_or(text.len())]
}

fn fold(word: &str) -> String {
    word.chars().flat_map(char::to_lowercase).collect()
}

/// Spaces, a comma, a hyphen or an inner period. A period followed by a space
/// ends a sentence and a spaced dash ends a clause, so neither is a gap.
fn gap_length(text: &str) -> Option<usize> {
    let is_space = |c: char| c.is_whitespace() && c != '\n';
    let first = text.chars().next()?;
    let rest = &text[first.len_utf8()..];
    let spaces = |text: &str| text.len() - text.trim_start_matches(is_space).len();
    match first {
        ',' => Some(1 + spaces(rest)),
        '.' | '-' | '\u{2010}' | '\u{2011}' => Some(first.len_utf8()),
        c if is_space(c) => Some(spaces(text)),
        _ => None,
    }
}

fn literal_length(text: &str, literal: &str) -> Option<usize> {
    let mut rest = text.chars();
    for expected in literal.chars() {
        let found = rest.next()?;
        if found != expected && !(expected == '\'' && found == '’') {
            return None;
        }
    }
    Some(text.len() - rest.as_str().len())
}

fn is_code_symbol(c: char) -> bool {
    matches!(
        c,
        '/' | '\\' | '=' | '@' | '+' | '#' | '$' | '~' | '%' | '&'
    )
}

/// Whether the word that starts after `before` belongs to a longer token, such
/// as a URL, path, flag, dotted name, hyphenated name or contraction.
fn continues_before(before: &str) -> bool {
    let token = before.rsplit(char::is_whitespace).next().unwrap_or("");
    let joiner = token.rsplit(is_word_char).next().unwrap_or("");
    let attached = joiner.len() < token.len();
    joiner.contains(is_code_symbol)
        || joiner.starts_with('-')
        || joiner.ends_with('.') && !joiner.ends_with("..")
        || attached && (joiner.contains([':', '(']) || matches!(joiner, "'" | "’"))
}

fn continues_after(after: &str) -> bool {
    let token = after.split(char::is_whitespace).next().unwrap_or("");
    let joiner = token.split(is_word_char).next().unwrap_or("");
    let following = leading_word(&token[joiner.len()..]);
    joiner.contains(is_code_symbol)
        || joiner.starts_with('(')
        || !following.is_empty()
            && (matches!(joiner, "." | "-" | "?")
                || joiner.contains(':')
                || matches!(joiner, "'" | "’") && !following.eq_ignore_ascii_case("s"))
}

#[derive(Deserialize)]
struct DefaultDictionary {
    rules: Vec<DefaultRule>,
}

#[derive(Deserialize)]
struct DefaultRule {
    spoken: String,
    replacement: String,
    enabled: bool,
}

/// Tech terms that are always corrected, without being listed as the user's own.
fn built_in_rules() -> &'static [DictionaryRule] {
    static RULES: OnceLock<Vec<DictionaryRule>> = OnceLock::new();
    RULES.get_or_init(|| parse_built_in_rules().expect("the bundled dictionary is valid"))
}

/// The user's own rules. Older versions copied the built-in ones into the same
/// file; those are left out unless the user switched them off.
pub(super) fn own_rules(mut saved: Vec<DictionaryRule>) -> Vec<DictionaryRule> {
    saved.retain(|rule| {
        !rule.enabled
            || !built_in_rules().iter().any(|built_in| {
                fold(&built_in.spoken) == fold(&rule.spoken)
                    && built_in.replacement == rule.replacement
            })
    });
    saved
}

/// Built-in terms plus the user's rules, which win and can switch a term off.
pub(super) fn with_built_in_rules(own: Vec<DictionaryRule>) -> Vec<DictionaryRule> {
    let mut rules: Vec<_> = built_in_rules()
        .iter()
        .filter(|built_in| {
            !own.iter()
                .any(|rule| fold(&rule.spoken) == fold(&built_in.spoken))
        })
        .cloned()
        .collect();
    rules.extend(own);
    rules
}

fn parse_built_in_rules() -> Result<Vec<DictionaryRule>, String> {
    let defaults: DefaultDictionary =
        serde_json::from_str(include_str!("../../../config/default-dictionary.json"))
            .map_err(|error| format!("Could not read the default dictionary: {error}"))?;
    Ok(defaults
        .rules
        .into_iter()
        .map(|rule| DictionaryRule {
            id: Uuid::new_v4().to_string(),
            spoken: rule.spoken,
            replacement: rule.replacement,
            enabled: rule.enabled,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(spoken: &str, replacement: &str) -> DictionaryRule {
        DictionaryRule {
            id: String::new(),
            spoken: spoken.to_string(),
            replacement: replacement.to_string(),
            enabled: true,
        }
    }

    fn prepare(mode: OutputMode, raw: &str, dictionary: &[DictionaryRule]) -> String {
        let settings = Settings {
            output_mode: mode,
            ..Settings::default()
        };
        prepare_transcript(raw, &settings, dictionary)
    }

    #[track_caller]
    fn check(mode: OutputMode, cases: &[(&str, &str)]) {
        for (raw, expected) in cases {
            assert_eq!(&prepare(mode, raw, &[]), expected, "input: {raw:?}");
        }
    }

    #[track_caller]
    fn check_rule(spoken: &str, replacement: &str, cases: &[(&str, &str)]) {
        let rules = [rule(spoken, replacement)];
        for (text, expected) in cases {
            assert_eq!(&apply_dictionary(text, &rules), expected, "text: {text:?}");
        }
    }

    #[test]
    fn dictionary_matches_whole_words_only() {
        check_rule(
            "react",
            "React",
            &[
                ("a reaction to react.", "a reaction to React."),
                ("preact react_dom (react)", "preact react_dom (React)"),
                ("react's API", "React's API"),
            ],
        );
        check_rule("we", "WE", &[("we're here, we are", "we're here, WE are")]);
        check_rule(
            "cafe",
            "coffee",
            &[("cafe\u{301} cafe", "cafe\u{301} coffee")],
        );
        check_rule("naïve", "simple", &[("NAÏVE naïvely", "simple naïvely")]);
        check_rule("i", "X", &[("İstanbul I", "İstanbul X")]);
        check_rule("c++", "C++", &[("c c++ c++11", "c C++ c++11")]);
        check_rule("", "X", &[("abc", "abc")]);
    }

    #[test]
    fn dictionary_tolerates_whisper_separators_inside_a_phrase() {
        check_rule(
            "next js",
            "Next.js",
            &[
                (
                    "next js, Next, JS next-js next.js",
                    "Next.js, Next.js Next.js Next.js",
                ),
                (
                    "What is next. JS is next - js",
                    "What is next. JS is next - js",
                ),
                ("next\njs", "next\njs"),
            ],
        );
    }

    #[test]
    fn dictionary_leaves_code_alone() {
        let same = "https://github.com/a src/github/x .github/w --github a@github.com \
                    my-github-repo github.rs github::Api x=github github()";
        check_rule("github", "GitHub", &[(same, same)]);
    }

    #[test]
    fn dictionary_is_one_pass_longest_first_and_last_rule_wins() {
        let rules = [
            rule("github", "GitHub"),
            rule("github actions", "GitHub Actions"),
            rule("actions", "steps"),
            rule("a", "b"),
            rule("b", "a"),
            rule("db", "old"),
            rule("DB", "database"),
        ];
        assert_eq!(
            apply_dictionary("github actions, github, a b db", &rules),
            "GitHub Actions, GitHub, b a database"
        );
    }

    #[test]
    fn multi_line_replacements_work_as_snippets() {
        let rules = [rule("my signature", "Thanks,\nSam")];
        assert_eq!(
            prepare(OutputMode::Polished, "my signature", &rules),
            "Thanks,\nSam"
        );
        assert_eq!(
            prepare(OutputMode::Terminal, "echo my signature", &rules),
            "echo Thanks, Sam"
        );
    }

    #[test]
    fn added_period_follows_the_final_word_not_the_spoken_one() {
        let rules = [
            rule("my site", "https://example.com"),
            rule("post gres", "Postgres"),
            rule("and so on", "etc."),
        ];
        for (raw, expected) in [
            ("open my site", "Open https://example.com"),
            ("open my site.", "Open https://example.com."),
            ("use post gres", "Use Postgres."),
            ("and so on", "etc."),
        ] {
            assert_eq!(prepare(OutputMode::Polished, raw, &rules), expected);
        }
    }

    #[test]
    fn built_in_terms_apply_unseen_and_the_user_can_override_them() {
        let own = own_rules(vec![
            rule("github", "GitHub"),
            rule("my sign off", "Thanks"),
            DictionaryRule {
                enabled: false,
                ..rule("typescript", "TypeScript")
            },
            rule("next js", "NextJS"),
        ]);
        let listed: Vec<_> = own.iter().map(|rule| rule.spoken.as_str()).collect();
        assert_eq!(listed, ["my sign off", "typescript", "next js"]);
        assert_eq!(
            apply_dictionary(
                "github typescript next js my sign off",
                &with_built_in_rules(own)
            ),
            "GitHub typescript NextJS Thanks"
        );
    }

    #[test]
    fn default_dictionary_is_valid_and_unambiguous() {
        let rules = parse_built_in_rules().unwrap();
        let spoken: HashSet<_> = rules.iter().map(|rule| fold(&rule.spoken)).collect();
        assert_eq!(spoken.len(), rules.len());
        assert_eq!(
            apply_dictionary("use typescript with next js", &rules),
            "use TypeScript with Next.js"
        );
    }

    #[test]
    fn non_speech_markers_are_removed_unless_dictated() {
        for mode in [
            OutputMode::Verbatim,
            OutputMode::Clean,
            OutputMode::Polished,
            OutputMode::Prompt,
            OutputMode::Terminal,
        ] {
            check(
                mode,
                &[
                    ("[BLANK_AUDIO]", ""),
                    (" [ Silence ]\n(upbeat music)\n ♪♪ ", ""),
                    ("(music) (applause).", ""),
                ],
            );
        }
        check(
            OutputMode::Clean,
            &[
                ("fix it [BLANK_AUDIO] now", "fix it now"),
                ("fix it [BLANK_AUDIO].", "fix it."),
                ("fix it and [BLANK_AUDIO] ship", "fix it and ship"),
                ("Done. (music) Next", "Done. Next"),
                ("Done. *coughs*", "Done."),
                ("open the (music) folder", "open the (music) folder"),
                ("add songs (music) here", "add songs (music) here"),
                ("it (sighs) crashed (clears throat)", "it crashed"),
                ("play(music) rows[silence]", "play(music) rows[silence]"),
                (
                    "strip the [BLANK_AUDIO] marker",
                    "strip the [BLANK_AUDIO] marker",
                ),
                ("see [docs] (optional)", "see [docs] (optional)"),
            ],
        );
    }

    #[test]
    fn polished_removes_fillers_and_repairs_punctuation() {
        check(
            OutputMode::Polished,
            &[
                ("Um, I, uh, think it works", "I think it works."),
                ("I think, um, uh, we should", "I think we should."),
                ("It works. Um, then ship it, uh.", "It works. Then ship it."),
                ("If it fails, uh retry", "If it fails, retry."),
                ("ship it, um", "Ship it."),
                ("um", ""),
                ("Um, useEffect runs", "useEffect runs."),
                (
                    "it says \"um, I I forgot\" um here",
                    "It says \"um, I I forgot\" here.",
                ),
                ("UM and umbrella and um.py", "UM and umbrella and um.py"),
            ],
        );
    }

    #[test]
    fn polished_collapses_stutters_but_not_legitimate_doubles() {
        check(
            OutputMode::Polished,
            &[
                ("I I think the, the parser", "I think the parser."),
                ("The the the test", "The test."),
                ("the um the test", "The test."),
                ("I know that that had had", "I know that that had had."),
                ("a A record", "A A record."),
                ("very very fast, no no", "Very very fast, no no."),
            ],
        );
    }

    #[test]
    fn prompt_applies_isolated_layout_commands() {
        check(
            OutputMode::Prompt,
            &[
                ("Run it. Code block. ls -la.", "Run it.\n```\nls -la\n```"),
                (
                    "Fix the bug. New line. Then run tests",
                    "Fix the bug.\nThen run tests.",
                ),
                (
                    "Fix the bug, um, new paragraph, then test",
                    "Fix the bug\n\nThen test.",
                ),
                (
                    "Tasks: bullet point fix the parser. Next bullet, add tests",
                    "Tasks:\n- Fix the parser.\n- Add tests",
                ),
                (
                    "Numbered list. Next item. Fix it. Next item. Ship it. Next item.",
                    "1. Fix it.\n2. Ship it.",
                ),
                (
                    "Run this. Code block. npm install. New line. npm test. End code block. Then stop",
                    "Run this.\n```\nnpm install\nnpm test\n```\nThen stop.",
                ),
            ],
        );
    }

    #[test]
    fn prompt_leaves_prose_alone() {
        for text in [
            "Add a new line item to the invoice.",
            "The new paragraph is good.",
            "Done. New line items are added.",
            "Each bullet point needs a numbered list.",
            "Bullet point formatting is broken.",
            "Next item on the agenda is lunch.",
            "Put it in a code block.",
            "That needs a fence. Code block.",
            "New line.",
        ] {
            assert_eq!(prepare(OutputMode::Prompt, text, &[]), text);
        }
    }

    #[test]
    fn terminal_produces_one_undecorated_line() {
        check(
            OutputMode::Terminal,
            &[
                ("Git status.", "git status"),
                ("NPM run\nbuild.", "npm run build"),
                ("Git add .", "git add ."),
                ("cd ..", "cd .."),
                ("Um, git, uh, diff", "git diff"),
                ("cp a a", "cp a a"),
                (
                    "git checkout dash dash src/a.ts",
                    "git checkout -- src/a.ts",
                ),
                ("GITHUB_TOKEN=x README.md", "GITHUB_TOKEN=x README.md"),
                ("npm test, dash dash watch", "npm test --watch"),
                (
                    "docker build dash dash no dash cache .",
                    "docker build --no-cache .",
                ),
                ("npm test dash dash dash dash watch", "npm test -- --watch"),
                ("rm dash r src slash gen", "rm -r src/gen"),
                ("ls dash l slash etc slash nginx", "ls -l /etc/nginx"),
                ("cd slash etc", "cd /etc"),
                ("slash clear", "/clear"),
                ("rg 'a dash dash b' src", "rg 'a dash dash b' src"),
                (
                    "git commit -a \"dash dash slash\" dash dash amend",
                    "git commit -a \"dash dash slash\" --amend",
                ),
            ],
        );
        let rules = [
            rule("docker compose", "Docker Compose"),
            rule("cube ctl", "kubectl"),
        ];
        assert_eq!(
            prepare(OutputMode::Terminal, "Docker compose up", &rules),
            "docker compose up"
        );
        assert_eq!(
            prepare(OutputMode::Terminal, "Cube CTL get pods.", &rules),
            "kubectl get pods"
        );
        assert!(!may_auto_paste(OutputMode::Terminal));
        assert!(may_auto_paste(OutputMode::Clean));
    }
}
