//! Document text for `read_file`: Jupyter notebooks, Office Open XML (DOCX,
//! XLSX, PPTX), OpenDocument (ODT, ODS, ODP), EPUB and PDF, parsed in-process
//! from bytes. Input size, archive expansion, sheet size and PDF parsing time
//! are all bounded.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::path::Path;
use std::time::Duration;

use quick_xml::events::{BytesStart, Event};
use quick_xml::XmlVersion;
use serde_json::Value;

/// Largest document read; a larger file is refused before its bytes are read.
pub(crate) const MAX_DOCUMENT_BYTES: u64 = 50 << 20;
/// Most members a document archive may list.
const MAX_ARCHIVE_MEMBERS: usize = 10_000;
/// Most bytes decompressed from one document archive, all members together.
const MAX_UNCOMPRESSED_BYTES: u64 = 200 << 20;
const MAX_ROWS_PER_SHEET: usize = 5_000;
const MAX_COLS: usize = 256;
/// Most characters of output kept per notebook code cell.
const MAX_OUTPUT_CHARS: usize = 20_000;
/// Most spaces one OpenDocument `text:s` element expands to.
const MAX_SPACES: usize = 1_024;
const PDF_TIME_LIMIT: Duration = Duration::from_secs(30);
/// A PDF page with fewer extracted characters than this counts as empty.
const PDF_EMPTY_PAGE_CHARS: usize = 20;
const MAX_PAGE_RANGES: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Notebook,
    Docx,
    Xlsx,
    Pptx,
    OdfText,
    Ods,
    Epub,
    Pdf,
}

/// The document kind `read_file` extracts for `path`, from its extension.
pub(crate) fn document_kind(path: &str) -> Option<Kind> {
    let ext = Path::new(path)
        .extension()?
        .to_string_lossy()
        .to_lowercase();
    Some(match ext.as_str() {
        "ipynb" => Kind::Notebook,
        "docx" | "docm" => Kind::Docx,
        "xlsx" | "xlsm" => Kind::Xlsx,
        "pptx" | "pptm" | "ppsx" | "ppsm" => Kind::Pptx,
        "odt" | "odp" => Kind::OdfText,
        "ods" => Kind::Ods,
        "epub" => Kind::Epub,
        "pdf" => Kind::Pdf,
        _ => return None,
    })
}

/// The text of the document at `file`, a path the read guards have passed.
/// `Ok(None)` when it is not a regular file or cannot be opened, so the
/// ordinary read reports why. `shown` is the path as the model gave it.
pub(crate) fn extract_file(file: &Path, kind: Kind, shown: &str) -> Result<Option<String>, String> {
    let regular = std::fs::metadata(file)
        .ok()
        .filter(std::fs::Metadata::is_file);
    let Some((size, handle)) =
        regular.and_then(|meta| Some((meta.len(), std::fs::File::open(file).ok()?)))
    else {
        return Ok(None);
    };
    if size > MAX_DOCUMENT_BYTES {
        return Err(format!(
            "Document too large to convert ({size} bytes, limit is {MAX_DOCUMENT_BYTES})"
        ));
    }
    let mut data = Vec::new();
    // A file that grows after the size check is still read only to the limit.
    handle
        .take(MAX_DOCUMENT_BYTES)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    extract(kind, data, shown).map(Some)
}

fn extract(kind: Kind, data: Vec<u8>, shown: &str) -> Result<String, String> {
    match kind {
        Kind::Notebook => notebook(&data),
        Kind::Docx => docx(&data),
        Kind::Xlsx => xlsx(&data),
        Kind::Pptx => pptx(&data),
        Kind::OdfText => odf_text(&data),
        Kind::Ods => ods(&data),
        Kind::Epub => epub(&data),
        Kind::Pdf => pdf(data, shown),
    }
}

/// `lines` as text with one final newline, or `empty` when none has text.
fn joined(lines: Vec<String>, empty: &str) -> Result<String, String> {
    if lines.iter().all(|line| line.trim().is_empty()) {
        return Err(empty.to_owned());
    }
    Ok(format!("{}\n", lines.join("\n").trim_end_matches('\n')))
}

// ── XML ─────────────────────────────────────────────────────────────────

