//! Limits and guarded readers for every external source (ADR 0005).
//!
//! Anything that comes from outside the process (a download, a preserved
//! source or a spreadsheet inside one) is measured here before it is
//! materialized in memory. A source over a limit fails alone, with a message
//! that names the source, the limit and the value found.
//!
//! Outside this module no code may open a workbook or a ZIP archive of a
//! source, nor read an HTTP body without a limit or parse HTML of a source.
//! Beside the limits of units (rows, columns, cells) the readers keep a budget
//! of the bytes they materialize ([`ByteBudget`]), because text copied per
//! unit is what a unit limit does not bound.
//!
//! The limits are fixed in the code. Each one is documented with what was
//! measured in the real sources (2026-11-11, the DCB on 2026-11-30, the medicine
//! files also on 2026-12-04) and, apart from it, the limit. The margin over
//! the real source is at least 4.5 times, except for the byte limits of the
//! two medicine files, which are twice their size on 2026-12-04 (see
//! `DOWNLOAD_LIMITS`), and for the workbook limits of the PMC list of the CMED,
//! which are 2,08 to 2,76 times what it measures, and 4,9 times for the entries
//! (see `CMED_PMC_WORKBOOK`). See the README; when a real source grows past its
//! limit, raise it here in a new release.

use crate::log_text::log_text;
use calamine::{Cell, Data, Range, Reader, Xlsx, XlsxError};
use scraper::Html;
use std::{
    error::Error,
    fmt,
    io::{Cursor, Read},
    time::{Duration, Instant},
};
use zip::ZipArchive;

pub type BoxError = Box<dyn Error>;

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;
const GIB: u64 = 1024 * MIB;

/// A source went over one of its limits.
///
/// `Debug` prints the same text as `Display`: errors are often shown with
/// `{:?}`, and the limit message must stay readable there.
#[derive(Clone, PartialEq, Eq)]
pub struct LimitExceeded {
    pub source: String,
    pub what: &'static str,
    pub found: u64,
    pub limit: u64,
    /// The reference size the limit was derived from, when it is a download
    /// limit of a source that has one.
    pub reference: Option<Reference>,
}

impl LimitExceeded {
    pub fn new(source: &str, what: &'static str, found: u64, limit: u64) -> Self {
        Self {
            source: log_text(source),
            what,
            found,
            limit,
            reference: None,
        }
    }

    /// A limit of bytes of the source `name`.
    ///
    /// When `limit` is the one of the table and the source has a reference
    /// size, the message says the limit is twice that size.
    pub fn download(name: &str, what: &'static str, found: u64, limit: u64) -> Self {
        let mut error = Self::new(name, what, found, limit);
        error.reference = DOWNLOAD_LIMITS
            .iter()
            .find(|(known, table_limit, _)| *known == name && *table_limit == limit)
            .and_then(|(_, _, reference)| *reference);
        error
    }
}

impl fmt::Display for LimitExceeded {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Fonte {}: {} excede o teto ({} > {})",
            self.source, self.what, self.found, self.limit
        )?;
        if let Some(reference) = &self.reference {
            write!(
                formatter,
                "; o teto é 2× o tamanho de referência ({} bytes em {})",
                reference.bytes, reference.date
            )?;
        }
        write!(formatter, "; os tetos ficam em src/source_limits.rs")
    }
}

impl fmt::Debug for LimitExceeded {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl Error for LimitExceeded {}

/// Bytes allowed for what locates a source or answers the MAPA, apart from the
/// pages of the DCB ([`HTML_PAGE_LIMIT`]): the GitHub directory listing
/// (measured: 6.387 bytes), the MAPA responses and the error previews. Limit:
/// 8 MiB.
pub const DISCOVERY_LIMIT: u64 = 8 * MIB;

/// Limit of a source whose name is not in the table.
pub const DEFAULT_DOWNLOAD_LIMIT: u64 = 64 * MIB;

/// The size a download limit was derived from, and when it was measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reference {
    pub bytes: u64,
    pub date: &'static str,
}

/// Twice `bytes`, rounded up to whole MiB.
const fn twice_in_mib(bytes: u64) -> u64 {
    (2 * bytes).div_ceil(MIB) * MIB
}

const REFERENCE_2026_12_04_CONSULTATION: Reference = Reference {
    bytes: 115_190_840,
    date: "2026-12-04",
};
/// The PMC list of the CMED of 2026-11-09 (`Content-Length` on 2026-12-04).
const REFERENCE_2026_12_04_PMC: Reference = Reference {
    bytes: 12_844_990,
    date: "2026-12-04",
};

/// Limits of bytes per source name, with the real size measured on
/// 2026-11-11 (the DCB on 2026-11-30) in the comment.
const DOWNLOAD_LIMITS: &[(&str, u64, Option<Reference>)] = &[
    // 230,0 MB
    ("cosmetics", GIB, None),
    // The two medicine files (the consultation and the PMC list) are held to
    // twice the size measured on 2026-12-04 (Content-Length), rounded up to
    // whole MiB: if a file grows past that, the source is refused and the
    // message says so. The consultation of 2026-11-11 (114,9 MB) fits.
    (
        "medicines_consultation",
        twice_in_mib(REFERENCE_2026_12_04_CONSULTATION.bytes),
        Some(REFERENCE_2026_12_04_CONSULTATION),
    ),
    // The PMC list of 2026-11-09, 12,8 MB.
    (
        "medicines_pmc",
        twice_in_mib(REFERENCE_2026_12_04_PMC.bytes),
        Some(REFERENCE_2026_12_04_PMC),
    ),
    // 2,2 MB, 1,1 MB and 1,3 MB
    ("sigtap", 64 * MIB, None),
    ("ans_tuss_sigtap", 64 * MIB, None),
    ("mapa_veterinary_pharmaceutical_products", 64 * MIB, None),
    // 0,58 MB
    ("dcb", 32 * MIB, None),
    // 10,27 MB: the deaths tables of the SIM, with the CNV of the CID-10
    ("cid10_sim", 48 * MIB, None),
    // 306 KB: the CID-10 of 2008 in CSV
    ("cid10_datasus_2008", 2 * MIB, None),
    // 1,17 MB: the 239 pages of the TUSS 22 of the OCL of the ANS, joined and
    // preserved as one JSON document (2026-12-08). Each page is held to
    // `OCL_PAGE_LIMIT` and the number of pages to `OCL_MAX_PAGES`.
    ("ans_tuss22", 8 * MIB, None),
    // 0,37 MB (the page of the Portaria is parsed as HTML, so it is held to a
    // small size) and 20 KB
    ("portaria_344", 2 * MIB, None),
    ("cannabis", 16 * MIB, None),
];

/// Bytes allowed for one page of the TUSS 22 in the OCL of the ANS (25 concepts
/// each). Measured: 6.678 bytes the largest of the 239 (2026-12-08). Limit:
/// 256 KiB.
pub const OCL_PAGE_LIMIT: u64 = 256 * KIB;

/// Pages of the TUSS 22 the program asks for: 239 on 2026-12-08 (5.969 concepts,
/// 25 each). Limit: 300, which is 7.500 concepts.
pub const OCL_MAX_PAGES: u64 = 300;

/// Bytes allowed for the page of the CMED where the link of the PMC list is
/// found. Measured: 467.203 bytes (2026-12-04). Limit: 4 MiB, which is 9 times
/// that: the page is not held to the 2× rule, and 1 MiB would leave only 2,2×.
pub const CMED_PAGE_LIMIT: u64 = 4 * MIB;

/// Limit of bytes for the source `name`: for the download, for the reuse of a
/// preserved file and for what the MAPA export returns.
pub fn download_limit(name: &str) -> u64 {
    DOWNLOAD_LIMITS
        .iter()
        .find(|(known, _, _)| *known == name)
        .map_or(DEFAULT_DOWNLOAD_LIMIT, |(_, limit, _)| *limit)
}

/// Reads at most `limit` bytes. A declared `content_length` over the limit
/// fails before reading, and a body that grows past it fails as soon as it
/// does.
pub fn read_bounded(
    reader: impl Read,
    content_length: Option<u64>,
    limit: u64,
    source: &str,
) -> Result<Vec<u8>, BoxError> {
    if let Some(declared) = content_length.filter(|declared| *declared > limit) {
        return Err(LimitExceeded::download(
            source,
            "bytes declarados (Content-Length)",
            declared,
            limit,
        )
        .into());
    }
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(LimitExceeded::download(
            source,
            "bytes recebidos (ao menos)",
            bytes.len() as u64,
            limit,
        )
        .into());
    }
    Ok(bytes)
}

/// Body of an HTTP response with a limit of bytes.
pub fn bounded_bytes(
    response: reqwest::blocking::Response,
    limit: u64,
    source: &str,
) -> Result<Vec<u8>, BoxError> {
    let content_length = response.content_length();
    read_bounded(response, content_length, limit, source)
}

/// Body of an HTTP response as text, with a limit of bytes. It decodes like
/// `Response::text`: by the charset of the `Content-Type` header, UTF-8 when
/// there is none or it is unknown.
pub fn bounded_text(
    response: reqwest::blocking::Response,
    limit: u64,
    source: &str,
) -> Result<String, BoxError> {
    let charset = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(charset_of)
        .map(str::to_owned);
    let bytes = bounded_bytes(response, limit, source)?;
    Ok(decode_text(&bytes, charset.as_deref()))
}

fn decode_text(bytes: &[u8], charset: Option<&str>) -> String {
    let encoding = charset
        .and_then(|label| encoding_rs::Encoding::for_label(label.as_bytes()))
        .unwrap_or(encoding_rs::UTF_8);
    encoding.decode(bytes).0.into_owned()
}

/// The `charset` parameter of a `Content-Type` value, without quotes.
fn charset_of(content_type: &str) -> Option<&str> {
    content_type.split(';').skip(1).find_map(|parameter| {
        let (name, value) = parameter.split_once('=')?;
        name.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| value.trim().trim_matches('"'))
    })
}

/// Bytes allowed for each page of the DCB (collection and item). Measured:
/// 119.645 and 127.781 bytes. Limit: 1 MiB.
pub const HTML_PAGE_LIMIT: u64 = MIB;

/// Time allowed to parse one HTML page. Measured (release): 2 to 13 ms for the
/// pages of the DCB and the Portaria. Limit: 10 s. The parser of the HTML is not linear
/// in the nesting of the elements (200 KB of `<div>` inside each other take
/// seconds, 800 KB take minutes), so the bytes limit is not enough.
pub const HTML_PARSE_LIMIT: Duration = Duration::from_secs(10);

/// Parses an HTML document, in pieces, and fails with `LimitExceeded` when it
/// takes longer than `deadline`.
pub fn parse_html(text: &str, source: &str, deadline: Duration) -> Result<Html, BoxError> {
    parse_html_chunked(text, source, deadline, 16 * 1024)
}

fn parse_html_chunked(
    text: &str,
    source: &str,
    deadline: Duration,
    chunk: usize,
) -> Result<Html, BoxError> {
    use html5ever::{driver, tendril::StrTendril, tendril::TendrilSink};
    // Exactly what `Html::parse_document` does, with the text fed in pieces:
    // the tokenizer of the html5ever is incremental, and the time can be
    // checked between one piece and the next (a thread could not be stopped).
    let mut parser = driver::parse_document(
        scraper::HtmlTreeSink::new(Html::new_document()),
        Default::default(),
    );
    let started = Instant::now();
    let mut rest = text;
    while !rest.is_empty() {
        let mut cut = chunk.max(1).min(rest.len());
        while !rest.is_char_boundary(cut) {
            cut += 1;
        }
        let (piece, tail) = rest.split_at(cut);
        parser.process(StrTendril::from_slice(piece));
        rest = tail;
        let elapsed = started.elapsed();
        if elapsed > deadline {
            return Err(LimitExceeded::new(
                source,
                "tempo de parse de HTML (ms)",
                elapsed.as_millis() as u64,
                deadline.as_millis() as u64,
            )
            .into());
        }
    }
    Ok(parser.finish())
}

/// Limits for the entries of a ZIP archive, measured by decompressing them.
#[derive(Clone, Copy, Debug)]
pub struct ZipLimits {
    pub max_entries: usize,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
}

/// ZIP archives of the SIGTAP and of the ANS. Measured: 87 entries, 34,2 MB in
/// total and 17,6 MB in the largest entry. Limits: 1.000 entries, 256 MiB for
/// an entry and 512 MiB in total.
pub const ARCHIVE: ZipLimits = ZipLimits {
    max_entries: 1000,
    max_entry_bytes: 256 * MIB,
    max_total_bytes: 512 * MIB,
};

