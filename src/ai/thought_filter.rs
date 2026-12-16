use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
enum FilterMode {
    Visible,
    InTag { close_tag: &'static str },
}

/// Stateful streaming thought-tag stripper handling `<|channel>thought...<channel|>`,
/// `<think>...</think>`, and `<|thought|>...<|/thought|>` across arbitrary token boundaries.
pub struct StreamingThoughtFilter {
    mode: FilterMode,
    pending: String,
    visible_out: String,
    thought_out: String,
}

impl StreamingThoughtFilter {
    const OPEN_TAGS: [(&'static str, &'static str); 4] = [
        ("<|channel>thought", "<channel|>"),
        ("<think>", "</think>"),
        ("<|thought|>", "<|/thought|>"),
        ("<|call>", "<call|>"),
    ];

    pub fn new() -> Self {
        Self {
            mode: FilterMode::Visible,
            pending: String::new(),
            visible_out: String::new(),
            thought_out: String::new(),
        }
    }

    pub fn push(&mut self, chunk: &str) -> String {
        if chunk.is_empty() {
            return String::new();
        }
        self.pending.push_str(chunk);
        let mut emitted = String::new();

        loop {
            match self.mode.clone() {
                FilterMode::Visible => {
                    let earliest = Self::OPEN_TAGS
                        .iter()
                        .filter_map(|&(open, close)| {
                            self.pending.find(open).map(|pos| (pos, open, close))
                        })
                        .min_by_key(|x| x.0);

                    if let Some((pos, open, close)) = earliest {
                        if pos > 0 {
                            let vis = &self.pending[..pos];
                            emitted.push_str(vis);
                            self.visible_out.push_str(vis);
                        }
                        self.pending.drain(..pos + open.len());
                        self.mode = FilterMode::InTag { close_tag: close };
                        continue;
                    }

                    let keep_suffix = longest_partial_prefix(&self.pending, Self::OPEN_TAGS.iter().map(|x| x.0));
                    let safe_len = self.pending.len().saturating_sub(keep_suffix);
                    if safe_len > 0 {
                        let vis = safe_char_prefix(&self.pending, safe_len);
                        if !vis.is_empty() {
                            let n = vis.len();
                            emitted.push_str(&self.pending[..n]);
                            self.visible_out.push_str(&self.pending[..n]);
                            self.pending.drain(..n);
                        }
                    }
                    break;
                }
                FilterMode::InTag { close_tag } => {
                    if let Some(pos) = self.pending.find(close_tag) {
                        self.thought_out.push_str(&self.pending[..pos]);
                        self.pending.drain(..pos + close_tag.len());
                        self.mode = FilterMode::Visible;
                        continue;
                    }
                    let keep_suffix = longest_partial_prefix(&self.pending, std::iter::once(close_tag));
                    let safe_len = self.pending.len().saturating_sub(keep_suffix);
                    if safe_len > 0 {
                        let th = safe_char_prefix(&self.pending, safe_len);
                        if !th.is_empty() {
                            let n = th.len();
                            self.thought_out.push_str(&self.pending[..n]);
                            self.pending.drain(..n);
                        }
                    }
                    break;
                }
            }
        }
        emitted
    }

    pub fn finish(&mut self) -> (String, String, String) {
        let rem = std::mem::take(&mut self.pending);
        let mut tail = String::new();
        if !rem.is_empty() {
            match self.mode {
                FilterMode::Visible => {
                    tail.push_str(&rem);
                    self.visible_out.push_str(&rem);
                }
                FilterMode::InTag { .. } => {
                    self.thought_out.push_str(&rem);
                }
            }
        }
        (
            tail,
            self.visible_out.trim().to_string(),
            self.thought_out.trim().to_string(),
        )
    }
}

fn safe_char_prefix(s: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn longest_partial_prefix<'a>(buf: &str, tags: impl Iterator<Item = &'a str>) -> usize {
    let mut max_keep = 0usize;
    for tag in tags {
        let cap = (tag.len() - 1).min(buf.len());
        for k in (1..=cap).rev() {
            if buf.is_char_boundary(buf.len() - k) && tag.starts_with(&buf[buf.len() - k..]) {
                max_keep = max_keep.max(k);
                break;
            }
        }
    }
    max_keep
}

/// Recovers text-wrapped `call:tool{k:"v"}` invocations if an hf.co GGUF model emits raw text calls.
/// Rejects prose like `"function call: foo { return 1; }"` that does not parse as valid JSON/key-value args.
pub fn parse_text_wrapped_tool_call(raw: &str) -> Option<(String, Value)> {
    let idx = raw.find("call:")?;
    if idx > 0 {
        let prev = raw[..idx].chars().next_back()?;
        if prev.is_ascii_alphanumeric() || prev == '_' {
            return None;
        }
    }
    let after = &raw[idx + 5..];
    let brace = after.find('{')?;
    let name = after[..brace].trim();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let body = &after[brace..];
    let end = body.rfind('}')?;
    let json_candidate = &body[..=end];
    if let Ok(val) = serde_json::from_str::<Value>(json_candidate) {
        if val.is_object() {
            return Some((name.to_string(), val));
        }
    }
    // Try normalizing unquoted object keys `{key:"val"}` into valid JSON `{"key":"val"}`
    let quoted = quote_unquoted_keys(json_candidate);
    if let Ok(val) = serde_json::from_str::<Value>(&quoted) {
        if val.is_object() {
            return Some((name.to_string(), val));
        }
    }
    None
}

fn quote_unquoted_keys(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut in_str = false;
    let mut esc = false;
    while i < chars.len() {
        let ch = chars[i];
        out.push(ch);
        if esc {
            esc = false;
            i += 1;
            continue;
        }
        if ch == '\\' && in_str {
            esc = true;
            i += 1;
            continue;
        }
        if ch == '"' {
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && (ch == '{' || ch == ',') {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                out.push(chars[j]);
                j += 1;
            }
            if j < chars.len() && (chars[j].is_ascii_alphabetic() || chars[j] == '_') {
                let key_start = j;
                while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                let mut k = j;
                while k < chars.len() && chars[k].is_whitespace() {
                    k += 1;
                }
                if k < chars.len() && chars[k] == ':' {
                    let key: String = chars[key_start..j].iter().collect();
                    out.push('"');
                    out.push_str(&key);
                    out.push('"');
                    while j < k {
                        out.push(chars[j]);
                        j += 1;
                    }
                    i = j;
                    continue;
                } else {
                    for &c in &chars[key_start..j] {
                        out.push(c);
                    }
                    i = j;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}
