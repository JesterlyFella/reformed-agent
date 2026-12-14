use std::time::Duration;

use super::pdf_with;
use crate::tools::doc_extract::pdf::{
    page_ranges, pdf, pdf_text, run_bounded, MAX_PAGE_RANGES, PDF_EMPTY_PAGE_CHARS,
};

// ── Safety 4: PDF ───────────────────────────────────────────────────────

#[test]
fn bounded_jobs_report_panics_and_overruns() {
    assert_eq!(run_bounded(Duration::from_secs(5), || 7), Ok(7));
    let crashed = run_bounded(Duration::from_secs(5), || -> u8 { panic!("hostile input") });
    assert_eq!(crashed.unwrap_err(), "parser crashed on this file");
    let slow = run_bounded(Duration::from_millis(50), || {
        std::thread::sleep(Duration::from_secs(2));
    });
    assert_eq!(slow.unwrap_err(), "parsing did not finish within 0 seconds");
}

#[test]
fn a_pdf_with_text_is_extracted() {
    let pdf_bytes = pdf_with("BT /F1 24 Tf 72 700 Td (Hello from a PDF) Tj ET");
    let text = pdf(pdf_bytes, "doc.pdf").unwrap();
    assert!(text.contains("Hello"), "{text:?}");
    assert!(text.ends_with('\n'));
}

#[test]
fn a_pdf_without_a_text_layer_explains_how_to_read_it() {
    let err = pdf(pdf_with("0 0 m 100 100 l S"), "it's.pdf").unwrap_err();
    assert!(
        err.starts_with("PDF has no extractable text layer;"),
        "{err}"
    );
    assert!(
        err.contains(r"pdftoppm -jpeg -r 150 -f <first> -l <last> 'it'\''s.pdf' $TMPDIR/page"),
        "{err}"
    );
    assert!(
        err.contains("vision_analyze") && err.contains("skills_list"),
        "{err}"
    );
}

#[test]
fn a_broken_pdf_is_an_error() {
    for bytes in [&b"%PDF-1.4\nnot really a pdf"[..], b"", b"\x00\x01\x02"] {
        let err = pdf(bytes.to_vec(), "x.pdf").unwrap_err();
        assert!(err.starts_with("PDF "), "{err}");
    }
}

#[test]
fn many_empty_pdf_pages_get_a_coverage_warning() {
    let page = |text: bool| {
        if text {
            "a page with plenty of text on it".to_owned()
        } else {
            "  short ".to_owned()
        }
    };
    let pages = |empty: &[usize], total: usize| -> Vec<String> {
        (1..=total).map(|n| page(!empty.contains(&n))).collect()
    };
    let warned = |pages: &[String]| {
        pdf_text(pages, "p.pdf")
            .unwrap()
            .starts_with("[EXTRACTION COVERAGE WARNING")
    };

    assert!(!warned(&pages(&[2], 2)));
    assert!(warned(&pages(&[2, 3], 10)));
    assert!(!warned(&pages(&[2, 3], 11)));
    let ten: Vec<usize> = (1..=10).collect();
    assert!(warned(&pages(&ten, 100)));
    assert!(!warned(&pages(&ten[..9], 100)));
    // A page of exactly the threshold counts as text.
    assert!(!warned(&vec!["x".repeat(PDF_EMPTY_PAGE_CHARS); 10]));

    let text = pdf_text(&pages(&[2, 3], 10), "p.pdf").unwrap();
    assert!(
        text.starts_with(
            "[EXTRACTION COVERAGE WARNING: 2 of 10 pages in this PDF yielded no text (pages 2-3)."
        ),
        "{text}"
    );
    assert!(text.ends_with("a page with plenty of text on it\n"));
    let plain = [
        "first page with enough text".to_owned(),
        "second page with enough text\n\n".to_owned(),
    ];
    assert_eq!(
        pdf_text(&plain, "p.pdf").unwrap(),
        "first page with enough text\nsecond page with enough text\n"
    );
}

#[test]
fn page_ranges_collapse_runs_and_stop_at_the_limit() {
    assert_eq!(page_ranges(&[1, 2, 3, 5, 7, 8]), "1-3, 5, 7-8");
    let odd = |count: usize| -> Vec<usize> { (0..count).map(|n| n * 2 + 1).collect() };
    let twenty = page_ranges(&odd(MAX_PAGE_RANGES));
    assert!(twenty.ends_with(", 39"), "{twenty}");
    let more = page_ranges(&odd(MAX_PAGE_RANGES + 1));
    assert!(more.ends_with(", 39 and 1 more ranges"), "{more}");
}
