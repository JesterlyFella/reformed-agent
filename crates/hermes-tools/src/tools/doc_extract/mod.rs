//! Document text for `read_file`: Jupyter notebooks, Office Open XML (DOCX,
//! XLSX, PPTX), OpenDocument (ODT, ODS, ODP), EPUB and PDF, parsed in-process
//! from bytes. Input size, archive expansion, sheet size and PDF parsing time
//! are all bounded.

use std::io::Read;
use std::path::Path;

mod archive;
mod epub;
mod notebook;
mod ooxml;
mod opendoc;
mod pdf;
mod xlsx;
mod xml;

/// Largest document read; a larger file is refused before its bytes are read.
pub(crate) const MAX_DOCUMENT_BYTES: u64 = 50 << 20;
const MAX_ROWS_PER_SHEET: usize = 5_000;
const MAX_COLS: usize = 256;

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
        Kind::Notebook => notebook::notebook(&data),
        Kind::Docx => ooxml::docx(&data),
        Kind::Xlsx => xlsx::xlsx(&data),
        Kind::Pptx => ooxml::pptx(&data),
        Kind::OdfText => opendoc::odf_text(&data),
        Kind::Ods => opendoc::ods(&data),
        Kind::Epub => epub::epub(&data),
        Kind::Pdf => pdf::pdf(data, shown),
    }
}

/// `lines` as text with one final newline, or `empty` when none has text.
fn joined(lines: Vec<String>, empty: &str) -> Result<String, String> {
    if lines.iter().all(|line| line.trim().is_empty()) {
        return Err(empty.to_owned());
    }
    Ok(format!("{}\n", lines.join("\n").trim_end_matches('\n')))
}

#[cfg(test)]
mod tests;
