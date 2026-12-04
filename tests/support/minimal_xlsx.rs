//! Minimal XLSX writer for test fixtures.
//!
//! It produces just enough of the Office Open XML package for `calamine` to
//! read the sheets: text cells are written as `inlineStr`, numbers as plain
//! values (which is how the public DCB spreadsheet stores `Nº DCB`) and
//! `Cell::Shared` texts go to `xl/sharedStrings.xml`, one entry per distinct
//! text, with the cells holding the index.
#![allow(dead_code)]

use std::io::{Cursor, Write};

#[derive(Clone, Copy)]
pub enum Cell<'a> {
    Text(&'a str),
    /// A text held in the shared strings of the workbook.
    Shared(&'a str),
    Number(f64),
    Empty,
}

/// The distinct shared texts of a workbook, in order of first use.
#[derive(Default)]
struct SharedStrings(Vec<String>);

impl SharedStrings {
    fn index(&mut self, text: &str) -> usize {
        self.0
            .iter()
            .position(|known| known == text)
            .unwrap_or_else(|| {
                self.0.push(text.to_owned());
                self.0.len() - 1
            })
    }

    fn xml(&self) -> String {
        let mut xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="{0}" uniqueCount="{0}">"#,
            self.0.len()
        );
        for text in &self.0 {
            xml.push_str(&format!(
                r#"<si><t xml:space="preserve">{}</t></si>"#,
                escape(text)
            ));
        }
        xml.push_str("</sst>");
        xml
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn column_letters(mut index: usize) -> String {
    let mut letters = String::new();
    loop {
        letters.insert(0, (b'A' + (index % 26) as u8) as char);
        if index < 26 {
            break;
        }
        index = index / 26 - 1;
    }
    letters
}

fn sheet_xml(rows: &[&[Cell]], shared: &mut SharedStrings) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for (row_index, row) in rows.iter().enumerate() {
        xml.push_str(&format!(r#"<row r="{}">"#, row_index + 1));
        for (column_index, cell) in row.iter().enumerate() {
            let reference = format!("{}{}", column_letters(column_index), row_index + 1);
            match cell {
                Cell::Text(text) => xml.push_str(&format!(
                    r#"<c r="{reference}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                    escape(text)
                )),
                Cell::Shared(text) => xml.push_str(&format!(
                    r#"<c r="{reference}" t="s"><v>{}</v></c>"#,
                    shared.index(text)
                )),
                Cell::Number(value) => {
                    xml.push_str(&format!(r#"<c r="{reference}"><v>{value}</v></c>"#))
                }
                Cell::Empty => {}
            }
        }
        xml.push_str("</row>");
    }
    xml.push_str("</sheetData></worksheet>");
    xml
}

/// A sheet with positioned cells: its name and `(row, column, value)` cells.
pub type CellSheet<'a> = (&'a str, &'a [(u32, u32, Cell<'a>)]);

/// XML of a sheet whose cells have explicit `(row, column)` positions, both
/// zero-based. Each cell goes in its own `row` element, in the order given, so
/// a test can build sparse boxes and cells out of order. Empty cells are left
/// out.
fn sheet_xml_cells(cells: &[(u32, u32, Cell)], shared: &mut SharedStrings) -> String {
    let mut xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData>"#,
    );
    for (row, column, cell) in cells {
        let reference = format!("{}{}", column_letters(*column as usize), row + 1);
        let inner = match cell {
            Cell::Text(text) => format!(
                r#"<c r="{reference}" t="inlineStr"><is><t xml:space="preserve">{}</t></is></c>"#,
                escape(text)
            ),
            Cell::Shared(text) => format!(
                r#"<c r="{reference}" t="s"><v>{}</v></c>"#,
                shared.index(text)
            ),
            Cell::Number(value) => format!(r#"<c r="{reference}"><v>{value}</v></c>"#),
            Cell::Empty => continue,
        };
        xml.push_str(&format!(r#"<row r="{}">{inner}</row>"#, row + 1));
    }
    xml.push_str("</sheetData></worksheet>");
    xml
}

/// Builds a workbook with one worksheet per `(name, rows)` pair.
pub fn workbook(sheets: &[(&str, &[&[Cell]])]) -> Vec<u8> {
    let mut shared = SharedStrings::default();
    let sheets = sheets
        .iter()
        .map(|(name, rows)| (*name, sheet_xml(rows, &mut shared)))
        .collect::<Vec<_>>();
    package(&sheets, &shared)
}

/// Builds a workbook with one worksheet per `(name, cells)` pair, where each
/// cell is `(row, column, value)` with zero-based positions.
pub fn workbook_cells(sheets: &[CellSheet]) -> Vec<u8> {
    let mut shared = SharedStrings::default();
    let sheets = sheets
        .iter()
        .map(|(name, cells)| (*name, sheet_xml_cells(cells, &mut shared)))
        .collect::<Vec<_>>();
    package(&sheets, &shared)
}

fn package(sheets: &[(&str, String)], shared: &SharedStrings) -> Vec<u8> {
    let mut content_types = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>"#,
    );
    let mut workbook_xml = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
    );
    let mut relationships = String::from(
        r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for (index, (name, _)) in sheets.iter().enumerate() {
        let number = index + 1;
        content_types.push_str(&format!(
            r#"<Override PartName="/xl/worksheets/sheet{number}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>"#
        ));
        workbook_xml.push_str(&format!(
            r#"<sheet name="{}" sheetId="{number}" r:id="rId{number}"/>"#,
            escape(name)
        ));
        relationships.push_str(&format!(
            r#"<Relationship Id="rId{number}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet{number}.xml"/>"#
        ));
    }
    if !shared.0.is_empty() {
        content_types.push_str(
            r#"<Override PartName="/xl/sharedStrings.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sharedStrings+xml"/>"#,
        );
        relationships.push_str(&format!(
            r#"<Relationship Id="rId{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>"#,
            sheets.len() + 1
        ));
    }
    content_types.push_str("</Types>");
    workbook_xml.push_str("</sheets></workbook>");
    relationships.push_str("</Relationships>");

    let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    let mut add = |name: &str, contents: &str| {
        archive.start_file(name, options).unwrap();
        archive.write_all(contents.as_bytes()).unwrap();
    };
    add("[Content_Types].xml", &content_types);
    add(
        "_rels/.rels",
        r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#,
    );
    add("xl/workbook.xml", &workbook_xml);
    add("xl/_rels/workbook.xml.rels", &relationships);
    for (index, (_, xml)) in sheets.iter().enumerate() {
        add(&format!("xl/worksheets/sheet{}.xml", index + 1), xml);
    }
    if !shared.0.is_empty() {
        add("xl/sharedStrings.xml", &shared.xml());
    }
    archive.finish().unwrap().into_inner()
}
