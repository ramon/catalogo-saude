use crate::downloads::{
    DCB_COLLECTION, DownloadControl, Manifest, fetch, has_preserved_source, latest_dcb_url,
};
use crate::portaria::{PortariaClassifier, normalize_text};
use calamine::{Data, Range, Reader, open_workbook_auto_from_rs};
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    error::Error,
    fs,
    io::Cursor,
    path::Path,
};

const LEGEND_FILE: &str = "references/dcb_classifications.json";

/// Source of a classification definition (ADR 0002).
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct LegendSource {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub url: String,
    pub accessed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cites: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Classification {
    pub code: String,
    pub description: String,
    pub source: String,
}

/// Meaning of the codes in the CLASSIFICAÇÃO column, versioned in
/// `references/dcb_classifications.json` with a source per entry.
#[derive(Debug, Deserialize)]
pub struct ClassificationLegend {
    schema_version: u32,
    pub sources: Vec<LegendSource>,
    pub classifications: Vec<Classification>,
}

impl ClassificationLegend {
    /// Looks a code up ignoring case and surrounding spaces.
    pub fn describe(&self, code: &str) -> Option<(&Classification, &LegendSource)> {
        let code = code.trim();
        let entry = self
            .classifications
            .iter()
            .find(|entry| entry.code.eq_ignore_ascii_case(code))?;
        let source = self
            .sources
            .iter()
            .find(|source| source.id == entry.source)?;
        Some((entry, source))
    }
}

pub fn load_classification_legend(root: &Path) -> Result<ClassificationLegend, Box<dyn Error>> {
    let path = root.join(LEGEND_FILE);
    let text = fs::read_to_string(&path).map_err(|error| {
        format!(
            "Legenda das classificações DCB ilegível ({}): {error}",
            path.display()
        )
    })?;
    parse_legend(&text).map_err(|error| {
        format!(
            "Legenda das classificações DCB inválida ({}): {error}",
            path.display()
        )
        .into()
    })
}

fn parse_legend(text: &str) -> Result<ClassificationLegend, Box<dyn Error>> {
    let legend: ClassificationLegend = serde_json::from_str(text)?;
    if legend.schema_version != 1 {
        return Err(format!("schema_version {} não suportada", legend.schema_version).into());
    }
    let mut source_ids = HashSet::new();
    for source in &legend.sources {
        if !matches!(source.kind.as_str(), "primary" | "secondary") {
            return Err(
                format!("fonte {} com tipo desconhecido: {}", source.id, source.kind).into(),
            );
        }
        if !source_ids.insert(source.id.as_str()) {
            return Err(format!("fonte {} repetida", source.id).into());
        }
    }
    let mut codes = HashSet::new();
    for entry in &legend.classifications {
        if !source_ids.contains(entry.source.as_str()) {
            return Err(format!(
                "sigla {} aponta para fonte inexistente: {}",
                entry.code, entry.source
            )
            .into());
        }
        if !codes.insert(entry.code.trim().to_uppercase()) {
            return Err(format!("sigla {} repetida", entry.code).into());
        }
    }
    Ok(legend)
}

/// Downloads (or reuses) the current DCB spreadsheet and normalizes it.
///
/// Returns the denominations and the summary of classification codes.
pub fn collect(
    client: &Client,
    reuse_sources: bool,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
    legend: &ClassificationLegend,
    classifier: &PortariaClassifier,
) -> Result<(Vec<Value>, Vec<Value>), Box<dyn Error>> {
    // A preserved source needs no network: the collection page is only scraped
    // to find the newest file, and the manifest then records the collection URL.
    let url = if reuse_sources && has_preserved_source(download_control, output, "dcb") {
        DCB_COLLECTION.to_string()
    } else {
        latest_dcb_url(client)?
    };
    let bytes = fetch(
        client,
        "dcb",
        &url,
        reuse_sources,
        output,
        manifest,
        download_control,
    )?;
    normalize_dcb(&bytes, legend, classifier)
}

struct Columns {
    number: usize,
    name: usize,
    cas: usize,
    class: usize,
    history: Option<usize>,
}

struct Candidate {
    sheet: String,
    range: Range<Data>,
    header_row: usize,
    columns: Columns,
    has_consolidated_title: bool,
}

/// Finds the header in `range`. The list is identified by its columns, never by
/// the sheet name, which the Anvisa has already changed once.
fn find_header(range: &Range<Data>) -> Option<(usize, Columns)> {
    range.rows().enumerate().find_map(|(index, row)| {
        let headers = row.iter().map(cell_text).collect::<Vec<_>>();
        let number = find_column(&headers, &["Nº DCB", "N° DCB", "N DCB", "DCB"])?;
        let name = find_column(
            &headers,
            &[
                "DENOMINAÇÃO COMUM BRASILEIRA",
                "DENOMINACAO COMUM BRASILEIRA",
            ],
        )?;
        let cas = find_column(&headers, &["Nº CAS", "N° CAS", "N CAS", "CAS"])?;
        let class = find_column(&headers, &["CLASSIFICAÇÃO", "CLASSIFICACAO"])?;
        let history = find_column(&headers, &["HISTÓRICO", "HISTORICO"]);
        Some((
            index,
            Columns {
                number,
                name,
                cas,
                class,
                history,
            },
        ))
    })
}

fn locate_list(bytes: &[u8]) -> Result<Candidate, Box<dyn Error>> {
    let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes))?;
    let sheet_names = workbook.sheet_names();
    let mut candidates = Vec::new();
    for sheet in &sheet_names {
        let range = match workbook.worksheet_range(sheet) {
            Ok(range) => range,
            Err(error) => {
                eprintln!("DCB: aba {} ignorada: {error}", log_text(sheet));
                continue;
            }
        };
        let Some((header_row, columns)) = find_header(&range) else {
            continue;
        };
        let has_rows = range
            .rows()
            .skip(header_row + 1)
            .any(|row| !cell_at(row, columns.name).is_empty());
        if !has_rows {
            continue;
        }
        let has_consolidated_title = range.rows().take(header_row).flatten().any(|cell| {
            let text = normalize_text(&cell_text(cell));
            text.contains("LISTA DCB") && text.contains("CONSOLIDADA")
        });
        candidates.push(Candidate {
            sheet: sheet.clone(),
            range,
            header_row,
            columns,
            has_consolidated_title,
        });
    }
    if candidates.is_empty() {
        return Err(format!(
            "Planilha DCB sem aba com as colunas Nº DCB, denominação, CAS e classificação (abas: {})",
            sheet_names
                .iter()
                .map(|name| log_text(name))
                .collect::<Vec<_>>()
                .join(", ")
        )
        .into());
    }
    let chosen = candidates
        .iter()
        .position(|candidate| candidate.has_consolidated_title)
        .unwrap_or(0);
    Ok(candidates.swap_remove(chosen))
}

