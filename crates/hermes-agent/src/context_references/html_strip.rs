//! Single-pass O(n) HTML comment and tag stripper. Elements whose content the
//! HTML tokenizer does not read as markup (`<script>`, `<style>`, `<iframe>`,
//! `<title>`, `<textarea>`, `<xmp>`, `<plaintext>`) are dropped or kept as
//! literal text, as a browser would show them.

use std::ops::Range;

fn is_html_ws(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c')
}

fn is_tag_delim(byte: u8) -> bool {
    byte == b'>' || byte == b'/' || is_html_ws(byte)
}

/// How the tokenizer reads what follows a start tag.
#[derive(Clone, Copy)]
enum TextMode {
    /// `<script>`: not shown; ends as script data does (see [`skip_script`]).
    Script,
    /// `<style>`, `<iframe>`: raw text a browser does not show.
    Dropped,
    /// `<title>`, `<textarea>` (RCDATA) and `<xmp>` (raw text): shown, with
    /// any markup inside as literal text.
    Literal,
    /// `<plaintext>`: the rest of the document is literal text.
    Plaintext,
}

const TEXT_ELEMENTS: [(&[u8], TextMode); 7] = [
    (b"script", TextMode::Script),
    (b"style", TextMode::Dropped),
    (b"iframe", TextMode::Dropped),
    (b"title", TextMode::Literal),
    (b"textarea", TextMode::Literal),
    (b"xmp", TextMode::Literal),
    (b"plaintext", TextMode::Plaintext),
];

/// `after` starts with the tag name `tag`, in any case, and a character that
/// ends a tag name: `scripts` and `script-widget` are other elements.
fn names_tag(after: &[u8], tag: &[u8]) -> bool {
    after
        .split_at_checked(tag.len())
        .is_some_and(|(name, rest)| {
            name.eq_ignore_ascii_case(tag) && rest.first().is_some_and(|&b| is_tag_delim(b))
        })
}

fn text_element(after_lt: &[u8]) -> Option<(&'static [u8], TextMode)> {
    TEXT_ELEMENTS
        .into_iter()
        .find(|(tag, _)| names_tag(after_lt, tag))
}

fn skip_comment(bytes: &[u8], start: usize) -> usize {
    let body = start + 4;
    if bytes.get(body) == Some(&b'>') {
        return body + 1;
    }
    if bytes.get(body..body + 2) == Some(b"->") {
        return body + 2;
    }
    (body..bytes.len())
        .find_map(|j| {
            let rest = &bytes[j..];
            if rest.starts_with(b"-->") {
                Some(j + 3)
            } else if rest.starts_with(b"--!>") {
                Some(j + 4)
            } else {
                None
            }
        })
        .unwrap_or(bytes.len())
}

#[derive(Clone, Copy)]
enum AttrState {
    TagName,
    BeforeName,
    Name,
    BeforeValue,
    Unquoted,
    Quoted(u8),
}

/// Tag scan following the HTML tokenizer's tag and attribute states: only an
/// `=` after an attribute name starts a value, and `=` or quotes inside an
/// unquoted value or a name stay literal (`<p data-x=a='b>` ends at `>`).
fn skip_tag(bytes: &[u8], start: usize) -> (usize, bool) {
    let mut state = AttrState::TagName;
    // The `/` of an end tag belongs to `</`, not to the tag name.
    let name_start = start + 1 + usize::from(bytes.get(start + 1) == Some(&b'/'));
    for (j, &ch) in bytes.iter().enumerate().skip(name_start) {
        let ws = is_html_ws(ch);
        state = match state {
            AttrState::Quoted(q) if ch == q => AttrState::BeforeName,
            AttrState::Quoted(_) => state,
            _ if ch == b'>' => return (j + 1, true),
            AttrState::TagName | AttrState::BeforeName if ws || ch == b'/' => AttrState::BeforeName,
            AttrState::TagName => state,
            AttrState::BeforeName => AttrState::Name,
            AttrState::Name => match ch {
                b'=' => AttrState::BeforeValue,
                b'/' => AttrState::BeforeName,
                // Whitespace after a name keeps the next `=` assigning to it.
                _ => state,
            },
            AttrState::BeforeValue => match ch {
                b'"' | b'\'' => AttrState::Quoted(ch),
                _ if ws => state,
                _ => AttrState::Unquoted,
            },
            AttrState::Unquoted if ws => AttrState::BeforeName,
            AttrState::Unquoted => state,
        };
    }
    (bytes.len(), false)
}

