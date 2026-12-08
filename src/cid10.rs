//! CID-10 catalog (ADR 0010).
//!
//! The codes and names come from the CNV tables of the SIM (DATASUS, version
//! 2019), read from `OBITOS_CID10_TAB.zip`. The CNV label field has a fixed
//! width, so a long name arrives cut. When the label reaches that limit, the
//! full name comes from the DATASUS CSV of 2008, looked up **by code** (never
//! by the start of the name). Both sources travel over plain text (FTP and
//! HTTP), so the SHA-256 of what is read is pinned in this file.

use crate::downloads::Manifest;
use crate::log_text::log_text;
use crate::output::{write_atomic, write_batches};
use crate::source_limits::{ARCHIVE, BoxError, CID10_SIM_ARCHIVE, open_zip};
use encoding_rs::WINDOWS_1252;
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Read,
    path::Path,
    sync::LazyLock,
};

/// Folder of the ZIP of the SIM that holds the CID-10 CNV tables.
const SIM_FOLDER: &str = "OBITOS_CID10_TAB/tabdo/";

/// SHA-256 of each `tabdo/CID10_NN.CNV` of the SIM, measured on 2026-12-08. They
/// are the ones of the `CNVS_CID10_v2019.rar` of the same folder of the FTP.
/// The hash of the ZIP itself is not pinned: it changes with the other tables.
pub const CNV_SHA256: &[(&str, &str)] = &[
    (
        "CID10_01.CNV",
        "828ed0d5cfbe5048b43e2e2ea5677a44e03cf48ad43b50fbfa48252953eb6b2b",
    ),
    (
        "CID10_02.CNV",
        "285811310232b4d06d48739d63c40da9e6bf10087145cba4d0ed9d8d4a7b81a7",
    ),
    (
        "CID10_03.CNV",
        "0dc9e96e58aae99e5a25b6a883c318bffe422332161ad3aff9827b02d5764c5f",
    ),
    (
        "CID10_04.CNV",
        "c39ca5f316fa30906f5062bf6a3dc319df491840a383f5a5b10c1eb88bc588d9",
    ),
    (
        "CID10_05.CNV",
        "060b869224aa18166cb0c8fedd2a07a4a65e43018674140649842ba11fa58121",
    ),
    (
        "CID10_06.CNV",
        "5c4076970132547b535c81e0beb450f9273ea6f6e99937da21bffedb9943b543",
    ),
    (
        "CID10_07.CNV",
        "6f6f01672a6a668bef4c6c22a9eac9f05a093ab261ac717c537d03a5daa86e57",
    ),
    (
        "CID10_08.CNV",
        "05e4bd029f9151422d4cc79ad36f4842a240c19e7962dec4c49a8a99c487d328",
    ),
    (
        "CID10_09.CNV",
        "0f00a62afed083241441bf2442d83382a7630a5ea87364e2058bc264def5d3fc",
    ),
    (
        "CID10_10.CNV",
        "00f0ad03f7e31a414ff752c7f875725cbd48ffe8102afb16b7617a79e150aa3d",
    ),
    (
        "CID10_11.CNV",
        "327e9ecc816c1d5c22cf3ca20ac74161826f89e62109892eab4bf09c1f64e798",
    ),
    (
        "CID10_12.CNV",
        "dffb2ba2cefe502fcc15a05b57bd8c11fbdf05cc073f9a66f9ff346a910d3619",
    ),
    (
        "CID10_13.CNV",
        "8b44033391c29735864b5bac646fefc487eb016446007c3fb672fb060684922f",
    ),
    (
        "CID10_14.CNV",
        "4a6bbb6fb0d302269b7123d367920e0e4b3b4999a069107fab7af2b143fe3be5",
    ),
    (
        "CID10_15.CNV",
        "d2f3a37e8f8a78da752eb88787b1b78a4b5b0551fd6cfbf59686b1ebcc2ee4a3",
    ),
    (
        "CID10_16.CNV",
        "1c0f549659bbd0fc909a6e141c24e01ff44d4161fe85cf8140e27fa0cbba1f82",
    ),
    (
        "CID10_17.CNV",
        "0ae744941d56bf0ff2cad6a1c046f22c7089c4425ace04e1ba306c9780db0a99",
    ),
    (
        "CID10_18.CNV",
        "cf88d3380bd50c869eda9da59acbbfa6d4ec31f09bb5315f17f28d9e97d63bc6",
    ),
    (
        "CID10_19.CNV",
        "78d109448b0a18abee8fb81cd37f7d00ec30540e96fc614d5e3ef0e6101d6d3b",
    ),
    (
        "CID10_20.CNV",
        "7d9ecceae9ed2226404591839a7a3ec9d15884c95e3ca84775a5a5938fd8924a",
    ),
    (
        "CID10_21.CNV",
        "82f707bb4074d106abccddf6689e2f6d7c1c2c206cedcbf37faf551e7a102d5a",
    ),
    (
        "CID10_22.CNV",
        "f5bccffded7757010b83c628230702725dbc05b2a996dc8427a78ee96729f4fd",
    ),
];

/// SHA-256 of `CID10CSV.zip` of the DATASUS (2007-10-01), measured on 2026-12-08.
pub const DATASUS_2008_SHA256: &str =
    "84f23809275575f751255048064bbb244b0de33fd5987ab98df0f98e5f5d2c95";

/// What each source must hash to. The binary has no way to relax them: the
/// tests pass the pins of their own synthetic ZIPs to [`normalize_with`].
pub struct Pins<'a> {
    /// `(name in capitals, SHA-256)` of each `CID10_NN.CNV` the ZIP must hold.
    pub cnv: &'a [(&'a str, &'a str)],
    /// SHA-256 of the whole ZIP of the CSV of 2008.
    pub datasus_2008: &'a str,
}

/// The pins of the sources read by the program.
pub const PINS: Pins<'static> = Pins {
    cnv: CNV_SHA256,
    datasus_2008: DATASUS_2008_SHA256,
};

/// Sanity limits of the result, with the value measured on 2026-12-08 beside
/// each. A source that falls outside them is refused as a whole.
pub struct Ceilings<'a> {
    /// Codes (measured: 14.465).
    pub total: std::ops::RangeInclusive<usize>,
    /// Categories (measured: 2.065).
    pub min_categories: usize,
    /// Subcategories (measured: 12.400).
    pub min_subcategories: usize,
    /// Codes that must be there: A00, A00.0, U07.1, U09.9 and Z99.
    pub required: &'a [&'a str],
    /// Names at the limit of the field (measured: 2.199).
    pub max_at_limit: usize,
    /// Names left cut (measured: 6).
    pub max_truncated: usize,
    /// Names that continue after the code in the tail (measured: 1).
    pub max_continued: usize,
    /// Prefix warnings (measured: 1).
    pub max_prefix_warnings: usize,
    /// Characters of a name (measured: 264 in the longest).
    pub max_display_chars: usize,
}

