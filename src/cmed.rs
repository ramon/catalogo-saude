//! The PMC list of the CMED (ADR 0006): from the XLSX bytes to typed rows.
//!
//! This module only reads the source. It knows nothing about the catalog or
//! about the expansion of the descriptions; `anvisa.rs` joins the rows to the
//! products. The workbook is opened by the guarded readers of
//! `source_limits.rs` and its header is checked against the recorded hash
//! before any row is read.

use crate::log_text::{log_list, log_text};
use crate::source_limits::{
    CMED_PMC_MAX_PER_REGISTRATION, CMED_PMC_MAX_PRICE_CENTS, CMED_PMC_MIN_ROWS, CMED_PMC_WORKBOOK,
    LimitExceeded, SheetBudget, WorkbookLimits, canonical_sheet_header, check_sheet_header,
    expected_sheet_header_sha256, open_xlsx, read_sheet,
};
use calamine::{Data, Reader};
use std::collections::HashMap;

type BoxError = Box<dyn std::error::Error>;

/// The name of the source, in the limits, the control and the manifest.
pub const SOURCE: &str = "medicines_pmc";
/// The only sheet that is read.
pub const SHEET: &str = "Lista PMC";
/// Rows from the top of the sheet where the header is looked for.
const HEADER_SEARCH_ROWS: usize = 32;

/// The 26 PMC columns of the list: the stable key of the published `pmc`
/// object and the name of the column. `alc` is the Área de Livre Comércio.
pub const PMC_COLUMNS: [(&str, &str); 26] = [
    ("without_taxes", "PMC Sem Impostos"),
    ("icms_0", "PMC 0 %"),
    ("icms_12", "PMC 12 %"),
    ("icms_12_alc", "PMC 12 %  ALC"),
    ("icms_17", "PMC 17 %"),
    ("icms_17_alc", "PMC 17 %  ALC"),
    ("icms_17_5", "PMC 17,5 %"),
    ("icms_17_5_alc", "PMC 17,5 %  ALC"),
    ("icms_18", "PMC 18 %"),
    ("icms_18_alc", "PMC 18 %  ALC"),
    ("icms_19", "PMC 19 %"),
    ("icms_19_alc", "PMC 19 %  ALC"),
    ("icms_19_5", "PMC 19,5 %"),
    ("icms_19_5_alc", "PMC 19,5 %  ALC"),
    ("icms_20", "PMC 20 %"),
    ("icms_20_alc", "PMC 20 %  ALC"),
    ("icms_20_5", "PMC 20,5 %"),
    ("icms_20_5_alc", "PMC 20,5 %  ALC"),
    ("icms_21", "PMC 21 %"),
    ("icms_21_alc", "PMC 21 %  ALC"),
    ("icms_22", "PMC 22 %"),
    ("icms_22_alc", "PMC 22 %  ALC"),
    ("icms_22_5", "PMC 22,5 %"),
    ("icms_22_5_alc", "PMC 22,5 %  ALC"),
    ("icms_23", "PMC 23 %"),
    ("icms_23_alc", "PMC 23 %  ALC"),
];