/// Normalizes the spreadsheet bytes. Pure: no network or disk access.
pub fn normalize_dcb(
    bytes: &[u8],
    legend: &ClassificationLegend,
    classifier: &PortariaClassifier,
) -> Result<(Vec<Value>, Vec<Value>), Box<dyn Error>> {
    let list = locate_list(bytes)?;
    eprintln!(
        "DCB: lista na aba {}, cabeçalho na linha {}",
        log_text(&list.sheet),
        list.header_row + 1
    );
    let columns = &list.columns;
    let mut rows = Vec::new();
    let mut seen_numbers = HashSet::new();
    let mut duplicated = BTreeSet::new();
    let mut without_number = 0usize;
    let mut code_counts: BTreeMap<String, usize> = BTreeMap::new();
    for row in list.range.rows().skip(list.header_row + 1) {
        let name = cell_at(row, columns.name);
        if name.is_empty() {
            continue;
        }
        let number = cell_at(row, columns.number);
        if number.is_empty() {
            without_number += 1;
        } else if !seen_numbers.insert(number.clone()) {
            duplicated.insert(number.clone());
        }
        let classification = cell_at(row, columns.class);
        let described = legend.describe(&classification);
        // Counts are keyed by the legend code when there is one, so that "ifa"
        // and "IFA" are counted together.
        let key = described
            .map(|(entry, _)| entry.code.clone())
            .unwrap_or_else(|| classification.clone());
        *code_counts.entry(key).or_default() += 1;
        let history = columns
            .history
            .map(|column| cell_at(row, column))
            .filter(|history| !history.is_empty());
        let lists = classifier
            .classify_substances(&BTreeSet::from([name.clone()]))
            .into_iter()
            .collect::<Vec<_>>();
        rows.push(json!({
            "dcb_number": number,
            "name": name,
            "cas": cell_at(row, columns.cas),
            "classification": classification,
            "classification_description": described.map(|(entry, _)| entry.description.as_str()),
            "classification_source": described.map(|(_, source)| source.url.as_str()),
            "history": history,
            "portaria_344_lists": lists,
        }));
    }
    if rows.is_empty() {
        return Err("A planilha DCB vigente não contém registros".into());
    }
    rows.sort_by_key(|row| {
        row["dcb_number"]
            .as_str()
            .and_then(|number| number.parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    });
    eprintln!("DCB: {} denominações normalizadas", rows.len());
    let empty_classification = code_counts.remove("").unwrap_or(0);
    let unknown = code_counts
        .iter()
        .filter(|(code, _)| legend.describe(code).is_none())
        .map(|(code, count)| (code.clone(), *count))
        .collect::<Vec<_>>();
    for warning in summary_warnings(without_number, &duplicated, empty_classification, &unknown) {
        eprintln!("{warning}");
    }

    let mut summary = legend
        .classifications
        .iter()
        .map(|entry| {
            let source = legend
                .sources
                .iter()
                .find(|source| source.id == entry.source);
            json!({
                "code": entry.code,
                "description": entry.description,
                "record_count": code_counts.remove(&entry.code).unwrap_or(0),
                "source": source,
            })
        })
        .collect::<Vec<_>>();
    summary.extend(unknown.into_iter().map(|(code, count)| {
        json!({
            "code": code,
            "description": null,
            "record_count": count,
            "source": null,
        })
    }));
    Ok((rows, summary))
}

/// Longest cell text copied into a log line.
const LOG_TEXT_LIMIT: usize = 80;

/// Makes spreadsheet text safe to print: control characters (such as ESC or
/// line breaks) are escaped so a cell cannot forge log lines or drive the
/// terminal, and long values are truncated.
fn log_text(text: &str) -> String {
    let mut shown = String::new();
    for (index, character) in text.chars().enumerate() {
        if index == LOG_TEXT_LIMIT {
            shown.push('\u{2026}');
            break;
        }
        if character.is_control() {
            shown.extend(character.escape_default());
        } else {
            shown.push(character);
        }
    }
    shown
}

/// Log lines summarizing data quality problems of the normalized sheet.
fn summary_warnings(
    without_number: usize,
    duplicated: &BTreeSet<String>,
    empty_classification: usize,
    unknown: &[(String, usize)],
) -> Vec<String> {
    let mut warnings = Vec::new();
    if without_number > 0 {
        warnings.push(format!(
            "DCB: aviso: {without_number} denominações sem número DCB"
        ));
    }
    if !duplicated.is_empty() {
        warnings.push(format!(
            "DCB: aviso: números DCB repetidos: {}",
            duplicated
                .iter()
                .map(|number| log_text(number))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if empty_classification > 0 {
        warnings.push(format!(
            "DCB: denominações sem classificação: {empty_classification}"
        ));
    }
    if !unknown.is_empty() {
        warnings.push(format!(
            "DCB: siglas sem legenda: {}",
            unknown
                .iter()
                .map(|(code, count)| format!("{} ({count})", log_text(code)))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    warnings
}

fn find_column(headers: &[String], candidates: &[&str]) -> Option<usize> {
    headers.iter().position(|header| {
        let normalized = header.trim().to_uppercase();
        candidates.iter().any(|candidate| normalized == *candidate)
    })
}

fn cell_at(row: &[Data], column: usize) -> String {
    row.get(column).map(cell_text).unwrap_or_default()
}

fn cell_text(cell: &Data) -> String {
    match cell {
        Data::DateTime(value) => {
            let (year, month, day, _, _, _, _) = value.to_ymd_hms_milli();
            format!("{year}-{month:02}-{day:02}")
        }
        Data::DateTimeIso(value) | Data::String(value) => value.trim().to_string(),
        Data::Empty => String::new(),
        _ => cell.to_string().trim().to_string(),
    }
}

#[cfg(test)]
#[path = "../tests/support/minimal_xlsx.rs"]
mod minimal_xlsx;

#[cfg(test)]
mod tests {
    use super::minimal_xlsx::{Cell, workbook};
    use super::*;
    use serde_json::json;
    use std::path::Path;

    const HEADER: [Cell<'static>; 5] = [
        Cell::Text("Nº DCB "),
        Cell::Text("DENOMINAÇÃO COMUM BRASILEIRA"),
        Cell::Text("Nº CAS"),
        Cell::Text("CLASSIFICAÇÃO"),
        Cell::Text("HISTÓRICO"),
    ];
    const TITLE: [Cell<'static>; 1] = [Cell::Text("LISTA DCB - CONSOLIDADA")];

    fn legend() -> ClassificationLegend {
        load_classification_legend(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn classifier() -> PortariaClassifier {
        PortariaClassifier::new(&[json!({
            "code": "A1",
            "prescription_notice": "Notificação de Receita A",
            "entries": [{"name": "morfina"}],
            "addenda": [{"text": "os sais das substâncias enumeradas acima"}]
        })])
    }

    fn normalize(bytes: &[u8]) -> Result<(Vec<Value>, Vec<Value>), Box<dyn std::error::Error>> {
        normalize_dcb(bytes, &legend(), &classifier())
    }

    fn row<'a>(number: f64, name: &'a str, class: &'a str, history: &'a str) -> Vec<Cell<'a>> {
        vec![
            Cell::Number(number),
            Cell::Text(name),
            Cell::Text("1-2-3"),
            Cell::Text(class),
            Cell::Text(history),
        ]
    }

    #[test]
    fn workbook_fixture_is_readable_by_calamine() {
        let bytes = workbook(&[("Planilha1", &[&TITLE]), ("Planilha2", &[])]);
        let workbook = open_workbook_auto_from_rs(Cursor::new(bytes)).unwrap();
        assert_eq!(workbook.sheet_names(), ["Planilha1", "Planilha2"]);
    }

    #[test]
    fn bundled_classification_legend_is_valid() {
        let legend = legend();
        let codes = legend
            .classifications
            .iter()
            .map(|entry| entry.code.as_str())
            .collect::<Vec<_>>();
        assert_eq!(codes, ["BIO", "EXA", "HOM", "IFA", "PM", "RAD", "INF"]);
        assert!(legend.sources.iter().all(|source| source.kind == "primary"));
        let (entry, source) = legend.describe(" ifa ").unwrap();
        assert_eq!(entry.description, "insumos farmacêuticos ativos");
        assert_eq!(source.id, "anvisa-dcb-pagina");
        let (inf, _) = legend.describe("INF").unwrap();
        assert_eq!(
            inf.description,
            "insumos farmacêuticos não classificados no processo de estabelecimento de DCB"
        );
        assert!(legend.describe("Outro").is_none());
        assert!(legend.describe("").is_none());
    }

    #[test]
    fn legend_rejects_unknown_source_and_duplicate_code() {
        let source =
            r#"{"id":"s","kind":"secondary","title":"t","url":"u","accessed_at":"2026-11-30"}"#;
        let valid = format!(
            r#"{{"schema_version":1,"sources":[{source}],"classifications":[{{"code":"IFA","description":"d","source":"s"}}]}}"#
        );
        assert!(parse_legend(&valid).is_ok());
        let unknown_source = valid.replace(r#""source":"s""#, r#""source":"x""#);
        assert!(
            parse_legend(&unknown_source)
                .unwrap_err()
                .to_string()
                .contains("fonte")
        );
        let duplicate = valid.replace(
            r#"}]}"#,
            r#"},{"code":"ifa","description":"e","source":"s"}]}"#,
        );
        assert!(
            parse_legend(&duplicate)
                .unwrap_err()
                .to_string()
                .contains("repetida")
        );
        let version = valid.replace(r#""schema_version":1"#, r#""schema_version":2"#);
        assert!(parse_legend(&version).is_err());
        let kind = valid.replace("secondary", "unofficial");
        assert!(parse_legend(&kind).is_err());
    }

    #[test]
    fn locates_list_in_generic_sheet_and_reads_history() {
        let bytes = workbook(&[
            (
                "Planilha1",
                &[
                    &TITLE,
                    &HEADER,
                    &row(1.0, "abacavir", "IFA", "Consolidada pela IN 342"),
                ],
            ),
            ("Planilha2", &[]),
        ]);
        let (rows, _) = normalize(&bytes).unwrap();
        assert_eq!(
            rows,
            [json!({
                "dcb_number": "1",
                "name": "abacavir",
                "cas": "1-2-3",
                "classification": "IFA",
                "classification_description": "insumos farmacêuticos ativos",
                "classification_source": "https://www.gov.br/anvisa/pt-br/assuntos/farmacopeia/dcb",
                "history": "Consolidada pela IN 342",
                "portaria_344_lists": []
            })]
        );
    }

    #[test]
    fn locates_list_in_second_sheet() {
        let bytes = workbook(&[
            ("Planilha1", &[&[Cell::Text("sem lista")]]),
            ("Planilha2", &[&HEADER, &row(7.0, "dipirona", "IFA", "")]),
        ]);
        let (rows, _) = normalize(&bytes).unwrap();
        assert_eq!(rows[0]["dcb_number"], "7");
        assert_eq!(rows[0]["history"], Value::Null);
    }

    #[test]
    fn skips_sheet_with_header_but_no_rows() {
        let bytes = workbook(&[
            ("Planilha1", &[&HEADER]),
            ("Planilha2", &[&HEADER, &row(2.0, "dipirona", "IFA", "")]),
        ]);
        let (rows, _) = normalize(&bytes).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "dipirona");
    }

    #[test]
    fn prefers_consolidated_title_when_several_sheets_match() {
        let bytes = workbook(&[
            ("Planilha1", &[&HEADER, &row(1.0, "outra", "IFA", "")]),
            (
                "Planilha2",
                &[&TITLE, &HEADER, &row(2.0, "consolidada", "IFA", "")],
            ),
        ]);
        let (rows, _) = normalize(&bytes).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "consolidada");
        // Without a title anywhere, the first candidate wins.
        let bytes = workbook(&[
            ("Planilha1", &[&HEADER, &row(1.0, "primeira", "IFA", "")]),
            ("Planilha2", &[&HEADER, &row(2.0, "segunda", "IFA", "")]),
        ]);
        assert_eq!(normalize(&bytes).unwrap().0[0]["name"], "primeira");
    }

    #[test]
    fn reads_legacy_layout_without_history() {
        let legacy_header = [
            Cell::Text("N° DCB"),
            Cell::Text("DENOMINACAO COMUM BRASILEIRA"),
            Cell::Text("N° CAS"),
            Cell::Text("CLASSIFICACAO"),
        ];
        let bytes = workbook(&[(
            "Lista DCB",
            &[
                &legacy_header,
                &[
                    Cell::Text("12"),
                    Cell::Text("Paracetamol"),
                    Cell::Empty,
                    Cell::Text("IFA"),
                ],
            ],
        )]);
        let (rows, _) = normalize(&bytes).unwrap();
        assert_eq!(rows[0]["dcb_number"], "12");
        assert_eq!(rows[0]["name"], "Paracetamol");
        assert_eq!(rows[0]["cas"], "");
        assert_eq!(rows[0]["history"], Value::Null);
    }

    #[test]
    fn fails_without_header_and_names_sheets() {
        let bytes = workbook(&[("Planilha1", &[&[Cell::Text("nada")]]), ("Planilha2", &[])]);
        let error = normalize(&bytes).unwrap_err().to_string();
        assert!(
            error.contains("Planilha1") && error.contains("Planilha2"),
            "{error}"
        );
    }

    #[test]
    fn unknown_classifications_are_kept_without_description() {
        let bytes = workbook(&[(
            "Planilha1",
            &[
                &HEADER,
                &row(1.0, "óxido nítrico", "Outro", ""),
                &row(2.0, "futuro", "XYZ", ""),
                &row(3.0, "sem sigla", "", ""),
                &row(4.0, "minúscula", "ifa", ""),
            ],
        )]);
        let (rows, _) = normalize(&bytes).unwrap();
        for row in &rows[..3] {
            assert_eq!(row["classification_description"], Value::Null);
            assert_eq!(row["classification_source"], Value::Null);
        }
        assert_eq!(rows[0]["classification"], "Outro");
        assert_eq!(rows[2]["classification"], "");
        assert_eq!(rows[3]["classification"], "ifa");
        assert_eq!(
            rows[3]["classification_description"],
            "insumos farmacêuticos ativos"
        );
    }

    #[test]
    fn classification_summary_counts_codes_with_and_without_legend() {
        let bytes = workbook(&[(
            "Planilha1",
            &[
                &HEADER,
                &row(1.0, "a", "IFA", ""),
                &row(2.0, "b", "IFA", ""),
                &row(3.0, "c", "Outro", ""),
                &row(4.0, "d", "ZZZ", ""),
                &row(5.0, "e", "", ""),
            ],
        )]);
        let (_, summary) = normalize(&bytes).unwrap();
        let codes = summary
            .iter()
            .map(|entry| entry["code"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            codes,
            [
                "BIO", "EXA", "HOM", "IFA", "PM", "RAD", "INF", "Outro", "ZZZ"
            ]
        );
        let ifa = &summary[3];
        assert_eq!(ifa["record_count"], 2);
        assert_eq!(ifa["source"]["kind"], "secondary");
        assert_eq!(ifa["description"], "insumos farmacêuticos ativos");
        assert_eq!(summary[0]["record_count"], 0);
        assert_eq!(summary[7]["record_count"], 1);
        assert_eq!(summary[7]["description"], Value::Null);
        assert_eq!(summary[7]["source"], Value::Null);
    }

    #[test]
    fn lists_portaria_344_by_denomination() {
        let bytes = workbook(&[(
            "Planilha1",
            &[
                &HEADER,
                &row(1.0, "morfina", "IFA", ""),
                &row(2.0, "sulfato de morfina", "IFA", ""),
                &row(3.0, "benzilmorfina", "IFA", ""),
                &row(4.0, "abacavir", "IFA", ""),
            ],
        )]);
        let (rows, _) = normalize(&bytes).unwrap();
        assert_eq!(rows[0]["portaria_344_lists"], json!(["A1"]));
        assert_eq!(rows[1]["portaria_344_lists"], json!(["A1"]));
        assert_eq!(rows[2]["portaria_344_lists"], json!([]));
        assert_eq!(rows[3]["portaria_344_lists"], json!([]));
    }

    #[test]
    fn sorts_by_numeric_dcb_number_and_skips_rows_without_name() {
        let bytes = workbook(&[(
            "Planilha1",
            &[
                &HEADER,
                &row(10.0, "dez", "IFA", ""),
                &row(2.0, "dois", "IFA", ""),
                &row(5.0, "", "IFA", ""),
                &[
                    Cell::Text("x"),
                    Cell::Text("sem número"),
                    Cell::Empty,
                    Cell::Text("IFA"),
                ],
                &row(1.0, "um", "IFA", ""),
            ],
        )]);
        let (rows, _) = normalize(&bytes).unwrap();
        let names = rows
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names, ["um", "dois", "dez", "sem número"]);
    }

    #[test]
    fn rejects_list_without_any_denomination() {
        let bytes = workbook(&[("Planilha1", &[&HEADER])]);
        assert!(normalize(&bytes).is_err());
    }

    #[test]
    fn log_text_escapes_control_characters_and_truncates() {
        assert_eq!(log_text("IFA"), "IFA");
        assert_eq!(log_text("Ação"), "Ação");
        assert_eq!(log_text("a\u{1b}[31mb\nc\r"), "a\\u{1b}[31mb\\nc\\r");
        let long = "x".repeat(200);
        let shown = log_text(&long);
        assert_eq!(shown.chars().count(), LOG_TEXT_LIMIT + 1);
        assert!(shown.ends_with('\u{2026}'));
    }

    #[test]
    fn warnings_report_empty_classification_and_sanitize_cells() {
        let duplicated = BTreeSet::from(["7\u{1b}[2J".to_string()]);
        let unknown = vec![("Outro\n".to_string(), 2usize)];
        let warnings = summary_warnings(1, &duplicated, 3, &unknown);
        assert_eq!(
            warnings,
            [
                "DCB: aviso: 1 denominações sem número DCB",
                "DCB: aviso: números DCB repetidos: 7\\u{1b}[2J",
                "DCB: denominações sem classificação: 3",
                "DCB: siglas sem legenda: Outro\\n (2)",
            ]
        );
        assert!(summary_warnings(0, &BTreeSet::new(), 0, &[]).is_empty());
    }

    #[test]
    fn empty_classification_is_not_counted_in_the_summary() {
        let bytes = workbook(&[(
            "Planilha1",
            &[
                &TITLE,
                &HEADER,
                &row(1.0, "morfina", "IFA", ""),
                &row(2.0, "ácido x", "", ""),
            ],
        )]);
        let (rows, summary) = normalize(&bytes).unwrap();
        assert_eq!(rows[1]["classification"], "");
        assert!(summary.iter().all(|entry| entry["code"] != ""));
    }
}
