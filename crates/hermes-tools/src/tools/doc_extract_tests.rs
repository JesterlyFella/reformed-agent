use super::*;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use hermes_core::{AgentError, CommandOutput, TerminalBackend, ToolError, ToolHandler};
use serde_json::json;

use crate::tools::file::{ReadFileHandler, WriteFileHandler};

// ── Fixtures ────────────────────────────────────────────────────────────

fn zip_with(members: &[(&str, &[u8])], options: zip::write::SimpleFileOptions) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, body) in members {
        writer.start_file(*name, options).unwrap();
        writer.write_all(body).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn zip_of(members: &[(&str, &str)]) -> Vec<u8> {
    let members: Vec<(&str, &[u8])> = members
        .iter()
        .map(|(name, body)| (*name, body.as_bytes()))
        .collect();
    zip_with(&members, zip::write::SimpleFileOptions::default())
}

fn docx_of(body: &str) -> Vec<u8> {
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
    );
    zip_of(&[("word/document.xml", &xml)])
}

fn paragraphs(texts: &[&str]) -> String {
    texts
        .iter()
        .map(|text| format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>"))
        .collect()
}

/// A one-page PDF whose page draws `content`, with byte-exact offsets.
fn pdf_with(content: &str) -> Vec<u8> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_owned(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
            .to_owned(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = out.len();
    let size = objects.len() + 1;
    out.extend(format!("xref\n0 {size}\n0000000000 65535 f \n").as_bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
    );
    out
}

fn texts(xml: &str) -> Result<Vec<String>, String> {
    let mut seen = Vec::new();
    walk_xml(xml.as_bytes(), "part.xml", |node| {
        if let Xml::Text(text) = node {
            seen.push(text.to_owned());
        }
    })?;
    Ok(seen)
}

// ── Kinds and paths ─────────────────────────────────────────────────────

#[test]
fn document_kinds_follow_the_extension_in_any_case() {
    let cases = [
        ("a.ipynb", Some(Kind::Notebook)),
        ("a.docx", Some(Kind::Docx)),
        ("a.DOCM", Some(Kind::Docx)),
        ("a.xlsx", Some(Kind::Xlsx)),
        ("a.xlsm", Some(Kind::Xlsx)),
        ("a.pptx", Some(Kind::Pptx)),
        ("a.pptm", Some(Kind::Pptx)),
        ("a.ppsx", Some(Kind::Pptx)),
        ("a.ppsm", Some(Kind::Pptx)),
        ("a.odt", Some(Kind::OdfText)),
        ("a.odp", Some(Kind::OdfText)),
        ("a.ods", Some(Kind::Ods)),
        ("a.epub", Some(Kind::Epub)),
        ("/x/Report.PDF", Some(Kind::Pdf)),
        ("a.zip", None),
        ("a.bin", None),
        ("a.docx.bak", None),
        ("Makefile", None),
    ];
    for (path, kind) in cases {
        assert_eq!(document_kind(path), kind, "{path}");
    }
}

#[test]
fn part_paths_resolve_relative_absolute_and_prefixed_targets() {
    assert_eq!(
        part_path("xl", "worksheets/sheet1.xml"),
        "xl/worksheets/sheet1.xml"
    );
    assert_eq!(
        part_path("xl", "/xl/worksheets/s.xml"),
        "xl/worksheets/s.xml"
    );
    assert_eq!(
        part_path("xl", "xl/worksheets/s.xml"),
        "xl/worksheets/s.xml"
    );
    assert_eq!(part_path("ppt", "../media/x.xml"), "media/x.xml");
    assert_eq!(part_path("", "a/./b.xml"), "a/b.xml");
    assert_eq!(part_path("x", "../../a"), "a");
}

#[test]
fn limits_have_their_documented_values() {
    assert_eq!(MAX_DOCUMENT_BYTES, 52_428_800);
    assert_eq!(MAX_UNCOMPRESSED_BYTES, 209_715_200);
    assert_eq!(MAX_ARCHIVE_MEMBERS, 10_000);
    assert_eq!(PDF_TIME_LIMIT, Duration::from_secs(30));
}

// ── Safety 1: archive expansion and member count ────────────────────────

#[test]
fn an_archive_with_too_many_members_is_refused() {
    let names: Vec<String> = (0..=MAX_ARCHIVE_MEMBERS).map(|n| format!("m{n}")).collect();
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let members: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b""[..])).collect();
    let at_limit = zip_with(&members[..MAX_ARCHIVE_MEMBERS], stored);
    assert!(Package::open(&at_limit, "DOCX").is_ok());
    let over = zip_with(&members, stored);
    let err = Package::open(&over, "DOCX").err().unwrap();
    assert_eq!(
        err,
        "DOCX archive lists 10001 members, more than the limit of 10000"
    );
}