enum Xml<'a> {
    Open(&'a str, &'a BytesStart<'a>),
    Close(&'a str),
    Text(&'a str),
}

/// Streams the elements and text of `data` to `visit`, by local name. No
/// entity is ever expanded beyond the XML built-ins and character references:
/// a document type that declares entities is refused, and other references
/// are dropped. Holds no tree, so nesting depth costs no stack.
fn walk_xml(data: &[u8], part: &str, mut visit: impl FnMut(Xml<'_>)) -> Result<(), String> {
    let source = String::from_utf8_lossy(data);
    let mut reader = quick_xml::Reader::from_str(&source);
    reader.config_mut().expand_empty_elements = true;
    let mut depth = 0usize;
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("Malformed XML in {part}: {e}"))?;
        match event {
            Event::Start(tag) => {
                depth += 1;
                visit(Xml::Open(tag.local_name().as_ref(), &tag));
            }
            Event::End(tag) => {
                depth -= 1;
                visit(Xml::Close(tag.local_name().as_ref()));
            }
            Event::Text(text) => visit(Xml::Text(&text.xml10_content())),
            Event::CData(text) => visit(Xml::Text(&text.xml10_content())),
            Event::GeneralRef(entity) => {
                let text = match entity.resolve_char_ref() {
                    Ok(Some(c)) => Some(c.to_string()),
                    _ => known_entity(&entity).map(str::to_owned),
                };
                if let Some(text) = text {
                    visit(Xml::Text(&text));
                }
            }
            Event::DocType(doctype) if doctype.contains("<!ENTITY") => {
                return Err(format!("Refused XML (entity declarations) in {part}"));
            }
            Event::Eof if depth > 0 => {
                return Err(format!(
                    "Malformed XML in {part}: the document ends inside an element"
                ));
            }
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

/// The XML built-in entities, and `nbsp`, which XHTML books use undeclared.
fn known_entity(name: &str) -> Option<&'static str> {
    match name {
        "nbsp" => Some("\u{a0}"),
        _ => quick_xml::escape::resolve_predefined_entity(name),
    }
}

/// The value of the attribute with local name `name`, namespaced or not.
fn attr(tag: &BytesStart<'_>, name: &str, prefixed: bool) -> Option<String> {
    tag.attributes()
        .flatten()
        .find(|a| a.key.local_name().as_ref() == name && a.key.prefix().is_some() == prefixed)
        .map(|a| {
            a.normalized_value(XmlVersion::Implicit1_0)
                .map_or_else(|_| a.value.to_string(), Cow::into_owned)
        })
}

fn push_text(open: &mut [String], text: &str) {
    if let Some(current) = open.last_mut() {
        current.push_str(text);
    }
}

// ── Archives ────────────────────────────────────────────────────────────

/// A document archive whose reads share one decompression budget.
struct Package<'a> {
    zip: zip::ZipArchive<Cursor<&'a [u8]>>,
    left: u64,
}

impl<'a> Package<'a> {
    fn open(data: &'a [u8], kind: &str) -> Result<Self, String> {
        let zip = zip::ZipArchive::new(Cursor::new(data))
            .map_err(|e| format!("Not a valid {kind}: {e}"))?;
        if zip.len() > MAX_ARCHIVE_MEMBERS {
            return Err(format!(
                "{kind} archive lists {} members, more than the limit of {MAX_ARCHIVE_MEMBERS}",
                zip.len()
            ));
        }
        Ok(Self {
            zip,
            left: MAX_UNCOMPRESSED_BYTES,
        })
    }

    /// The member `name`, or `None` when the archive has none. Reading stops
    /// one byte past the budget, so a decompression bomb costs at most that.
    fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, String> {
        let left = self.left;
        let mut bytes = Vec::new();
        let read = match self.zip.by_name(name) {
            Err(zip::result::ZipError::FileNotFound) => return Ok(None),
            member => member
                .map_err(std::io::Error::from)
                .and_then(|member| member.take(left + 1).read_to_end(&mut bytes)),
        };
        read.map_err(|e| format!("Cannot read {name}: {e}"))?;
        self.left = left.checked_sub(bytes.len() as u64).ok_or_else(|| {
            format!("Document expands past the limit of {MAX_UNCOMPRESSED_BYTES} bytes at {name}")
        })?;
        Ok(Some(bytes))
    }

    /// The member `name`, which the format requires.
    fn member(&mut self, name: &str) -> Result<Vec<u8>, String> {
        self.read(name)?.ok_or_else(|| format!("Missing {name}"))
    }

    /// Relationship ids and targets from the optional part `name`; a missing
    /// or malformed part gives what could be read.
    fn relationships(&mut self, name: &str) -> Result<HashMap<String, String>, String> {
        let mut rels = HashMap::new();
        if let Some(xml) = self.read(name)? {
            let _ = walk_xml(&xml, name, |node| {
                if let Xml::Open("Relationship", tag) = node {
                    let target = attr(tag, "Target", false).unwrap_or_default();
                    rels.extend(attr(tag, "Id", false).map(|id| (id, target)));
                }
            });
        }
        Ok(rels)
    }
}

/// The archive path `target` names, relative to the folder `dir` unless it
/// is absolute or already starts with that folder.
fn part_path(dir: &str, target: &str) -> String {
    let bare = target.trim_start_matches('/');
    let joined = if target.starts_with('/') || bare.starts_with(&format!("{dir}/")) {
        bare.to_owned()
    } else {
        format!("{dir}/{bare}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

// ── Notebooks ───────────────────────────────────────────────────────────

/// Notebook source and text fields: a string or a list of string fragments.
fn source_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_str).collect(),
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    }
}

/// `text` without terminal escapes, keeping the last `\r` frame of each line.
fn clean_stream(text: &str) -> String {
    crate::ansi_strip::strip_ansi(text)
        .replace("\r\n", "\n")
        .split('\n')
        .map(|line| {
            line.split('\r')
                .rfind(|frame| !frame.is_empty())
                .unwrap_or("")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn human_size(bytes: usize) -> String {
    if bytes >= 1024 {
        format!("{} KB", (bytes as f64 / 1024.0).round())
    } else {
        format!("{bytes} B")
    }
}

/// Approximate decoded size of a base64 payload, whitespace ignored.
fn base64_bytes(payload: &str) -> usize {
    let clean: Vec<char> = payload
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='))
        .collect();
    let padding = clean.iter().rev().take_while(|c| **c == '=').count().min(2);
    (clean.len() * 3 / 4).saturating_sub(padding)
}

fn output_text(output: &Value) -> String {
    match output.get("output_type").and_then(Value::as_str) {
        Some("stream") => {
            let body = clean_stream(&source_text(output.get("text")));
            if body.trim().is_empty() {
                String::new()
            } else {
                body
            }
        }
        Some("error" | "pyerr") => {
            let traceback: Vec<&str> = output
                .get("traceback")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let field = |key: &str| output.get(key).and_then(Value::as_str).unwrap_or("");
            let header = format!("Error: {}: {}", field("ename"), field("evalue"));
            let body = clean_stream(&traceback.join("\n"));
            format!("{}\n{body}", header.trim_end_matches([':', ' ']))
                .trim_end()
                .to_owned()
        }
        Some("execute_result" | "display_data" | "pyout") => rich_output(output),
        _ => String::new(),
    }
}

/// A result or display output: its text, or a sized placeholder for images,
/// HTML and widgets. Legacy (v3) outputs keep their payloads on the output.
fn rich_output(output: &Value) -> String {
    let data: Vec<(&str, &Value)> = match output.get("data").and_then(Value::as_object) {
        Some(map) => map
            .iter()
            .map(|(mime, value)| (mime.as_str(), value))
            .collect(),
        None => {
            let text = output.get("text").filter(|t| t.is_string() || t.is_array());
            let text = text.map(|value| ("text/plain", value));
            let legacy = [
                ("png", "image/png"),
                ("jpeg", "image/jpeg"),
                ("svg", "image/svg+xml"),
                ("html", "text/html"),
            ];
            text.into_iter()
                .chain(
                    legacy
                        .iter()
                        .filter_map(|(key, mime)| Some((*mime, output.get(*key)?))),
                )
                .collect()
        }
    };
    let find = |wanted: &str| {
        data.iter()
            .find(|(mime, _)| *mime == wanted)
            .map(|(_, v)| *v)
    };
    if find("application/vnd.jupyter.widget-view+json").is_some() {
        return "[interactive widget omitted]".into();
    }
    for mime in ["text/plain", "text/markdown"] {
        let body = clean_stream(&source_text(find(mime)));
        if !body.trim().is_empty() {
            return body;
        }
    }
    if let Some((mime, value)) = data.iter().find(|(mime, _)| mime.starts_with("image/")) {
        let size = human_size(base64_bytes(&source_text(Some(*value))));
        return format!("[{mime} output, {size}, omitted]");
    }
    if let Some(html) = find("text/html") {
        let chars = source_text(Some(html)).chars().count();
        return format!("[text/html output, {chars} chars, omitted]");
    }
    let mimes: Vec<&str> = data.iter().map(|(mime, _)| *mime).collect();
    let mimes = if mimes.is_empty() {
        "unknown".to_owned()
    } else {
        mimes.join(", ")
    };
    format!("[{mimes} output omitted]")
}

fn cell_outputs(cell: &Value) -> String {
    let outputs: Vec<String> = cell
        .get("outputs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(output_text)
        .filter(|text| !text.is_empty())
        .collect();
    let joined = outputs.join("\n");
    let total = joined.chars().count();
    if total <= MAX_OUTPUT_CHARS {
        return joined;
    }
    let kept: String = joined.chars().take(MAX_OUTPUT_CHARS).collect();
    format!(
        "{kept}\n… [{} output chars truncated]",
        total - MAX_OUTPUT_CHARS
    )
}

fn notebook(data: &[u8]) -> Result<String, String> {
    let text = String::from_utf8_lossy(data);
    let root: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("Not a valid notebook: {e}"))?;
    let Some(root) = root.as_object() else {
        return Err("Notebook root is not an object".into());
    };
    let cells: Vec<&Value> = match root.get("cells").and_then(Value::as_array) {
        Some(cells) => cells.iter().collect(),
        // nbformat v3 keeps its cells under worksheets.
        None => root
            .get("worksheets")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|sheet| sheet.get("cells")?.as_array())
            .flatten()
            .collect(),
    };
    if cells.is_empty() {
        return Err("Notebook contains no cells".into());
    }
    let mut counts = [0usize; 3];
    let mut out = Vec::new();
    for cell in cells {
        let (index, label) = match cell.get("cell_type").and_then(Value::as_str) {
            Some("markdown") => (0, "Markdown"),
            Some("code") => (1, "Code"),
            Some("raw") => (2, "Raw"),
            _ => continue,
        };
        counts[index] += 1;
        let number = if index == 2 {
            String::new()
        } else {
            format!(" {}", counts[index])
        };
        out.push(format!("# ── {label} cell{number} ──"));
        out.push(
            source_text(cell.get("source"))
                .trim_end_matches('\n')
                .to_owned(),
        );
        out.push(String::new());
        let outputs = if index == 1 {
            cell_outputs(cell)
        } else {
            String::new()
        };
        if !outputs.is_empty() {
            out.push(format!("# ── Output (cell {}) ──", counts[1]));
            out.push(outputs.trim_end_matches('\n').to_owned());
            out.push(String::new());
        }
    }
    joined(out, "Notebook contains no readable cells")
}

// ── Office Open XML ─────────────────────────────────────────────────────

/// The paragraphs of an Office Open XML part: the text of its `t` elements,
/// with tabs and breaks, leaving out paragraph properties and ruby guides.
fn ooxml_paragraphs(xml: &[u8], part: &str) -> Result<Vec<String>, String> {
    let (mut open, mut done) = (Vec::<String>::new(), Vec::new());
    let (mut in_text, mut skip) = (0usize, 0usize);
    walk_xml(xml, part, |node| match node {
        Xml::Open("p", _) => open.push(String::new()),
        Xml::Close("p") => done.extend(open.pop()),
        Xml::Open("t", _) => in_text += 1,
        Xml::Close("t") => in_text -= 1,
        Xml::Open("pPr" | "rt", _) => skip += 1,
        Xml::Close("pPr" | "rt") => skip -= 1,
        Xml::Open("tab", _) if skip == 0 => push_text(&mut open, "\t"),
        Xml::Open("br" | "cr", _) if skip == 0 => push_text(&mut open, "\n"),
        Xml::Text(text) if in_text > 0 && skip == 0 => push_text(&mut open, text),
        _ => {}
    })?;
    Ok(done)
}

fn docx(data: &[u8]) -> Result<String, String> {
    let mut package = Package::open(data, "DOCX")?;
    let part = "word/document.xml";
    let paragraphs = ooxml_paragraphs(&package.member(part)?, part)?;
    let lines = paragraphs
        .iter()
        .flat_map(|p| p.split('\n'))
        .map(str::to_owned)
        .collect();
    joined(lines, "DOCX contains no extractable text")
}

fn pptx(data: &[u8]) -> Result<String, String> {
    let mut package = Package::open(data, "PPTX")?;
    let rels = package.relationships("ppt/_rels/presentation.xml.rels")?;
    let mut slides = Vec::new();
    let part = "ppt/presentation.xml";
    walk_xml(&package.member(part)?, part, |node| {
        if let Xml::Open("sldId", tag) = node {
            slides.extend(attr(tag, "id", true));
        }
    })?;
    let mut out = Vec::new();
    for (number, id) in slides.iter().enumerate() {
        let Some(part) = rels.get(id).map(|target| part_path("ppt", target)) else {
            continue;
        };
        let Some(xml) = package.read(&part)? else {
            continue;
        };
        out.push(format!("# ── Slide {} ──", number + 1));
        let paragraphs = ooxml_paragraphs(&xml, &part)?;
        out.extend(paragraphs.into_iter().filter(|p| !p.trim().is_empty()));
        out.push(String::new());
    }
    joined(out, "PPTX contains no extractable text")
}

/// One sheet cell as it is read: its column, type and texts.
#[derive(Default)]
struct Cell {
    col: usize,
    kind: String,
    value: String,
    inline: String,
}

impl Cell {
    fn text(self, shared: &[String]) -> String {
        match self.kind.as_str() {
            "s" => self
                .value
                .trim()
                .parse::<usize>()
                .ok()
                .and_then(|i| shared.get(i).cloned())
                .unwrap_or_default(),
            "inlineStr" => self.inline,
            "b" if matches!(self.value.trim(), "1" | "true" | "TRUE") => "TRUE".into(),
            "b" => "FALSE".into(),
            "e" if self.value.is_empty() => "#ERROR".into(),
            _ => self.value,
        }
    }
}

/// 0-based column of a cell reference: `A1` is 0 and `AB7` is 27.
fn column_index(reference: &str) -> usize {
    reference
        .bytes()
        .take_while(u8::is_ascii_alphabetic)
        .fold(0usize, |acc, letter| {
            let digit = usize::from(letter.to_ascii_uppercase() - b'A') + 1;
            acc.saturating_mul(26).saturating_add(digit)
        })
        .saturating_sub(1)
}

/// The strings of a shared-strings part, leaving out phonetic guides.
fn shared_strings(xml: &[u8]) -> Result<Vec<String>, String> {
    let (mut strings, mut current) = (Vec::new(), String::new());
    let (mut in_text, mut phonetic) = (0usize, 0usize);
    walk_xml(xml, "xl/sharedStrings.xml", |node| match node {
        Xml::Open("si", _) => current.clear(),
        Xml::Close("si") => strings.push(std::mem::take(&mut current)),
        Xml::Open("t", _) => in_text += 1,
        Xml::Close("t") => in_text -= 1,
        Xml::Open("rPh", _) => phonetic += 1,
        Xml::Close("rPh") => phonetic -= 1,
        Xml::Text(text) if in_text > 0 && phonetic == 0 => current.push_str(text),
        _ => {}
    })?;
    Ok(strings)
}

/// The rows of a worksheet part as tab-separated text, at most
/// `MAX_ROWS_PER_SHEET` rows of `MAX_COLS` columns, trailing empty rows cut.
fn sheet_rows(xml: &[u8], part: &str, shared: &[String]) -> Result<Vec<String>, String> {
    let (mut rows, mut row, mut cell) = (Vec::<Vec<String>>::new(), Vec::new(), Cell::default());
    let (mut in_value, mut in_text, mut phonetic) = (0usize, 0usize, 0usize);
    walk_xml(xml, part, |node| match node {
        Xml::Open("row", _) => row.clear(),
        Xml::Close("row") if rows.len() < MAX_ROWS_PER_SHEET => rows.push(std::mem::take(&mut row)),
        Xml::Open("c", tag) => {
            cell = Cell {
                col: attr(tag, "r", false).map_or(row.len(), |r| column_index(&r)),
                kind: attr(tag, "t", false).unwrap_or_default(),
                ..Cell::default()
            }
        }
        Xml::Close("c") if cell.col < MAX_COLS => {
            let col = cell.col;
            if row.len() <= col {
                row.resize(col + 1, String::new());
            }
            row[col] = std::mem::take(&mut cell).text(shared);
        }
        Xml::Open("v", _) => in_value += 1,
        Xml::Close("v") => in_value -= 1,
        Xml::Open("t", _) => in_text += 1,
        Xml::Close("t") => in_text -= 1,
        Xml::Open("rPh", _) => phonetic += 1,
        Xml::Close("rPh") => phonetic -= 1,
        Xml::Text(text) if in_value > 0 => cell.value.push_str(text),
        Xml::Text(text) if in_text > 0 && phonetic == 0 => cell.inline.push_str(text),
        _ => {}
    })?;
    while rows
        .last()
        .is_some_and(|row| row.iter().all(|v| v.trim().is_empty()))
    {
        rows.pop();
    }
    Ok(rows.iter().map(|row| row.join("\t")).collect())
}

fn xlsx(data: &[u8]) -> Result<String, String> {
    let mut package = Package::open(data, "XLSX")?;
    let shared = match package.read("xl/sharedStrings.xml")? {
        Some(xml) => shared_strings(&xml).unwrap_or_default(),
        None => Vec::new(),
    };
    let rels = package.relationships("xl/_rels/workbook.xml.rels")?;
    let mut sheets = Vec::new();
    let part = "xl/workbook.xml";
    walk_xml(&package.member(part)?, part, |node| {
        if let Xml::Open("sheet", tag) = node {
            let hidden = matches!(
                attr(tag, "state", false).as_deref(),
                Some("hidden" | "veryHidden")
            );
            let name = attr(tag, "name", false).unwrap_or_else(|| "Sheet".into());
            sheets.push((name, attr(tag, "id", true).unwrap_or_default(), hidden));
        }
    })?;
    let mut out = Vec::new();
    for (name, id, hidden) in sheets {
        let Some(part) = rels
            .get(&id)
            .filter(|_| !hidden)
            .map(|t| part_path("xl", t))
        else {
            continue;
        };
        let Some(xml) = package.read(&part)? else {
            continue;
        };
        // A sheet that cannot be parsed is left out, as a hidden one is.
        let Ok(rows) = sheet_rows(&xml, &part, &shared) else {
            continue;
        };
        out.push(format!("# ── Sheet: {name} ──"));
        if rows.is_empty() {
            out.push("(empty)".into());
        }
        out.extend(rows);
        out.push(String::new());
    }
    joined(out, "XLSX has no visible sheets with content")
}

// ── OpenDocument ────────────────────────────────────────────────────────

/// Paragraphs and headings of an OpenDocument text or presentation; each
/// presentation page gets a slide heading.
fn odf_text(data: &[u8]) -> Result<String, String> {
    let mut package = Package::open(data, "OpenDocument")?;
    let part = "content.xml";
    let (mut open, mut lines, mut slides) = (Vec::<String>::new(), Vec::new(), 0usize);
    walk_xml(&package.member(part)?, part, |node| match node {
        Xml::Open("p" | "h", _) => open.push(String::new()),
        Xml::Close("p" | "h") => {
            let paragraph = open.pop().unwrap_or_default();
            lines.extend(paragraph.split('\n').map(str::to_owned));
        }
        Xml::Open("page", _) => {
            slides += 1;
            lines.push(format!("# ── Slide {slides} ──"));
        }
        Xml::Close("page") => lines.push(String::new()),
        Xml::Open("tab", _) => push_text(&mut open, "\t"),
        Xml::Open("line-break", _) => push_text(&mut open, "\n"),
        Xml::Open("s", tag) => {
            let count = attr(tag, "c", true)
                .and_then(|c| c.parse::<usize>().ok())
                .unwrap_or(1);
            push_text(&mut open, &" ".repeat(count.min(MAX_SPACES)));
        }
        Xml::Text(text) => push_text(&mut open, text),
        _ => {}
    })?;
    joined(lines, "OpenDocument file contains no extractable text")
}

fn repeats(tag: &BytesStart<'_>, name: &str) -> usize {
    attr(tag, name, true)
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(1)
}

/// Each table of an OpenDocument spreadsheet as tab-separated rows, with
/// repeated rows and columns expanded only up to the sheet limits.
fn ods(data: &[u8]) -> Result<String, String> {
    let mut package = Package::open(data, "OpenDocument spreadsheet")?;
    let part = "content.xml";
    let (mut out, mut rows, mut row) = (Vec::new(), Vec::<String>::new(), Vec::<String>::new());
    let (mut row_repeat, mut col_repeat, mut cell) = (1usize, 1usize, None::<String>);
    walk_xml(&package.member(part)?, part, |node| match node {
        Xml::Open("table", tag) => {
            let name = attr(tag, "name", true).unwrap_or_else(|| "Sheet".into());
            out.push(format!("# ── Sheet: {name} ──"));
            rows.clear();
        }
        Xml::Close("table") => {
            while rows.last().is_some_and(|row| row.trim().is_empty()) {
                rows.pop();
            }
            if rows.is_empty() {
                out.push("(empty)".into());
            }
            out.append(&mut rows);
            out.push(String::new());
        }
        Xml::Open("table-row", tag) => {
            row.clear();
            row_repeat = repeats(tag, "number-rows-repeated");
        }
        Xml::Close("table-row") => {
            while row.last().is_some_and(|text| text.trim().is_empty()) {
                row.pop();
            }
            let copies = row_repeat.min(MAX_ROWS_PER_SHEET.saturating_sub(rows.len()));
            rows.extend(std::iter::repeat_n(row.join("\t"), copies));
        }
        Xml::Open("table-cell" | "covered-table-cell", tag) => {
            cell = Some(String::new());
            col_repeat = repeats(tag, "number-columns-repeated");
        }
        Xml::Close("table-cell" | "covered-table-cell") => {
            let text = cell.take().unwrap_or_default();
            let copies = col_repeat.min(MAX_COLS.saturating_sub(row.len()));
            row.extend(std::iter::repeat_n(text, copies));
        }
        Xml::Open("p", _) => {
            // Paragraphs within one cell are joined with a space.
            if let Some(text) = cell.as_mut().filter(|text| !text.is_empty()) {
                text.push(' ');
            }
        }
        Xml::Text(text) => {
            if let Some(current) = cell.as_mut() {
                current.push_str(text);
            }
        }
        _ => {}
    })?;
    joined(out, "OpenDocument spreadsheet has no sheets")
}

// ── EPUB ────────────────────────────────────────────────────────────────

const XHTML_BLOCKS: &[&str] = &[
    "p",
    "div",
    "li",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "tr",
    "section",
    "blockquote",
    "pre",
];

/// The visible text of an XHTML part: one line per block element, spacing
/// collapsed.
fn xhtml_text(xml: &[u8], part: &str) -> Result<Vec<String>, String> {
    let (mut text, mut hidden) = (String::new(), 0usize);
    walk_xml(xml, part, |node| match node {
        Xml::Open("head" | "script" | "style", _) => hidden += 1,
        Xml::Close("head" | "script" | "style") => hidden -= 1,
        Xml::Open("br", _) => text.push('\n'),
        Xml::Close(tag) if XHTML_BLOCKS.contains(&tag) => text.push('\n'),
        Xml::Text(chunk) if hidden == 0 => {
            text.extend(
                chunk
                    .chars()
                    .map(|c| if c.is_whitespace() { ' ' } else { c }),
            );
        }
        _ => {}
    })?;
    Ok(text
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| !line.is_empty())
        .collect())
}

/// The chapters of an EPUB in reading (spine) order.
fn epub(data: &[u8]) -> Result<String, String> {
    let mut package = Package::open(data, "EPUB")?;
    let container = "META-INF/container.xml";
    let mut package_path = None;
    walk_xml(&package.member(container)?, container, |node| {
        if let Xml::Open("rootfile", tag) = node {
            package_path = package_path
                .take()
                .or_else(|| attr(tag, "full-path", false));
        }
    })?;
    let package_path = package_path.ok_or("EPUB container names no package document")?;
    let (mut manifest, mut spine) = (HashMap::new(), Vec::new());
    walk_xml(
        &package.member(&package_path)?,
        &package_path,
        |node| match node {
            Xml::Open("item", tag) => {
                if let (Some(id), Some(href)) = (attr(tag, "id", false), attr(tag, "href", false)) {
                    manifest.insert(id, href);
                }
            }
            Xml::Open("itemref", tag) => spine.extend(attr(tag, "idref", false)),
            _ => {}
        },
    )?;
    let dir = package_path.rsplit_once('/').map_or("", |(dir, _)| dir);
    let mut out = Vec::new();
    for id in spine {
        let Some(part) = manifest.get(&id).map(|href| part_path(dir, href)) else {
            continue;
        };
        let Some(xml) = package.read(&part)? else {
            continue;
        };
        // A chapter that cannot be parsed is left out.
        let Ok(lines) = xhtml_text(&xml, &part) else {
            continue;
        };
        out.extend(lines);
        out.push(String::new());
    }
    joined(out, "EPUB contains no extractable text")
}

// ── PDF ─────────────────────────────────────────────────────────────────

/// Runs `job` on its own thread and waits at most `limit` for it. A panic in
/// `job` becomes an error. A job past the limit is left to finish on its own:
/// a thread cannot be stopped, but the read no longer waits for it.
fn run_bounded<T: Send + 'static>(
    limit: Duration,
    job: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)));
    });
    receive
        .recv_timeout(limit)
        .map_err(|_| format!("parsing did not finish within {} seconds", limit.as_secs()))?
        .map_err(|_| "parser crashed on this file".to_owned())
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn render_hint(shown: &str) -> String {
    format!(
        "To read them, render just those pages with `pdftoppm -jpeg -r 150 -f <first> -l <last> {} $TMPDIR/page` and inspect each image with vision_analyze, or check whether an OCR skill is available (skills_list).",
        shell_quote(shown)
    )
}

