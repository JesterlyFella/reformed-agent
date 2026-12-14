use super::zip_of;
use crate::tools::doc_extract::opendoc::{odf_text, ods, MAX_SPACES};
use crate::tools::doc_extract::{MAX_COLS, MAX_ROWS_PER_SHEET};

#[test]
fn odt_text_expands_tabs_spaces_and_line_breaks() {
    let content = r#"<office:document-content xmlns:office="urn:o" xmlns:text="urn:t"><office:body><office:text>
<text:h text:outline-level="1">Heading</text:h>
<text:p>a<text:tab/>b<text:s text:c="3"/>c<text:s/>d<text:line-break/>e <text:span>span</text:span></text:p>
<text:p>wide<text:s text:c="999999999"/>end</text:p>
<text:p>bad<text:s text:c="x"/>count</text:p>
</office:text></office:body></office:document-content>"#;
    let text = odf_text(&zip_of(&[("content.xml", content)])).unwrap();
    let wide = format!("wide{}end", " ".repeat(MAX_SPACES));
    assert_eq!(
        text,
        format!("Heading\na\tb   c d\ne span\n{wide}\nbad count\n")
    );
}

#[test]
fn odp_pages_become_slides() {
    let content = r#"<office:document-content><office:body><office:presentation>
<draw:page draw:name="p1"><draw:frame><draw:text-box><text:p>Slide text</text:p></draw:text-box></draw:frame></draw:page>
<draw:page/>
</office:presentation></office:body></office:document-content>"#;
    let text = odf_text(&zip_of(&[("content.xml", content)])).unwrap();
    assert_eq!(text, "# ── Slide 1 ──\nSlide text\n\n# ── Slide 2 ──\n");
}

#[test]
fn odf_errors_name_the_problem() {
    let empty = zip_of(&[("content.xml", "<office:document-content/>")]);
    assert_eq!(
        odf_text(&empty).unwrap_err(),
        "OpenDocument file contains no extractable text"
    );
    assert_eq!(
        odf_text(&zip_of(&[("a", "b")])).unwrap_err(),
        "Missing content.xml"
    );
    assert_eq!(
        ods(&zip_of(&[("a", "b")])).unwrap_err(),
        "Missing content.xml"
    );
    let no_tables = zip_of(&[("content.xml", "<office:document-content/>")]);
    assert_eq!(
        ods(&no_tables).unwrap_err(),
        "OpenDocument spreadsheet has no sheets"
    );
}

#[test]
fn ods_expands_repeats_within_the_sheet_limits() {
    let content = r#"<office:document-content><office:body><office:spreadsheet>
<table:table table:name="Numbers">
<table:table-row><table:table-cell><text:p>a</text:p></table:table-cell><table:table-cell table:number-columns-repeated="2"><text:p>b</text:p></table:table-cell><table:covered-table-cell/><table:table-cell><text:p>one</text:p><text:p>two</text:p></table:table-cell><table:table-cell table:number-columns-repeated="16000"/></table:table-row>
<table:table-row table:number-rows-repeated="2"><table:table-cell><text:p>r</text:p></table:table-cell></table:table-row>
<table:table-row table:number-rows-repeated="1048000"><table:table-cell table:number-columns-repeated="1024"/></table:table-row>
</table:table>
<table:table><table:table-row><table:table-cell/></table:table-row></table:table>
</office:spreadsheet></office:body></office:document-content>"#;
    let text = ods(&zip_of(&[("content.xml", content)])).unwrap();
    assert_eq!(
        text,
        "# ── Sheet: Numbers ──\na\tb\tb\t\tone two\nr\nr\n\n# ── Sheet: Sheet ──\n(empty)\n"
    );

    let many = r#"<table:table table:name="T"><table:table-row table:number-rows-repeated="6000"><table:table-cell><text:p>x</text:p></table:table-cell></table:table-row><table:table-row><table:table-cell table:number-columns-repeated="300"><text:p>y</text:p></table:table-cell></table:table-row></table:table>"#;
    let text = ods(&zip_of(&[("content.xml", many)])).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1 + MAX_ROWS_PER_SHEET);
    assert!(lines[1..].iter().all(|line| *line == "x"));

    let wide = r#"<table:table><table:table-row><table:table-cell table:number-columns-repeated="300"><text:p>y</text:p></table:table-cell></table:table-row></table:table>"#;
    let text = ods(&zip_of(&[("content.xml", wide)])).unwrap();
    assert_eq!(text.lines().nth(1).unwrap().split('\t').count(), MAX_COLS);
}