/// The ZIP of the deaths tables of the SIM (`OBITOS_CID10_TAB.zip`), which
/// holds many tables besides the CID-10 CNV. Measured: 1.032 entries, 77,9 MB in
/// total and 2,9 MB in the largest entry. Limits: 4.096 entries, 16 MiB for an
/// entry and 384 MiB in total. [`ARCHIVE`] (1.000 entries) would refuse it.
pub const CID10_SIM_ARCHIVE: ZipLimits = ZipLimits {
    max_entries: 4096,
    max_entry_bytes: 16 * MIB,
    max_total_bytes: 384 * MIB,
};

/// XLSX workbooks (DCB, MAPA and the ANS workbook). Measured: 22 entries at
/// most, 11,5 MB in total and 4,15 MB in the largest entry (the shared strings
/// of the MAPA). Limit: 32 MiB for an entry, which is what bounds the shared
/// strings that `Xlsx::new` loads whole, and 64 MiB in total.
pub const WORKBOOK: ZipLimits = ZipLimits {
    max_entries: 1000,
    max_entry_bytes: 32 * MIB,
    max_total_bytes: 64 * MIB,
};

/// Checks the entries of a ZIP archive by decompressing each one without
/// keeping it (see [`open_zip`]).
#[cfg(test)]
pub fn check_zip(bytes: &[u8], limits: &ZipLimits, source: &str) -> Result<(), BoxError> {
    open_zip(bytes, limits, source).map(drop)
}

/// What one entry of a ZIP archive may have once decompressed, and how the
/// error names it.
struct EntryLimit {
    bytes: u64,
    what: &'static str,
}

/// Checks the entries of a ZIP archive by decompressing each one without
/// keeping it and, if they are within the limits, opens it for reading. The
/// size is the one measured, never the declared one: the zip crate does not
/// hold the deflate stream to the size in the header.
pub fn open_zip<'a>(
    bytes: &'a [u8],
    limits: &ZipLimits,
    source: &str,
) -> Result<ZipArchive<Cursor<&'a [u8]>>, BoxError> {
    open_zip_by(bytes, limits, source, &|_| EntryLimit {
        bytes: limits.max_entry_bytes,
        what: "tamanho descompactado (ao menos) de uma entrada do ZIP",
    })
}

/// [`open_zip`] with a limit per entry, given by `limit_of` from the name of the
/// entry. `limits.max_entry_bytes` is not applied by itself here: `limit_of`
/// decides.
fn open_zip_by<'a>(
    bytes: &'a [u8],
    limits: &ZipLimits,
    source: &str,
    limit_of: &dyn Fn(&str) -> EntryLimit,
) -> Result<ZipArchive<Cursor<&'a [u8]>>, BoxError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    if archive.len() > limits.max_entries {
        return Err(LimitExceeded::new(
            source,
            "entradas do ZIP",
            archive.len() as u64,
            limits.max_entries as u64,
        )
        .into());
    }
    let mut total = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let limit = limit_of(entry.name());
        // `take` bounds the work to one byte past the limit.
        let measured = std::io::copy(&mut entry.take(limit.bytes + 1), &mut std::io::sink())?;
        if measured > limit.bytes {
            return Err(LimitExceeded::new(source, limit.what, measured, limit.bytes).into());
        }
        total += measured;
        if total > limits.max_total_bytes {
            return Err(LimitExceeded::new(
                source,
                "tamanho descompactado (ao menos) do ZIP",
                total,
                limits.max_total_bytes,
            )
            .into());
        }
    }
    Ok(ZipArchive::new(Cursor::new(bytes))?)
}

/// Limits for one worksheet and for the workbook that holds it.
#[derive(Clone, Copy, Debug)]
pub struct SheetLimits {
    /// Sheets read from one workbook, and also the most `sheet` elements a
    /// `workbook.xml` may declare (counted before the calamine allocates them).
    pub max_sheets: usize,
    /// Rows of the box that holds the non-empty cells of a sheet.
    pub max_rows: u64,
    /// Columns of that box.
    pub max_columns: u64,
    /// Rows times columns: what the dense `Range` allocates.
    pub max_box_cells: u64,
    /// Non-empty cells of the whole workbook.
    pub max_cells: u64,
    /// Characters of one cell.
    pub max_cell_chars: usize,
    /// Bytes of text the cells of the whole workbook may hold, counting a
    /// shared string every time a cell refers to it (reading copies it).
    pub max_text_bytes: u64,
}

/// Measured: 2, 5 and 1 sheets in the DCB, the ANS and the MAPA; boxes of at
/// most 12.773 rows, 35 columns and 103.220 positions; at most 103.220
/// non-empty cells; at most 5,02 MB of cell text in a workbook (the MAPA, plus
/// 1,9 MB of keys). Limits: the box holds what the dense `Range` allocates (about 32
/// bytes per position), and the text is what reading copies out of the file.
pub const SHEETS: SheetLimits = SheetLimits {
    max_sheets: 64,
    max_rows: 250_000,
    max_columns: 256,
    max_box_cells: 1_000_000,
    max_cells: 2_000_000,
    // The limit of the Excel itself.
    max_cell_chars: 32_767,
    max_text_bytes: 64 * MIB,
};

/// Limits of a workbook: its ZIP container and its sheets.
#[derive(Clone, Copy, Debug)]
pub struct WorkbookLimits {
    pub zip: ZipLimits,
    pub sheets: SheetLimits,
    /// Bytes `xl/sharedStrings.xml` may have once decompressed: the calamine
    /// loads it whole when it opens the workbook.
    pub max_shared_strings_bytes: u64,
    /// Bytes any other part of the container may have, whatever its name: all
    /// but the sheets (`xl/worksheets/sheet<n>.xml`, which have the limit of an
    /// entry) and the shared strings.
    pub max_part_bytes: u64,
}

pub const WORKBOOK_LIMITS: WorkbookLimits = WorkbookLimits {
    zip: WORKBOOK,
    sheets: SHEETS,
    // The limit of an entry: what the shared strings had before they had one of
    // their own.
    max_shared_strings_bytes: 32 * MIB,
    max_part_bytes: 32 * MIB,
};

/// The PMC list of the CMED (ADR 0006, decision 3), which is larger than the
/// other workbooks. Measured on the list of 2026-11-09: 13 ZIP entries, 70.257.049
/// bytes in the largest (`xl/worksheets/sheet2.xml`) and 79.194.524 in total;
/// 8.891.810 bytes of shared strings; 26.695 rows, 74 columns, a box of
/// 1.975.430 positions, 1.922.172 non-empty cells and 15.173.908 bytes of cell
/// text; 2 sheets declared and no part but the sheet and the shared strings over
/// 11 KB (10.525 bytes the largest). Limits, 2,08 to 2,76 times those (4,92
/// times for the entries), so that the limit of bytes of the file (twice its
/// size) is the first to trip when the list grows in proportion: 64 entries,
/// 160 MiB for a sheet and 192 MiB in all (margins 4,92, 2,39 and 2,54); 20 MiB
/// of shared strings (2,36); 4 MiB for any other part (399 times: the calamine
/// keeps in memory what it reads of the workbook, the relations and the styles,
/// 2,5 to 5 times their size in the hostile parts measured, so the part is
/// what it may cost); 4 sheets declared; 60.000 rows (2,25), 160 columns (2,16),
/// a box of 4.500.000 positions (2,28), 4.000.000 cells (2,08) and 40 MiB of
/// cell text (2,76). The margins are printed by the ignored test of the real
/// list.
pub const CMED_PMC_WORKBOOK: WorkbookLimits = WorkbookLimits {
    zip: ZipLimits {
        max_entries: 64,
        max_entry_bytes: 160 * MIB,
        max_total_bytes: 192 * MIB,
    },
    sheets: SheetLimits {
        max_sheets: 4,
        max_rows: 60_000,
        max_columns: 160,
        max_box_cells: 4_500_000,
        max_cells: 4_000_000,
        max_cell_chars: 32_767,
        max_text_bytes: 40 * MIB,
    },
    max_shared_strings_bytes: 20 * MIB,
    max_part_bytes: 4 * MIB,
};

/// The highest price a cell of the PMC list may have (ADR 0006), in cents: R$
/// 50 million, 11 times the highest of the list of 2026-11-09 (R$
/// 4.436.063,11). A larger value is read as no price and counted.
pub const CMED_PMC_MAX_PRICE_CENTS: u64 = 5_000_000_000;

/// The fewest presentations (rows with a `REGISTRO` of 13 digits) the PMC list
/// may have: a list that is empty or cut short publishes every product without
/// a price. The list of 2026-11-09 has 26.693; the floor is 37% of that.
pub const CMED_PMC_MIN_ROWS: usize = 10_000;

/// The most presentations the PMC list may have in one registration (its 9
/// first digits). The list of 2026-11-09 has at most 57 (`125680195`; the median
/// registration has 2); the limit is 4,49 times that.
pub const CMED_PMC_MAX_PER_REGISTRATION: usize = 256;

/// A workbook opened by [`open_xlsx`].
pub type Workbook<'a> = Xlsx<Cursor<&'a [u8]>>;

/// Opens bytes as an XLSX workbook. Only XLSX is accepted (the DCB used to go
/// through a format detector that also read XLS and ODS). The ZIP container is
/// measured first, because `Xlsx::new` loads the shared strings whole.
pub fn open_xlsx<'a>(
    bytes: &'a [u8],
    source: &str,
    limits: &WorkbookLimits,
) -> Result<Workbook<'a>, BoxError> {
    if !matches!(bytes.get(..4), Some(b"PK\x03\x04" | b"PK\x05\x06")) {
        return Err(format!(
            "Fonte {}: formato não suportado (esperado XLSX), início {:?}",
            log_text(source),
            String::from_utf8_lossy(&bytes[..bytes.len().min(16)])
                .chars()
                .map(|character| log_text(&character.to_string()))
                .collect::<String>()
        )
        .into());
    }
    // The entries are classified by the name the calamine looks them up by.
    let mut archive = open_zip_by(bytes, &limits.zip, source, &|name| {
        let name = calamine_name(name);
        if file_name(&name) == "sharedstrings.xml" {
            // The calamine loads the shared strings whole, wherever the
            // `officeDocument` relationship puts them.
            EntryLimit {
                bytes: limits.max_shared_strings_bytes,
                what: "tamanho descompactado (ao menos) de sharedStrings.xml",
            }
        } else if is_sheet_part(&name) {
            EntryLimit {
                bytes: limits.zip.max_entry_bytes,
                what: "tamanho descompactado (ao menos) de uma entrada do ZIP",
            }
        } else {
            EntryLimit {
                bytes: limits.max_part_bytes.min(limits.zip.max_entry_bytes),
                what: "tamanho descompactado (ao menos) de uma parte da pasta de trabalho que não é uma aba",
            }
        }
    })?;
    // The calamine keeps one entry per name once the case and the slashes are
    // folded, the last one: two that fold to one are not a workbook.
    let mut folded = std::collections::HashSet::new();
    for name in archive.file_names() {
        if !folded.insert(calamine_name(name)) {
            return Err(format!(
                "Fonte {}: formato não suportado (esperado XLSX), o ZIP tem entradas cujos nomes só diferem por caixa ou barra: {}",
                log_text(source),
                log_text(name)
            )
            .into());
        }
    }
    // Any other ZIP (an ODS, for one) is not a workbook; `Xlsx::new` would
    // answer with the name of a missing part.
    if archive.by_name("xl/workbook.xml").is_err() {
        return Err(format!(
            "Fonte {}: formato não suportado (esperado XLSX), o ZIP não tem xl/workbook.xml",
            log_text(source)
        )
        .into());
    }
    // `Xlsx::new` allocates one record per declared sheet before anything can
    // be limited, so they are counted here, in every `workbook.xml` it may take.
    let workbooks: Vec<String> = archive
        .file_names()
        .filter(|name| file_name(&calamine_name(name)) == "workbook.xml")
        .map(str::to_owned)
        .collect();
    for name in workbooks {
        let mut xml = Vec::new();
        archive.by_name(&name)?.read_to_end(&mut xml)?;
        let declared = declared_sheets(&xml, limits.sheets.max_sheets);
        if declared > limits.sheets.max_sheets {
            return Err(LimitExceeded::new(
                source,
                "abas declaradas no workbook.xml",
                declared as u64,
                limits.sheets.max_sheets as u64,
            )
            .into());
        }
    }
    drop(archive);
    Ok(Xlsx::new(Cursor::new(bytes))?)
}

/// The name of an entry as the calamine compares it: `\` as `/`, in ASCII lowercase.
fn calamine_name(name: &str) -> String {
    name.replace('\\', "/").to_ascii_lowercase()
}