/// `<!x`, `<?x` and `</` before a non-letter open a bogus comment, which ends at
/// the first `>` with no quote handling.
fn skip_bogus_comment(bytes: &[u8], start: usize) -> usize {
    bytes[start..]
        .iter()
        .position(|&b| b == b'>')
        .map_or(bytes.len(), |p| start + p + 1)
}

fn is_bogus_comment_start(after_lt: &[u8]) -> bool {
    match after_lt {
        [b'!' | b'?', ..] => true,
        [b'/', rest @ ..] => !rest.first().is_some_and(u8::is_ascii_alphabetic),
        _ => false,
    }
}

fn is_start_tag(at: &[u8], tag: &[u8]) -> bool {
    at.strip_prefix(b"<")
        .is_some_and(|name| names_tag(name, tag))
}

fn is_end_tag(at: &[u8], tag: &[u8]) -> bool {
    at.strip_prefix(b"</")
        .is_some_and(|name| names_tag(name, tag))
}

/// Start of the first `</tag` at or after `from`, or the end of the input.
fn find_end_tag(bytes: &[u8], from: usize, tag: &[u8]) -> usize {
    (from..bytes.len())
        .find(|&j| is_end_tag(&bytes[j..], tag))
        .unwrap_or(bytes.len())
}

#[derive(Clone, Copy)]
enum ScriptState {
    Data,
    Escaped,
    DoubleEscaped,
}

/// End of the script that starts at `from`. `<!--` escapes script data until
/// `-->`. A `<script` inside the escaped text double-escapes it, and there
/// `</script` only undoes that, so the element ends at a later `</script`:
/// `<script><!--<script>a</script>b</script>` is one element.
///
/// Every position is visited in turn, so the `--` of `<!--` can also be the
/// `--` of `-->` (`<!-->` escapes nothing), as in the tokenizer.
fn skip_script(bytes: &[u8], from: usize) -> usize {
    let mut state = ScriptState::Data;
    for j in from..bytes.len() {
        let rest = &bytes[j..];
        state = match state {
            ScriptState::Data if rest.starts_with(b"<!--") => ScriptState::Escaped,
            ScriptState::Escaped | ScriptState::DoubleEscaped if rest.starts_with(b"-->") => {
                ScriptState::Data
            }
            ScriptState::DoubleEscaped if is_end_tag(rest, b"script") => ScriptState::Escaped,
            ScriptState::Escaped if is_start_tag(rest, b"script") => ScriptState::DoubleEscaped,
            ScriptState::Data | ScriptState::Escaped if is_end_tag(rest, b"script") => {
                return skip_tag(bytes, j).0;
            }
            _ => state,
        };
    }
    bytes.len()
}

/// Where the element opened by a `tag` start tag ending at `from` stops, and
/// the part of its content that is literal text to keep.
fn skip_text_element(
    bytes: &[u8],
    from: usize,
    tag: &[u8],
    mode: TextMode,
) -> (usize, Option<Range<usize>>) {
    match mode {
        TextMode::Script => (skip_script(bytes, from), None),
        TextMode::Dropped => (skip_tag(bytes, find_end_tag(bytes, from, tag)).0, None),
        TextMode::Literal => {
            let end = find_end_tag(bytes, from, tag);
            (skip_tag(bytes, end).0, Some(from..end))
        }
        TextMode::Plaintext => (bytes.len(), Some(from..bytes.len())),
    }
}

pub(super) fn strip_html_to_text(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    // Markup before `text_start` has been consumed; iterating over `<`
    // positions (not a hand-advanced index) guarantees the scan ends.
    let mut text_start = 0usize;
    for i in (0..bytes.len()).filter(|&i| bytes[i] == b'<') {
        if i < text_start {
            continue;
        }
        // `kept` is element content that stays in the output as written. Its
        // ends are a `>`, a `<` or the end of the input, so it slices `input`
        // on character boundaries.
        let (next, kept) = if bytes[i..].starts_with(b"<!--") {
            (skip_comment(bytes, i), None)
        } else if is_bogus_comment_start(&bytes[i + 1..]) {
            (skip_bogus_comment(bytes, i), None)
        } else if bytes
            .get(i + 1)
            .is_some_and(|&c| c.is_ascii_alphabetic() || c == b'/')
        {
            let element = text_element(&bytes[i + 1..]);
            let (after_open, closed) = skip_tag(bytes, i);
            match (element, closed) {
                (Some((tag, mode)), true) => skip_text_element(bytes, after_open, tag, mode),
                _ => (after_open, None),
            }
        } else {
            continue;
        };
        out.push_str(&input[text_start..i]);
        out.push(' ');
        if let Some(kept) = kept {
            out.push_str(&input[kept]);
            out.push(' ');
        }
        text_start = next;
    }
    out.push_str(&input[text_start..]);
    out
}