#[test]
fn reads_stop_at_the_shared_decompression_budget() {
    let zeros = vec![0u8; 4096];
    let data = zip_with(
        &[("big", &zeros), ("one", b"x")],
        zip::write::SimpleFileOptions::default(),
    );
    // The deflated member is far smaller than what it expands to.
    assert!(data.len() < 1024, "{}", data.len());

    let mut package = Package::open(&data, "DOCX").unwrap();
    assert_eq!(package.left, MAX_UNCOMPRESSED_BYTES);
    package.left = 4095;
    let err = package.read("big").unwrap_err();
    assert!(err.contains("expands past the limit"), "{err}");
    assert!(err.ends_with("at big"), "{err}");

    // Exactly the budget passes; anything after it is refused.
    let mut package = Package::open(&data, "DOCX").unwrap();
    package.left = 4096;
    assert_eq!(package.read("big").unwrap().unwrap().len(), 4096);
    assert_eq!(package.left, 0);
    assert!(package.read("one").is_err());
}

#[test]
fn a_bomb_inside_a_document_fails_the_read() {
    let zeros = vec![0u8; 64 * 1024];
    let data = zip_with(
        &[("word/document.xml", &zeros)],
        zip::write::SimpleFileOptions::default(),
    );
    let mut package = Package::open(&data, "DOCX").unwrap();
    package.left = 1024;
    assert!(package.member("word/document.xml").is_err());
}

#[test]
fn missing_and_corrupt_members_are_told_apart() {
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut data = zip_with(&[("part.xml", b"MARKER-CONTENT")], stored);
    let mut package = Package::open(&data, "DOCX").unwrap();
    assert_eq!(package.read("absent.xml").unwrap(), None);
    assert_eq!(
        package.member("absent.xml").unwrap_err(),
        "Missing absent.xml"
    );
    assert!(package.relationships("absent.rels").unwrap().is_empty());

    let at = data
        .windows(6)
        .position(|w| w == b"MARKER")
        .expect("stored bytes");
    data[at] = b'N';
    let mut package = Package::open(&data, "DOCX").unwrap();
    let err = package.read("part.xml").unwrap_err();
    assert!(err.starts_with("Cannot read part.xml:"), "{err}");
}

#[test]
fn relationships_keep_what_a_malformed_part_gave() {
    let rels = r#"<Relationships><Relationship Id="rId1" Target="a.xml"/><Relationship Id="rId2"/><Relationship Target="lost.xml"/><broken></Relationships>"#;
    let data = zip_of(&[("r.rels", rels)]);
    let mut package = Package::open(&data, "DOCX").unwrap();
    let map = package.relationships("r.rels").unwrap();
    assert_eq!(map.get("rId1").map(String::as_str), Some("a.xml"));
    assert_eq!(map.get("rId2").map(String::as_str), Some(""));
    assert_eq!(map.len(), 2);
}

// ── Safety 3: XML ───────────────────────────────────────────────────────

#[test]
fn entity_declarations_are_refused_and_never_expanded() {
    for xml in [
        r#"<!DOCTYPE d [<!ENTITY xxe SYSTEM "file:///etc/passwd">]><d>&xxe;</d>"#,
        r#"<!DOCTYPE d [<!ENTITY a "ha"><!ENTITY b "&a;&a;&a;&a;">]><d>&b;</d>"#,
        r#"<?xml version="1.0"?><!DOCTYPE d [<!ENTITY x "boom">]><d>&x;</d>"#,
    ] {
        assert_eq!(
            texts(xml).unwrap_err(),
            "Refused XML (entity declarations) in part.xml",
            "{xml}"
        );
    }
    let hostile = zip_of(&[(
        "word/document.xml",
        r#"<!DOCTYPE w:document [<!ENTITY x "boom">]><w:document><w:p><w:t>&x;</w:t></w:p></w:document>"#,
    )]);
    assert_eq!(
        docx(&hostile).unwrap_err(),
        "Refused XML (entity declarations) in word/document.xml"
    );
}

#[test]
fn references_resolve_only_to_built_ins_and_characters() {
    let xml = r#"<!DOCTYPE d SYSTEM "http://example.invalid/d.dtd"><d>a&undefined;b&amp;&lt;&gt;&quot;&apos;&#x41;&#66;&#0;&nbsp;<![CDATA[<raw>]]></d>"#;
    let seen = texts(xml).unwrap().concat();
    assert_eq!(seen, "ab&<>\"'AB\u{a0}<raw>");
}

#[test]
fn malformed_xml_is_an_error_not_a_panic() {
    for xml in ["<a><b></a>", "<a><b>", "<a></b>", "\u{fffd}<<<&&&"] {
        let err = texts(xml).unwrap_err();
        assert!(err.starts_with("Malformed XML in part.xml"), "{xml}: {err}");
    }
    assert!(walk_xml(b"\xff\xfe<<<", "p", |_| {}).is_err());
    assert_eq!(texts("").unwrap(), Vec::<String>::new());
}

#[test]
fn deep_nesting_needs_no_stack() {
    let depth = 200_000;
    let xml = format!("{}x{}", "<a>".repeat(depth), "</a>".repeat(depth));
    assert_eq!(texts(&xml).unwrap(), vec!["x".to_owned()]);
}