/// The last component of a name as [`calamine_name`] gives it.
fn file_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// `xl/worksheets/sheet<digits>.xml`, as [`calamine_name`] gives it.
fn is_sheet_part(name: &str) -> bool {
    name.strip_prefix("xl/worksheets/sheet")
        .and_then(|rest| rest.strip_suffix(".xml"))
        .is_some_and(|digits| {
            !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// The `sheet` elements of a `workbook.xml` (a prefix does not matter, as for
/// the calamine), counted up to one past `limit`.
fn declared_sheets(xml: &[u8], limit: usize) -> usize {
    let mut count = 0;
    for tag in xml.split(|byte| *byte == b'<').skip(1) {
        let end = tag
            .iter()
            .position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>'))
            .unwrap_or(tag.len());
        let local = tag[..end]
            .rsplit(|byte| *byte == b':')
            .next()
            .unwrap_or(&[]);
        if local == b"sheet" {
            count += 1;
            if count > limit {
                break;
            }
        }
    }
    count
}

/// What the sheets of one workbook have used of its limits.
pub struct SheetBudget {
    source: String,
    limits: SheetLimits,
    sheets: usize,
    cells: u64,
    text: ByteBudget,
}

impl SheetBudget {
    pub fn new(source: &str, limits: &SheetLimits) -> Self {
        Self {
            source: source.to_owned(),
            limits: *limits,
            sheets: 0,
            cells: 0,
            text: ByteBudget::new(
                source,
                "bytes de texto da pasta de trabalho",
                limits.max_text_bytes,
            ),
        }
    }

    /// Charges `bytes` of text that the caller copies out of the sheets (for
    /// instance, a column name per row) to the text budget of the workbook.
    pub fn charge_text(&mut self, bytes: u64, what: &'static str) -> Result<(), BoxError> {
        self.text.charge_as(bytes, what)
    }

    fn exceeded(&self, what: &'static str, found: u64, limit: u64) -> BoxError {
        LimitExceeded::new(&self.source, what, found, limit).into()
    }
}

/// The text a cell holds, if it holds text.
fn cell_text<'v>(value: &'v calamine::DataRef<'_>) -> Option<&'v str> {
    match value {
        calamine::DataRef::String(text)
        | calamine::DataRef::DateTimeIso(text)
        | calamine::DataRef::DurationIso(text) => Some(text.as_str()),
        calamine::DataRef::SharedString(text) => Some(text),
        _ => None,
    }
}

/// Reads one sheet cell by cell, checking the limits on every cell, and only
/// then builds the `Range` the way the calamine does it. The result is the same
/// as `Reader::worksheet_range`, which allocates the box of the sheet from the
/// first read cell to the last, however far apart they are; this reader refuses
/// a box over the limits before that allocation. A limit over the sheet is an
/// error, never an ignored sheet.
pub fn read_sheet(
    workbook: &mut Workbook<'_>,
    sheet: &str,
    budget: &mut SheetBudget,
) -> Result<Range<Data>, BoxError> {
    budget.sheets += 1;
    if budget.sheets > budget.limits.max_sheets {
        return Err(budget.exceeded(
            "abas examinadas",
            budget.sheets as u64,
            budget.limits.max_sheets as u64,
        ));
    }
    let mut reader = match workbook.worksheet_cells_reader(sheet) {
        Ok(reader) => reader,
        // Like `worksheet_range`: a part that is not a worksheet is empty.
        Err(XlsxError::NotAWorksheet(_)) => return Ok(Range::default()),
        Err(error) => return Err(error.into()),
    };
    let limits = budget.limits;
    let mut cells = Vec::new();
    let (mut first_row, mut last_row) = (u32::MAX, 0u32);
    let (mut first_column, mut last_column) = (u32::MAX, 0u32);
    while let Some(cell) = reader.next_cell()? {
        let value = cell.get_value();
        if matches!(value, calamine::DataRef::Empty) {
            continue;
        }
        budget.cells += 1;
        if budget.cells > limits.max_cells {
            return Err(budget.exceeded("células não vazias", budget.cells, limits.max_cells));
        }
        if let Some(text) = cell_text(value) {
            // A byte count over the limit may still be a short text in characters.
            if text.len() > limits.max_cell_chars {
                let chars = text.chars().count();
                if chars > limits.max_cell_chars {
                    return Err(budget.exceeded(
                        "caracteres em uma célula",
                        chars as u64,
                        limits.max_cell_chars as u64,
                    ));
                }
            }
            // `Data::from` copies the text, a shared string every time a cell
            // refers to it.
            budget.charge_text(text.len() as u64, "bytes de texto da pasta de trabalho")?;
        }
        let (row, column) = cell.get_position();
        first_row = first_row.min(row);
        last_row = last_row.max(row);
        first_column = first_column.min(column);
        last_column = last_column.max(column);
        let columns = u64::from(last_column - first_column) + 1;
        let rows = u64::from(last_row - first_row) + 1;
        if columns > limits.max_columns {
            return Err(budget.exceeded("colunas da planilha", columns, limits.max_columns));
        }
        if rows > limits.max_rows {
            return Err(budget.exceeded("linhas da planilha", rows, limits.max_rows));
        }
        if rows * columns > limits.max_box_cells {
            return Err(budget.exceeded(
                "linhas x colunas da planilha",
                rows * columns,
                limits.max_box_cells,
            ));
        }
        cells.push(Cell::new((row, column), Data::from(value.clone())));
    }
    Ok(Range::from_sparse(cells))
}

/// Bytes a reader has materialized from a source, against a limit. The units
/// limits (rows, columns, cells) do not bound memory by themselves: text that
/// is copied per unit does, so every reader charges what it builds here before
/// it allocates it (ADR 0005).
#[derive(Debug)]
pub struct ByteBudget {
    source: String,
    what: &'static str,
    limit: u64,
    used: u64,
}

impl ByteBudget {
    pub fn new(source: &str, what: &'static str, limit: u64) -> Self {
        Self {
            source: source.to_owned(),
            what,
            limit,
            used: 0,
        }
    }

    /// Adds `bytes` to what was used (saturating) and fails when the sum is
    /// over the limit; the error carries the sum.
    pub fn charge(&mut self, bytes: u64) -> Result<(), BoxError> {
        self.charge_as(bytes, self.what)
    }

    /// `charge`, naming in the error what the bytes are for.
    pub fn charge_as(&mut self, bytes: u64, what: &'static str) -> Result<(), BoxError> {
        self.used = self.used.saturating_add(bytes);
        if self.used > self.limit {
            return Err(LimitExceeded::new(&self.source, what, self.used, self.limit).into());
        }
        Ok(())
    }

    pub fn used(&self) -> u64 {
        self.used
    }
}

/// What the header of a CSV source has to hash to (ADR 0005, decision 6).
///
/// The code keeps only the SHA-256 (hex) of the header line of each source, not
/// its columns. The line is the text of the file, already decoded (Windows-1252
/// for the medicine, cannabis and cosmetics files, UTF-8 for the SIGTAP
/// layouts), from after an optional leading BOM (U+FEFF) up to the first `\r`
/// or `\n`, the line terminator excluded; nothing else is normalized (no trim,
/// no case folding, quotes and separators count). A different hash refuses the
/// source ([`HeaderMismatch`]); to accept a new header, review the code that
/// reads the source and update the hash here.
pub const CSV_HEADER_SHA256: &[(&str, &str)] = &[
    (
        "medicines_consultation",
        "ecb0d572c397ee7ec1de2cfcf093a781c60b3fa2450ec7093d62b34b48da4c58",
    ),
    (
        "cannabis",
        "c537f3d3b02cb72d1050e2ebd8db5dd4a69b8126c56a8383b7b5aad9dd77430e",
    ),
    ("cosmetics", COSMETICS_HEADER_SHA256),
    ("sigtap_layout", SIGTAP_LAYOUT_HEADER_SHA256),
];

const COSMETICS_HEADER_SHA256: &str =
    "b0e1230050031f272a2674b3690446a6c9788bf294374ca34dfdf61ecc78bc8e";
const SIGTAP_LAYOUT_HEADER_SHA256: &str =
    "de67b277f9ad68d2f9d9b20fc0ce567e3cfa56ae0471f519b1f1f9b1ec948136";

/// The header hash expected for `source`, a name of [`CSV_HEADER_SHA256`].
pub fn expected_header_sha256(source: &str) -> &'static str {
    CSV_HEADER_SHA256
        .iter()
        .find(|(known, _)| *known == source)
        .map(|(_, hash)| *hash)
        .unwrap_or_else(|| panic!("CSV source {source} has no header hash"))
}

/// The header line of `text`: see [`CSV_HEADER_SHA256`].
pub fn header_line(text: &str) -> &str {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.split(['\r', '\n']).next().unwrap_or_default()
}

/// SHA-256 of the header line of `text`, in lowercase hex.
pub fn header_sha256(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(header_line(text).as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A CSV source whose header is not the one the code was written for.
pub struct HeaderMismatch {
    source: String,
    /// What kind of header it is: "do CSV" or "da planilha".
    what: &'static str,
    /// The table of hashes to update.
    table: &'static str,
    expected: String,
    found: String,
}

impl fmt::Display for HeaderMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Fonte {}: cabeçalho {} diferente do esperado (SHA-256 esperado {}, encontrado {}); a fonte foi recusada. Revise o código que lê esta fonte para o novo cabeçalho e atualize o hash em src/source_limits.rs ({})",
            log_text(&self.source),
            self.what,
            self.expected,
            self.found,
            self.table
        )
    }
}

impl fmt::Debug for HeaderMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl Error for HeaderMismatch {}

/// Refuses the source when the header of `text` does not hash to `expected`
/// (`None` skips the check: the tests, which have headers of their own). A
/// header line over `max_header_bytes` is refused as a limit first, so the
/// hash never runs over more than that.
pub fn check_header(
    source: &str,
    text: &str,
    expected: Option<&str>,
    max_header_bytes: usize,
) -> Result<(), BoxError> {
    let Some(expected) = expected else {
        return Ok(());
    };
    let line = header_line(text);
    if line.len() > max_header_bytes {
        return Err(LimitExceeded::new(
            source,
            "bytes do cabeçalho",
            line.len() as u64,
            max_header_bytes as u64,
        )
        .into());
    }
    let found = header_sha256(line);
    if found != expected {
        return Err(HeaderMismatch {
            source: source.to_owned(),
            what: "do CSV",
            table: "CSV_HEADER_SHA256",
            expected: expected.to_owned(),
            found,
        }
        .into());
    }
    Ok(())
}

/// What the header row of a worksheet has to hash to (ADR 0006, decision 4).
///
/// Like [`CSV_HEADER_SHA256`], the code keeps only the SHA-256 (hex) of the
/// header, never its columns. The hash is over the header after
/// [`canonical_sheet_header`] and serialized by [`sheet_header_sha256`]. The
/// PMC list of the CMED has one column that carries a year in its name
/// (`COMERCIALIZAÇÃO <ano>`, `COMERCIALIZAÇÃO 2025` in the list of 2026-11-09),
/// declared in [`SHEET_HEADER_VARIABLE_CELLS`]: the hash is over the placeholder
/// in its place, so a new year does not refuse the source. Any other change
/// does, until the code that reads it is reviewed and the hash is updated here.
pub const SHEET_HEADER_SHA256: &[(&str, &str)] = &[(
    "medicines_pmc",
    "09694337ad25f69e19dbc9d37dc4e70decc82c9b7b9b8798572a7b7e9528c458",
)];

/// A header cell whose text varies in a declared way.
#[derive(Debug)]
pub struct VariableCell {
    /// What the whole cell starts with.
    pub prefix: &'static str,
    /// How many ASCII digits (`0-9`) follow the prefix, and nothing else.
    pub digits: usize,
    /// What the cell is hashed as.
    pub canonical: &'static str,
}

/// The header cells that vary, by source; only the PMC list has any. A cell
/// that is the prefix and exactly `digits` ASCII digits, as a whole (no
/// trimming, no case folding), is hashed as `canonical`; every other cell is
/// hashed as it is, so a variation of the name, another position or a second
/// column of the kind changes the hash and refuses the source.
pub const SHEET_HEADER_VARIABLE_CELLS: &[(&str, &[VariableCell])] = &[(
    "medicines_pmc",
    &[VariableCell {
        prefix: "COMERCIALIZAÇÃO ",
        digits: 4,
        canonical: "COMERCIALIZAÇÃO <ano>",
    }],
)];

/// The header hash expected for `source`, a name of [`SHEET_HEADER_SHA256`].
pub fn expected_sheet_header_sha256(source: &str) -> &'static str {
    SHEET_HEADER_SHA256
        .iter()
        .find(|(known, _)| *known == source)
        .map(|(_, hash)| *hash)
        .unwrap_or_else(|| panic!("sheet source {source} has no header hash"))
}