/// The limits of the program.
pub const CEILINGS: Ceilings<'static> = Ceilings {
    total: 14_000..=20_000,
    min_categories: 2_000,
    min_subcategories: 12_000,
    required: &["A00", "A000", "U071", "U099", "Z99"],
    max_at_limit: 3_000,
    max_truncated: 20,
    max_continued: 2,
    max_prefix_warnings: 50,
    max_display_chars: 300,
};

/// The documents of the catalog (ordered by `code`) and the report of the run.
#[derive(Debug)]
pub struct Normalized {
    pub documents: Vec<Value>,
    pub report: Value,
}

/// Reads the two sources with the real pins and limits.
pub fn normalize(sim_zip: &[u8], csv_zip: &[u8]) -> Result<Normalized, BoxError> {
    normalize_with(&PINS, &CEILINGS, sim_zip, csv_zip)
}

/// [`normalize`] with explicit pins and limits, for the tests.
pub fn normalize_with(
    pins: &Pins,
    ceilings: &Ceilings,
    sim_zip: &[u8],
    csv_zip: &[u8],
) -> Result<Normalized, BoxError> {
    let sim = read_sim(pins, sim_zip)?;
    let datasus = read_datasus_2008(pins, csv_zip)?;
    build(ceilings, sim, &datasus)
}

/// Writes the batches in `cid10/`, `counts.cid10` of the manifest and the
/// report of the run (`cid10-report.json`, which the consumers do not read).
pub fn publish(
    normalized: Normalized,
    output: &Path,
    batch_size: usize,
    manifest: &mut Manifest,
) -> Result<(), BoxError> {
    let Normalized { documents, report } = normalized;
    let count = write_batches(output, "cid10", documents, batch_size)?;
    manifest.counts.insert("cid10".into(), count);
    write_atomic(
        &output.join("cid10-report.json"),
        &serde_json::to_vec_pretty(&report)?,
    )?;
    Ok(())
}

/// One data line of a CNV table.
#[derive(Debug, PartialEq, Eq)]
struct SimRow {
    /// `@`, `&` or `#` before the code, as it came.
    marker: Option<char>,
    code: String,
    /// The label with the spaces collapsed and trimmed, with what continues in
    /// the tail pasted on and the remission (` >> <code>`) taken out.
    label: String,
    /// The code the remission points to, without the dot.
    replaced_by: Option<String>,
    /// The label field is as full as the file format allows, and nothing
    /// continues in the tail: the name may have been cut.
    at_limit: bool,
    continued: bool,
}

/// Columns of the field (code and label) of a data line.
const FIELD_CHARS: usize = 101;
/// A field with this many characters (without the trailing spaces) is taken to
/// be at the limit. It is 98 and not 99 because the cut also falls on a space
/// (the name of A16.4 and 274 others).
const AT_LIMIT_CHARS: usize = 98;

static DATA_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^ {0,8}[0-9]{1,9}  (.*)$").unwrap());
static FIELD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([@&#]?)([A-Z][0-9]{2}[0-9]?)(-?) (.*)$").unwrap());
static TAIL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([A-Z][0-9]{2}[0-9 ]),(.*)$").unwrap());
static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z][0-9]{2}[0-9]?$").unwrap());
/// A name that ends in ` >> <code>` (the code with or without the dot): the
/// SIM points an old code to the one that replaces it. Only one remission, and
/// only at the end, is accepted.
static REMISSION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([^>]*[^>\s]) >> ([A-Z][0-9]{2}(?:\.?[0-9])?)$").unwrap());

/// Collapses runs of whitespace into one space and trims the ends.
fn collapse_spaces(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn mismatch(source: &str, what: &str, expected: &str, found: &str) -> BoxError {
    format!(
        "Fonte {source}: o SHA-256 de {} diverge do pino (esperado {expected}, encontrado {found}). A fonte mudou: siga o procedimento do ADR 0010 (docs/adr/0010-fonte-do-cid10.md) antes de atualizar o pino em src/cid10.rs",
        log_text(what)
    )
    .into()
}

/// Decodes a Windows-1252 text. The bytes that file has no character for (such
/// as 0x81) decode to C1 controls, which are refused: they would be garbage.
fn decode(source: &str, name: &str, bytes: &[u8]) -> Result<String, BoxError> {
    let (text, _, _) = WINDOWS_1252.decode(bytes);
    if let Some(character) = text
        .chars()
        .find(|character| ('\u{80}'..='\u{9f}').contains(character))
    {
        return Err(format!(
            "Fonte {source}: {} tem um byte sem caractere em Windows-1252 (U+{:04X})",
            log_text(name),
            character as u32
        )
        .into());
    }
    Ok(text.into_owned())
}

/// The lines of a CRLF text. A lone `\r` or `\n` is an error.
fn crlf_lines<'a>(source: &str, name: &str, text: &'a str) -> Result<Vec<&'a str>, BoxError> {
    let mut lines: Vec<&str> = text.split("\r\n").collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    if let Some(index) = lines.iter().position(|line| line.contains(['\r', '\n'])) {
        return Err(format!(
            "Fonte {source}: {} tem quebra de linha que não é CRLF na linha {}",
            log_text(name),
            index + 1
        )
        .into());
    }
    Ok(lines)
}

/// Parses one CNV table. `name` is only for the messages.
fn parse_cnv(name: &str, bytes: &[u8]) -> Result<Vec<SimRow>, BoxError> {
    const SOURCE: &str = "cid10_sim";
    let text = decode(SOURCE, name, bytes)?;
    let lines = crlf_lines(SOURCE, name, &text)?;
    let bad = |line: usize, why: &str| -> BoxError {
        format!(
            "Fonte {SOURCE}: {} linha {}: {why}",
            log_text(name),
            line + 1
        )
        .into()
    };
    let header: Vec<&str> = lines
        .first()
        .map_or(vec![], |line| line.split_whitespace().collect());
    let declared = match header.as_slice() {
        ["N", count, "4", "L"] => count
            .parse::<usize>()
            .map_err(|_| bad(0, "cabeçalho com contagem inválida"))?,
        _ => return Err(bad(0, "cabeçalho diferente de `N <registros> 4 L`")),
    };
    let mut rows = Vec::with_capacity(declared);
    for (index, line) in lines.iter().enumerate().skip(1) {
        if line.is_empty() {
            continue;
        }
        let rest = DATA_LINE
            .captures(line)
            .map(|captures| captures[1].to_string())
            .ok_or_else(|| bad(index, "linha que não é de dado"))?;
        let field: String = rest.chars().take(FIELD_CHARS).collect();
        let tail: String = rest.chars().skip(FIELD_CHARS).collect();
        let captures = FIELD
            .captures(&field)
            .ok_or_else(|| bad(index, "campo sem código no formato esperado"))?;
        let marker = captures[1].chars().next();
        let code = captures[2].to_string();
        let label = captures[4].trim().to_string();
        let tail_captures = TAIL
            .captures(&tail)
            .ok_or_else(|| bad(index, "cauda sem o código em 4 colunas e vírgula"))?;
        if tail_captures[1].trim_end() != code {
            return Err(bad(index, "a cauda tem outro código"));
        }
        let continuation = tail_captures[2].to_string();
        let continued = !continuation.is_empty();
        let at_limit = !continued && field.trim_end().chars().count() >= AT_LIMIT_CHARS;
        let joined = collapse_spaces(&format!("{label}{continuation}"));
        let (label, replaced_by) = if joined.contains(">>") {
            let captures = REMISSION.captures(&joined).ok_or_else(|| {
                bad(
                    index,
                    &format!(
                        "remissão `>>` fora do formato ` >> <código>` no fim do nome de {}",
                        log_text(&code)
                    ),
                )
            })?;
            let target = captures[2].replace('.', "");
            (captures[1].to_string(), Some(target))
        } else {
            (joined, None)
        };
        rows.push(SimRow {
            marker,
            code,
            label,
            replaced_by,
            at_limit,
            continued,
        });
    }
    if rows.len() != declared {
        return Err(format!(
            "Fonte {SOURCE}: {} declara {declared} registros e tem {}",
            log_text(name),
            rows.len()
        )
        .into());
    }
    Ok(rows)
}