#[test]
fn attributes_match_by_local_name_and_namespace_presence() {
    let mut found = Vec::new();
    let xml = r#"<s id="1" r:id="rId2" name="a&amp;b" bad="x&unknown;y"/>"#;
    walk_xml(xml.as_bytes(), "p", |node| {
        if let Xml::Open("s", tag) = node {
            found.push(attr(tag, "id", false));
            found.push(attr(tag, "id", true));
            found.push(attr(tag, "name", false));
            found.push(attr(tag, "bad", false));
            found.push(attr(tag, "missing", false));
        }
    })
    .unwrap();
    let expected = [
        Some("1"),
        Some("rId2"),
        Some("a&b"),
        Some("x&unknown;y"),
        None,
    ];
    let expected: Vec<Option<String>> = expected.iter().map(|v| v.map(str::to_owned)).collect();
    assert_eq!(found, expected);
}

// ── Formats ─────────────────────────────────────────────────────────────

#[test]
fn docx_text_keeps_runs_tabs_and_breaks_and_drops_guides() {
    let body = concat!(
        r#"<w:p><w:pPr><w:tabs><w:tab w:val="left" w:pos="720"/></w:tabs></w:pPr>"#,
        r#"<w:r><w:t>Hello</w:t></w:r><w:r><w:tab/><w:t xml:space="preserve">world &amp; &#169;</w:t></w:r></w:p>"#,
        "\n",
        r#"<w:p><w:r><w:t>one</w:t><w:br/><w:t>two</w:t><w:cr/><w:t>three</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:ruby><w:rt><w:r><w:t>guide</w:t></w:r></w:rt><w:rubyBase><w:r><w:t>漢字</w:t></w:r></w:rubyBase></w:ruby></w:r></w:p>"#,
        r#"<w:p/><w:p><w:r><w:delText>gone</w:delText><w:t>last</w:t></w:r></w:p>"#,
    );
    let text = docx(&docx_of(body)).unwrap();
    assert_eq!(text, "Hello\tworld & ©\none\ntwo\nthree\n漢字\n\nlast\n");
}

#[test]
fn docx_errors_name_the_problem() {
    assert_eq!(
        docx(&docx_of("<w:p/>")).unwrap_err(),
        "DOCX contains no extractable text"
    );
    assert_eq!(
        docx(&zip_of(&[("other.xml", "<a/>")])).unwrap_err(),
        "Missing word/document.xml"
    );
    assert!(docx(b"not a zip")
        .unwrap_err()
        .starts_with("Not a valid DOCX: "));
}

const XLSX_WORKBOOK: &str = r#"<workbook xmlns:r="urn:r"><sheets>
<sheet name="Data" sheetId="1" r:id="rId1"/>
<sheet name="Secret" sheetId="2" state="hidden" r:id="rId2"/>
<sheet name="Blank" sheetId="3" r:id="rId3"/>
<sheet name="Broken" sheetId="4" r:id="rId4"/>
<sheet name="Gone" sheetId="5" r:id="rId5"/>
<sheet name="NoRel" sheetId="7" r:id="rId9"/>
<sheet name="VeryHidden" sheetId="8" state="veryHidden" r:id="rId1"/>
<sheet sheetId="6" r:id="rId6"/>
</sheets></workbook>"#;

const XLSX_RELS: &str = r#"<Relationships>
<Relationship Id="rId1" Target="worksheets/sheet1.xml"/>
<Relationship Id="rId2" Target="worksheets/sheet2.xml"/>
<Relationship Id="rId3" Target="/xl/worksheets/sheet3.xml"/>
<Relationship Id="rId4" Target="xl/worksheets/sheet4.xml"/>
<Relationship Id="rId5" Target="worksheets/missing.xml"/>
<Relationship Id="rId6" Target="worksheets/../worksheets/./sheet6.xml"/>
</Relationships>"#;

const XLSX_SHARED: &str = r#"<sst><si><t>alpha</t></si><si><r><t>be</t></r><r><t>ta</t></r><rPh><t>ignored</t></rPh></si></sst>"#;

const XLSX_SHEET1: &str = r#"<worksheet><sheetData>
<row r="1"><c r="A1" t="s"><v>0</v></c><c r="C1" t="s"><v>1</v></c><c r="B1"><v>42</v></c></row>
<row r="2"><c t="b"><v>1</v></c><c t="b"><v>true</v></c><c t="b"><v>0</v></c><c t="e"><v></v></c><c t="e"><v>#DIV/0!</v></c><c t="inlineStr"><is><r><t>in</t></r><t>line</t><rPh><t>no</t></rPh></is></c><c t="s"><v>99</v></c><c t="s"><v>x</v></c></row>
<row r="3"><c r="IW3"><v>too far</v></c><c r="C3"><f>SUM(A1)</f><v>7</v></c></row>
<row r="4"><c r="A4"><v> </v></c></row>
<row r="5"/>
</sheetData></worksheet>"#;