/// The cells of a header as they are hashed, and the texts of the variable
/// cells that were replaced (for the log). See [`SHEET_HEADER_VARIABLE_CELLS`].
pub fn canonical_sheet_header(source: &str, cells: &[String]) -> (Vec<String>, Vec<String>) {
    let variable = SHEET_HEADER_VARIABLE_CELLS
        .iter()
        .find(|(known, _)| *known == source)
        .map_or(&[][..], |(_, variable)| *variable);
    let mut replaced = Vec::new();
    let canonical = cells
        .iter()
        .map(|cell| {
            let declared = variable.iter().find(|declared| {
                cell.strip_prefix(declared.prefix).is_some_and(|rest| {
                    rest.len() == declared.digits && rest.bytes().all(|byte| byte.is_ascii_digit())
                })
            });
            match declared {
                Some(declared) => {
                    replaced.push(cell.clone());
                    declared.canonical.to_owned()
                }
                // A cell that spells the placeholder out is not a year: it gets a
                // mark that no header can have, so it never hashes like one.
                None if variable.iter().any(|declared| cell == declared.canonical) => {
                    format!("\u{0}{cell}")
                }
                None => cell.clone(),
            }
        })
        .collect();
    (canonical, replaced)
}

/// SHA-256, in lowercase hex, of the header row of a worksheet: its cells from
/// column A to the last non-empty one, each as the text given (an empty cell is
/// the empty text), joined by U+0009 (tab), in UTF-8. Nothing is normalized, not
/// even by `trim` (which in Rust also removes U+00A0); the variable cells are
/// replaced before, by [`canonical_sheet_header`].
pub fn sheet_header_sha256(cells: &[String]) -> String {
    use sha2::{Digest, Sha256};
    let used = cells
        .iter()
        .rposition(|cell| !cell.is_empty())
        .map_or(0, |last| last + 1);
    Sha256::digest(cells[..used].join("\t").as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Refuses the worksheet when its header row (`cells`, see
/// [`canonical_sheet_header`] and [`sheet_header_sha256`]) does not hash to
/// `expected`. Returns the texts of the variable cells found, for the log.
pub fn check_sheet_header(
    source: &str,
    cells: &[String],
    expected: &str,
) -> Result<Vec<String>, BoxError> {
    let (canonical, variable) = canonical_sheet_header(source, cells);
    let found = sheet_header_sha256(&canonical);
    if found != expected {
        return Err(HeaderMismatch {
            source: source.to_owned(),
            what: "da planilha",
            table: "SHEET_HEADER_SHA256",
            expected: expected.to_owned(),
            found,
        }
        .into());
    }
    Ok(variable)
}

/// Limits for a CSV read whole into memory.
#[derive(Clone, Copy, Debug)]
pub struct CsvLimits {
    /// Fields of any record, the header included.
    pub max_columns: usize,
    /// Bytes of the header record.
    pub max_header_bytes: usize,
    /// Records times columns of the header.
    pub max_cells: u64,
    /// Estimated bytes the rows take in memory.
    pub max_materialized_bytes: u64,
    /// SHA-256 the header line has to have; `None` skips the check (tests).
    pub header_sha256: Option<&'static str>,
}

pub const CSV_AMPLIFICATION: u64 = 4;

/// What one CSV record costs besides its text: the `StringRecord` allocation
/// and the vector of field ends (approximate, checked against the RSS of the
/// real sources).
pub const CSV_ROW_COST: u64 = 160;
/// What one CSV field costs besides its text: its end index.
pub const CSV_FIELD_COST: u64 = 8;

/// The shape limits of the CSV of the medicines and cannabis. Measured: 45
/// columns at most (the consultation), a header of 750 bytes, 229.540 records
/// and 10.329.300 cells at most (records times columns of the consultation).
/// Limits: 512 fields in a record, 16 KiB of header and 100 million cells.
/// `max_materialized_bytes` and `header_sha256` are set by [`csv_limits`], per
/// source.
pub const CSV: CsvLimits = CsvLimits {
    max_columns: 512,
    max_header_bytes: 16 * KIB as usize,
    max_cells: 100_000_000,
    max_materialized_bytes: 0,
    header_sha256: None,
};

/// Limits of the CSV of `source`: the budget of bytes is
/// [`CSV_AMPLIFICATION`] times the byte limit of the source, and the header is
/// the one of [`CSV_HEADER_SHA256`].
pub fn csv_limits(source: &str) -> CsvLimits {
    CsvLimits {
        max_materialized_bytes: CSV_AMPLIFICATION * download_limit(source),
        header_sha256: Some(expected_header_sha256(source)),
        ..CSV
    }
}

/// What [`scan_csv`] counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CsvShape {
    /// Non-empty records, the header included.
    pub records: u64,
    /// Fields of the header record.
    pub header_columns: usize,
}

/// Counts the records and the fields of a CSV and checks them against the
/// limits, without keeping anything. It runs the same state machine as the
/// `csv::Reader` that will read the rows (`csv_core`, same delimiter, quote and
/// terminator), over the same bytes, so a line end that the reader understands
/// (`\n`, `\r` or `\r\n`) is counted here too, and a field is counted once
/// however long it is. It stops at the first excess: the 513th field of any
/// record (the header included), a header over `max_header_bytes`, or more
/// records times header columns than `max_cells`.
pub fn scan_csv(
    decoded: &[u8],
    delimiter: u8,
    limits: &CsvLimits,
    source: &str,
) -> Result<CsvShape, BoxError> {
    use csv_core::ReadFieldResult;
    let mut reader = csv_core::ReaderBuilder::new().delimiter(delimiter).build();
    // The text of the fields is read and dropped: only the structure matters.
    let mut sink = [0u8; 64 * 1024];
    let mut input = decoded;
    let mut shape = CsvShape {
        records: 0,
        header_columns: 0,
    };
    let mut fields = 0usize;
    let mut empty_reads = 0;
    loop {
        let (result, consumed, _) = reader.read_field(input, &mut sink);
        input = &input[consumed..];
        let in_header = shape.records == 0;
        match result {
            ReadFieldResult::End => break,
            ReadFieldResult::InputEmpty => {
                // An empty input tells the reader that the data ended; it
                // answers with the last field or with `End`.
                empty_reads += 1;
                if empty_reads > 2 {
                    break;
                }
            }
            ReadFieldResult::OutputFull => {}
            ReadFieldResult::Field { record_end } => {
                fields += 1;
                if fields > limits.max_columns {
                    return Err(LimitExceeded::new(
                        source,
                        "campos em um registro",
                        fields as u64,
                        limits.max_columns as u64,
                    )
                    .into());
                }
                if record_end {
                    shape.records += 1;
                    if shape.records == 1 {
                        shape.header_columns = fields;
                    }
                    fields = 0;
                    let cells = shape.records.saturating_mul(shape.header_columns as u64);
                    if cells > limits.max_cells {
                        return Err(LimitExceeded::new(
                            source,
                            "registros x colunas",
                            cells,
                            limits.max_cells,
                        )
                        .into());
                    }
                }
            }
        }
        let header_bytes = decoded.len() - input.len();
        if in_header && header_bytes > limits.max_header_bytes {
            return Err(LimitExceeded::new(
                source,
                "bytes do cabeçalho",
                header_bytes as u64,
                limits.max_header_bytes as u64,
            )
            .into());
        }
    }
    Ok(shape)
}

/// Limits for the blocks of text of a page parsed as HTML (the Portaria).
#[derive(Clone, Copy, Debug)]
pub struct BlockLimits {
    /// Most `p` and `tr` elements inside one another.
    pub max_nesting: usize,
    /// Bytes of text all the blocks are gathered from (each text node and the
    /// separator that joins it).
    pub max_text_bytes: u64,
}

/// The blocks of the Portaria. Measured (the pages of 2026-09-30 and
/// 2026-11-11): 2.681 blocks, 2 elements of `p`/`tr` inside one another at
/// most and 199.412 bytes of text. Limits: 16 elements (8 times) and 16 MiB
/// (84 times; the page itself is held to 2 MiB). With the nesting at 16 the
/// copies of one level cost at most 16 times the text of the page.
pub const PORTARIA_BLOCKS: BlockLimits = BlockLimits {
    max_nesting: 16,
    max_text_bytes: 16 * MIB,
};

/// Limits for a CSV read line by line.
#[derive(Clone, Copy, Debug)]
pub struct LineLimits {
    pub max_line_bytes: usize,
    pub max_lines: u64,
    pub max_columns: usize,
    /// SHA-256 the header line has to have; `None` skips the check (tests).
    pub header_sha256: Option<&'static str>,
}

/// Cosmetics. Measured: 401 bytes in the longest line, 1.215.965 lines and 34
/// columns. Limits: 64 KiB, 10 million lines and 512 columns.
pub const COSMETICS_LINES: LineLimits = LineLimits {
    max_line_bytes: 64 * KIB as usize,
    max_lines: 10_000_000,
    max_columns: 512,
    header_sha256: Some(COSMETICS_HEADER_SHA256),
};

/// Limits for the fixed-width tables of the SIGTAP ZIP.
#[derive(Clone, Copy, Debug)]
pub struct TableLimits {
    /// Columns in the layout of one table.
    pub max_layout_columns: usize,
    /// Bytes of the layout file of one table.
    pub max_layout_bytes: u64,
    /// Last character (`Fim`) a column of a layout may end at.
    pub max_line_chars: usize,
    /// Sum of lines times columns of all the tables.
    pub max_cells: u64,
    /// Estimated bytes of the rows of all the tables.
    pub max_materialized_bytes: u64,
    /// SHA-256 the header line of every layout file has to have; `None` skips
    /// the check (tests).
    pub layout_header_sha256: Option<&'static str>,
}

/// What one table row costs besides its columns, and what one column of a row
/// costs besides its text: the map entry and the `String` (approximate).
pub const TABLE_ROW_COST: u64 = 64;
pub const TABLE_CELL_COST: u64 = 64;

/// Measured in the SIGTAP of 2026-11-11: 16 columns in the widest layout, 551
/// bytes in the largest layout, `Fim` up to 4.154, 1.454.861 cells in 41
/// tables and 172 MB of estimated rows. Limits: 64 columns, 64 KiB, 32.768,
/// 20 million cells and 1 GiB.
pub const SIGTAP_TABLES: TableLimits = TableLimits {
    max_layout_columns: 64,
    max_layout_bytes: 64 * KIB,
    max_line_chars: 32_768,
    max_cells: 20_000_000,
    max_materialized_bytes: GIB,
    layout_header_sha256: Some(SIGTAP_LAYOUT_HEADER_SHA256),
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minimal_xlsx::{Cell as Fixture, workbook, workbook_cells};
    use calamine::open_workbook_auto_from_rs;
    use std::{io::Write, time::Instant};

    fn small_zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, contents) in entries {
            archive.start_file(*name, options).unwrap();
            archive.write_all(contents).unwrap();
        }
        archive.finish().unwrap().into_inner()
    }

    fn message(result: Result<impl Sized, BoxError>) -> String {
        match result {
            Ok(_) => panic!("expected an error"),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn limit_message_names_source_limit_and_value_and_debug_matches() {
        let error = LimitExceeded::new("dcb", "colunas da planilha", 300, 256);
        assert_eq!(
            error.to_string(),
            "Fonte dcb: colunas da planilha excede o teto (300 > 256); os tetos ficam em src/source_limits.rs"
        );
        assert_eq!(format!("{error:?}"), error.to_string());
    }

    #[test]
    fn download_limit_covers_every_fetched_source() {
        let pattern = regex::Regex::new(
            r#"(?:(?:fetch(?:_file)?|save_source_bytes)\(\s*(?:&?client,\s*)?|const SOURCE: &str = )"([a-z_0-9]+)""#,
        )
        .unwrap();
        let mut names = std::collections::BTreeSet::new();
        for source in [
            include_str!("main.rs"),
            include_str!("dcb.rs"),
            include_str!("mapa.rs"),
            include_str!("tuss.rs"),
        ] {
            for capture in pattern.captures_iter(source) {
                names.insert(capture[1].to_string());
            }
        }
        assert_eq!(names.len(), 12, "{names:?}");
        for name in &names {
            assert!(
                DOWNLOAD_LIMITS.iter().any(|(known, _, _)| known == name),
                "{name} has no explicit limit"
            );
        }
        assert_eq!(download_limit("cosmetics"), GIB);
        assert_eq!(download_limit("unknown"), DEFAULT_DOWNLOAD_LIMIT);
    }

    /// Size of each medicine file measured on 2026-12-04 (Content-Length).
    const MEDICINE_REFERENCES: [(&str, u64); 2] = [
        ("medicines_consultation", 115_190_840),
        ("medicines_pmc", 12_844_990),
    ];

    #[test]
    fn medicine_download_limits_are_twice_the_reference_in_whole_mib() {
        // Literals computed apart from the table: 220 and 25 MiB.
        assert_eq!(download_limit("medicines_consultation"), 230_686_720);
        assert_eq!(download_limit("medicines_pmc"), 26_214_400);
        for (name, reference) in MEDICINE_REFERENCES {
            let limit = download_limit(name);
            assert!(limit >= 2 * reference, "{name}");
            assert!(limit - 2 * reference < MIB, "{name}: rounded up by < 1 MiB");
        }
        // The files preserved on 2026-11-11 (the list of 2026-11-09) still fit.
        for (name, size) in [
            ("medicines_consultation", 114_866_963),
            ("medicines_pmc", 12_844_990),
        ] {
            assert!(size <= download_limit(name), "{name}");
        }
    }

    #[test]
    fn download_limit_message_states_the_reference_of_the_twice_rule() {
        let error = LimitExceeded::download(
            "medicines_consultation",
            "bytes declarados (Content-Length)",
            230_686_721,
            download_limit("medicines_consultation"),
        )
        .to_string();
        for part in [
            "Fonte medicines_consultation",
            "230686721 > 230686720",
            "o teto é 2× o tamanho de referência (115190840 bytes em 2026-12-04)",
        ] {
            assert!(error.contains(part), "{part} not in {error}");
        }
        // Sources without a reference keep the plain message, and so does a
        // limit that is not the one of the table (tests use small limits).
        let plain = LimitExceeded::download("dcb", "bytes", 33, 32).to_string();
        assert!(!plain.contains("referência"), "{plain}");
        let small = LimitExceeded::download("medicines_consultation", "bytes", 11, 10).to_string();
        assert!(!small.contains("referência"), "{small}");
    }

    #[test]
    fn portaria_and_dcb_pages_have_small_limits_of_their_own() {
        assert_eq!(download_limit("portaria_344"), 2 * MIB);
        assert_eq!(download_limit("cannabis"), 16 * MIB);
        assert_eq!(HTML_PAGE_LIMIT, MIB);
        // A page of the DCB over the limit is refused as it is read.
        let page = vec![b'x'; HTML_PAGE_LIMIT as usize + 1];
        let error = message(read_bounded(
            &page[..],
            None,
            HTML_PAGE_LIMIT,
            "dcb (página do item)",
        ));
        assert!(error.contains("1048577 > 1048576"), "{error}");
    }

    /// Pages with what the tokenizer splits badly: comments, scripts, entities
    /// and characters of more than one byte.
    const HTML_FIXTURES: [&str; 5] = [
        "<html><head><title>T &amp; t</title></head><body><!-- c --><p>Ação &eacute; &#233; \u{1F600}</p></body></html>",
        "<script>if (a < b && c > d) { x = \"</p>\"; }</script><p>after</p>",
        "<table><tr><td>1<td>2<tr><td>3</table><div><p>one<p>two</div>",
        "<p a=\"&lt;x&gt;\" b='y'>text &notanentity; &copy",
        "plain text with no tags \u{e7}\u{e3}o",
    ];

    #[test]
    fn parse_html_chunked_matches_parse_document() {
        for fixture in HTML_FIXTURES {
            let whole = Html::parse_document(fixture).html();
            // Pieces of 1 to 9 bytes cut inside comments, entities and
            // characters; the cut moves to the next character boundary.
            for chunk in 1..10 {
                let parsed =
                    parse_html_chunked(fixture, "portaria_344", Duration::from_secs(60), chunk)
                        .unwrap();
                assert_eq!(parsed.html(), whole, "{fixture:?} in pieces of {chunk}");
            }
        }
        let parsed = parse_html(HTML_FIXTURES[0], "dcb", HTML_PARSE_LIMIT).unwrap();
        assert_eq!(parsed.html(), Html::parse_document(HTML_FIXTURES[0]).html());
    }

    #[test]
    #[ignore = "reads the real pages in CATALOGO_REAL_SOURCES"]
    fn parse_html_chunked_matches_parse_document_on_real_pages() {
        let folder = std::env::var("CATALOGO_REAL_SOURCES")
            .expect("set CATALOGO_REAL_SOURCES to a folder with .html pages");
        let mut compared = 0;
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "html") {
                continue;
            }
            // The Portaria is Windows-1252; the pages of the DCB are UTF-8.
            let bytes = std::fs::read(&path).unwrap();
            let text = String::from_utf8(bytes.clone())
                .unwrap_or_else(|_| encoding_rs::WINDOWS_1252.decode(&bytes).0.into_owned());
            let started = Instant::now();
            let whole = Html::parse_document(&text).html();
            let whole_time = started.elapsed();
            let started = Instant::now();
            let parsed = parse_html(&text, "page", HTML_PARSE_LIMIT).unwrap();
            let chunked_time = started.elapsed();
            assert!(parsed.html() == whole, "{path:?}");
            eprintln!(
                "{}: {} bytes, whole {:?}, in pieces {:?}, deadline {:?} ({:.0}x the slowest)",
                path.file_name().unwrap().to_string_lossy(),
                bytes.len(),
                whole_time,
                chunked_time,
                HTML_PARSE_LIMIT,
                HTML_PARSE_LIMIT.as_secs_f64()
                    / chunked_time.as_secs_f64().max(whole_time.as_secs_f64())
            );
            compared += 1;
        }
        assert!(compared >= 1, "no .html page in {folder}");
    }

    #[test]
    fn parse_html_deadline_stops_deep_nesting() {
        // Divs inside divs: the time of the parse grows faster than the size.
        let nested = "<div>".repeat(40_000);
        let started = Instant::now();
        let error = message(parse_html_chunked(
            &nested,
            "portaria_344",
            Duration::from_millis(50),
            2 * 1024,
        ));
        assert!(
            error.contains("Fonte portaria_344")
                && error.contains("tempo de parse de HTML")
                && error.contains("> 50"),
            "{error}"
        );
        assert!(started.elapsed().as_secs_f64() < 5.0);
    }

    #[test]
    fn read_bounded_rejects_declared_and_streamed_excess() {
        let body = vec![b'x'; 100];
        let error = message(read_bounded(&body[..], Some(101), 100, "dcb"));
        assert!(error.contains("101 > 100"), "{error}");
        // No Content-Length: the body is cut one byte past the limit.
        let error = message(read_bounded(&body[..], None, 99, "dcb"));
        assert!(error.contains("100 > 99"), "{error}");
        assert_eq!(
            read_bounded(&body[..], Some(100), 100, "dcb").unwrap(),
            body
        );
    }

    #[test]
    fn text_decoding_follows_the_declared_charset() {
        assert_eq!(
            charset_of("text/html; charset=ISO-8859-1"),
            Some("ISO-8859-1")
        );
        assert_eq!(charset_of("text/html; Charset=\"utf-8\""), Some("utf-8"));
        assert_eq!(charset_of("application/json"), None);
        assert_eq!(decode_text(b"a\xe7\xe3o", Some("iso-8859-1")), "ação");
        assert_eq!(decode_text("ação".as_bytes(), None), "ação");
        assert_eq!(decode_text(b"abc", Some("unknown-charset")), "abc");
    }

    #[test]
    fn check_zip_rejects_entry_count_entry_size_and_total() {
        let zip = small_zip(&[
            ("a", vec![b'a'; 600]),
            ("b", vec![b'b'; 600]),
            ("c", vec![b'c'; 600]),
        ]);
        let limits = ZipLimits {
            max_entries: 3,
            max_entry_bytes: 1000,
            max_total_bytes: 2000,
        };
        assert!(check_zip(&zip, &limits, "sigtap").is_ok());
        let error = message(check_zip(
            &zip,
            &ZipLimits {
                max_entries: 2,
                ..limits
            },
            "sigtap",
        ));
        assert!(
            error.contains("entradas do ZIP") && error.contains("3 > 2"),
            "{error}"
        );
        let error = message(check_zip(
            &zip,
            &ZipLimits {
                max_entry_bytes: 500,
                ..limits
            },
            "sigtap",
        ));
        assert!(
            error.contains("uma entrada") && error.contains("501 > 500"),
            "{error}"
        );
        let error = message(check_zip(
            &zip,
            &ZipLimits {
                max_total_bytes: 1500,
                ..limits
            },
            "sigtap",
        ));
        assert!(error.contains("1800 > 1500"), "{error}");
    }

    /// Overwrites the uncompressed size in the local header and in the
    /// central directory of the only entry of a ZIP archive.
    fn declare_uncompressed_size(zip: &mut [u8], size: u32) {
        let find = |signature: &[u8; 4]| zip.windows(4).position(|window| window == signature);
        let local = find(b"PK\x03\x04").unwrap();
        let central = find(b"PK\x01\x02").unwrap();
        zip[local + 22..local + 26].copy_from_slice(&size.to_le_bytes());
        zip[central + 24..central + 28].copy_from_slice(&size.to_le_bytes());
    }

    #[test]
    fn check_zip_measures_real_size_not_declared() {
        // 4 MiB of zeros compress to a few KiB; the headers say 1 byte.
        let mut zip = small_zip(&[("big", vec![0u8; 4 * 1024 * 1024])]);
        declare_uncompressed_size(&mut zip, 1);
        let limits = ZipLimits {
            max_entries: 10,
            max_entry_bytes: 1000,
            max_total_bytes: 1000,
        };
        let started = Instant::now();
        let error = message(check_zip(&zip, &limits, "dcb"));
        assert!(started.elapsed().as_secs_f64() < 1.0);
        // The limit trips on what was measured, one byte past it, and not on
        // the size in the headers.
        assert!(
            error.contains("descompactado") && error.contains("1001 > 1000"),
            "{error}"
        );
    }

    fn cells<'a>(items: &'a [(u32, u32, Fixture<'a>)]) -> Vec<(u32, u32, Fixture<'a>)> {
        items.to_vec()
    }

    fn production_budget() -> SheetBudget {
        SheetBudget::new("dcb", &SHEETS)
    }

    fn calamine_range(bytes: &[u8], sheet: &str) -> Range<Data> {
        match open_workbook_auto_from_rs(Cursor::new(bytes)).unwrap() {
            calamine::Sheets::Xlsx(mut workbook) => workbook.worksheet_range(sheet).unwrap(),
            _ => panic!("not an XLSX"),
        }
    }

    #[test]
    fn read_sheet_matches_calamine_worksheet_range() {
        let bytes = workbook_cells(&[
            (
                "Planilha1",
                &cells(&[
                    (0, 0, Fixture::Text("Nº DCB")),
                    (0, 1, Fixture::Text("Ação")),
                    (1, 0, Fixture::Number(7.0)),
                    (1, 1, Fixture::Empty),
                    (3, 1, Fixture::Number(1.5)),
                ]),
            ),
            // Starts away from A1 and has its cells out of order.
            (
                "Planilha2",
                &cells(&[
                    (9, 4, Fixture::Text("fim")),
                    (4, 2, Fixture::Text("início")),
                    (6, 3, Fixture::Number(3.0)),
                ]),
            ),
            ("Vazia", &cells(&[])),
        ]);
        let mut book = open_xlsx(&bytes, "dcb", &WORKBOOK_LIMITS).unwrap();
        let mut budget = production_budget();
        for sheet in ["Planilha1", "Planilha2", "Vazia"] {
            let guarded = read_sheet(&mut book, sheet, &mut budget).unwrap();
            let expected = calamine_range(&bytes, sheet);
            assert_eq!(guarded.start(), expected.start(), "{sheet}");
            assert_eq!(guarded.end(), expected.end(), "{sheet}");
            assert_eq!(guarded, expected, "{sheet}");
        }
        let plain = workbook(&[("P", &[&[Fixture::Text("x"), Fixture::Number(2.0)]])]);
        let mut book = open_xlsx(&plain, "dcb", &WORKBOOK_LIMITS).unwrap();
        assert_eq!(
            read_sheet(&mut book, "P", &mut production_budget()).unwrap(),
            calamine_range(&plain, "P")
        );
    }

    #[test]
    fn read_sheet_rejects_sparse_corner_with_production_limits() {
        // A1 and XFD1048576: the dense box would hold about 17 billion cells.
        let bytes = workbook_cells(&[(
            "P",
            &cells(&[
                (0, 0, Fixture::Text("a")),
                (1_048_575, 16_383, Fixture::Text("b")),
            ]),
        )]);
        let started = Instant::now();
        let mut book = open_xlsx(&bytes, "dcb", &WORKBOOK_LIMITS).unwrap();
        let error = message(read_sheet(&mut book, "P", &mut production_budget()));
        assert!(started.elapsed().as_secs_f64() < 1.0);
        assert!(
            error.contains("colunas da planilha") && error.contains("16384 > 256"),
            "{error}"
        );
    }

    #[test]
    fn read_sheet_rejects_rows_cells_box_and_long_cell() {
        let limits = SheetLimits {
            max_sheets: 4,
            max_rows: 100,
            max_columns: 10,
            max_box_cells: 500,
            max_cells: 6,
            max_cell_chars: 5,
            max_text_bytes: u64::MAX,
        };
        let run = |items: &[(u32, u32, Fixture)]| {
            let bytes = workbook_cells(&[("P", items)]);
            let mut book = open_xlsx(&bytes, "dcb", &WORKBOOK_LIMITS).unwrap();
            read_sheet(&mut book, "P", &mut SheetBudget::new("dcb", &limits))
        };
        let error = message(run(&[
            (0, 0, Fixture::Text("a")),
            (100, 0, Fixture::Text("b")),
        ]));
        assert!(
            error.contains("linhas da planilha") && error.contains("101 > 100"),
            "{error}"
        );
        let error = message(run(&[
            (0, 0, Fixture::Text("a")),
            (60, 9, Fixture::Text("b")),
        ]));
        assert!(
            error.contains("linhas x colunas") && error.contains("610 > 500"),
            "{error}"
        );
        let seven = (0..7)
            .map(|column| (0, column, Fixture::Number(1.0)))
            .collect::<Vec<_>>();
        let error = message(run(&seven));
        assert!(
            error.contains("células não vazias") && error.contains("7 > 6"),
            "{error}"
        );
        let error = message(run(&[(0, 0, Fixture::Text("abcdef"))]));
        assert!(
            error.contains("caracteres em uma célula") && error.contains("6 > 5"),
            "{error}"
        );
        // Characters, not bytes: five accented letters are ten bytes.
        assert!(run(&[(0, 0, Fixture::Text("ááááá"))]).is_ok());
        // Empty cells do not count.
        let empties = (0..20)
            .map(|column| (0, column % 10, Fixture::Empty))
            .collect::<Vec<_>>();
        assert!(run(&empties).is_ok());
    }

    #[test]
    fn read_sheet_charges_every_shared_string_reference() {
        // One text of 1.000 characters, referred to by 200 cells: 1 KB in the
        // file's strings, 200 KB once every cell holds its own copy.
        let text = "x".repeat(1000);
        let items = (0..200u32)
            .map(|row| (row, 0, Fixture::Shared(&text)))
            .collect::<Vec<_>>();
        let bytes = workbook_cells(&[("P", &items)]);
        let mut book = open_xlsx(&bytes, "dcb", &WORKBOOK_LIMITS).unwrap();
        let limits = SheetLimits {
            max_text_bytes: 100_000,
            ..SHEETS
        };
        let error = message(read_sheet(
            &mut book,
            "P",
            &mut SheetBudget::new("dcb", &limits),
        ));
        assert!(
            error.contains("bytes de texto da pasta de trabalho") && error.contains("> 100000"),
            "{error}"
        );
        // The production budget holds the same cells.
        let range = read_sheet(&mut book, "P", &mut production_budget()).unwrap();
        assert_eq!(range.height(), 200);
    }

    #[test]
    fn sheet_budget_charge_text_adds_to_the_cell_text() {
        let limits = SheetLimits {
            max_text_bytes: 10,
            ..SHEETS
        };
        let mut budget = SheetBudget::new("mapa", &limits);
        budget.charge_text(10, "chaves das linhas do MAPA").unwrap();
        let error = message(budget.charge_text(1, "chaves das linhas do MAPA"));
        assert!(
            error.contains("chaves das linhas do MAPA") && error.contains("11 > 10"),
            "{error}"
        );
    }

    #[test]
    fn read_sheet_rejects_a_box_over_one_million_positions() {
        // Within the rows and columns limits (3.907 x 256), but 1.000.192
        // positions are what the dense range would allocate.
        let bytes = workbook_cells(&[(
            "P",
            &cells(&[(0, 0, Fixture::Text("a")), (3906, 255, Fixture::Text("b"))]),
        )]);
        let started = Instant::now();
        let mut book = open_xlsx(&bytes, "dcb", &WORKBOOK_LIMITS).unwrap();
        let error = message(read_sheet(&mut book, "P", &mut production_budget()));
        assert!(started.elapsed().as_secs_f64() < 1.0);
        assert!(
            error.contains("linhas x colunas da planilha") && error.contains("1000192 > 1000000"),
            "{error}"
        );
    }

    #[test]
    fn open_xlsx_rejects_a_zip_without_workbook() {
        // An ODS is a ZIP too, and so is any other archive.
        let ods = small_zip(&[
            (
                "mimetype",
                b"application/vnd.oasis.opendocument.spreadsheet".to_vec(),
            ),
            ("content.xml", b"<office:document-content/>".to_vec()),
        ]);
        let error = message(open_xlsx(&ods, "dcb", &WORKBOOK_LIMITS));
        assert!(
            error.contains("formato não suportado (esperado XLSX)") && error.contains("dcb"),
            "{error}"
        );
    }

    /// A workbook of the fixtures with its entries renamed (`renames`: from,
    /// to), its contents edited by `edit` and `extra` entries added.
    fn rebuilt(
        base: &[u8],
        renames: &[(&str, &str)],
        edit: &dyn Fn(&str, Vec<u8>) -> Vec<u8>,
        extra: &[(&str, Vec<u8>)],
    ) -> Vec<u8> {
        let mut archive = ZipArchive::new(Cursor::new(base)).unwrap();
        let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index).unwrap();
            let mut contents = Vec::new();
            entry.read_to_end(&mut contents).unwrap();
            let name = entry.name().to_owned();
            let contents = edit(&name, contents);
            let name = renames
                .iter()
                .find(|(from, _)| *from == name)
                .map_or(name, |(_, to)| (*to).to_owned());
            entries.push((name, contents));
        }
        entries.extend(
            extra
                .iter()
                .map(|(name, data)| ((*name).to_owned(), data.clone())),
        );
        let borrowed: Vec<(&str, Vec<u8>)> = entries
            .iter()
            .map(|(name, data)| (name.as_str(), data.clone()))
            .collect();
        small_zip(&borrowed)
    }

    fn untouched(_: &str, contents: Vec<u8>) -> Vec<u8> {
        contents
    }

    /// Small limits to try the parts of a workbook against: 4 KiB for the
    /// shared strings, 2 KiB for any other part and 2 sheets.
    fn tight() -> WorkbookLimits {
        WorkbookLimits {
            zip: ZipLimits {
                max_entries: 100,
                max_entry_bytes: 1 << 20,
                max_total_bytes: 8 << 20,
            },
            sheets: SheetLimits {
                max_sheets: 2,
                ..SHEETS
            },
            max_shared_strings_bytes: 4096,
            max_part_bytes: 2048,
        }
    }

    fn strings_of(bytes: usize) -> Vec<u8> {
        let mut xml = String::from(
            r#"<?xml version="1.0"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">"#,
        );
        while xml.len() < bytes {
            xml.push_str("<si><t>xxxxxxxxxxxxxxxx</t></si>");
        }
        xml.push_str("</sst>");
        xml.into_bytes()
    }

    #[test]
    fn the_shared_strings_are_held_to_their_limit_under_any_name_the_calamine_finds() {
        let base = workbook(&[("P", &[&[Fixture::Shared("x"), Fixture::Shared("y")]])]);
        // The calamine looks the part up in lowercase and with `\` as `/`.
        for name in [
            "xl/sharedStrings.xml",
            "xl/SharedStrings.xml",
            "xl/sharedstrings.xml",
            "XL/SHAREDSTRINGS.XML",
            "xl\\sharedStrings.xml",
        ] {
            let edit = |entry: &str, contents: Vec<u8>| {
                if entry == "xl/sharedStrings.xml" {
                    strings_of(8192)
                } else {
                    contents
                }
            };
            let bytes = rebuilt(&base, &[("xl/sharedStrings.xml", name)], &edit, &[]);
            let error = message(open_xlsx(&bytes, "dcb", &tight()));
            assert!(
                error.contains("sharedStrings.xml") && error.contains("> 4096"),
                "{name}: {error}"
            );
            // Small enough, it opens, whatever the name.
            let small = |entry: &str, contents: Vec<u8>| {
                if entry == "xl/sharedStrings.xml" {
                    strings_of(300)
                } else {
                    contents
                }
            };
            let bytes = rebuilt(&base, &[("xl/sharedStrings.xml", name)], &small, &[]);
            assert!(open_xlsx(&bytes, "dcb", &tight()).is_ok(), "{name}");
        }
    }

    #[test]
    fn names_that_differ_only_by_case_or_slash_are_refused() {
        let base = workbook(&[("P", &[&[Fixture::Shared("x")]])]);
        for (left, right) in [
            ("xl/sharedStrings.xml", "xl/SharedStrings.xml"),
            ("xl/sharedStrings.xml", "xl\\sharedStrings.xml"),
            ("xl/workbook.xml", "XL/Workbook.xml"),
            ("xl/worksheets/sheet1.xml", "xl/worksheets/Sheet1.xml"),
        ] {
            let bytes = rebuilt(&base, &[], &untouched, &[(right, b"<x/>".to_vec())]);
            let error = message(open_xlsx(&bytes, "dcb", &WORKBOOK_LIMITS));
            assert!(
                error.contains("só diferem por caixa ou barra") && error.contains("dcb"),
                "{left} / {right}: {error}"
            );
        }
        assert!(open_xlsx(&base, "dcb", &WORKBOOK_LIMITS).is_ok());
    }

    #[test]
    fn a_part_that_is_not_a_sheet_has_a_limit_of_its_own() {
        let base = workbook(&[("P", &[&[Fixture::Text("x")]])]);
        let filler = |bytes: usize| vec![b' '; bytes];
        // 100 KiB: over the part limit (2 KiB), under the limit of an entry (1 MiB).
        for part in [
            "xl/styles.xml",
            "xl/workbook.xml.big",
            "xl/_rels/workbook.xml.rels.bak",
            "docProps/app.xml",
            "xl/theme/theme1.xml",
        ] {
            let bytes = rebuilt(&base, &[], &untouched, &[(part, filler(100 << 10))]);
            let error = message(open_xlsx(&bytes, "dcb", &tight()));
            assert!(
                error.contains("de uma parte da pasta de trabalho que não é uma aba")
                    && error.contains("> 2048"),
                "{part}: {error}"
            );
        }
        // A sheet of that size is a sheet: it has the limit of an entry.
        let bytes = rebuilt(
            &base,
            &[],
            &untouched,
            &[("xl/worksheets/sheet9.xml", filler(100 << 10))],
        );
        assert!(open_xlsx(&bytes, "dcb", &tight()).is_ok());
        // The part of the real workbook of the PMC list is small.
        assert!(open_xlsx(&base, "dcb", &tight()).is_ok());
    }

    #[test]
    fn a_relocated_workbook_does_not_move_its_parts_out_of_the_limits() {
        // `officeDocument` pointing at xl/worksheets/workbook.xml makes the
        // calamine load xl/worksheets/{workbook,styles,sharedStrings}.xml.
        let base = workbook(&[("P", &[&[Fixture::Text("x")]])]);
        let relocate = |entry: &str, contents: Vec<u8>| {
            if entry == "_rels/.rels" {
                String::from_utf8(contents)
                    .unwrap()
                    .replace(
                        "Target=\"xl/workbook.xml\"",
                        "Target=\"xl/worksheets/workbook.xml\"",
                    )
                    .into_bytes()
            } else {
                contents
            }
        };
        let filler = |bytes: usize| vec![b' '; bytes];
        for (part, data, expected) in [
            ("xl/worksheets/styles.xml", filler(100 << 10), "> 2048"),
            ("xl/worksheets/workbook.xml", filler(100 << 10), "> 2048"),
            (
                "xl/worksheets/sharedStrings.xml",
                strings_of(8192),
                "> 4096",
            ),
            (
                "xl/worksheets/_rels/workbook.xml.rels",
                filler(100 << 10),
                "> 2048",
            ),
        ] {
            let bytes = rebuilt(&base, &[], &relocate, &[(part, data)]);
            let error = message(open_xlsx(&bytes, "dcb", &tight()));
            assert!(error.contains(expected), "{part}: {error}");
        }
    }

    fn workbook_declaring(sheets: usize, element: &str) -> Vec<u8> {
        let base = workbook(&[("P", &[&[Fixture::Text("x")]])]);
        let many = |entry: &str, contents: Vec<u8>| {
            if entry == "xl/workbook.xml" {
                let mut xml = String::from(
                    r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
                );
                for _ in 0..sheets {
                    xml.push_str(element);
                }
                xml.push_str("</sheets></workbook>");
                xml.into_bytes()
            } else {
                contents
            }
        };
        rebuilt(&base, &[], &many, &[])
    }

    #[test]
    fn the_sheets_a_workbook_declares_are_counted_before_the_calamine_allocates_them() {
        let element = r#"<sheet name="P" sheetId="1" r:id="rId1"/>"#;
        // The workbook is refused by the count, not by what the calamine finds
        // wrong with sheets that have no relationship.
        let error = message(open_xlsx(&workbook_declaring(3, element), "dcb", &tight()));
        assert!(
            error.contains("abas declaradas no workbook.xml") && error.contains("3 > 2"),
            "{error}"
        );
        // Whatever the spelling of the element: prefixed, open and closed.
        for element in [
            r#"<x:sheet name="P" r:id="rId1"/>"#,
            r#"<sheet name="P" r:id="rId1"></sheet>"#,
            "<sheet/>",
            "<sheet\n/>",
        ] {
            let error = message(open_xlsx(&workbook_declaring(3, element), "dcb", &tight()));
            assert!(error.contains("abas declaradas"), "{element}: {error}");
        }
        // The container is not a sheet, and two is the limit.
        let two_bytes = workbook_declaring(2, element);
        let two = open_xlsx(&two_bytes, "dcb", &tight());
        assert!(
            !message_or_empty(two).contains("abas declaradas"),
            "two sheets are within the limit"
        );
        // A relocated workbook is counted too.
        let relocated = rebuilt(
            &workbook_declaring(3, element),
            &[("xl/workbook.xml", "xl/worksheets/workbook.xml")],
            &|entry, contents| {
                if entry == "_rels/.rels" {
                    String::from_utf8(contents)
                        .unwrap()
                        .replace(
                            "Target=\"xl/workbook.xml\"",
                            "Target=\"xl/worksheets/workbook.xml\"",
                        )
                        .into_bytes()
                } else {
                    contents
                }
            },
            &[("xl/workbook.xml", b"<workbook/>".to_vec())],
        );
        let error = message(open_xlsx(&relocated, "dcb", &tight()));
        assert!(error.contains("abas declaradas"), "{error}");
    }

    fn message_or_empty(result: Result<impl Sized, BoxError>) -> String {
        result
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
    }

    #[test]
    fn sheet_budget_is_shared_across_sheets() {
        let limits = SheetLimits {
            max_sheets: 2,
            max_cells: 5,
            ..SHEETS
        };
        let three = (0..3)
            .map(|column| (0, column, Fixture::Number(1.0)))
            .collect::<Vec<_>>();
        let bytes = workbook_cells(&[("A", &three), ("B", &three), ("C", &three)]);
        let mut book = open_xlsx(&bytes, "dcb", &WORKBOOK_LIMITS).unwrap();
        let mut budget = SheetBudget::new("dcb", &limits);
        assert!(read_sheet(&mut book, "A", &mut budget).is_ok());
        let error = message(read_sheet(&mut book, "B", &mut budget));
        assert!(
            error.contains("células não vazias") && error.contains("6 > 5"),
            "{error}"
        );
        let mut budget = SheetBudget::new(
            "dcb",
            &SheetLimits {
                max_cells: 100,
                ..limits
            },
        );
        read_sheet(&mut book, "A", &mut budget).unwrap();
        read_sheet(&mut book, "B", &mut budget).unwrap();
        let error = message(read_sheet(&mut book, "C", &mut budget));
        assert!(
            error.contains("abas examinadas") && error.contains("3 > 2"),
            "{error}"
        );
    }

    #[test]
    fn open_xlsx_rejects_other_formats_and_inflated_containers() {
        let error = message(open_xlsx(b"<html>\x1b[31m</html>", "dcb", &WORKBOOK_LIMITS));
        assert!(
            error.contains("esperado XLSX") && !error.contains('\u{1b}'),
            "{error}"
        );
        let error = message(open_xlsx(
            b"\xd0\xcf\x11\xe0 old xls",
            "dcb",
            &WORKBOOK_LIMITS,
        ));
        assert!(error.contains("esperado XLSX"), "{error}");
        let bytes = workbook(&[("P", &[&[Fixture::Text("x")]])]);
        let tight = WorkbookLimits {
            zip: ZipLimits {
                max_entries: 3,
                ..WORKBOOK
            },
            ..WORKBOOK_LIMITS
        };
        assert!(message(open_xlsx(&bytes, "dcb", &tight)).contains("entradas do ZIP"));
    }

    #[test]
    fn byte_budget_charges_saturating_and_reports_used() {
        let mut budget = ByteBudget::new("medicines_consultation", "bytes materializados", 10);
        budget.charge(4).unwrap();
        assert_eq!(budget.used(), 4);
        budget.charge(6).unwrap();
        assert_eq!(budget.used(), 10);
        let error = message(budget.charge(1));
        assert!(
            error.contains("Fonte medicines_consultation")
                && error.contains("bytes materializados")
                && error.contains("11 > 10"),
            "{error}"
        );
        // A sum past u64 saturates instead of wrapping around to a small value.
        let error = message(budget.charge(u64::MAX));
        assert!(error.contains(&format!("{} > 10", u64::MAX)), "{error}");
    }

    /// `printf 'A;B;C' | sha256sum`
    const ABC_SHA256: &str = "7cd48513adc915506cbac82595a82f69a6e525bf3051c7503abb1ecd79a163f7";

    #[test]
    fn header_line_ends_at_the_first_terminator_and_drops_the_bom() {
        for text in [
            "A;B;C",
            "A;B;C\n1;2;3\n",
            "A;B;C\r\n1;2;3\r\n",
            "A;B;C\r1;2;3\r",
            "\u{feff}A;B;C\n1;2;3",
        ] {
            assert_eq!(header_line(text), "A;B;C", "{text:?}");
            assert_eq!(header_sha256(text), ABC_SHA256, "{text:?}");
        }
        // Nothing else is normalized.
        for text in ["A;B;C ", " A;B;C", "a;b;c", "A;B;C;", "A;\"B\";C"] {
            assert_ne!(header_sha256(text), ABC_SHA256, "{text:?}");
        }
        assert_eq!(header_line(""), "");
        assert_eq!(header_line("\n1;2"), "");
    }

    #[test]
    fn check_header_refuses_a_different_hash_and_names_what_to_do() {
        assert!(check_header("cannabis", "A;B;C\n1;2;3\n", Some(ABC_SHA256), 64).is_ok());
        assert!(check_header("cannabis", "anything", None, 64).is_ok());
        let error = message(check_header("cannabis", "A;B;D\n", Some(ABC_SHA256), 64));
        assert!(
            error.contains("Fonte cannabis")
                && error.contains(&format!("esperado {ABC_SHA256}"))
                && error.contains(
                    "encontrado 4ee84d98376a6b36e43d8f16a61ed399b272ff02bdd63a8dd2b899eaee42bbfe"
                )
                && error.contains("a fonte foi recusada")
                && error.contains("atualize o hash em src/source_limits.rs"),
            "{error}"
        );
        // A header over the byte limit is a limit, whatever it hashes to.
        let error = message(check_header("cannabis", "A;B;CCCC", Some(ABC_SHA256), 7));
        assert!(
            error.contains("bytes do cabeçalho") && error.contains("8 > 7"),
            "{error}"
        );
    }

    #[test]
    fn every_csv_source_has_a_header_hash() {
        let names = [
            "medicines_consultation",
            "cannabis",
            "cosmetics",
            "sigtap_layout",
        ];
        assert_eq!(CSV_HEADER_SHA256.len(), names.len());
        for name in names {
            let hash = expected_header_sha256(name);
            assert!(
                hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
                "{name}: {hash}"
            );
            assert_eq!(csv_limits(name).header_sha256, Some(hash));
        }
        assert_eq!(
            COSMETICS_LINES.header_sha256,
            Some(expected_header_sha256("cosmetics"))
        );
        assert_eq!(
            SIGTAP_TABLES.layout_header_sha256,
            Some(expected_header_sha256("sigtap_layout"))
        );
    }

    #[test]
    fn scan_csv_stops_at_the_first_excess() {
        let limits = CsvLimits {
            max_columns: 4,
            max_header_bytes: 64,
            max_cells: 12,
            max_materialized_bytes: u64::MAX,
            header_sha256: None,
        };
        let scan = |csv: &[u8]| scan_csv(csv, b';', &limits, "cannabis");
        assert_eq!(
            scan(b"a;b;c\n1;2;3\n4;5;6\n").unwrap(),
            CsvShape {
                records: 3,
                header_columns: 3
            }
        );
        // The header too is held to the columns, before its record ends.
        let error = message(scan(b"a;b;c;d;e;f;g;h\n"));
        assert!(
            error.contains("campos em um registro") && error.contains("5 > 4"),
            "{error}"
        );
        // Four records of three columns: twelve cells fit, thirteen do not.
        assert!(scan(b"a;b;c\n1;2;3\n4;5;6\n7;8;9\n").is_ok());
        let error = message(scan(b"a;b;c\n1;2;3\n4;5;6\n7;8;9\n0;0;0\n"));
        assert!(
            error.contains("registros x colunas") && error.contains("15 > 12"),
            "{error}"
        );
        let error = message(scan(format!("a;{}\n", "b".repeat(100)).as_bytes()));
        assert!(error.contains("bytes do cabeçalho"), "{error}");
    }

    /// The recorded hashes against the header of the real cosmetics file and of
    /// every layout of the real SIGTAP ZIP (the medicine and cannabis files are
    /// checked by `csv_rows_match_the_reference_on_real_sources`).
    #[test]
    #[ignore = "reads the real sources of CATALOGO_REAL_SOURCES"]
    fn recorded_header_hashes_match_the_real_cosmetics_and_sigtap_sources() {
        let folder = std::env::var("CATALOGO_REAL_SOURCES")
            .expect("set CATALOGO_REAL_SOURCES to a folder with the preserved sources");
        let find = |prefix: &str| {
            std::fs::read_dir(&folder)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    let name = path.file_name().unwrap().to_string_lossy();
                    name.starts_with(prefix)
                })
                .unwrap_or_else(|| panic!("{prefix} not in {folder}"))
        };
        let mut head = vec![0u8; 4096];
        let read = std::fs::File::open(find("cosmetics-"))
            .unwrap()
            .read(&mut head)
            .unwrap();
        let text = encoding_rs::WINDOWS_1252.decode(&head[..read]).0;
        check_header(
            "cosmetics",
            &text,
            Some(expected_header_sha256("cosmetics")),
            64 * 1024,
        )
        .unwrap();
        let bytes = std::fs::read(find("sigtap-")).unwrap();
        let mut archive = open_zip(&bytes, &ARCHIVE, "sigtap").unwrap();
        let mut layouts = 0;
        for index in 0..archive.len() {
            let name = archive.by_index(index).unwrap().name().to_string();
            if !name.ends_with("_layout.txt") {
                continue;
            }
            let mut contents = Vec::new();
            archive
                .by_index(index)
                .unwrap()
                .read_to_end(&mut contents)
                .unwrap();
            check_header(
                &name,
                &String::from_utf8_lossy(&contents),
                Some(expected_header_sha256("sigtap_layout")),
                64 * 1024,
            )
            .unwrap();
            layouts += 1;
        }
        assert_eq!(layouts, 41);
    }

    #[test]
    #[ignore = "reads the real sources of CATALOGO_REAL_SOURCES"]
    fn guarded_reader_matches_calamine_on_real_sources() {
        let folder = std::env::var("CATALOGO_REAL_SOURCES")
            .expect("set CATALOGO_REAL_SOURCES to a folder with the preserved sources");
        let mut compared = 0;
        for entry in std::fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            let bytes = std::fs::read(&path).unwrap();
            let workbook_bytes = if name.ends_with(".xlsx") {
                bytes
            } else if name.starts_with("ans_tuss_sigtap") && name.ends_with(".zip") {
                let mut archive = open_zip(&bytes, &ARCHIVE, "ans_tuss_sigtap").unwrap();
                let inner = (0..archive.len())
                    .map(|index| archive.by_index(index).unwrap().name().to_string())
                    .find(|inner| inner.to_lowercase().ends_with(".xlsx"))
                    .unwrap();
                let mut contents = Vec::new();
                archive
                    .by_name(&inner)
                    .unwrap()
                    .read_to_end(&mut contents)
                    .unwrap();
                contents
            } else {
                continue;
            };
            let mut guarded = open_xlsx(&workbook_bytes, &name, &WORKBOOK_LIMITS).unwrap();
            let mut expected = open_workbook_auto_from_rs(Cursor::new(&workbook_bytes)).unwrap();
            let mut budget = SheetBudget::new(&name, &SHEETS);
            for sheet in guarded.sheet_names() {
                let actual = read_sheet(&mut guarded, &sheet, &mut budget).unwrap();
                let wanted = expected.worksheet_range(&sheet).unwrap();
                assert_eq!(actual.start(), wanted.start(), "{name} {sheet}");
                assert_eq!(actual.end(), wanted.end(), "{name} {sheet}");
                assert!(actual == wanted, "{name} {sheet}: cells differ");
                compared += 1;
            }
        }
        assert!(compared >= 3, "only {compared} sheets compared in {folder}");
    }

    #[test]
    fn the_pmc_list_is_held_to_twice_its_reference_and_says_so() {
        // 25 MiB, computed apart from the table: 2 x 12.844.990 B rounded up.
        assert_eq!(download_limit("medicines_pmc"), 26_214_400);
        assert!(download_limit("medicines_pmc") >= 2 * 12_844_990);
        let error = LimitExceeded::download(
            "medicines_pmc",
            "bytes declarados (Content-Length)",
            26_214_401,
            download_limit("medicines_pmc"),
        )
        .to_string();
        assert!(
            error.contains("o teto é 2× o tamanho de referência (12844990 bytes em 2026-12-04)"),
            "{error}"
        );
        assert_eq!(CMED_PAGE_LIMIT, 4 * MIB);
    }

    fn row(cells: &[&str]) -> Vec<String> {
        cells.iter().map(|cell| cell.to_string()).collect()
    }

    #[test]
    fn a_sheet_header_hashes_its_cells_joined_by_tabs_without_any_normalization() {
        use sha2::{Digest, Sha256};
        let hex = |text: &str| {
            Sha256::digest(text.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        assert_eq!(sheet_header_sha256(&row(&["A", "B", "C"])), hex("A\tB\tC"));
        // Nothing is trimmed: not even the no-break space, which `trim` removes.
        assert_ne!(
            sheet_header_sha256(&row(&["A", "B\u{a0}"])),
            sheet_header_sha256(&row(&["A", "B"]))
        );
        // A trailing empty cell is not part of the row.
        assert_eq!(
            sheet_header_sha256(&row(&["A", "B", ""])),
            sheet_header_sha256(&row(&["A", "B"]))
        );
        // An empty cell inside the row is.
        assert_ne!(
            sheet_header_sha256(&row(&["A", "", "B"])),
            sheet_header_sha256(&row(&["A", "B"]))
        );
    }

    #[test]
    fn check_sheet_header_accepts_the_recorded_row_and_refuses_any_other() {
        let expected = sheet_header_sha256(&row(&["A", "B", "C"]));
        assert!(check_sheet_header("medicines_pmc", &row(&["A", "B", "C"]), &expected).is_ok());
        for changed in [
            row(&["A", "X", "C"]),
            row(&["A", "C"]),
            row(&["A", "C", "B"]),
            row(&["A", "B", "C", "D"]),
            row(&["A", "B", "C\u{a0}"]),
            row(&["a", "B", "C"]),
        ] {
            let error = message(check_sheet_header("medicines_pmc", &changed, &expected));
            assert!(
                error.contains("Fonte medicines_pmc")
                    && error.contains("cabeçalho da planilha diferente do esperado")
                    && error.contains(&format!("esperado {expected}"))
                    && error.contains(&format!("encontrado {}", sheet_header_sha256(&changed)))
                    && error.contains("a fonte foi recusada")
                    && error.contains("src/source_limits.rs (SHEET_HEADER_SHA256)"),
                "{changed:?}: {error}"
            );
        }
    }

    const YEAR_CELL: &str = "COMERCIALIZAÇÃO";

    /// The header of a list with the year column at `position`.
    fn header_with(year_cell: &str) -> Vec<String> {
        row(&["SUBSTÂNCIA", "REGISTRO", year_cell, "DESTINAÇÃO COMERCIAL"])
    }

    fn recorded_hash() -> String {
        sheet_header_sha256(&row(&[
            "SUBSTÂNCIA",
            "REGISTRO",
            "COMERCIALIZAÇÃO <ano>",
            "DESTINAÇÃO COMERCIAL",
        ]))
    }

    #[test]
    fn the_year_of_the_commercialization_column_is_not_part_of_the_hash() {
        let expected = recorded_hash();
        for year in ["2025", "2026", "1999", "0000", "9999"] {
            let found = check_sheet_header(
                "medicines_pmc",
                &header_with(&format!("{YEAR_CELL} {year}")),
                &expected,
            )
            .unwrap_or_else(|error| panic!("{year}: {error}"));
            // The year read is returned for the log.
            assert_eq!(found, [format!("{YEAR_CELL} {year}")]);
        }
        // The hash of the header as written is not the recorded one: the
        // placeholder is what is hashed.
        assert_ne!(
            sheet_header_sha256(&header_with("COMERCIALIZAÇÃO 2025")),
            expected
        );
        assert_eq!(
            sheet_header_sha256(
                &canonical_sheet_header("medicines_pmc", &header_with("COMERCIALIZAÇÃO 2025")).0
            ),
            expected
        );
    }

    #[test]
    fn only_a_whole_cell_of_the_name_and_four_digits_is_a_year() {
        let expected = recorded_hash();
        for refused in [
            "COMERCIALIZAÇÃO 2025 ",
            " COMERCIALIZAÇÃO 2025",
            "COMERCIALIZAÇÃO 2025\u{a0}",
            "COMERCIALIZAÇÃO\u{a0}2025",
            "COMERCIALIZAÇÃO  2025",
            "COMERCIALIZAÇÃO 25",
            "COMERCIALIZAÇÃO 20255",
            "COMERCIALIZAÇÃO 202",
            "COMERCIALIZAÇÃO",
            "COMERCIALIZAÇÃO ",
            "COMERCIALIZACAO 2025",
            "comercialização 2025",
            "COMERCIALIZAÇÃO 2O25",
            "COMERCIALIZAÇÃO ٢٠٢٥",
            "COMERCIALIZAÇÃO 2025/2026",
            "COMERCIALIZAÇÃO <ano>x",
            // The placeholder itself is not a year: a header that spells it
            // out must not hash like one that has a year.
            "COMERCIALIZAÇÃO <ano>",
            "XCOMERCIALIZAÇÃO 2025",
        ] {
            let error = message(check_sheet_header(
                "medicines_pmc",
                &header_with(refused),
                &expected,
            ));
            assert!(
                error.contains("cabeçalho da planilha diferente do esperado"),
                "{refused:?}: {error}"
            );
        }
    }

    #[test]
    fn the_year_column_has_to_be_where_it_was_and_only_once() {
        let expected = recorded_hash();
        let year = "COMERCIALIZAÇÃO 2026";
        for moved in [
            row(&["SUBSTÂNCIA", year, "REGISTRO", "DESTINAÇÃO COMERCIAL"]),
            row(&["SUBSTÂNCIA", "REGISTRO", "DESTINAÇÃO COMERCIAL", year]),
            // Two columns of the kind, one of them in place of another column.
            row(&["SUBSTÂNCIA", year, year, "DESTINAÇÃO COMERCIAL"]),
            // Two columns of the kind, the recorded one and one more.
            row(&["SUBSTÂNCIA", "REGISTRO", year, year, "DESTINAÇÃO COMERCIAL"]),
            row(&["SUBSTÂNCIA", "REGISTRO", year, "DESTINAÇÃO COMERCIAL", year]),
            // The column absent.
            row(&["SUBSTÂNCIA", "REGISTRO", "DESTINAÇÃO COMERCIAL"]),
        ] {
            assert!(
                check_sheet_header("medicines_pmc", &moved, &expected).is_err(),
                "{moved:?}"
            );
        }
    }

    #[test]
    fn only_the_pmc_list_has_a_variable_cell() {
        // Another source gets no canonical cell: the year is part of its hash.
        let cells = header_with("COMERCIALIZAÇÃO 2025");
        let (canonical, found) = canonical_sheet_header("dcb", &cells);
        assert_eq!(canonical, cells);
        assert!(found.is_empty());
        assert_eq!(SHEET_HEADER_VARIABLE_CELLS.len(), 1);
        assert_eq!(SHEET_HEADER_VARIABLE_CELLS[0].0, "medicines_pmc");
    }

    #[test]
    fn every_sheet_source_has_a_header_hash() {
        assert_eq!(SHEET_HEADER_SHA256.len(), 1);
        let hash = expected_sheet_header_sha256("medicines_pmc");
        assert!(
            hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "{hash}"
        );
    }

    fn shared_strings_bytes(bytes: &[u8]) -> u64 {
        let mut archive = open_zip(bytes, &WORKBOOK, "dcb").unwrap();
        let entry = archive.by_name("xl/sharedStrings.xml").unwrap();
        std::io::copy(&mut entry.take(u64::MAX), &mut std::io::sink()).unwrap()
    }

    #[test]
    fn open_xlsx_holds_the_shared_strings_to_their_own_limit() {
        let long = "x".repeat(500);
        let bytes = workbook(&[("P", &[&[Fixture::Shared(&long), Fixture::Shared("y")]])]);
        let size = shared_strings_bytes(&bytes);
        let with_limit = |max_shared_strings_bytes| WorkbookLimits {
            max_shared_strings_bytes,
            ..WORKBOOK_LIMITS
        };
        assert!(open_xlsx(&bytes, "dcb", &with_limit(size)).is_ok());
        let error = message(open_xlsx(&bytes, "dcb", &with_limit(size - 1)));
        assert!(
            error.contains("tamanho descompactado (ao menos) de sharedStrings.xml")
                && error.contains(&format!("{size} > {}", size - 1)),
            "{error}"
        );
        // The limit measures what is there, one byte past it, not the header.
        // A workbook without shared strings has nothing to hold.
        let plain = workbook(&[("P", &[&[Fixture::Text("x")]])]);
        assert!(open_xlsx(&plain, "dcb", &with_limit(0)).is_ok());
    }

    #[test]
    fn the_pmc_workbook_limits_are_tighter_than_the_common_ones_for_the_strings_only() {
        // The shared strings of the common workbooks keep the 32 MiB they had.
        assert_eq!(WORKBOOK_LIMITS.max_shared_strings_bytes, 32 * MIB);
        assert_eq!(CMED_PMC_WORKBOOK.max_shared_strings_bytes, 20 * MIB);
        assert_eq!(CMED_PMC_WORKBOOK.zip.max_entries, 64);
        assert_eq!(CMED_PMC_WORKBOOK.zip.max_entry_bytes, 160 * MIB);
        assert_eq!(CMED_PMC_WORKBOOK.zip.max_total_bytes, 192 * MIB);
        assert_eq!(CMED_PMC_WORKBOOK.sheets.max_rows, 60_000);
        assert_eq!(CMED_PMC_WORKBOOK.sheets.max_columns, 160);
        assert_eq!(CMED_PMC_WORKBOOK.sheets.max_box_cells, 4_500_000);
        assert_eq!(CMED_PMC_WORKBOOK.sheets.max_cells, 4_000_000);
        assert_eq!(CMED_PMC_WORKBOOK.sheets.max_text_bytes, 40 * MIB);
        assert_eq!(WORKBOOK_LIMITS.sheets.max_rows, SHEETS.max_rows);
    }

    #[test]
    fn a_part_of_the_pmc_workbook_that_is_not_a_sheet_is_held_to_4_mib() {
        // The real list has 10.525 bytes in its largest such part; the common
        // workbooks keep 32 MiB, since the largest of their real parts is far
        // bigger.
        assert_eq!(CMED_PMC_WORKBOOK.max_part_bytes, 4 * MIB);
        assert_eq!(WORKBOOK_LIMITS.max_part_bytes, 32 * MIB);
        let base = workbook(&[("P", &[&[Fixture::Text("x")]])]);
        let filler = |bytes: u64| vec![b' '; bytes as usize];
        // Over 4 MiB and well under 32 MiB, the size the part used to be let have.
        for part in ["xl/workbook.xml.big", "xl/_rels/workbook.xml.rels.bak"] {
            let hostile = rebuilt(&base, &[], &untouched, &[(part, filler(5 * MIB))]);
            let error = message(open_xlsx(&hostile, "pmc", &CMED_PMC_WORKBOOK));
            assert!(
                error.contains("de uma parte da pasta de trabalho que não é uma aba")
                    && error.contains(&format!("> {}", 4 * MIB)),
                "{part}: {error}"
            );
            // The common workbooks still take it.
            assert!(
                open_xlsx(&hostile, "dcb", &WORKBOOK_LIMITS).is_ok(),
                "{part}"
            );
        }
        // 4 MiB exactly is accepted; a sheet is not a part and keeps its own limit.
        let edge = rebuilt(
            &base,
            &[],
            &untouched,
            &[("docProps/extra.xml", filler(4 * MIB))],
        );
        assert!(open_xlsx(&edge, "pmc", &CMED_PMC_WORKBOOK).is_ok());
        let sheet = rebuilt(
            &base,
            &[],
            &untouched,
            &[("xl/worksheets/sheet9.xml", filler(5 * MIB))],
        );
        assert!(open_xlsx(&sheet, "pmc", &CMED_PMC_WORKBOOK).is_ok());
    }
}