/// One presentation of the list.
#[derive(Clone, Debug, PartialEq)]
pub struct PmcRow {
    /// `REGISTRO`: exactly 13 ASCII digits.
    pub registration: String,
    pub ggrem: Option<String>,
    pub ean: Option<String>,
    /// `EAN 2` and `EAN 3`, without the empty ones.
    pub additional_eans: Vec<String>,
    /// `APRESENTAÇÃO`.
    pub description: String,
    /// `SUBSTÂNCIA`.
    pub substance: String,
    /// `RESTRIÇÃO HOSPITALAR`: `Sim` is `true`, `Não` is `false`, any other
    /// text is unknown.
    pub hospital_restricted: Option<bool>,
    /// `ICMS 0%`, read the same way.
    pub icms_exempt: Option<bool>,
    /// The values of [`PMC_COLUMNS`], in that order.
    /// Prices in cents, as integers (R$ 1.927,21 is `192721`).
    pub pmc: [(&'static str, Option<u64>); 26],
}

/// What was read from the list and what was left out.
#[derive(Debug, Default)]
pub struct PmcList {
    pub rows: Vec<PmcRow>,
    /// The header cells that carry a year (`COMERCIALIZAÇÃO 2025`), as read: the
    /// hash holds the header to the placeholder, and the log says the year.
    pub variable_header: Vec<String>,
    /// Rows whose `REGISTRO` is not 13 digits: not read.
    pub ignored_registrations: usize,
    /// The first of those texts.
    pub ignored_examples: Vec<String>,
    /// Price cells that are not empty and are not a price (not in the format, more
    /// than two decimals, negative, over the ceiling): read as no price.
    pub unparsed_prices: usize,
    /// The first of those, as `column: text`.
    pub unparsed_examples: Vec<String>,
}

pub fn read_pmc(bytes: &[u8]) -> Result<PmcList, BoxError> {
    read_pmc_with(
        bytes,
        &CMED_PMC_WORKBOOK,
        &Checks {
            header: Some(expected_sheet_header_sha256(SOURCE)),
            min_rows: CMED_PMC_MIN_ROWS,
            max_per_registration: CMED_PMC_MAX_PER_REGISTRATION,
        },
    )
}

/// What a list is held to besides the limits of the workbook; `read_pmc` has
/// the values of the code, the tests have their own.
struct Checks<'a> {
    /// The SHA-256 the header has to hash to; `None` skips the check.
    header: Option<&'a str>,
    /// The fewest presentations a list may have.
    min_rows: usize,
    /// The most presentations a registration (its 9 first digits) may have.
    max_per_registration: usize,
}

/// How many examples of what was left out the list keeps for the log.
const EXAMPLES: usize = 10;

/// The text a cell reads as: text as it is, a number or a boolean by the
/// representation of the calamine (the header hash is over these texts).
fn cell_text(cell: &Data) -> String {
    match cell {
        Data::Empty => String::new(),
        Data::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// `read_pmc` with explicit limits and checks, for the tests.
fn read_pmc_with(
    bytes: &[u8],
    limits: &WorkbookLimits,
    checks: &Checks<'_>,
) -> Result<PmcList, BoxError> {
    let mut workbook = open_xlsx(bytes, SOURCE, limits)?;
    let sheets = workbook.sheet_names();
    if !sheets.iter().any(|name| name == SHEET) {
        return Err(format!(
            "Fonte {SOURCE}: a planilha não tem a aba {SHEET} (abas: {})",
            log_list(&sheets, |name| log_text(name))
        )
        .into());
    }
    let mut budget = SheetBudget::new(SOURCE, &limits.sheets);
    let range = read_sheet(&mut workbook, SHEET, &mut budget)?;
    drop(workbook);
    let (first_row, first_column) = range
        .start()
        .map_or((0, 0), |(row, column)| (row as usize, column as usize));
    // The cells of a row of the box, from column A of the sheet.
    let cells_of = |row: &[Data]| -> Vec<String> {
        let mut cells = vec![String::new(); first_column];
        cells.extend(row.iter().map(cell_text));
        cells
    };
    let header_index = range
        .rows()
        .enumerate()
        .take_while(|(index, _)| first_row + index < HEADER_SEARCH_ROWS)
        .find(|(_, row)| cells_of(row)[0].trim() == "SUBSTÂNCIA")
        .map(|(index, _)| index)
        .ok_or_else(|| {
            format!(
                "Fonte {SOURCE}: a aba {SHEET} não tem o cabeçalho (coluna A \"SUBSTÂNCIA\") nas primeiras {HEADER_SEARCH_ROWS} linhas"
            )
        })?;
    let header = cells_of(range.rows().nth(header_index).unwrap_or_default());
    let variable_header = match checks.header {
        Some(expected) => check_sheet_header(SOURCE, &header, expected)?,
        None => canonical_sheet_header(SOURCE, &header).1,
    };
    let mut columns: HashMap<&str, usize> = HashMap::new();
    for (index, name) in header.iter().enumerate() {
        columns.entry(name.as_str()).or_insert(index);
    }
    let column = |name: &str| -> Result<usize, BoxError> {
        columns.get(name).copied().ok_or_else(|| {
            format!(
                "Fonte {SOURCE}: a aba {SHEET} não tem a coluna {}",
                log_text(name)
            )
            .into()
        })
    };
    let registration_column = column("REGISTRO")?;
    let ggrem_column = column("CÓDIGO GGREM")?;
    let ean_columns = [column("EAN 1")?, column("EAN 2")?, column("EAN 3")?];
    let description_column = column("APRESENTAÇÃO")?;
    let substance_column = column("SUBSTÂNCIA")?;
    let hospital_column = column("RESTRIÇÃO HOSPITALAR")?;
    let exempt_column = column("ICMS 0%")?;
    let mut pmc_columns = Vec::with_capacity(PMC_COLUMNS.len());
    for (key, name) in PMC_COLUMNS {
        pmc_columns.push((key, name, column(name)?));
    }

    let mut list = PmcList {
        variable_header,
        ..PmcList::default()
    };
    let mut per_registration: HashMap<String, usize> = HashMap::new();
    for row in range.rows().skip(header_index + 1) {
        if row.iter().all(|cell| matches!(cell, Data::Empty)) {
            continue;
        }
        let at = |index: usize| -> &Data {
            index
                .checked_sub(first_column)
                .and_then(|relative| row.get(relative))
                .unwrap_or(&Data::Empty)
        };
        let text_at = |index: usize| cell_text(at(index)).trim().to_owned();
        let registration = text_at(registration_column);
        if registration.len() != 13 || !registration.bytes().all(|byte| byte.is_ascii_digit()) {
            list.ignored_registrations += 1;
            if list.ignored_examples.len() < EXAMPLES {
                list.ignored_examples.push(registration);
            }
            continue;
        }
        let presentations = per_registration
            .entry(registration[..9].to_owned())
            .or_default();
        *presentations += 1;
        if *presentations > checks.max_per_registration {
            return Err(LimitExceeded::new(
                SOURCE,
                "apresentações de um mesmo registro (9 primeiros dígitos)",
                *presentations as u64,
                checks.max_per_registration as u64,
            )
            .into());
        }
        let code =
            |index: usize| Some(text_at(index)).filter(|text| !text.is_empty() && text != "-");
        let mut pmc = [("", None); 26];
        for (slot, (key, name, index)) in pmc.iter_mut().zip(&pmc_columns) {
            let value = match price(at(*index)) {
                Price::Cents(value) => Some(value),
                Price::Empty => None,
                Price::Invalid(text) => {
                    list.unparsed_prices += 1;
                    if list.unparsed_examples.len() < EXAMPLES {
                        list.unparsed_examples.push(format!("{name}: {text}"));
                    }
                    None
                }
            };
            *slot = (*key, value);
        }
        list.rows.push(PmcRow {
            registration,
            ggrem: code(ggrem_column),
            ean: code(ean_columns[0]),
            additional_eans: ean_columns[1..]
                .iter()
                .filter_map(|&index| code(index))
                .collect(),
            description: text_at(description_column),
            substance: text_at(substance_column),
            hospital_restricted: yes_or_no(&text_at(hospital_column)),
            icms_exempt: yes_or_no(&text_at(exempt_column)),
            pmc,
        });
    }
    if list.rows.len() < checks.min_rows {
        return Err(format!(
            "Fonte {SOURCE}: a lista tem {} apresentações com REGISTRO de 13 dígitos, abaixo do piso de {} (lista vazia ou truncada?); a fonte foi recusada",
            list.rows.len(),
            checks.min_rows
        )
        .into());
    }
    eprintln!(
        "Lista PMC: {} apresentações lidas (colunas do cabeçalho com ano: {}), {} linhas sem REGISTRO de 13 dígitos ignoradas{}, {} células de preço que não são preço{}",
        list.rows.len(),
        log_list(&list.variable_header, |cell| log_text(cell)),
        list.ignored_registrations,
        examples(&list.ignored_examples),
        list.unparsed_prices,
        examples(&list.unparsed_examples),
    );
    Ok(list)
}

/// ` (a, b, …)` for the log, or nothing.
fn examples(texts: &[String]) -> String {
    if texts.is_empty() {
        String::new()
    } else {
        format!(" ({})", log_list(texts, |text| log_text(text)))
    }
}

/// `Sim` is `true` and `Não` is `false`; anything else is unknown.
fn yes_or_no(text: &str) -> Option<bool> {
    match text {
        "Sim" => Some(true),
        "Não" => Some(false),
        _ => None,
    }
}

enum Price {
    /// An integer number of cents.
    Cents(u64),
    Empty,
    /// Not empty and not a usable price: the text it was read as.
    Invalid(String),
}

/// Whether `text` is a price in the Brazilian format: an integer part of
/// digits, either plain (`9211`) or in groups of three after the dot of the
/// thousands (`9.211`, `1.234.567`), and optionally a comma and decimal digits.
/// A dot is never a decimal point: `54.23` is not a price. Only ASCII digits
/// count (`char::is_numeric` and `\d` would also take other scripts).
fn brazilian_price(text: &str) -> bool {
    let (integer, decimals) = match text.split_once(',') {
        Some((integer, decimals)) => (integer, Some(decimals)),
        None => (text, None),
    };
    if decimals
        .is_some_and(|digits| digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !integer.contains('.') {
        return digits(integer);
    }
    let mut groups = integer.split('.');
    let first = groups.next().unwrap_or_default();
    digits(first) && first.len() <= 3 && groups.all(|group| digits(group) && group.len() == 3)
}

/// The cents of a text already checked by [`brazilian_price`], computed on the
/// digits with no floating point: the integer part (the thousands dots taken
/// out) times 100, plus the decimals. No decimals is whole reais (`12` is
/// 1200); one decimal is tenths of a real (`1,5` is 150); two are the cents
/// (`1,05` is 105). More than two decimals are not cents: `None`, and so is an
/// overflow of `u64`.
fn cents_of_text(text: &str) -> Option<u64> {
    let (integer, decimals) = text.split_once(',').unwrap_or((text, ""));
    let cents = match decimals.len() {
        0 => 0,
        1 => decimals.parse::<u64>().ok()? * 10,
        2 => decimals.parse::<u64>().ok()?,
        _ => return None,
    };
    let mut reais: u64 = 0;
    for byte in integer.bytes().filter(|byte| *byte != b'.') {
        reais = reais.checked_mul(10)?.checked_add(u64::from(byte - b'0'))?;
    }
    reais.checked_mul(100)?.checked_add(cents)
}

/// The cents of a numeric cell, if it is a whole number of cents: not
/// negative, finite and with at most two decimals (the cell is a float; the
/// product is rounded and must agree with it to within 1e-6).
fn cents_of_float(value: f64) -> Option<u64> {
    let cents = value * 100.0;
    if !cents.is_finite() || cents < 0.0 || cents > CMED_PMC_MAX_PRICE_CENTS as f64 + 1.0 {
        return None;
    }
    let rounded = cents.round();
    ((cents - rounded).abs() < 1e-6).then_some(rounded as u64)
}

/// A price cell, in cents: a numeric cell is its number; a text is in the
/// Brazilian format (`1.234,56`, `9211,18`), with the asterisk of the
/// presentations exempt from ICMS at the end taken out. A value that is not a
/// whole number of cents, is negative or is over [`CMED_PMC_MAX_PRICE_CENTS`],
/// and every cell that is neither empty nor a number or a text (a boolean, an
/// error, a date), is [`Price::Invalid`], so it is counted and not published.
fn price(cell: &Data) -> Price {
    let cents = match cell {
        Data::Empty => return Price::Empty,
        Data::Float(value) => cents_of_float(*value),
        Data::Int(value) => u64::try_from(*value)
            .ok()
            .and_then(|reais| reais.checked_mul(100)),
        Data::String(_) => {
            let text = cell_text(cell);
            let trimmed = text.trim().trim_end_matches('*').trim();
            if trimmed.is_empty() {
                return Price::Empty;
            }
            if !brazilian_price(trimmed) {
                return Price::Invalid(text);
            }
            cents_of_text(trimmed)
        }
        other => return Price::Invalid(cell_text(other)),
    };
    match cents {
        Some(cents) if cents <= CMED_PMC_MAX_PRICE_CENTS => Price::Cents(cents),
        _ => Price::Invalid(cell_text(cell)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minimal_xlsx::{Cell, workbook};
    use crate::source_limits::sheet_header_sha256;

    const HEADER_FILE: &str = include_str!("../tests/fixtures/sheet_headers/medicines_pmc.txt");

    /// The header of the list of 2026-11-09 as the CMED publishes it.
    fn header() -> Vec<String> {
        // Only the line terminator is removed: the last name ends in U+00A0.
        HEADER_FILE
            .trim_end_matches(['\r', '\n'])
            .split('\t')
            .map(str::to_owned)
            .collect()
    }

    /// The cells of a data row: the columns given, the others empty.
    fn data_row(values: &[(&str, &str)]) -> Vec<String> {
        let header = header();
        let mut row = vec![String::new(); header.len()];
        for (column, value) in values {
            let index = header
                .iter()
                .position(|name| name == column)
                .unwrap_or_else(|| panic!("no column {column}"));
            row[index] = value.to_string();
        }
        row
    }

    /// A workbook with a notes sheet and the `Lista PMC` sheet with `rows`
    /// after `notes` rows of notes.
    fn workbook_of(notes: usize, rows: &[Vec<String>]) -> Vec<u8> {
        let note = "Secretaria Executiva - CMED".to_string();
        let mut sheet: Vec<Vec<String>> = Vec::new();
        for _ in 0..notes {
            sheet.push(vec![String::new(), note.clone()]);
        }
        sheet.push(header());
        sheet.extend(rows.iter().cloned());
        let cells: Vec<Vec<Cell>> = sheet
            .iter()
            .map(|row| {
                row.iter()
                    .map(|text| {
                        if text.is_empty() {
                            Cell::Empty
                        } else {
                            Cell::Text(text)
                        }
                    })
                    .collect()
            })
            .collect();
        let refs: Vec<&[Cell]> = cells.iter().map(Vec::as_slice).collect();
        workbook(&[("Cabeçalho", &[&[Cell::Text("notas")]]), (SHEET, &refs)])
    }

    fn real_hash() -> String {
        sheet_header_sha256(&canonical_sheet_header(SOURCE, &header()).0)
    }

    fn checks_of<'a>(hash: &'a str, min_rows: usize, max_per_registration: usize) -> Checks<'a> {
        Checks {
            header: Some(hash),
            min_rows,
            max_per_registration,
        }
    }

    fn read(bytes: &[u8]) -> Result<PmcList, BoxError> {
        read_pmc_with(
            bytes,
            &CMED_PMC_WORKBOOK,
            &checks_of(&real_hash(), 0, CMED_PMC_MAX_PER_REGISTRATION),
        )
    }

    fn error_of(result: Result<PmcList, BoxError>) -> String {
        match result {
            Ok(_) => panic!("expected an error"),
            Err(error) => error.to_string(),
        }
    }

    fn baycuten() -> Vec<String> {
        data_row(&[
            ("SUBSTÂNCIA", "21-ACETATO DE DEXAMETASONA;CLOTRIMAZOL"),
            ("CÓDIGO GGREM", "538912020009303"),
            ("REGISTRO", "1705600230032"),
            ("EAN 1", "7891106000956"),
            ("EAN 2", "    -     "),
            ("EAN 3", "    -     "),
            (
                "APRESENTAÇÃO",
                "10 MG/G + 0,443 MG/G CREM DERM CT BG AL X 40 G",
            ),
            ("PMC Sem Impostos", "37,93"),
            ("PMC 18 %", "46,82"),
            ("RESTRIÇÃO HOSPITALAR", "Não"),
            ("ICMS 0%", "Não"),
        ])
    }

    #[test]
    fn the_header_fixture_is_the_one_the_code_records() {
        // The last column name ends in a no-break space, and `read` keeps it.
        assert!(header().last().unwrap().ends_with('\u{a0}'));
        assert_eq!(header().len(), 74);
        assert_eq!(
            real_hash(),
            "09694337ad25f69e19dbc9d37dc4e70decc82c9b7b9b8798572a7b7e9528c458"
        );
        assert_eq!(real_hash(), expected_sheet_header_sha256(SOURCE));
    }

    #[test]
    fn a_presentation_is_read_with_its_codes_and_its_prices() {
        let list = read(&workbook_of(0, &[baycuten()])).unwrap();
        assert_eq!(list.rows.len(), 1);
        let row = &list.rows[0];
        assert_eq!(row.registration, "1705600230032");
        assert_eq!(row.ggrem.as_deref(), Some("538912020009303"));
        assert_eq!(row.ean.as_deref(), Some("7891106000956"));
        assert!(row.additional_eans.is_empty());
        assert_eq!(
            row.description,
            "10 MG/G + 0,443 MG/G CREM DERM CT BG AL X 40 G"
        );
        assert_eq!(row.substance, "21-ACETATO DE DEXAMETASONA;CLOTRIMAZOL");
        assert_eq!(row.hospital_restricted, Some(false));
        assert_eq!(row.icms_exempt, Some(false));
        let price = |key: &str| row.pmc.iter().find(|(name, _)| *name == key).unwrap().1;
        assert_eq!(price("without_taxes"), Some(3793));
        assert_eq!(price("icms_18"), Some(4682));
        assert_eq!(price("icms_12"), None);
    }

    #[test]
    fn the_header_is_found_after_notes_and_only_in_the_first_rows() {
        let after_notes = read(&workbook_of(2, &[baycuten()])).unwrap();
        assert_eq!(after_notes.rows.len(), 1);
        let first_row = read(&workbook_of(0, &[baycuten()])).unwrap();
        assert_eq!(first_row.rows, after_notes.rows);
        let error = error_of(read(&workbook_of(40, &[baycuten()])));
        assert!(
            error.contains("SUBSTÂNCIA") && error.contains("32"),
            "{error}"
        );
    }

    #[test]
    fn the_sheet_has_to_be_named_exactly_and_the_error_lists_the_sheets() {
        let cells = [Cell::Text("x")];
        let bytes = workbook(&[("Cabeçalho", &[&cells]), ("Lista PMVG", &[&cells])]);
        let error = error_of(read(&bytes));
        assert!(
            error.contains("Lista PMC")
                && error.contains("Cabeçalho")
                && error.contains("Lista PMVG"),
            "{error}"
        );
    }

    /// The header of the list with the year column named `year_cell`.
    fn workbook_with_year_cell(year_cell: &str) -> Vec<u8> {
        let mut named = header();
        let year = named
            .iter()
            .position(|name| name.starts_with("COMERCIALIZA"))
            .unwrap();
        named[year] = year_cell.to_string();
        let cells: Vec<Cell> = named.iter().map(|text| Cell::Text(text)).collect();
        workbook(&[(SHEET, &[&cells, &data_cells(&named)])])
    }

    /// A data row (a presentation) for the header `named`.
    fn data_cells(named: &[String]) -> Vec<Cell<'static>> {
        let registration = named.iter().position(|name| name == "REGISTRO").unwrap();
        (0..named.len())
            .map(|index| {
                if index == registration {
                    Cell::Text("1705600230032")
                } else {
                    Cell::Empty
                }
            })
            .collect()
    }

    #[test]
    fn the_year_in_the_commercialization_column_is_read_and_reported_not_refused() {
        // The list of 2026-11-09 says 2025; the next year must not stop the catalog.
        for year in [
            "COMERCIALIZAÇÃO 2025",
            "COMERCIALIZAÇÃO 2026",
            "COMERCIALIZAÇÃO 1999",
        ] {
            let list = read(&workbook_with_year_cell(year)).unwrap();
            assert_eq!(list.variable_header, [year]);
            assert_eq!(list.rows.len(), 1);
        }
    }

    #[test]
    fn a_header_that_is_not_the_recorded_one_refuses_the_source() {
        // A column that was renamed is refused, and so is a variation of the
        // year column that is not the declared one.
        for renamed in [
            "COMERCIALIZAÇÃO 26",
            "COMERCIALIZAÇÃO 2026 ",
            "COMERCIALIZACAO 2026",
            "COMERCIALIZAÇÃO",
        ] {
            let error = error_of(read(&workbook_with_year_cell(renamed)));
            assert!(
                error.contains("cabeçalho da planilha diferente do esperado")
                    && error.contains(&format!("esperado {}", real_hash()))
                    && error.contains("SHEET_HEADER_SHA256"),
                "{renamed}: {error}"
            );
        }
        let mut renamed = header();
        renamed[1].push('X');
        let cells: Vec<Cell> = renamed.iter().map(|text| Cell::Text(text)).collect();
        let error = error_of(read(&workbook(&[(SHEET, &[&cells])])));
        assert!(error.contains("cabeçalho da planilha diferente do esperado"));
        // Without a hash to hold the header to, a missing column is still an error.
        let mut missing = header();
        missing.retain(|name| name != "REGISTRO");
        let cells: Vec<Cell> = missing.iter().map(|text| Cell::Text(text)).collect();
        let bytes = workbook(&[(SHEET, &[&cells])]);
        let error = error_of(read_pmc_with(
            &bytes,
            &CMED_PMC_WORKBOOK,
            &Checks {
                header: None,
                min_rows: 0,
                max_per_registration: CMED_PMC_MAX_PER_REGISTRATION,
            },
        ));
        assert!(error.contains("REGISTRO"), "{error}");
    }

    #[test]
    fn a_list_below_the_floor_of_presentations_is_refused() {
        let hash = real_hash();
        let read_with = |bytes: &[u8], min_rows: usize| {
            read_pmc_with(
                bytes,
                &CMED_PMC_WORKBOOK,
                &checks_of(&hash, min_rows, CMED_PMC_MAX_PER_REGISTRATION),
            )
        };
        // The list that is only its header, and the one whose registrations are
        // all unusable, have no presentation.
        let empty = workbook_of(0, &[]);
        let unusable = workbook_of(0, &[data_row(&[("REGISTRO", "-")])]);
        let one = workbook_of(0, &[baycuten()]);
        for bytes in [&empty, &unusable] {
            let error = error_of(read_with(bytes, 1));
            assert!(
                error.contains("abaixo do piso de 1") && error.contains("a fonte foi recusada"),
                "{error}"
            );
        }
        assert!(read_with(&one, 1).is_ok());
        let error = error_of(read_with(&one, 2));
        assert!(
            error.contains("tem 1 apresentações") && error.contains("piso de 2"),
            "{error}"
        );
        // The floor of the code is 10.000, well under the 26.693 of the list of
        // 2026-11-09, and refuses a list of one presentation.
        assert_eq!(CMED_PMC_MIN_ROWS, 10_000);
        let error = error_of(read_pmc(&workbook_of(0, &[baycuten()])));
        assert!(error.contains("abaixo do piso de 10000"), "{error}");
    }

    #[test]
    fn a_registration_with_too_many_presentations_is_refused() {
        let hash = real_hash();
        let row = |registration: &str| data_row(&[("REGISTRO", registration)]);
        let read_with = |rows: &[Vec<String>], max: usize| {
            read_pmc_with(
                &workbook_of(0, rows),
                &CMED_PMC_WORKBOOK,
                &checks_of(&hash, 0, max),
            )
        };
        // The presentations of one registration are counted by its 9 first digits.
        let same = [
            row("1705600230032"),
            row("1705600230032"),
            row("1705600230049"),
        ];
        assert_eq!(read_with(&same, 3).unwrap().rows.len(), 3);
        let error = error_of(read_with(&same, 2));
        assert!(
            error.contains("apresentações de um mesmo registro") && error.contains("3 > 2"),
            "{error}"
        );
        // Another registration does not add to it.
        let other = [
            row("1705600230032"),
            row("1705600240032"),
            row("1705600250032"),
        ];
        assert_eq!(read_with(&other, 1).unwrap().rows.len(), 3);
        // The most the list of 2026-11-09 has in a registration is 57
        // (`125680195`): the limit is 4,49 times that.
        assert_eq!(CMED_PMC_MAX_PER_REGISTRATION, 256);
        const { assert!(CMED_PMC_MAX_PER_REGISTRATION >= 4 * 57) };
    }

    #[test]
    fn prices_are_read_in_the_brazilian_format() {
        let price_of = |text: &str| -> (Option<u64>, usize) {
            let row = data_row(&[("REGISTRO", "1705600230032"), ("PMC Sem Impostos", text)]);
            let list = read(&workbook_of(0, &[row])).unwrap();
            (list.rows[0].pmc[0].1, list.unparsed_prices)
        };
        assert_eq!(price_of("1.234,56"), (Some(123_456), 0));
        assert_eq!(price_of("54,23"), (Some(5423), 0));
        // The asterisk of the presentations exempt from ICMS is not part of the number.
        assert_eq!(price_of("54,23*"), (Some(5423), 0));
        assert_eq!(price_of(""), (None, 0));
        assert_eq!(price_of("abc"), (None, 1));
        assert_eq!(price_of("1,2,3"), (None, 1));
    }

    #[test]
    fn a_price_is_an_integer_number_of_cents_read_from_the_text() {
        let price_of = |text: &str| -> (Option<u64>, usize) {
            let row = data_row(&[("REGISTRO", "1705600230032"), ("PMC Sem Impostos", text)]);
            let list = read(&workbook_of(0, &[row])).unwrap();
            (list.rows[0].pmc[0].1, list.unparsed_prices)
        };
        // Two decimals are the cents as written.
        assert_eq!(price_of("1927,21"), (Some(192_721), 0));
        assert_eq!(price_of("1.927,21"), (Some(192_721), 0));
        assert_eq!(price_of("0,78"), (Some(78), 0));
        assert_eq!(price_of("0,05"), (Some(5), 0));
        assert_eq!(price_of("4165571,76*"), (Some(416_557_176), 0));
        // No decimals: whole reais.
        assert_eq!(price_of("12"), (Some(1200), 0));
        assert_eq!(price_of("0"), (Some(0), 0));
        // One decimal is tenths of a real: 1,5 is R$ 1,50.
        assert_eq!(price_of("1,5"), (Some(150), 0));
        assert_eq!(price_of("1,05"), (Some(105), 0));
        assert_eq!(price_of("0,1"), (Some(10), 0));
        // More than two decimals are not cents: not a price, counted.
        for text in ["1,234", "1,500", "0,001", "54,230"] {
            assert_eq!(price_of(text), (None, 1), "{text}");
        }
        // The dot is not a decimal point.
        assert_eq!(price_of("54.23"), (None, 1));
    }

    #[test]
    fn a_dot_is_only_a_thousands_separator_never_a_decimal_point() {
        let price_of = |text: &str| -> (Option<u64>, usize) {
            let row = data_row(&[("REGISTRO", "1705600230032"), ("PMC Sem Impostos", text)]);
            let list = read(&workbook_of(0, &[row])).unwrap();
            (list.rows[0].pmc[0].1, list.unparsed_prices)
        };
        // The list writes 4 or more integer digits both with and without the
        // separator (`9211,18` is in the real list, 71.542 times).
        assert_eq!(price_of("9211,18"), (Some(921_118), 0));
        assert_eq!(price_of("9.211,18"), (Some(921_118), 0));
        assert_eq!(price_of("1.234"), (Some(123_400), 0));
        assert_eq!(price_of("1.234.567,5"), (Some(123_456_750), 0));
        assert_eq!(price_of("1234"), (Some(123_400), 0));
        // A dot that does not separate groups of three digits is not a price:
        // `54.23` used to be read as 5423.
        for text in [
            "54.23",
            "1234.56",
            "1.23",
            "12.34.56",
            "1.2345",
            ".5",
            "5.",
            "1.234,5.6",
            "+5",
            "-5",
            "1e3",
            "NaN",
            "inf",
            "0x10",
            "٣٣,١٢",
            "5 4,23",
        ] {
            assert_eq!(price_of(text), (None, 1), "{text}");
        }
    }

    #[test]
    fn a_price_that_is_not_finite_negative_or_enormous_is_no_price_and_is_counted() {
        let digits = "9".repeat(400);
        let price_of = |text: &str| -> (Option<u64>, usize) {
            let row = data_row(&[("REGISTRO", "1705600230032"), ("PMC Sem Impostos", text)]);
            let list = read(&workbook_of(0, &[row])).unwrap();
            (list.rows[0].pmc[0].1, list.unparsed_prices)
        };
        // 400 digits overflow the integer; the ceiling is R$ 50 million
        // (5.000.000.000 cents), 11 times the highest price of the list of
        // 2026-11-09 (R$ 4.436.063,11).
        assert_eq!(price_of(&digits), (None, 1));
        assert_eq!(price_of(&format!("{digits},99")), (None, 1));
        assert_eq!(price_of("18446744073709551616"), (None, 1));
        assert_eq!(price_of("184467440737095516,15"), (None, 1));
        assert_eq!(price_of("50000000,00"), (Some(5_000_000_000), 0));
        assert_eq!(price_of("50.000.000,01"), (None, 1));
        assert_eq!(price_of("50000001"), (None, 1));
        assert_eq!(price_of("4.436.063,11"), (Some(443_606_311), 0));
        assert_eq!(price_of("0,00"), (Some(0), 0));
        // The same for the cells that are numbers (or are not text at all).
        for (cell, expected) in [
            (Data::Float(1234.5), Some(123_450)),
            (Data::Float(54.23), Some(5423)),
            (Data::Float(4_436_063.11), Some(443_606_311)),
            (Data::Float(0.0), Some(0)),
            (Data::Float(1.005), None),
            (Data::Float(0.001), None),
            (Data::Int(54), Some(5400)),
            (Data::Float(f64::NAN), None),
            (Data::Float(f64::INFINITY), None),
            (Data::Float(f64::NEG_INFINITY), None),
            (Data::Float(-0.01), None),
            (Data::Float(1.0e300), None),
            (Data::Float(50_000_000.0), Some(5_000_000_000)),
            (Data::Float(50_000_000.01), None),
            (Data::Int(-3), None),
            (Data::Int(50_000_000), Some(5_000_000_000)),
            (Data::Int(50_000_001), None),
            (Data::Int(i64::MAX), None),
            (Data::Bool(true), None),
            (Data::Error(calamine::CellErrorType::Div0), None),
        ] {
            let found = match price(&cell) {
                Price::Cents(value) => Some(value),
                Price::Empty | Price::Invalid(_) => None,
            };
            assert_eq!(found, expected, "{cell:?}");
            assert_eq!(
                matches!(price(&cell), Price::Invalid(_)),
                expected.is_none(),
                "{cell:?}"
            );
        }
        assert!(matches!(price(&Data::Empty), Price::Empty));
    }

    #[test]
    fn a_numeric_price_cell_is_used_as_the_number_it_is() {
        let header = header();
        let column = header.iter().position(|name| name == "PMC 18 %").unwrap();
        let registration = header.iter().position(|name| name == "REGISTRO").unwrap();
        let cells: Vec<Cell> = (0..header.len())
            .map(|index| match index {
                i if i == column => Cell::Number(1234.5),
                i if i == registration => Cell::Text("1705600230032"),
                _ => Cell::Empty,
            })
            .collect();
        let head: Vec<Cell> = header.iter().map(|text| Cell::Text(text)).collect();
        let bytes = workbook(&[(SHEET, &[&head, &cells])]);
        let list = read(&bytes).unwrap();
        let price = list.rows[0]
            .pmc
            .iter()
            .find(|(key, _)| *key == "icms_18")
            .unwrap()
            .1;
        assert_eq!(price, Some(123_450));
        assert_eq!(list.unparsed_prices, 0);
    }

    #[test]
    fn unparsed_prices_are_counted_with_a_few_examples() {
        let rows = (0..12)
            .map(|index| {
                data_row(&[
                    ("REGISTRO", "1705600230032"),
                    ("PMC 18 %", &format!("preço {index}")),
                ])
            })
            .collect::<Vec<_>>();
        let list = read(&workbook_of(0, &rows)).unwrap();
        assert_eq!(list.unparsed_prices, 12);
        assert_eq!(list.unparsed_examples.len(), 10);
        assert_eq!(list.unparsed_examples[0], "PMC 18 %: preço 0");
    }

    #[test]
    fn a_registration_that_is_not_thirteen_digits_is_left_out_and_counted() {
        let with = |registration: &str| data_row(&[("REGISTRO", registration), ("PRODUTO", "X")]);
        let list = read(&workbook_of(
            0,
            &[
                with("1705600230032"),
                with("-"),
                with(""),
                with("170560023003"),
                with("17056002300321"),
                with("17056002300A2"),
                with(" 1705600230033 "),
            ],
        ))
        .unwrap();
        let kept = list
            .rows
            .iter()
            .map(|row| row.registration.as_str())
            .collect::<Vec<_>>();
        assert_eq!(kept, ["1705600230032", "1705600230033"]);
        assert_eq!(list.ignored_registrations, 5);
        assert_eq!(list.ignored_examples.len(), 5);
        assert_eq!(list.ignored_examples[0], "-");
    }

    #[test]
    fn the_markers_of_an_absent_ean_are_not_codes() {
        let row = data_row(&[
            ("REGISTRO", "1705600230032"),
            ("EAN 1", "7891106000956"),
            ("EAN 2", "7891106000957"),
            ("EAN 3", "    -     "),
        ]);
        let none = data_row(&[
            ("REGISTRO", "1705600230032"),
            ("EAN 1", "-"),
            ("EAN 2", "    -     "),
            ("EAN 3", ""),
        ]);
        let list = read(&workbook_of(0, &[row, none])).unwrap();
        assert_eq!(list.rows[0].ean.as_deref(), Some("7891106000956"));
        assert_eq!(list.rows[0].additional_eans, ["7891106000957"]);
        assert_eq!(list.rows[1].ean, None);
        assert!(list.rows[1].additional_eans.is_empty());
        assert_eq!(list.rows[1].ggrem, None);
    }

    #[test]
    fn yes_and_no_are_the_only_known_answers() {
        let flag = |hospital: &str, exempt: &str| {
            let row = data_row(&[
                ("REGISTRO", "1705600230032"),
                ("RESTRIÇÃO HOSPITALAR", hospital),
                ("ICMS 0%", exempt),
            ]);
            let list = read(&workbook_of(0, &[row])).unwrap();
            (list.rows[0].hospital_restricted, list.rows[0].icms_exempt)
        };
        assert_eq!(flag("Sim", "Não"), (Some(true), Some(false)));
        assert_eq!(flag("Não", "Sim"), (Some(false), Some(true)));
        assert_eq!(flag("", "talvez"), (None, None));
    }

    #[test]
    fn the_pmc_object_has_the_26_keys_in_the_order_of_the_adr() {
        let list = read(&workbook_of(0, &[baycuten()])).unwrap();
        let keys = list.rows[0]
            .pmc
            .iter()
            .map(|(key, _)| *key)
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            [
                "without_taxes",
                "icms_0",
                "icms_12",
                "icms_12_alc",
                "icms_17",
                "icms_17_alc",
                "icms_17_5",
                "icms_17_5_alc",
                "icms_18",
                "icms_18_alc",
                "icms_19",
                "icms_19_alc",
                "icms_19_5",
                "icms_19_5_alc",
                "icms_20",
                "icms_20_alc",
                "icms_20_5",
                "icms_20_5_alc",
                "icms_21",
                "icms_21_alc",
                "icms_22",
                "icms_22_alc",
                "icms_22_5",
                "icms_22_5_alc",
                "icms_23",
                "icms_23_alc"
            ]
        );
        // Every key reads the column it names: the list has the 26, no more, in that order.
        let columns = header()
            .into_iter()
            .filter(|name| name.starts_with("PMC"))
            .collect::<Vec<_>>();
        assert_eq!(
            columns,
            PMC_COLUMNS
                .iter()
                .map(|(_, column)| column.to_string())
                .collect::<Vec<_>>()
        );
    }

    /// What the real list of the CMED measures against the limits: run with
    /// `CATALOGO_CMED_PMC=<xlsx> cargo test --release -- --ignored --nocapture --exact
    /// cmed::tests::pmc_list_is_within_its_limits_and_hash` (`--exact`, because the
    /// test of the saved CMED page in `downloads` also has `pmc_list` in its name).
    #[test]
    #[ignore = "needs the real list: CATALOGO_CMED_PMC=<path to lista_pmc_*.xlsx>"]
    fn pmc_list_is_within_its_limits_and_hash() {
        use crate::source_limits::{ZipLimits, open_zip};
        use std::io::Read;
        let path = std::env::var("CATALOGO_CMED_PMC").expect("CATALOGO_CMED_PMC");
        let bytes = std::fs::read(path).unwrap();
        let limits = &CMED_PMC_WORKBOOK;

        // The container.
        let huge = ZipLimits {
            max_entries: usize::MAX,
            max_entry_bytes: u64::MAX / 2,
            max_total_bytes: u64::MAX / 2,
        };
        let mut archive = open_zip(&bytes, &huge, SOURCE).unwrap();
        let (mut largest, mut total, mut shared, mut other) = (0u64, 0u64, 0u64, 0u64);
        let entries = archive.len();
        for index in 0..entries {
            let mut entry = archive.by_index(index).unwrap();
            let name = entry.name().to_owned();
            let mut size = 0u64;
            let mut buffer = [0u8; 1 << 16];
            loop {
                let read = entry.read(&mut buffer).unwrap();
                if read == 0 {
                    break;
                }
                size += read as u64;
            }
            largest = largest.max(size);
            total += size;
            if name == "xl/sharedStrings.xml" {
                shared = size;
            } else if !name.starts_with("xl/worksheets/sheet") {
                other = other.max(size);
            }
        }
        println!(
            "zip: {entries} entries, largest {largest}, total {total}, sharedStrings {shared}, largest other part {other}"
        );

        // The sheet, read without the limits of the box, to measure it.
        let roomy = WorkbookLimits {
            zip: huge,
            sheets: crate::source_limits::SheetLimits {
                max_sheets: 8,
                max_rows: 10_000_000,
                max_columns: 10_000,
                max_box_cells: 1_000_000_000,
                max_cells: 1_000_000_000,
                max_cell_chars: 32_767,
                max_text_bytes: 1 << 40,
            },
            max_shared_strings_bytes: u64::MAX / 2,
            max_part_bytes: u64::MAX / 2,
        };
        let mut workbook = open_xlsx(&bytes, SOURCE, &roomy).unwrap();
        let mut budget = SheetBudget::new(SOURCE, &roomy.sheets);
        let range = read_sheet(&mut workbook, SHEET, &mut budget).unwrap();
        let (height, width) = (range.height() as u64, range.width() as u64);
        let cells = range
            .cells()
            .filter(|(_, _, cell)| !matches!(cell, Data::Empty))
            .count() as u64;
        let text: u64 = range
            .cells()
            .map(|(_, _, cell)| {
                if let Data::String(text) = cell {
                    text.len() as u64
                } else {
                    0
                }
            })
            .sum();
        println!(
            "sheet: {height} rows, {width} columns, box {}, {cells} cells, {text} bytes of text",
            height * width
        );

        // The types of the cells that are parsed as numbers or as codes.
        let header = header();
        let mut kinds: std::collections::BTreeMap<String, std::collections::BTreeMap<&str, u64>> =
            Default::default();
        for name in std::iter::once("REGISTRO").chain(PMC_COLUMNS.iter().map(|(_, name)| *name)) {
            let column = header
                .iter()
                .position(|candidate| candidate == name)
                .unwrap();
            for row in range.rows().skip(1) {
                let kind = match &row[column] {
                    Data::String(_) => "string",
                    Data::Empty => "empty",
                    Data::Float(_) => "float",
                    Data::Int(_) => "int",
                    _ => "other",
                };
                *kinds
                    .entry(name.to_string())
                    .or_default()
                    .entry(kind)
                    .or_default() += 1;
            }
        }
        let other_than_text: Vec<_> = kinds
            .iter()
            .filter(|(_, counts)| {
                counts
                    .keys()
                    .any(|kind| !matches!(*kind, "string" | "empty"))
            })
            .collect();
        println!("columns with cells that are not text: {other_than_text:?}");
        println!("REGISTRO cell types: {:?}", kinds["REGISTRO"]);

        // The reading itself, under the production limits and the recorded hash.
        let list = read_pmc(&bytes).unwrap();
        println!(
            "rows {}, ignored {} {:?}, unparsed prices {} {:?}",
            list.rows.len(),
            list.ignored_registrations,
            list.ignored_examples,
            list.unparsed_prices,
            list.unparsed_examples
        );
        let margin = |what: &str, measured: u64, limit: u64| {
            println!(
                "{what}: measured {measured}, limit {limit}, margin {:.2}x",
                limit as f64 / measured as f64
            );
            assert!(limit >= 2 * measured, "{what} has less than 2x of margin");
        };
        margin("zip entries", entries as u64, limits.zip.max_entries as u64);
        margin("zip largest entry", largest, limits.zip.max_entry_bytes);
        margin("zip total", total, limits.zip.max_total_bytes);
        margin("sharedStrings", shared, limits.max_shared_strings_bytes);
        margin(
            "largest part that is not a sheet",
            other,
            limits.max_part_bytes,
        );
        let declared = open_xlsx(&bytes, SOURCE, limits)
            .unwrap()
            .sheet_names()
            .len();
        margin(
            "sheets declared",
            declared as u64,
            limits.sheets.max_sheets as u64,
        );
        let mut per_registration: HashMap<&str, u64> = HashMap::new();
        for row in &list.rows {
            *per_registration.entry(&row.registration[..9]).or_default() += 1;
        }
        let most = per_registration.values().copied().max().unwrap_or(0);
        println!("most presentations in one registration: {most}");
        margin(
            "presentations per registration",
            most,
            CMED_PMC_MAX_PER_REGISTRATION as u64,
        );
        // The floor is below the list, with 2,67 times to spare.
        println!(
            "rows read {}, floor {CMED_PMC_MIN_ROWS}: the list is {:.2}x the floor",
            list.rows.len(),
            list.rows.len() as f64 / CMED_PMC_MIN_ROWS as f64
        );
        assert!(list.rows.len() >= 2 * CMED_PMC_MIN_ROWS);
        margin("rows", height, limits.sheets.max_rows);
        margin("columns", width, limits.sheets.max_columns);
        margin("box", height * width, limits.sheets.max_box_cells);
        margin("cells", cells, limits.sheets.max_cells);
        // Every cell of text read counts its bytes, a shared string once per use.
        margin("text", text, limits.sheets.max_text_bytes);
    }
}