fn xlsx_fixture(shared: Option<&str>) -> Vec<u8> {
    let mut members = vec![
        ("xl/workbook.xml", XLSX_WORKBOOK),
        ("xl/_rels/workbook.xml.rels", XLSX_RELS),
        ("xl/worksheets/sheet1.xml", XLSX_SHEET1),
        ("xl/worksheets/sheet2.xml", "<worksheet><sheetData><row><c t=\"inlineStr\"><is><t>secret</t></is></c></row></sheetData></worksheet>"),
        ("xl/worksheets/sheet3.xml", "<worksheet><sheetData/></worksheet>"),
        ("xl/worksheets/sheet4.xml", "<worksheet><sheetData><row></sheetData></worksheet>"),
        ("xl/worksheets/sheet6.xml", "<worksheet><sheetData><row><c><v>six</v></c><c><v>6</v></c></row></sheetData></worksheet>"),
    ];
    members.extend(shared.map(|xml| ("xl/sharedStrings.xml", xml)));
    zip_of(&members)
}

#[test]
fn xlsx_renders_visible_sheets_as_tab_separated_rows() {
    let text = xlsx(&xlsx_fixture(Some(XLSX_SHARED))).unwrap();
    let expected = [
        "# ── Sheet: Data ──",
        "alpha\t42\tbeta",
        "TRUE\tTRUE\tFALSE\t#ERROR\t#DIV/0!\tinline\t\t",
        "\t\t7",
        "",
        "# ── Sheet: Blank ──",
        "(empty)",
        "",
        "# ── Sheet: Sheet ──",
        "six\t6",
    ];
    assert_eq!(text, format!("{}\n", expected.join("\n")));
    assert!(!text.contains("secret"));
}

#[test]
fn xlsx_without_usable_shared_strings_leaves_those_cells_empty() {
    for shared in [None, Some("<sst><si><t>x</t></sst>")] {
        let text = xlsx(&xlsx_fixture(shared)).unwrap();
        assert!(text.contains("\n\t42\t\n"), "{text}");
    }
}

#[test]
fn xlsx_errors_name_the_problem() {
    let workbook =
        r#"<workbook><sheets><sheet name="H" state="hidden" r:id="rId1"/></sheets></workbook>"#;
    let hidden = zip_of(&[("xl/workbook.xml", workbook)]);
    assert_eq!(
        xlsx(&hidden).unwrap_err(),
        "XLSX has no visible sheets with content"
    );
    let missing = zip_of(&[("xl/sharedStrings.xml", XLSX_SHARED)]);
    assert_eq!(xlsx(&missing).unwrap_err(), "Missing xl/workbook.xml");
    let broken = zip_of(&[("xl/workbook.xml", "<workbook>")]);
    assert!(xlsx(&broken)
        .unwrap_err()
        .starts_with("Malformed XML in xl/workbook.xml"));
}

#[test]
fn sheets_stop_at_the_row_and_column_limits() {
    let row = "<row><c><v>r</v></c></row>";
    let xml = format!(
        "<worksheet>{}</worksheet>",
        row.repeat(MAX_ROWS_PER_SHEET + 2)
    );
    let rows = sheet_rows(xml.as_bytes(), "s", &[]).unwrap();
    assert_eq!(rows.len(), MAX_ROWS_PER_SHEET);

    let edge =
        r#"<worksheet><row><c r="IV1"><v>last</v></c><c r="IW1"><v>over</v></c></row></worksheet>"#;
    let rows = sheet_rows(edge.as_bytes(), "s", &[]).unwrap();
    assert_eq!(rows, vec![format!("{}last", "\t".repeat(MAX_COLS - 1))]);
}

#[test]
fn column_letters_count_in_bijective_base_26() {
    for (reference, index) in [
        ("A1", 0),
        ("Z9", 25),
        ("AA1", 26),
        ("ab7", 27),
        ("IV1", 255),
        ("7", 0),
    ] {
        assert_eq!(column_index(reference), index, "{reference}");
    }
    assert_eq!(column_index(&"Z".repeat(40)), usize::MAX - 1);
}

#[test]
fn pptx_follows_the_presentation_order() {
    let presentation = r#"<p:presentation xmlns:p="urn:p" xmlns:r="urn:r"><p:sldIdLst>
<p:sldId id="256" r:id="rId3"/><p:sldId id="257" r:id="rId2"/><p:sldId id="258" r:id="rId9"/><p:sldId id="259" r:id="rId4"/>
</p:sldIdLst></p:presentation>"#;
    let rels = r#"<Relationships><Relationship Id="rId2" Target="slides/slide1.xml"/><Relationship Id="rId3" Target="slides/slide2.xml"/><Relationship Id="rId4" Target="slides/missing.xml"/></Relationships>"#;
    let slide1 = r#"<p:sld xmlns:a="urn:a" xmlns:p="urn:p"><a:p><a:r><a:t>Title</a:t></a:r></a:p><a:p><a:pPr><a:tabLst><a:tab pos="1"/></a:tabLst></a:pPr><a:r><a:t>one</a:t></a:r><a:br/><a:r><a:t>two</a:t></a:r></a:p><a:p><a:r><a:t> </a:t></a:r></a:p></p:sld>"#;
    let slide2 = r#"<p:sld xmlns:a="urn:a" xmlns:p="urn:p"><a:p><a:r><a:t>Second file, first slide</a:t></a:r></a:p></p:sld>"#;
    let data = zip_of(&[
        ("ppt/presentation.xml", presentation),
        ("ppt/_rels/presentation.xml.rels", rels),
        ("ppt/slides/slide1.xml", slide1),
        ("ppt/slides/slide2.xml", slide2),
    ]);
    assert_eq!(
        pptx(&data).unwrap(),
        "# ── Slide 1 ──\nSecond file, first slide\n\n# ── Slide 2 ──\nTitle\none\ntwo\n"
    );
}

