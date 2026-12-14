//! PDF text, parsed on a bounded thread.

use std::time::Duration;

pub(super) const PDF_TIME_LIMIT: Duration = Duration::from_secs(30);
/// A PDF page with fewer extracted characters than this counts as empty.
pub(super) const PDF_EMPTY_PAGE_CHARS: usize = 20;
pub(super) const MAX_PAGE_RANGES: usize = 20;

/// Runs `job` on its own thread and waits at most `limit` for it. A panic in
/// `job` becomes an error. A job past the limit is left to finish on its own:
/// a thread cannot be stopped, but the read no longer waits for it.
pub(super) fn run_bounded<T: Send + 'static>(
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
pub(super) fn page_ranges(pages: &[usize]) -> String {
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
pub(super) fn pdf_text(pages: &[String], shown: &str) -> Result<String, String> {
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

pub(super) fn pdf(data: Vec<u8>, shown: &str) -> Result<String, String> {
    let pages = run_bounded(PDF_TIME_LIMIT, move || pdf_pages(&data))
        .map_err(|e| format!("PDF {e}"))?
        .map_err(|e| format!("PDF extraction failed: {e}"))?;
    pdf_text(&pages, shown)
}