/// Page numbers as ranges, such as `3, 5-7`, at most `MAX_PAGE_RANGES` shown.
fn page_ranges(pages: &[usize]) -> String {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for &page in pages {
        match ranges.last_mut() {
            Some((_, end)) if *end + 1 == page => *end = page,
            _ => ranges.push((page, page)),
        }
    }
    let shown: Vec<String> = ranges
        .iter()
        .take(MAX_PAGE_RANGES)
        .map(|&(first, last)| {
            if first == last {
                first.to_string()
            } else {
                format!("{first}-{last}")
            }
        })
        .collect();
    let shown = shown.join(", ");
    match ranges.len().checked_sub(MAX_PAGE_RANGES) {
        Some(more) if more > 0 => format!("{shown} and {more} more ranges"),
        _ => shown,
    }
}

/// The text of a PDF from its pages' text. A PDF with no text at all is an
/// error that says how to read its pages as images; one with many empty pages
/// gets a warning first, since paging may never reach a footer.
fn pdf_text(pages: &[String], shown: &str) -> Result<String, String> {
    if pages.iter().all(|page| page.trim().is_empty()) {
        return Err(format!(
            "PDF has no extractable text layer; its pages are likely scanned images, or their text could not be decoded. {}",
            render_hint(shown)
        ));
    }
    let empty: Vec<usize> = (1..=pages.len())
        .filter(|&n| pages[n - 1].trim().chars().count() < PDF_EMPTY_PAGE_CHARS)
        .collect();
    let (gaps, total) = (empty.len(), pages.len());
    let note = if gaps >= 2 && (gaps * 5 >= total || gaps >= 10) {
        format!(
            "[EXTRACTION COVERAGE WARNING: {gaps} of {total} pages in this PDF yielded no text (pages {}). They are likely scanned images or blank, so their content is missing below. {}]\n",
            page_ranges(&empty),
            render_hint(shown)
        )
    } else {
        String::new()
    };
    Ok(format!(
        "{note}{}\n",
        pages.join("\n").trim_end_matches('\n')
    ))
}

/// The text of each page. lopdf bounds every stream it decompresses (256 MiB
/// by default), so a compressed bomb fails instead of exhausting memory. A
/// page whose text cannot be decoded, or passes that bound, reads as empty.
fn pdf_pages(data: &[u8]) -> Result<Vec<String>, String> {
    let document = lopdf::Document::load_mem(data).map_err(|e| e.to_string())?;
    let pages = document.get_pages().into_keys().map(|page| {
        let chunks = document.extract_text_chunks(&[page]);
        chunks.into_iter().filter_map(Result::ok).collect()
    });
    Ok(pages.collect())
}

fn pdf(data: Vec<u8>, shown: &str) -> Result<String, String> {
    let pages = run_bounded(PDF_TIME_LIMIT, move || pdf_pages(&data))
        .map_err(|e| format!("PDF {e}"))?
        .map_err(|e| format!("PDF extraction failed: {e}"))?;
    pdf_text(&pages, shown)
}

#[cfg(test)]
#[path = "doc_extract_tests.rs"]
mod tests;