#[test]
fn pptx_errors_name_the_problem() {
    let presentation = r#"<p:presentation xmlns:r="urn:r"><p:sldId r:id="rId1"/></p:presentation>"#;
    let rels =
        r#"<Relationships><Relationship Id="rId1" Target="slides/slide1.xml"/></Relationships>"#;
    let broken = zip_of(&[
        ("ppt/presentation.xml", presentation),
        ("ppt/_rels/presentation.xml.rels", rels),
        ("ppt/slides/slide1.xml", "<p:sld><a:p></p:sld>"),
    ]);
    assert!(pptx(&broken)
        .unwrap_err()
        .starts_with("Malformed XML in ppt/slides/slide1.xml"));
    let empty = zip_of(&[("ppt/presentation.xml", "<p:presentation/>")]);
    assert_eq!(
        pptx(&empty).unwrap_err(),
        "PPTX contains no extractable text"
    );
    assert_eq!(
        pptx(&zip_of(&[("a", "b")])).unwrap_err(),
        "Missing ppt/presentation.xml"
    );
}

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

fn epub_fixture(container: &str) -> Vec<u8> {
    let opf = r#"<package><manifest>
<item id="c1" href="text/ch1.xhtml"/><item id="c2" href="text/ch2.xhtml"/><item id="bad" href="bad.xhtml"/><item id="gone" href="gone.xhtml"/><item href="noid.xhtml"/>
</manifest><spine><itemref idref="c2"/><itemref idref="c1"/><itemref idref="missing"/><itemref idref="bad"/><itemref idref="gone"/></spine></package>"#;
    let ch1 = "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.1//EN\" \"http://www.w3.org/TR/xhtml11/DTD/xhtml11.dtd\"><html><head><title>T</title><style>p{}</style></head><body><h1>Chapter   One</h1><p>Hello\n  <b>bold</b>&nbsp;world&unknown;</p><script>var x;</script><div>a<br/>b</div></body></html>";
    zip_of(&[
        ("META-INF/container.xml", container),
        ("OEBPS/content.opf", opf),
        ("OEBPS/text/ch1.xhtml", ch1),
        (
            "OEBPS/text/ch2.xhtml",
            "<html><body><p>Second first</p></body></html>",
        ),
        ("OEBPS/bad.xhtml", "<html><body><p></body></html>"),
    ])
}

#[test]
fn epub_reads_chapters_in_spine_order() {
    let container = r#"<container><rootfiles><rootfile full-path="OEBPS/content.opf"/><rootfile full-path="other.opf"/></rootfiles></container>"#;
    let text = epub(&epub_fixture(container)).unwrap();
    assert_eq!(
        text,
        "Second first\n\nChapter One\nHello bold world\na\nb\n"
    );
}

#[test]
fn epub_errors_name_the_problem() {
    let no_root = epub_fixture("<container><rootfiles/></container>");
    assert_eq!(
        epub(&no_root).unwrap_err(),
        "EPUB container names no package document"
    );
    assert_eq!(
        epub(&zip_of(&[("a", "b")])).unwrap_err(),
        "Missing META-INF/container.xml"
    );
    let empty = zip_of(&[
        (
            "META-INF/container.xml",
            r#"<container><rootfile full-path="p.opf"/></container>"#,
        ),
        ("p.opf", "<package><manifest/><spine/></package>"),
    ]);
    assert_eq!(
        epub(&empty).unwrap_err(),
        "EPUB contains no extractable text"
    );
}

fn notebook_v4() -> Value {
    json!({"cells": [
        {"cell_type": "markdown", "source": ["# Title\n", "text"]},
        {"cell_type": "code", "source": "print(1)\n", "outputs": [
            {"output_type": "stream", "text": ["50%\r100%\n", "\u{1b}[31mred\u{1b}[0m\n"]},
            {"output_type": "stream", "text": "   "},
            {"output_type": "execute_result", "data": {"text/plain": ["42"]}},
            {"output_type": "display_data", "data": {"image/png": "iVBORw0KGgo=\n"}},
            {"output_type": "display_data", "data": {"text/html": "<b>x</b>"}},
            {"output_type": "display_data", "data": {"application/vnd.jupyter.widget-view+json": {}, "text/plain": "w"}},
            {"output_type": "display_data", "data": {"application/json": {}}},
            {"output_type": "display_data", "data": {}},
            {"output_type": "display_data", "data": {"text/markdown": "**md**", "text/plain": "  "}},
            {"output_type": "error", "ename": "ValueError", "evalue": "bad", "traceback": ["\u{1b}[0;31mTraceback\u{1b}[0m", "line"]},
            {"output_type": "error", "traceback": "not a list"},
            {"output_type": "clear_output"},
            "not an object"
        ]},
        {"cell_type": "raw", "source": "raw text"},
        {"cell_type": "code", "source": "x", "outputs": []},
        {"cell_type": "unknown", "source": "skip"},
        {"source": 7}
    ]})
}