/// The rows of every CNV table of the SIM ZIP, after the pins.
fn read_sim(pins: &Pins, zip: &[u8]) -> Result<Vec<SimRow>, BoxError> {
    const SOURCE: &str = "cid10_sim";
    let mut archive = open_zip(zip, &CID10_SIM_ARCHIVE, SOURCE)?;
    // `CID10_NN.cnv` in the folder, with the extension in any case: the 22
    // names of the pins. The rest of the folder and the other folders are not
    // read.
    let table = Regex::new(r"^CID10_([0-9]{2})\.(?i:cnv)$").unwrap();
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    for index in 0..archive.len() {
        let name = archive
            .name_for_index(index)
            .ok_or("entrada do ZIP sem nome")?
            .to_string();
        let Some(file) = name.strip_prefix(SIM_FOLDER) else {
            continue;
        };
        let Some(captures) = table.captures(file) else {
            continue;
        };
        let key = format!("CID10_{}.CNV", &captures[1]);
        if found.insert(key.clone(), index).is_some() {
            return Err(format!(
                "Fonte {SOURCE}: duas entradas do ZIP para {}",
                log_text(&key)
            )
            .into());
        }
    }
    for key in found.keys() {
        if !pins.cnv.iter().any(|(name, _)| name == key) {
            return Err(
                format!("Fonte {SOURCE}: {} não tem pino (ADR 0010)", log_text(key)).into(),
            );
        }
    }
    let mut rows = Vec::new();
    for (name, pin) in pins.cnv {
        let index = *found.get(*name).ok_or_else(|| {
            format!(
                "Fonte {SOURCE}: faltou {} no ZIP (esperado {SIM_FOLDER}{})",
                log_text(name),
                log_text(name)
            )
        })?;
        let mut bytes = Vec::new();
        archive
            .by_index(index)?
            .take(CID10_SIM_ARCHIVE.max_entry_bytes + 1)
            .read_to_end(&mut bytes)?;
        let digest = hex_sha256(&bytes);
        if !digest.eq_ignore_ascii_case(pin) {
            return Err(mismatch(SOURCE, name, pin, &digest));
        }
        rows.extend(parse_cnv(name, &bytes)?);
    }
    Ok(rows)
}

/// The names of the CSV of 2008, by code.
fn read_datasus_2008(pins: &Pins, zip: &[u8]) -> Result<BTreeMap<String, String>, BoxError> {
    const SOURCE: &str = "cid10_datasus_2008";
    let digest = hex_sha256(zip);
    if !digest.eq_ignore_ascii_case(pins.datasus_2008) {
        return Err(mismatch(SOURCE, "CID10CSV.zip", pins.datasus_2008, &digest));
    }
    let mut archive = open_zip(zip, &ARCHIVE, SOURCE)?;
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    // (file, literal header, fields in a line, index of the name)
    let files = [
        (
            "CID-10-CATEGORIAS.CSV",
            "CAT;CLASSIF;DESCRICAO;DESCRABREV;REFER;EXCLUIDOS;",
            7,
            2,
        ),
        (
            "CID-10-SUBCATEGORIAS.CSV",
            "SUBCAT;CLASSIF;RESTRSEXO;CAUSAOBITO;DESCRICAO;DESCRABREV;REFER;EXCLUIDOS;",
            9,
            4,
        ),
    ];
    for (file, header, fields, name_at) in files {
        let mut bytes = Vec::new();
        archive
            .by_name(file)
            .map_err(|_| format!("Fonte {SOURCE}: faltou {file} no ZIP"))?
            .take(ARCHIVE.max_entry_bytes + 1)
            .read_to_end(&mut bytes)?;
        let text = decode(SOURCE, file, &bytes)?;
        let lines = crlf_lines(SOURCE, file, &text)?;
        if lines.first() != Some(&header) {
            return Err(
                format!("Fonte {SOURCE}: {file} tem cabeçalho diferente do esperado").into(),
            );
        }
        let mut seen = BTreeSet::new();
        for (index, line) in lines.iter().enumerate().skip(1) {
            let cells: Vec<&str> = line.split(';').collect();
            if cells.len() != fields {
                return Err(format!(
                    "Fonte {SOURCE}: {file} linha {}: {} campos em vez de {fields}",
                    index + 1,
                    cells.len()
                )
                .into());
            }
            let code = cells[0].trim();
            let name = cells[name_at].trim();
            if !CODE.is_match(code) || name.is_empty() {
                return Err(format!(
                    "Fonte {SOURCE}: {file} linha {}: código ou nome inválido ({})",
                    index + 1,
                    log_text(code)
                )
                .into());
            }
            if !seen.insert(code.to_string()) {
                return Err(
                    format!("Fonte {SOURCE}: {file} repete o código {}", log_text(code)).into(),
                );
            }
            // SUBCATEGORIAS also lists 263 three-character codes that are in
            // CATEGORIAS: one entry, as long as the name is the same.
            match names.get(code) {
                Some(known) if known == name => {}
                Some(_) => {
                    return Err(format!(
                        "Fonte {SOURCE}: o código {} tem nomes diferentes nos dois arquivos",
                        log_text(code)
                    )
                    .into());
                }
                None => {
                    names.insert(code.to_string(), name.to_string());
                }
            }
        }
    }
    Ok(names)
}

/// The quotes of the two sources differ in the glyph (`´`, `` ` ``, `"`, the
/// typographic ones): all become `'` before the names are compared.
fn unify_quotes(text: &str) -> String {
    text.chars()
        .map(|character| match character {
            '´' | '`' | '"' | '“' | '”' | '‘' | '’' => '\'',
            other => other,
        })
        .collect()
}

fn dotted(code: &str) -> String {
    if code.len() == 4 {
        format!("{}.{}", &code[..3], &code[3..])
    } else {
        code.to_string()
    }
}

