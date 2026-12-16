pub mod kokoro;
pub mod pipeline;

/// Strips thought blocks, Markdown formatting, and stray `<...>` tags prior to TTS synthesis
/// so spoken output is clean verbatim text without read-aloud artifacts.
pub fn sanitize_text_for_speech(input: &str) -> String {
    let mut s = input.to_string();

    for (open, close) in [
        ("<|channel>thought", "<channel|>"),
        ("<|call>", "<call|>"),
        ("<think>", "</think>"),
        ("<thought>", "</thought>"),
        ("<|thought|>", "<|/thought|>"),
    ] {
        while let Some(start) = s.find(open) {
            if let Some(rel_end) = s[start + open.len()..].find(close) {
                let end = start + open.len() + rel_end + close.len();
                s.replace_range(start..end, " ");
            } else {
                s.truncate(start);
                break;
            }
        }
    }

    while let Some(start) = s.find("```") {
        if let Some(rel_end) = s[start + 3..].find("```") {
            let end = start + 3 + rel_end + 3;
            s.replace_range(start..end, " code snippet ");
        } else {
            s.truncate(start);
            break;
        }
    }

    // Only strip actual XML/HTML/markup tags like `<br/>` or `<custom arg="1">`, NOT math like `x < 5`.
    let mut no_tags = String::with_capacity(s.len());
    let mut idx = 0usize;
    let bytes = s.as_bytes();
    while idx < bytes.len() {
        if bytes[idx] == b'<' {
            let next = bytes.get(idx + 1).copied();
            let looks_like_tag = match next {
                Some(b'/') => bytes.get(idx + 2).map(|c| c.is_ascii_alphabetic()).unwrap_or(false),
                Some(c) if c.is_ascii_alphabetic() || c == b'|' || c == b'!' => true,
                _ => false,
            };
            if looks_like_tag {
                if let Some(rel_end) = s[idx + 1..].find('>') {
                    idx += 1 + rel_end + 1;
                    no_tags.push(' ');
                    continue;
                }
            }
        }
        if let Some(ch) = s[idx..].chars().next() {
            no_tags.push(ch);
            idx += ch.len_utf8();
        } else {
            break;
        }
    }

    let mut clean = String::with_capacity(no_tags.len());
    for ch in no_tags.chars() {
        match ch {
            '`' | '*' | '#' | '~' => {}
            '_' => clean.push(' '),
            _ => clean.push(ch),
        }
    }

    clean.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has_unclosed_block(s: &str) -> bool {
    if s.matches("```").count() % 2 == 1 {
        return true;
    }
    for (open, close) in [
        ("<|channel>thought", "<channel|>"),
        ("<|call>", "<call|>"),
        ("<think>", "</think>"),
        ("<thought>", "</thought>"),
        ("<|thought|>", "<|/thought|>"),
    ] {
        if let Some(pos) = s.rfind(open) {
            if s[pos + open.len()..].rfind(close).is_none() {
                return true;
            }
        }
    }
    false
}

/// Adaptive speech chunker:
/// - Emits RAW text sentences (without stripping `_` first!) so `PrivacyGuard::prepare_for_tts` can
///   detect underscore-delimited secrets BEFORE `sanitize_text_for_speech` runs.
/// - Waits cleanly for complete code blocks / thought tags so code interiors aren't spoken verbatim.
/// - Sends the FIRST sentence immediately once complete (>= 24 chars, or >= 140 chars if unpunctuated)
/// - Batches subsequent text into larger 180..340 char multi-sentence chunks for Gemini TTS rate-limit hygiene.
pub struct SpeechChunker {
    buffer: String,
    first_sent: bool,
}

impl SpeechChunker {
    pub fn new() -> Self {
        Self {
            buffer: String::new(),
            first_sent: false,
        }
    }

    pub fn push(&mut self, delta: &str) -> Vec<String> {
        self.buffer.push_str(delta);
        let mut ready = Vec::new();
        loop {
            let Some(split_at) = self.find_split_point() else {
                break;
            };
            let head: String = self.buffer.drain(..split_at).collect();
            let raw_trimmed = head.trim();
            if !raw_trimmed.is_empty() && !sanitize_text_for_speech(raw_trimmed).is_empty() {
                self.first_sent = true;
                ready.push(raw_trimmed.to_string());
            }
        }
        ready
    }

    pub fn finish(&mut self) -> Option<String> {
        let rem = std::mem::take(&mut self.buffer);
        let raw_trimmed = rem.trim();
        if raw_trimmed.is_empty() || sanitize_text_for_speech(raw_trimmed).is_empty() {
            None
        } else {
            self.first_sent = true;
            Some(raw_trimmed.to_string())
        }
    }

    fn find_split_point(&self) -> Option<usize> {
        let len = self.buffer.len();
        if has_unclosed_block(&self.buffer) && len < 8192 {
            return None;
        }
        if !self.first_sent {
            if let Some(pos) = find_sentence_end_after(&self.buffer, 24) {
                return Some(pos);
            }
            if len >= 140 {
                return find_word_boundary_near(&self.buffer, 140);
            }
            return None;
        }

        if len >= 180 {
            if let Some(pos) = find_sentence_end_after(&self.buffer, 160) {
                return Some(pos);
            }
        }
        if len >= 340 {
            return find_word_boundary_near(&self.buffer, 340);
        }
        None
    }
}

fn ends_with_abbreviation(prefix: &str) -> bool {
    let trimmed = prefix.trim_end_matches('.');
    let word = trimmed
        .rsplit(|c: char| c.is_whitespace() || matches!(c, '(' | '"' | '\''))
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        word.as_str(),
        "dr" | "mr" | "mrs" | "ms" | "prof" | "sr" | "jr" | "st" | "vs" | "etc" | "eg" | "ie"
            | "e.g" | "i.e" | "u.s" | "u.k" | "j.a.r.v.i.s" | "approx" | "fig" | "no"
    )
}