#[test]
fn notebooks_render_cells_and_compact_outputs() {
    let data = format!("\u{feff}{}", notebook_v4());
    let text = notebook(data.as_bytes()).unwrap();
    let outputs = [
        "100%\nred\n",
        "42",
        "[image/png output, 8 B, omitted]",
        "[text/html output, 8 chars, omitted]",
        "[interactive widget omitted]",
        "[application/json output omitted]",
        "[unknown output omitted]",
        "**md**",
        "Error: ValueError: bad\nTraceback\nline",
        "Error",
    ]
    .join("\n");
    let expected = format!(
        "# ── Markdown cell 1 ──\n# Title\ntext\n\n# ── Code cell 1 ──\nprint(1)\n\n# ── Output (cell 1) ──\n{outputs}\n\n# ── Raw cell ──\nraw text\n\n# ── Code cell 2 ──\nx\n"
    );
    assert_eq!(text, expected);
}

#[test]
fn legacy_notebooks_keep_cells_under_worksheets() {
    let nb = json!({"worksheets": [{"cells": [{"cell_type": "code", "source": "a = 1", "outputs": [
        {"output_type": "pyout", "text": ["7"]},
        {"output_type": "pyout", "png": "AAAA"},
        {"output_type": "pyout", "html": "<i>h</i>", "text": 5},
        {"output_type": "pyerr", "ename": "E", "evalue": "v", "traceback": []}
    ]}]}, "not a sheet"]});
    let text = notebook(nb.to_string().as_bytes()).unwrap();
    assert_eq!(
        text,
        "# ── Code cell 1 ──\na = 1\n\n# ── Output (cell 1) ──\n7\n[image/png output, 3 B, omitted]\n[text/html output, 8 chars, omitted]\nError: E: v\n"
    );
}

#[test]
fn long_cell_output_is_cut_at_the_limit() {
    let nb = json!({"cells": [{"cell_type": "code", "source": "", "outputs": [
        {"output_type": "stream", "text": "x".repeat(MAX_OUTPUT_CHARS + 10)}
    ]}]});
    let text = notebook(nb.to_string().as_bytes()).unwrap();
    let kept = "x".repeat(MAX_OUTPUT_CHARS);
    let cut = format!("{kept}\n… [10 output chars truncated]\n");
    assert!(text.contains(&cut), "{} chars", text.len());

    let nb = json!({"cells": [{"cell_type": "code", "source": "", "outputs": [
        {"output_type": "stream", "text": "x".repeat(MAX_OUTPUT_CHARS)}
    ]}]});
    assert!(!notebook(nb.to_string().as_bytes())
        .unwrap()
        .contains("truncated"));
}

#[test]
fn sizes_and_payloads_are_estimated() {
    assert_eq!(human_size(1023), "1023 B");
    assert_eq!(human_size(1024), "1 KB");
    assert_eq!(human_size(1536), "2 KB");
    assert_eq!(base64_bytes("AAAA"), 3);
    assert_eq!(base64_bytes("AA==\n"), 1);
    assert_eq!(base64_bytes("A==="), 1);
    assert_eq!(base64_bytes(""), 0);
}

#[test]
fn notebook_errors_name_the_problem() {
    assert!(notebook(b"{")
        .unwrap_err()
        .starts_with("Not a valid notebook: "));
    assert_eq!(
        notebook(b"[]").unwrap_err(),
        "Notebook root is not an object"
    );
    assert_eq!(
        notebook(b"{\"cells\": []}").unwrap_err(),
        "Notebook contains no cells"
    );
    assert_eq!(notebook(b"{}").unwrap_err(), "Notebook contains no cells");
    assert_eq!(
        notebook(br#"{"cells": [{"cell_type": "weird"}]}"#).unwrap_err(),
        "Notebook contains no readable cells"
    );
}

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

// ── Safety 2 and 5, and read_file end to end ────────────────────────────

/// Answers every read with `contents of <path>` and counts the reads.
#[derive(Default)]
struct EchoBackend(AtomicUsize);

#[async_trait]
impl TerminalBackend for EchoBackend {
    async fn execute_command(
        &self,
        _cmd: &str,
        _timeout: Option<u64>,
        _workdir: Option<&str>,
        _bg: bool,
        _pty: bool,
    ) -> Result<CommandOutput, AgentError> {
        unreachable!("read_file must not execute commands")
    }

    async fn read_file(
        &self,
        path: &str,
        _offset: Option<u64>,
        _limit: Option<u64>,
    ) -> Result<String, AgentError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(format!("contents of {path}"))
    }

    async fn write_file(&self, _path: &str, _content: &str) -> Result<(), AgentError> {
        Ok(())
    }

    async fn file_exists(&self, _path: &str) -> Result<bool, AgentError> {
        Ok(true)
    }
}

fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

/// Runs `read_file` with `params` on the local terminal, or on `terminal`,
/// and returns its result and how many reads reached the backend.
fn read_with(vars: &[(&str, Option<&Path>)], params: Value) -> (Result<String, ToolError>, usize) {
    let mut env = vars.to_vec();
    for key in ["TERMINAL_ENV", "TERMINAL_BACKEND"] {
        if !env.iter().any(|(k, _)| *k == key) {
            env.push((key, None));
        }
    }
    crate::test_env::with_env(&env, || {
        let backend = Arc::new(EchoBackend::default());
        let result = block_on(ReadFileHandler::new(backend.clone()).execute(params));
        (result, backend.0.load(Ordering::SeqCst))
    })
}

fn read(params: Value) -> (Result<String, ToolError>, usize) {
    read_with(&[], params)
}

fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> String {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path.to_str().unwrap().to_owned()
}

#[test]
fn read_file_pages_extracted_text() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write_file(
        tmp.path(),
        "five.docx",
        &docx_of(&paragraphs(&["p1", "p2", "p3", "p4", "p5"])),
    );
    let page = |params: Value| {
        let (result, calls) = read(params);
        assert_eq!(calls, 0, "a document read reached the backend");
        result.unwrap()
    };
    assert_eq!(page(json!({"path": path})), "p1\np2\np3\np4\np5");
    assert_eq!(
        page(json!({"path": path, "offset": 2, "limit": 2})),
        "p2\np3"
    );
    assert_eq!(page(json!({"path": path, "offset": 4})), "p4\np5");
    assert_eq!(page(json!({"path": path, "limit": 1})), "p1");
    assert_eq!(page(json!({"path": path, "offset": 9})), "");
    assert_eq!(page(json!({"path": path, "offset": -2})), "p4\np5");
    assert_eq!(page(json!({"path": path, "offset": -3, "limit": 1})), "p3");
}

#[test]
fn read_file_keeps_the_read_safety_limit_for_documents() {
    let tmp = tempfile::tempdir().unwrap();
    let wide = "w".repeat(crate::tools::file::DEFAULT_MAX_READ_CHARS + 1);
    let path = write_file(
        tmp.path(),
        "wide.docx",
        &docx_of(&paragraphs(&[&wide, "after"])),
    );
    for params in [json!({"path": path}), json!({"path": path, "offset": -2})] {
        let err = read(params).0.unwrap_err().to_string();
        assert!(err.contains("Read safety limit exceeded"), "{err}");
    }
    let (result, _) = read(json!({"path": path, "offset": 2, "limit": 1}));
    assert_eq!(result.unwrap(), "after");
}

#[test]
fn read_file_reports_a_document_it_cannot_extract() {
    let tmp = tempfile::tempdir().unwrap();
    let path = write_file(tmp.path(), "broken.docx", b"not a zip");
    let (result, calls) = read(json!({"path": path}));
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains(&format!(
            "Cannot read '{path}': document extraction failed: Not a valid DOCX"
        )),
        "{err}"
    );
    assert!(err.contains("Use terminal utilities"), "{err}");
    assert_eq!(calls, 0);
}

#[test]
fn read_file_extracts_notebooks_and_reads_invalid_ones_as_text() {
    let tmp = tempfile::tempdir().unwrap();
    let good = write_file(
        tmp.path(),
        "good.ipynb",
        notebook_v4().to_string().as_bytes(),
    );
    let (result, calls) = read(json!({"path": good, "limit": 2}));
    assert_eq!(result.unwrap(), "# ── Markdown cell 1 ──\n# Title");
    assert_eq!(calls, 0);

    let bad = write_file(tmp.path(), "bad.ipynb", b"{ not json");
    let (result, calls) = read(json!({"path": bad}));
    assert!(result.unwrap().starts_with("contents of "));
    assert_eq!(calls, 1);
}

/// Safety 6: other binaries, missing files and remote terminals read as before.
#[test]
fn read_file_leaves_other_files_and_remote_terminals_to_the_backend() {
    let tmp = tempfile::tempdir().unwrap();
    let docx = docx_of(&paragraphs(&["text"]));
    let archive = write_file(tmp.path(), "bundle.zip", &docx);
    let binary = write_file(tmp.path(), "blob.bin", b"\x00\xff\xfe");
    let gone = tmp.path().join("gone.docx").to_str().unwrap().to_owned();
    for path in [&archive, &binary, &gone] {
        let (result, calls) = read(json!({"path": path}));
        assert!(result.unwrap().starts_with("contents of "), "{path}");
        assert_eq!(calls, 1, "{path}");
    }

    let document = write_file(tmp.path(), "remote.docx", &docx);
    let (result, calls) = read_with(
        &[("TERMINAL_ENV", Some(Path::new("docker")))],
        json!({"path": document}),
    );
    assert_eq!(result.unwrap(), format!("contents of {document}"));
    assert_eq!(calls, 1);
}