/// The documents and the report, from the rows of the SIM and the names of 2008.
fn build(
    ceilings: &Ceilings,
    sim: Vec<SimRow>,
    datasus: &BTreeMap<String, String>,
) -> Result<Normalized, BoxError> {
    const SOURCE: &str = "cid10_sim";
    let mut by_code: BTreeMap<String, SimRow> = BTreeMap::new();
    for row in sim {
        let code = row.code.clone();
        if by_code.insert(code.clone(), row).is_some() {
            return Err(format!("Fonte {SOURCE}: o código {} se repete", log_text(&code)).into());
        }
    }
    if let Some(code) = by_code
        .keys()
        .find(|code| code.len() == 4 && !by_code.contains_key(&code[..3]))
    {
        return Err(format!(
            "Fonte {SOURCE}: a subcategoria {} não tem a sua categoria",
            log_text(code)
        )
        .into());
    }
    let mut documents = Vec::with_capacity(by_code.len());
    let (mut categories, mut subcategories) = (0usize, 0usize);
    let (mut at_limit, mut from_datasus) = (0usize, 0usize);
    let (mut truncated, mut continued) = (Vec::new(), Vec::new());
    let mut prefix_warnings = Vec::new();
    for (code, row) in &by_code {
        let category = code.len() == 3;
        if category {
            categories += 1;
        } else {
            subcategories += 1;
        }
        let code_dotted = dotted(code);
        if let Some(target) = &row.replaced_by
            && !by_code.contains_key(target)
        {
            return Err(format!(
                "Fonte {SOURCE}: o nome de {} remete a {}, que não está na lista",
                log_text(&code_dotted),
                log_text(target)
            )
            .into());
        }
        if row.continued {
            continued.push(code_dotted.clone());
        }
        let mut display = row.label.clone();
        let mut display_source = "sim_2019";
        let mut is_truncated = false;
        if row.at_limit {
            at_limit += 1;
            match datasus.get(code) {
                Some(full) => {
                    let full = &collapse_spaces(full);
                    display = full.clone();
                    display_source = "datasus_2008";
                    from_datasus += 1;
                    if !unify_quotes(full).starts_with(&unify_quotes(&row.label)) {
                        eprintln!(
                            "Aviso CID-10 {code_dotted}: o nome do SIM não é o começo do nome de 2008 (SIM: {}; DATASUS 2008: {})",
                            log_text(&row.label),
                            log_text(full)
                        );
                        prefix_warnings.push(json!({
                            "code": code_dotted,
                            "sim": row.label,
                            "datasus_2008": full,
                        }));
                    }
                }
                None => {
                    is_truncated = true;
                    truncated.push(code_dotted.clone());
                }
            }
        }
        if display.contains(">>") {
            return Err(format!(
                "Fonte {SOURCE}: o nome de {} ainda traz `>>` ({})",
                log_text(&code_dotted),
                log_text(&display)
            )
            .into());
        }
        if display.is_empty() || display.chars().count() > ceilings.max_display_chars {
            return Err(format!(
                "Fonte {SOURCE}: o nome de {} tem {} caracteres (o aceito é de 1 a {})",
                log_text(&code_dotted),
                display.chars().count(),
                ceilings.max_display_chars
            )
            .into());
        }
        documents.push(json!({
            "catalog": "cid10",
            "code": code,
            "code_dotted": code_dotted,
            "kind": if category { "category" } else { "subcategory" },
            "display": display,
            "display_source": display_source,
            "truncated": is_truncated,
            "sim_marker": row.marker.map(String::from),
            "replaced_by": row.replaced_by,
        }));
    }
    let refuse = |what: &str, found: usize, limit: String| -> BoxError {
        format!("Catálogo CID-10 recusado: {what} ({found}; o aceito é {limit}); os tetos ficam em src/cid10.rs").into()
    };
    if !ceilings.total.contains(&documents.len()) {
        return Err(refuse(
            "total de códigos",
            documents.len(),
            format!("{} a {}", ceilings.total.start(), ceilings.total.end()),
        ));
    }
    if categories < ceilings.min_categories {
        return Err(refuse(
            "categorias",
            categories,
            format!("ao menos {}", ceilings.min_categories),
        ));
    }
    if subcategories < ceilings.min_subcategories {
        return Err(refuse(
            "subcategorias",
            subcategories,
            format!("ao menos {}", ceilings.min_subcategories),
        ));
    }
    if let Some(code) = ceilings
        .required
        .iter()
        .find(|code| !by_code.contains_key(**code))
    {
        return Err(format!(
            "Catálogo CID-10 recusado: falta o código {code}; os tetos ficam em src/cid10.rs"
        )
        .into());
    }
    for (what, found, limit) in [
        ("nomes no limite do campo", at_limit, ceilings.max_at_limit),
        ("nomes cortados", truncated.len(), ceilings.max_truncated),
        (
            "nomes com continuação",
            continued.len(),
            ceilings.max_continued,
        ),
        (
            "avisos de prefixo",
            prefix_warnings.len(),
            ceilings.max_prefix_warnings,
        ),
    ] {
        if found > limit {
            return Err(refuse(what, found, format!("até {limit}")));
        }
    }
    let report = json!({
        "schema_version": 1,
        "at_limit": at_limit,
        "from_datasus_2008": from_datasus,
        "truncated": truncated,
        "continued": continued,
        "prefix_warnings": prefix_warnings,
    });
    Ok(Normalized { documents, report })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn cp1252(text: &str) -> Vec<u8> {
        WINDOWS_1252.encode(text).0.into_owned()
    }

    /// A data line as the file writes it: sequence in 9 columns, two spaces, the
    /// field in 101 columns and the tail.
    fn line(sequence: usize, field: &str, tail: &str) -> String {
        format!("{sequence:>9}  {field:<101}{tail}")
    }

    /// Real lines of `CID10_01.CNV`, `CID10_02.CNV` and `CID10_09.CNV` (2026-12-08).
    const CATEGORY: &str = "        1  A00 Cólera                                                                                           A00 ,";
    const SUBCATEGORY: &str = "        2  A000 Cólera devida a Vibrio cholerae 01, biótipo cholerae                                            A000,";
    const DASH: &str = "       69  &A090- Outras gastroenterites e colites não especificadas de origem infecciosa                       A090,";
    /// The field has 98 characters without the trailing spaces.
    const AT_98: &str = "       87  A164 Tuberculose da laringe, da traquéia e dos brônquios, sem menção de confirmação bacteriológica   A164,";
    const HASH: &str = "      409  #I84 Hemorróidas                                                                                     I84 ,";
    const CONTINUED: &str = "      490  &C884 Linfoma de células B de zona marginal extranodal de tecido linfoide associado a tecido mucoso [C884,linfoma MALT ou TLAB]";

    fn cnv(header: &str, lines: &[&str]) -> Vec<u8> {
        let mut text = format!("{header}\r\n");
        for line in lines {
            text.push_str(line);
            text.push_str("\r\n");
        }
        cp1252(&text)
    }

    fn parse(lines: &[&str]) -> Vec<SimRow> {
        let header = format!("N {} 4 L", lines.len());
        parse_cnv("CID10_01.CNV", &cnv(&header, lines)).unwrap()
    }

    fn error_of<T: std::fmt::Debug>(result: Result<T, BoxError>) -> String {
        result.unwrap_err().to_string()
    }

    #[test]
    fn a_category_and_a_subcategory_have_code_and_label() {
        let rows = parse(&[CATEGORY, SUBCATEGORY]);
        assert_eq!(rows[0].code, "A00");
        assert_eq!(rows[0].label, "Cólera");
        assert_eq!(rows[0].marker, None);
        assert!(!rows[0].at_limit && !rows[0].continued);
        assert_eq!(rows[1].code, "A000");
        assert_eq!(
            rows[1].label,
            "Cólera devida a Vibrio cholerae 01, biótipo cholerae"
        );
    }

    #[test]
    fn the_markers_come_raw_and_the_dash_after_the_code_is_dropped() {
        let rows = parse(&[DASH, HASH]);
        assert_eq!((rows[0].marker, rows[0].code.as_str()), (Some('&'), "A090"));
        assert_eq!(
            rows[0].label,
            "Outras gastroenterites e colites não especificadas de origem infecciosa"
        );
        assert_eq!((rows[1].marker, rows[1].code.as_str()), (Some('#'), "I84"));
        let at = parse(&[&line(1, "@K770 Fígado (K77.0@)", "K770,")]);
        assert_eq!(at[0].marker, Some('@'));
        // The label is not cleaned.
        assert_eq!(at[0].label, "Fígado (K77.0@)");
        let arrow = parse(&[&line(1, "#A90 Dengue [dengue clássico] >> A97", "A90 ,")]);
        assert_eq!(arrow[0].label, "Dengue [dengue clássico]");
        assert_eq!(arrow[0].replaced_by.as_deref(), Some("A97"));
        assert_eq!(rows[0].replaced_by, None);
    }

    #[test]
    fn the_limit_is_98_characters_of_the_field_with_the_trailing_spaces_cut() {
        let rows = parse(&[AT_98, SUBCATEGORY]);
        assert!(rows[0].at_limit, "98 characters is at the limit");
        assert!(!rows[1].at_limit);
        let field_97 = format!("A164 {}", "x".repeat(92));
        assert_eq!(field_97.chars().count(), 97);
        let rows = parse(&[&line(1, &field_97, "A164,")]);
        assert!(!rows[0].at_limit);
        let field_101 = format!("A164 {}", "x".repeat(96));
        let rows = parse(&[&line(1, &field_101, "A164,")]);
        assert!(rows[0].at_limit);
    }

    #[test]
    fn the_name_that_continues_in_the_tail_is_glued_and_is_not_at_the_limit() {
        let rows = parse(&[CONTINUED]);
        assert!(rows[0].continued && !rows[0].at_limit);
        assert_eq!(rows[0].code, "C884");
        assert!(
            rows[0]
                .label
                .ends_with("tecido mucoso [linfoma MALT ou TLAB]"),
            "{}",
            rows[0].label
        );
        assert_eq!(rows[0].label.chars().count(), 116);
    }

    #[test]
    fn the_header_may_have_any_spacing_and_its_count_must_match() {
        let rows = parse_cnv("CID10_01.CNV", &cnv("N 1   4 L", &[CATEGORY])).unwrap();
        assert_eq!(rows.len(), 1);
        let error = error_of(parse_cnv("CID10_01.CNV", &cnv("N 2 4 L", &[CATEGORY])));
        assert!(error.contains("declara 2 registros e tem 1"), "{error}");
        for header in ["N 1 5 L", "M 1 4 L", "N x 4 L", "N 1 4"] {
            let error = error_of(parse_cnv("CID10_01.CNV", &cnv(header, &[CATEGORY])));
            assert!(error.contains("CID10_01.CNV linha 1"), "{header}: {error}");
        }
    }

    #[test]
    fn empty_lines_are_skipped_and_other_lines_are_refused() {
        let rows = parse_cnv("CID10_01.CNV", &cnv("N 1 4 L", &["", CATEGORY, ""])).unwrap();
        assert_eq!(rows.len(), 1);
        let error = error_of(parse_cnv(
            "CID10_01.CNV",
            &cnv("N 1 4 L", &[CATEGORY, "algo que não é uma linha de dado"]),
        ));
        assert!(
            error.contains("linha 3") && error.contains("não é de dado"),
            "{error}"
        );
    }

    #[test]
    fn the_tail_must_repeat_the_code_of_the_field() {
        let other = line(1, "A00 Cólera", "A01 ,");
        let error = error_of(parse_cnv("CID10_01.CNV", &cnv("N 1 4 L", &[&other])));
        assert!(error.contains("outro código"), "{error}");
        let none = format!("{:>9}  {:<101}", 1, "A00 Cólera");
        let error = error_of(parse_cnv("CID10_01.CNV", &cnv("N 1 4 L", &[&none])));
        assert!(error.contains("cauda"), "{error}");
    }

    #[test]
    fn a_byte_without_a_character_and_a_loose_line_break_are_refused() {
        let mut bytes = cnv("N 1 4 L", &[CATEGORY]);
        let at = bytes.iter().position(|byte| *byte == 0xf3).unwrap_or(40);
        bytes[at] = 0x81;
        let error = error_of(parse_cnv("CID10_01.CNV", &bytes));
        assert!(error.contains("U+0081"), "{error}");
        let error = error_of(parse_cnv(
            "CID10_01.CNV",
            b"N 1 4 L\r\n        1  A00 C\nlera",
        ));
        assert!(error.contains("não é CRLF"), "{error}");
        let error = error_of(parse_cnv("CID10_01.CNV", b"N 1 4 L\n"));
        assert!(error.contains("não é CRLF"), "{error}");
    }

    // ----- ZIPs

    fn zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in entries {
            archive
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(contents).unwrap();
        }
        archive.finish().unwrap().into_inner()
    }

    fn sha(bytes: &[u8]) -> String {
        hex_sha256(bytes)
    }

    /// A name of 94 characters that ends in a letter: with the code and the space
    /// the field has 98 or 99 characters, so it is at the limit.
    fn long_sim_label(prefix: &str) -> String {
        let mut label = format!("{prefix} ");
        while label.chars().count() < 94 {
            label.push_str("palavra");
        }
        label.chars().take(94).collect()
    }

    #[derive(Clone)]
    struct Fixture {
        /// The CNV table inside `sim`.
        table: Vec<u8>,
        sim: Vec<u8>,
        csv: Vec<u8>,
        cnv_pins: Vec<(String, String)>,
        csv_pin: String,
    }

    impl Fixture {
        fn pins(&self) -> Pins<'_> {
            // The slices are rebuilt on each call: the tests are small.
            let refs: Vec<(&str, &str)> = self
                .cnv_pins
                .iter()
                .map(|(name, hash)| (name.as_str(), hash.as_str()))
                .collect();
            Pins {
                cnv: Box::leak(refs.into_boxed_slice()),
                datasus_2008: Box::leak(self.csv_pin.clone().into_boxed_str()),
            }
        }
    }

    const SMALL: Ceilings<'static> = Ceilings {
        total: 1..=100,
        min_categories: 1,
        min_subcategories: 1,
        required: &["A00"],
        max_at_limit: 10,
        max_truncated: 10,
        max_continued: 10,
        max_prefix_warnings: 10,
        max_display_chars: 300,
    };

    /// The ZIP of the SIM with `table` as `CID10_01` and the entries that are not read.
    fn sim_zip(table: &[u8]) -> Vec<u8> {
        zip(&[
            ("OBITOS_CID10_TAB/tabdo/CID10_01.cnv", table.to_vec()),
            (
                "OBITOS_CID10_TAB/tabdo/CID10_01_ST.CNV",
                b"ignored".to_vec(),
            ),
            ("OBITOS_CID10_TAB/tabinf/CID10_02.CNV", b"ignored".to_vec()),
        ])
    }

    /// `rows`: `(field, code)`; the first file has them all. `csv`: the lines of
    /// CATEGORIAS and of SUBCATEGORIAS.
    fn fixture(rows: &[(String, &str)], categories: &[&str], subcategories: &[&str]) -> Fixture {
        let lines: Vec<String> = rows
            .iter()
            .enumerate()
            .map(|(index, (field, code))| line(index + 1, field, &format!("{code:<4},")))
            .collect();
        fixture_lines(&lines, categories, subcategories)
    }

    /// [`fixture`] with the data lines of the table as they are.
    fn fixture_lines(lines: &[String], categories: &[&str], subcategories: &[&str]) -> Fixture {
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let table = cnv(&format!("N {} 4 L", lines.len()), &refs);
        let sim = sim_zip(&table);
        let mut categories_csv =
            String::from("CAT;CLASSIF;DESCRICAO;DESCRABREV;REFER;EXCLUIDOS;\r\n");
        for (code, name) in categories.iter().map(|pair| pair.split_once('|').unwrap()) {
            categories_csv.push_str(&format!("{code};;{name};abrev;;;\r\n"));
        }
        let mut subcategories_csv = String::from(
            "SUBCAT;CLASSIF;RESTRSEXO;CAUSAOBITO;DESCRICAO;DESCRABREV;REFER;EXCLUIDOS;\r\n",
        );
        for (code, name) in subcategories
            .iter()
            .map(|pair| pair.split_once('|').unwrap())
        {
            subcategories_csv.push_str(&format!("{code};;;;{name};abrev;;;\r\n"));
        }
        let csv = zip(&[
            ("CID-10-CATEGORIAS.CSV", cp1252(&categories_csv)),
            ("CID-10-SUBCATEGORIAS.CSV", cp1252(&subcategories_csv)),
            ("CID-10-GRUPOS.CSV", b"ignored".to_vec()),
        ]);
        Fixture {
            csv_pin: sha(&csv),
            cnv_pins: vec![("CID10_01.CNV".into(), sha(&table))],
            table,
            sim,
            csv,
        }
    }

    fn run(f: &Fixture) -> Result<Normalized, BoxError> {
        normalize_with(&f.pins(), &SMALL, &f.sim, &f.csv)
    }

    fn doc<'a>(normalized: &'a Normalized, code: &str) -> &'a Value {
        normalized
            .documents
            .iter()
            .find(|document| document["code"] == code)
            .unwrap()
    }

    #[test]
    fn the_documents_have_exactly_the_fields_of_the_contract() {
        let f = fixture(
            &[
                ("A00 Cólera".into(), "A00"),
                ("#A000 Cólera devida a Vibrio".into(), "A000"),
            ],
            &["A00|Cólera"],
            &["A000|Cólera devida a Vibrio cholerae 01, biótipo cholerae"],
        );
        let result = run(&f).unwrap();
        assert_eq!(
            result.documents[0],
            json!({"catalog":"cid10","code":"A00","code_dotted":"A00","kind":"category","display":"Cólera","display_source":"sim_2019","truncated":false,"sim_marker":null,"replaced_by":null})
        );
        assert_eq!(
            result.documents[1],
            json!({"catalog":"cid10","code":"A000","code_dotted":"A00.0","kind":"subcategory","display":"Cólera devida a Vibrio","display_source":"sim_2019","truncated":false,"sim_marker":"#","replaced_by":null})
        );
        for document in &result.documents {
            assert_eq!(document.as_object().unwrap().len(), 9);
        }
        assert_eq!(
            result.report,
            json!({"schema_version":1,"at_limit":0,"from_datasus_2008":0,"truncated":[],"continued":[],"prefix_warnings":[]})
        );
    }

    #[test]
    fn the_remission_leaves_the_name_and_goes_to_replaced_by_without_the_dot() {
        let f = fixture(
            &[
                ("A00 Cólera".into(), "A00"),
                ("#A90 Dengue [dengue clássico] >> A97".into(), "A90"),
                ("A97 Dengue".into(), "A97"),
                ("A970 Dengue sem sinais de alarme".into(), "A970"),
                ("#A91 Febre hemorrágica >> A97.0".into(), "A91"),
            ],
            &["A00|Cólera", "A97|Dengue"],
            &["A970|Dengue sem sinais de alarme"],
        );
        let result = run(&f).unwrap();
        assert_eq!(doc(&result, "A90")["display"], "Dengue [dengue clássico]");
        assert_eq!(doc(&result, "A90")["replaced_by"], "A97");
        assert_eq!(doc(&result, "A91")["display"], "Febre hemorrágica");
        assert_eq!(doc(&result, "A91")["replaced_by"], "A970");
        assert!(doc(&result, "A97")["replaced_by"].is_null());
    }

    #[test]
    fn a_remission_to_an_unknown_code_or_out_of_the_format_is_refused() {
        let unknown = fixture(&[("A90 Dengue >> B99".into(), "A90")], &["A90|Dengue"], &[]);
        let error = error_of(run(&unknown));
        assert!(error.contains("A90") && error.contains("B99"), "{error}");
        for label in [
            "Dengue >>",
            "Dengue >> a97",
            "Dengue >> A97 e A98",
            "Dengue >> >> A97",
        ] {
            let bad = fixture(
                &[
                    (format!("A90 {label}"), "A90"),
                    ("A97 Dengue".into(), "A97"),
                ],
                &["A90|Dengue"],
                &[],
            );
            let error = error_of(run(&bad));
            assert!(
                error.contains(">>") && error.contains("A90"),
                "{label}: {error}"
            );
        }
    }

    #[test]
    fn repeated_spaces_in_the_name_are_collapsed_in_both_sources() {
        let cut = long_sim_label("Doença  de");
        let full = format!("{} resto  do  nome ", cut.replace("  ", " "));
        let f = fixture(
            &[
                ("A00  Cólera   devida a   Vibrio ".into(), "A00"),
                (format!("A000 {cut}"), "A000"),
            ],
            &["A00|Cólera"],
            &[&format!("A000|{full}")],
        );
        let result = run(&f).unwrap();
        assert_eq!(doc(&result, "A00")["display"], "Cólera devida a Vibrio");
        assert_eq!(
            doc(&result, "A000")["display"],
            full.split_whitespace().collect::<Vec<_>>().join(" ")
        );
        // The double space is not a divergence of the prefix.
        assert!(
            result.report["prefix_warnings"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_name_at_the_limit_is_completed_by_the_code() {
        let cut = long_sim_label("Doença");
        let full = format!("{cut} e o resto do nome completo");
        let f = fixture(
            &[
                ("A00 Cólera".into(), "A00"),
                (format!("A000 {cut}"), "A000"),
                (format!("A001 {cut}"), "A001"),
            ],
            &["A00|Cólera"],
            // A001 is not in the CSV; A000 is, under its code.
            &[&format!("A000|{full}")],
        );
        let result = run(&f).unwrap();
        let completed = doc(&result, "A000");
        assert_eq!(completed["display"], full.as_str());
        assert_eq!(completed["display_source"], "datasus_2008");
        assert_eq!(completed["truncated"], false);
        let left = doc(&result, "A001");
        assert_eq!(left["display"], cut.as_str());
        assert_eq!(left["display_source"], "sim_2019");
        assert_eq!(left["truncated"], true);
        assert_eq!(result.report["at_limit"], 2);
        assert_eq!(result.report["from_datasus_2008"], 1);
        assert_eq!(result.report["truncated"], json!(["A00.1"]));
        assert_eq!(result.report["prefix_warnings"], json!([]));
    }

    #[test]
    fn the_name_is_never_replaced_when_the_field_is_not_at_the_limit() {
        let f = fixture(
            &[("A00 Cólera".into(), "A00")],
            &["A00|Cólera com um nome mais comprido em 2008"],
            &[],
        );
        let mut ceilings = SMALL;
        ceilings.min_subcategories = 0;
        let result = normalize_with(&f.pins(), &ceilings, &f.sim, &f.csv).unwrap();
        assert_eq!(doc(&result, "A00")["display"], "Cólera");
        assert_eq!(doc(&result, "A00")["display_source"], "sim_2019");
    }

    #[test]
    fn a_prefix_that_differs_is_a_warning_and_the_quotes_are_not() {
        let cut = long_sim_label("Doença");
        let other = format!("{} e o resto", cut.replace("Doença", "Moléstia"));
        let with_quote = long_sim_label("Doença `x´");
        let with_quote_full = format!("{} resto", with_quote.replace(['`', '´'], "\""));
        let f = fixture(
            &[
                ("A00 Cólera".into(), "A00"),
                (format!("A000 {cut}"), "A000"),
                (format!("A001 {with_quote}"), "A001"),
            ],
            &["A00|Cólera"],
            &[&format!("A000|{other}"), &format!("A001|{with_quote_full}")],
        );
        let result = run(&f).unwrap();
        // Both are taken from the CSV, but only the first is a warning.
        assert_eq!(doc(&result, "A000")["display"], other.as_str());
        assert_eq!(doc(&result, "A001")["display"], with_quote_full.as_str());
        let warnings = result.report["prefix_warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0]["code"], "A00.0");
        assert_eq!(warnings[0]["sim"], cut.as_str());
        assert_eq!(warnings[0]["datasus_2008"], other.as_str());
    }

    #[test]
    fn a_code_in_both_csv_files_with_the_same_name_is_one_entry() {
        let f = fixture(
            &[
                ("A00 Cólera".into(), "A00"),
                ("A000 Cólera x".into(), "A000"),
            ],
            &["A00|Cólera"],
            &["A00|Cólera", "A000|Cólera x"],
        );
        assert!(run(&f).is_ok());
        let f = fixture(
            &[
                ("A00 Cólera".into(), "A00"),
                ("A000 Cólera x".into(), "A000"),
            ],
            &["A00|Cólera"],
            &["A00|Outro nome", "A000|Cólera x"],
        );
        assert!(error_of(run(&f)).contains("nomes diferentes"));
        let f = fixture(
            &[
                ("A00 Cólera".into(), "A00"),
                ("A000 Cólera x".into(), "A000"),
            ],
            &["A00|Cólera", "A00|Cólera"],
            &["A000|Cólera x"],
        );
        assert!(error_of(run(&f)).contains("repete o código A00"));
    }

    #[test]
    fn one_byte_changed_in_a_source_is_refused_with_its_name() {
        let f = fixture(
            &[("A00 Cólera".into(), "A00"), ("A000 x".into(), "A000")],
            &["A00|Cólera"],
            &["A000|x"],
        );
        assert!(run(&f).is_ok());
        // One byte of the table changes (the pins stay the ones of the original).
        let mut bad = f.clone();
        let at = bad.table.iter().rposition(|byte| *byte == b'x').unwrap();
        bad.table[at] = b'y';
        bad.sim = sim_zip(&bad.table);
        let error = error_of(run(&bad));
        assert!(
            error.contains("CID10_01.CNV") && error.contains("diverge do pino"),
            "{error}"
        );
        assert!(error.contains("ADR 0010"), "{error}");
        // One byte of the ZIP of the CSV changes.
        let mut bad = f.clone();
        bad.csv[10] ^= 1;
        let error = error_of(run(&bad));
        assert!(
            error.contains("CID10CSV.zip") && error.contains("diverge do pino"),
            "{error}"
        );
    }

    #[test]
    fn a_missing_table_an_unpinned_table_and_a_duplicate_are_refused() {
        let f = fixture(
            &[("A00 Cólera".into(), "A00"), ("A000 x".into(), "A000")],
            &["A00|Cólera"],
            &["A000|x"],
        );
        let mut more = f.cnv_pins.clone();
        more.push(("CID10_02.CNV".into(), sha(b"x")));
        let bad = Fixture {
            cnv_pins: more,
            ..f.clone()
        };
        let error = error_of(run(&bad));
        assert!(error.contains("faltou CID10_02.CNV"), "{error}");
        let table = cnv("N 1 4 L", &[CATEGORY]);
        let unpinned = zip(&[
            ("OBITOS_CID10_TAB/tabdo/CID10_01.CNV", table.clone()),
            ("OBITOS_CID10_TAB/tabdo/CID10_03.CNV", table.clone()),
        ]);
        let pins = [("CID10_01.CNV", sha(&table))];
        let refs: Vec<(&str, &str)> = pins.iter().map(|(n, h)| (*n, h.as_str())).collect();
        let error = error_of(normalize_with(
            &Pins {
                cnv: &refs,
                datasus_2008: &f.csv_pin,
            },
            &SMALL,
            &unpinned,
            &f.csv,
        ));
        assert!(error.contains("CID10_03.CNV não tem pino"), "{error}");
        let twice = zip(&[
            ("OBITOS_CID10_TAB/tabdo/CID10_01.CNV", table.clone()),
            ("OBITOS_CID10_TAB/tabdo/CID10_01.cnv", table),
        ]);
        let error = error_of(normalize_with(
            &Pins {
                cnv: &refs,
                datasus_2008: &f.csv_pin,
            },
            &SMALL,
            &twice,
            &f.csv,
        ));
        assert!(error.contains("duas entradas"), "{error}");
    }

    #[test]
    fn the_checks_of_the_tables_refuse_a_repeated_code_and_a_subcategory_without_parent() {
        let f = fixture(
            &[("A00 Cólera".into(), "A00"), ("A00 Cólera".into(), "A00")],
            &["A00|Cólera"],
            &[],
        );
        assert!(error_of(run(&f)).contains("se repete"));
        let f = fixture(
            &[("A00 Cólera".into(), "A00"), ("B000 x".into(), "B000")],
            &["A00|Cólera"],
            &[],
        );
        assert!(error_of(run(&f)).contains("B000 não tem a sua categoria"));
    }

    #[test]
    fn each_ceiling_refuses_the_catalog_with_its_own_error() {
        let f = fixture(
            &[
                ("A00 Cólera".into(), "A00"),
                (format!("A000 {}", long_sim_label("Doença")), "A000"),
                ("A001 curto".into(), "A001"),
            ],
            &["A00|Cólera"],
            &[],
        );
        let attempt = |change: &dyn Fn(&mut Ceilings<'static>)| {
            let mut ceilings = SMALL;
            change(&mut ceilings);
            error_of(normalize_with(&f.pins(), &ceilings, &f.sim, &f.csv))
        };
        assert!(attempt(&|c| c.total = 4..=10).contains("total de códigos"));
        assert!(attempt(&|c| c.total = 1..=2).contains("total de códigos"));
        assert!(attempt(&|c| c.min_categories = 2).contains("categorias"));
        assert!(attempt(&|c| c.min_subcategories = 3).contains("subcategorias"));
        assert!(attempt(&|c| c.required = &["U071"]).contains("falta o código U071"));
        // A000 is at the limit and not in the CSV: truncated.
        assert!(attempt(&|c| c.max_at_limit = 0).contains("nomes no limite do campo"));
        assert!(attempt(&|c| c.max_truncated = 0).contains("nomes cortados"));
        assert!(attempt(&|c| c.max_display_chars = 5).contains("caracteres"));
    }

    #[test]
    fn the_ceilings_on_continuation_and_prefix_warnings_refuse_too() {
        let cut = long_sim_label("Doença");
        let f = fixture(
            &[
                ("A00 Cólera".into(), "A00"),
                (format!("A000 {cut}"), "A000"),
            ],
            &["A00|Cólera"],
            &["A000|Outro nome completo"],
        );
        let mut ceilings = SMALL;
        ceilings.max_prefix_warnings = 0;
        let error = error_of(normalize_with(&f.pins(), &ceilings, &f.sim, &f.csv));
        assert!(error.contains("avisos de prefixo"), "{error}");
    }

    #[test]
    fn the_ceiling_on_names_that_continue_in_the_tail_refuses_the_catalog() {
        let lines = [
            line(1, "A00 Cólera", "A00 ,"),
            // The label goes on after the code of the tail, as the C88.4 does.
            line(2, "A001 Cólera [", "A001,El Tor]"),
        ];
        let f = fixture_lines(&lines, &["A00|Cólera"], &[]);
        let mut ceilings = SMALL;
        ceilings.min_subcategories = 1;
        let ok = normalize_with(&f.pins(), &ceilings, &f.sim, &f.csv).unwrap();
        assert_eq!(doc(&ok, "A001")["display"], "Cólera [El Tor]");
        assert_eq!(ok.report["continued"], json!(["A00.1"]));
        ceilings.max_continued = 0;
        let error = error_of(normalize_with(&f.pins(), &ceilings, &f.sim, &f.csv));
        assert!(error.contains("nomes com continuação"), "{error}");
    }

    #[test]
    fn publish_writes_the_batches_the_count_and_the_report() {
        let f = fixture(
            &[
                ("A00 Cólera".into(), "A00"),
                ("A000 Cólera devida".into(), "A000"),
                ("A001 Cólera El Tor".into(), "A001"),
            ],
            &["A00|Cólera"],
            &[],
        );
        let mut ceilings = SMALL;
        ceilings.min_subcategories = 2;
        let normalized = normalize_with(&f.pins(), &ceilings, &f.sim, &f.csv).unwrap();
        let documents = normalized.documents.clone();
        let report = normalized.report.clone();
        let output =
            std::env::temp_dir().join(format!("catalogo-cid10-publish-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&output);
        let mut manifest = Manifest {
            schema_version: 1,
            generated_at: String::new(),
            sources: Default::default(),
            counts: Default::default(),
            timings_ms: Default::default(),
            total_elapsed_ms: 0,
            catalog_errors: Default::default(),
        };
        publish(normalized, &output, 2, &mut manifest).unwrap();
        assert_eq!(manifest.counts["cid10"], 3);
        let read = |path: &str| -> Value {
            serde_json::from_slice(&std::fs::read(output.join(path)).unwrap()).unwrap()
        };
        assert_eq!(read("cid10/batch-000001.json"), json!(documents[..2]));
        assert_eq!(read("cid10/batch-000002.json"), json!(documents[2..]));
        assert_eq!(read("cid10-report.json"), report);
        std::fs::remove_dir_all(&output).unwrap();
    }

    #[test]
    fn the_pins_are_the_22_tables_of_the_adr() {
        assert_eq!(CNV_SHA256.len(), 22);
        for (index, (name, hash)) in CNV_SHA256.iter().enumerate() {
            assert_eq!(*name, format!("CID10_{:02}.CNV", index + 1));
            assert_eq!(hash.len(), 64);
        }
    }

    /// The real sources: `CATALOGO_CID10_SIM_ZIP` and `CATALOGO_CID10_CSV_ZIP`.
    #[test]
    #[ignore = "needs the real sources: CATALOGO_CID10_SIM_ZIP=<OBITOS_CID10_TAB.zip> CATALOGO_CID10_CSV_ZIP=<CID10CSV.zip>"]
    fn the_real_sources_give_the_measured_catalog() {
        let sim = std::fs::read(std::env::var("CATALOGO_CID10_SIM_ZIP").unwrap()).unwrap();
        let csv = std::fs::read(std::env::var("CATALOGO_CID10_CSV_ZIP").unwrap()).unwrap();
        let result = normalize(&sim, &csv).unwrap();
        let count = |kind: &str| {
            result
                .documents
                .iter()
                .filter(|document| document["kind"] == kind)
                .count()
        };
        assert_eq!(result.documents.len(), 14_465);
        assert_eq!(count("category"), 2_065);
        assert_eq!(count("subcategory"), 12_400);
        assert_eq!(result.report["at_limit"], 2_199);
        assert_eq!(result.report["from_datasus_2008"], 2_193);
        assert_eq!(
            result.report["truncated"],
            json!(["B98", "O96.0", "O96.1", "R65.2", "R65.3", "X59.2"])
        );
        assert_eq!(result.report["continued"], json!(["C88.4"]));
        let warnings = result.report["prefix_warnings"].as_array().unwrap();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0]["code"], "B95.2");
        let replaced: Vec<(&str, &str)> = result
            .documents
            .iter()
            .filter_map(|document| {
                Some((
                    document["code"].as_str()?,
                    document["replaced_by"].as_str()?,
                ))
            })
            .collect();
        let mut expected = vec![("A90", "A97"), ("A91", "A97")];
        expected.extend(
            [
                "U80", "U800", "U801", "U808", "U81", "U810", "U818", "U88", "U89", "U898", "U899",
            ]
            .map(|code| (code, "U82")),
        );
        assert_eq!(replaced.len(), 13);
        assert_eq!(replaced, expected);
        for document in &result.documents {
            let display = document["display"].as_str().unwrap();
            assert!(!display.contains(">>") && !display.contains("  "));
            assert_eq!(display, display.trim());
        }
    }
}