fn find_sentence_end_after(s: &str, min_bytes: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    for (idx, ch) in s.char_indices() {
        let end = idx + ch.len_utf8();
        if end < min_bytes {
            continue;
        }
        let is_boundary = match ch {
            '.' => {
                // Skip ellipses ("..."), decimals ("72.5"), and multi-dot acronyms/abbreviations.
                let next_byte = bytes.get(end).copied();
                let prev_byte = if idx > 0 { bytes.get(idx - 1).copied() } else { None };
                let prev_is_digit = prev_byte.map(|b| b.is_ascii_digit()).unwrap_or(false);
                let next_is_digit = next_byte.map(|b| b.is_ascii_digit()).unwrap_or(false);
                let is_ellipsis = prev_byte == Some(b'.') || next_byte == Some(b'.');
                if is_ellipsis || (prev_is_digit && next_is_digit) {
                    false
                } else if ends_with_abbreviation(&s[..end]) {
                    false
                } else {
                    // Require following whitespace/quote/paren inside stream so "72." + "5" won't split prematurely.
                    matches!(next_byte, Some(b) if b.is_ascii_whitespace() || b == b'"' || b == b')')
                }
            }
            '!' | '?' => matches!(
                bytes.get(end).copied(),
                Some(b) if b.is_ascii_whitespace() || b == b'"' || b == b')'
            ),
            '\n' => true,
            _ => false,
        };
        if is_boundary {
            return Some(end);
        }
    }
    None
}

fn find_word_boundary_near(s: &str, max_bytes: usize) -> Option<usize> {
    let mut best = None;
    for (idx, ch) in s.char_indices() {
        if idx > max_bytes {
            break;
        }
        if ch.is_whitespace() && idx > 16 {
            best = Some(idx + ch.len_utf8());
        }
    }
    best.or_else(|| s.char_indices().find(|(i, _)| *i >= max_bytes).map(|(i, _)| i))
}