#[test]
fn read_file_refuses_documents_above_the_size_limit_before_reading_them() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("huge.pdf");
    std::fs::File::create(&path)
        .unwrap()
        .set_len(MAX_DOCUMENT_BYTES + 1)
        .unwrap();
    let (result, calls) = read(json!({"path": path.to_str().unwrap()}));
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("Document too large to convert (52428801 bytes, limit is 52428800)"),
        "{err}"
    );
    assert_eq!(calls, 0);

    // A document at the limit is read and parsed.
    let at_limit = tmp.path().join("limit.docx");
    std::fs::File::create(&at_limit)
        .unwrap()
        .set_len(MAX_DOCUMENT_BYTES)
        .unwrap();
    let err = extract_file(&at_limit, Kind::Docx, "limit.docx").unwrap_err();
    assert!(err.starts_with("Not a valid DOCX"), "{err}");
}

#[test]
fn only_regular_files_are_extracted() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("folder.docx");
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(extract_file(&folder, Kind::Docx, "folder.docx"), Ok(None));
    let gone = tmp.path().join("gone.pdf");
    assert_eq!(extract_file(&gone, Kind::Pdf, "gone.pdf"), Ok(None));
    #[cfg(unix)]
    {
        // A named pipe would block a read; it is left to the ordinary path.
        let pipe = tmp.path().join("pipe.pdf");
        let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_eq!(extract_file(&pipe, Kind::Pdf, "pipe.pdf"), Ok(None));
    }
}

/// Safety 5: the read guards see a document before extraction opens it.
#[test]
fn read_file_guards_run_before_extraction() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let hermes_home = home.join(".reformed-agent");
    std::fs::create_dir_all(hermes_home.join("vault")).unwrap();
    let secret = hermes_home.join("vault/secret.docx");
    std::fs::write(&secret, docx_of(&paragraphs(&["classified"]))).unwrap();
    let env: Vec<(&str, Option<&Path>)> = vec![
        ("HOME", Some(home.as_path())),
        ("USERPROFILE", Some(home.as_path())),
        ("HERMES_HOME", Some(hermes_home.as_path())),
    ];

    let mut candidates: Vec<PathBuf> = vec![secret.clone()];
    #[cfg(unix)]
    {
        let link = tmp.path().join("innocent.docx");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        candidates.push(link);
    }
    for candidate in candidates {
        let (result, calls) = read_with(&env, json!({"path": candidate.to_str().unwrap()}));
        let err = result
            .expect_err("a protected document was read")
            .to_string();
        assert!(
            err.contains("Access denied"),
            "{}: {err}",
            candidate.display()
        );
        assert!(!err.contains("classified"));
        assert_eq!(calls, 0);
    }
}

#[test]
fn a_document_read_earns_no_write_credit() {
    // Writing the extracted text back would destroy the document.
    let tmp = tempfile::tempdir().unwrap();
    let path = write_file(tmp.path(), "keep.docx", &docx_of(&paragraphs(&["text"])));
    let mut params = json!({ "path": path });
    crate::file_state::prepare_call("read_file", &mut params);
    let (content, _) = read(params.clone());
    let content = content.unwrap();
    assert_eq!(content, "text");
    crate::file_state::delivered("read_file", &params, true, &content, false);

    let written = crate::test_env::with_env(
        &[("TERMINAL_ENV", None), ("TERMINAL_BACKEND", None)],
        || {
            let handler = WriteFileHandler::new(Arc::new(EchoBackend::default()));
            block_on(handler.execute(json!({ "path": path, "content": "text\n" })))
        },
    );
    assert!(
        written.is_err(),
        "a document read let write_file replace it"
    );
}

#[test]
fn every_kind_dispatches_to_its_extractor() {
    let cases: [(Kind, Vec<u8>, &str); 7] = [
        (Kind::Notebook, b"[]".to_vec(), "Notebook root"),
        (Kind::Docx, b"x".to_vec(), "Not a valid DOCX"),
        (Kind::Xlsx, b"x".to_vec(), "Not a valid XLSX"),
        (Kind::Pptx, b"x".to_vec(), "Not a valid PPTX"),
        (Kind::OdfText, b"x".to_vec(), "Not a valid OpenDocument:"),
        (
            Kind::Ods,
            b"x".to_vec(),
            "Not a valid OpenDocument spreadsheet",
        ),
        (Kind::Epub, b"x".to_vec(), "Not a valid EPUB"),
    ];
    for (kind, data, start) in cases {
        let err = extract(kind, data, "f").unwrap_err();
        assert!(err.starts_with(start), "{kind:?}: {err}");
    }
    assert!(extract(Kind::Pdf, b"x".to_vec(), "f")
        .unwrap_err()
        .starts_with("PDF "));
}
