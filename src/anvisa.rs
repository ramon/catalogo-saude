use crate::cmed::PmcList;
use crate::log_text::{log_list, log_text};
use crate::portaria::PortariaClassifier;
use crate::prescription::classify_prescriptions;
use crate::retention::RetentionList;
use crate::source_limits::{
    BlockLimits, ByteBudget, CSV_FIELD_COST, CSV_ROW_COST, CsvLimits, HTML_PARSE_LIMIT,
    LimitExceeded, PORTARIA_BLOCKS, check_header, csv_limits, parse_html, scan_csv,
};
use encoding_rs::WINDOWS_1252;
use regex::Regex;
use scraper::{ElementRef, Selector};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::Path,
    rc::Rc,
};

fn decode(bytes: &[u8]) -> String {
    WINDOWS_1252.decode(bytes).0.into_owned()
}
/// A CSV record with the header it was read under. The header is shared by
/// all the rows of a source (an index from column name to position), so a row
/// costs its text and one index per field, not one copy of every column name.
pub(crate) struct CsvRow {
    header: Rc<HashMap<String, usize>>,
    record: csv::StringRecord,
}

/// Read access to the fields of a row by column name.
pub(crate) trait Fields {
    fn field(&self, key: &str) -> Option<&str>;
}

impl Fields for CsvRow {
    fn field(&self, key: &str) -> Option<&str> {
        self.header
            .get(key)
            .map(|&index| self.record.get(index).unwrap_or(""))
    }
}

impl Fields for HashMap<String, String> {
    fn field(&self, key: &str) -> Option<&str> {
        self.get(key).map(String::as_str)
    }
}

impl<T: Fields> Fields for Rc<T> {
    fn field(&self, key: &str) -> Option<&str> {
        self.as_ref().field(key)
    }
}

/// Rows of a CSV source: each has its fields trimmed, and `get` gives the
/// field of a column. The header is checked against its recorded hash, and the
/// shape and the memory against the limits, before any row is built.
fn csv_rows_with(
    bytes: &[u8],
    delimiter: u8,
    source: &str,
    limits: &CsvLimits,
) -> Result<Vec<CsvRow>, Box<dyn std::error::Error>> {
    csv_rows_measured(bytes, delimiter, source, limits).map(|(rows, _)| rows)
}

/// `csv_rows_with` and the bytes it estimated for the rows.
fn csv_rows_measured(
    bytes: &[u8],
    delimiter: u8,
    source: &str,
    limits: &CsvLimits,
) -> Result<(Vec<CsvRow>, u64), Box<dyn std::error::Error>> {
    let mut budget = ByteBudget::new(
        source,
        "bytes materializados (estimativa)",
        limits.max_materialized_bytes,
    );
    // Windows-1252 becomes UTF-8 in at most three bytes per byte over 0x7F.
    // Charged before the text is decoded.
    let non_ascii = bytes.iter().filter(|byte| **byte >= 0x80).count() as u64;
    budget.charge(bytes.len() as u64 + 2 * non_ascii)?;
    let text = decode(bytes);
    // The header comes first: a source that changed its format is refused as
    // such, before its shape is counted.
    check_header(source, &text, limits.header_sha256, limits.max_header_bytes)?;
    let decoded = text.into_bytes();
    // Counted by the state machine of the reader that builds the rows, over
    // the same bytes.
    let shape = scan_csv(&decoded, delimiter, limits, source)?;
    // The text the records hold, their fixed cost and their field indexes.
    budget.charge(
        decoded.len() as u64
            + shape.records * CSV_ROW_COST
            + shape.records * shape.header_columns as u64 * CSV_FIELD_COST,
    )?;
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_reader(decoded.as_slice());
    let mut header = HashMap::new();
    for (index, name) in reader.headers()?.iter().enumerate() {
        // A repeated name keeps its last column.
        header.insert(name.to_string(), index);
    }
    let columns = reader.headers()?.len();
    let header = Rc::new(header);
    let rows = reader
        .records()
        .map(|result| {
            let mut record = result?;
            record.truncate(columns);
            record.trim();
            Ok(CsvRow {
                header: Rc::clone(&header),
                record,
            })
        })
        .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
    Ok((rows, budget.used()))
}
pub(crate) fn get(row: &impl Fields, key: &str) -> String {
    row.field(key).unwrap_or("").to_owned()
}

/// The text of a product (`NO_PRODUTO`, `DS_PRODUTO_NOTIFICADO`) with the one
/// value the source is known to have broken repaired. The Anvisa writes the
/// placeholder `NÃO DECLARADO` of 6,152 lines as `N?O DECLARADO` (a literal byte
/// 0x3F in the file, measured on the consultation of 2026-11-11; it is not our
/// decoding, which reads the accents of the other fields). Only the whole value
/// is repaired: another `?` of the source is left as it came (ADR 0008).
fn product_text(value: String) -> String {
    repaired(value, "N?O DECLARADO", "NÃO DECLARADO")
}

/// The regulatory category (`DS_TIPO_CATEGORIA_REGULATORIA`) with the one value
/// the source is known to have broken repaired, in the same way as
/// [`product_text`]: the Anvisa writes `FITOTERÁPICO` as `FITOTER?PICO` (184 lines
/// of the consultation of 2026-11-11, 61 active notifications), also a literal
/// byte 0x3F. Only the whole value is repaired (ADR 0008, decision 12).
fn category_text(value: String) -> String {
    repaired(value, "FITOTER?PICO", "FITOTERÁPICO")
}

/// `value`, or `fixed` when the whole of `value` is `broken`.
fn repaired(value: String, broken: &str, fixed: &str) -> String {
    if value == broken {
        fixed.to_string()
    } else {
        value
    }
}
fn null_if_empty(value: String) -> Value {
    if value.is_empty() {
        Value::Null
    } else {
        json!(value)
    }
}
fn first_nonempty(values: &[String]) -> String {
    values
        .iter()
        .find(|value| !value.is_empty())
        .cloned()
        .unwrap_or_default()
}
fn date_br(value: &str) -> Value {
    let date = value.get(0..10).unwrap_or(value);
    chrono::NaiveDate::parse_from_str(date, "%d/%m/%Y")
        .map(|date| json!(date.to_string()))
        .unwrap_or(Value::Null)
}
struct PresentationDescriptionExpander {
    values: HashMap<String, String>,
    pattern: Regex,
    concentration_pattern: Regex,
    form_pattern: Regex,
}
impl PresentationDescriptionExpander {
    fn load(root: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let values: HashMap<String, String> = serde_json::from_slice(&fs::read(
            root.join("references/presentation_abbreviations.json"),
        )?)?;
        let mut terms = values.keys().cloned().collect::<Vec<_>>();
        terms.sort_by_key(|term| std::cmp::Reverse(term.len()));
        let pattern = Regex::new(&format!(
            r"\b(?:{})\b",
            terms
                .iter()
                .map(|term| regex::escape(term))
                .collect::<Vec<_>>()
                .join("|")
        ))?;
        let concentration_pattern = Regex::new(
            r"(?ix)^\s*(?P<strength>\(?\d[\d.,]*(?:\s*\+\s*\d[\d.,]*)*\)?\s*(?:MCG|MG|KG|G|UI|U\.?I\.?|MUI|MEQ|MMOL|MOL|MBQ|GBQ|ML|L|%)(?:\s*/\s*(?:\d[\d.,]*\s*)?(?:MCG|MG|KG|G|UI|ML|L|DOSE|H|CM2))?(?:\s*(?:\+|/)\s*\d[\d.,]*\s*(?:MCG|MG|KG|G|UI|U\.?I\.?|MUI|MEQ|MMOL|ML|L|%)(?:\s*/\s*(?:\d[\d.,]*\s*)?(?:MG|G|ML|L|DOSE|H|CM2))?)*)",
        )?;
        // Packaging and accessories are deliberately excluded from form codes.
        let form_starts = [
            "ADES", "ANEL", "AER", "BAR", "BAST", "CAP", "COM", "DIU", "FIL", "GLOB", "GOMA",
            "GRAN", "IMPL", "PAS", "PO", "RAS", "SAB", "SUP", "OVL", "TABLE", "EMU", "ESM", "LIQ",
            "OLE", "COLUT", "ELX", "SOL", "SUS", "SUSP", "XAMP", "XPE", "CREM", "EMPL", "GEL",
            "POM", "PAST", "GAS",
        ];
        let mut form_terms = values
            .keys()
            .filter(|term| {
                form_starts.contains(&term.split_whitespace().next().unwrap_or_default())
            })
            .cloned()
            .collect::<Vec<_>>();
        form_terms.sort_by_key(|term| std::cmp::Reverse(term.len()));
        let form_pattern = Regex::new(&format!(
            r"^(?:{})(?:\s+(?:BUC|CAPI|DERM|EPI|INAL NAS|INAL OR|INAL|IAR|IA|ID|IM|IT|IU|IVIT|IV|IRR|NAS|OFT|OR|OTO|RET|SC|SUBL|TRANSD|URET|VAG))?\b",
            form_terms
                .iter()
                .map(|term| regex::escape(term))
                .collect::<Vec<_>>()
                .join("|")
        ))?;
        Ok(Self {
            values,
            pattern,
            concentration_pattern,
            form_pattern,
        })
    }

    fn extract(&self, description: &str) -> (Option<String>, Option<String>) {
        let strength = self
            .concentration_pattern
            .captures(description)
            .and_then(|captures| captures.name("strength"));
        let remainder = strength
            .map_or(description, |matched| &description[matched.end()..])
            .trim_start();
        let form = self
            .form_pattern
            .find(remainder)
            .map(|matched| self.expand(matched.as_str()));
        // A leading volume with packaging only describes the container, not a concentration.
        let concentration = strength.and_then(|matched| {
            let raw = matched.as_str();
            let volume_only = !raw.contains('/') && (raw.ends_with("ML") || raw.ends_with(" L"));
            if volume_only && form.is_none() {
                None
            } else {
                Some(raw.to_string())
            }
        });
        (concentration, form)
    }

    fn expand(&self, description: &str) -> String {
        self.pattern
            .replace_all(description, |matched: &regex::Captures<'_>| {
                let term = matched
                    .get(0)
                    .map(|value| value.as_str())
                    .unwrap_or_default();
                self.values
                    .get(term)
                    .map(String::as_str)
                    .unwrap_or(term)
                    .to_string()
            })
            .into_owned()
    }
}

/// Splits a multivalued source cell on `, ; | +`.
///
/// For `SINONIMOS` a comma between two ASCII digits is a decimal comma
/// (e.g. "cloreto de sódio 0,9%") and does not separate values.
fn split_multivalued<'a>(field: &str, value: &'a str) -> Vec<&'a str> {
    const SEPARATORS: [char; 4] = [',', ';', '|', '+'];
    if field != "SINONIMOS" {
        return value.split(SEPARATORS).collect();
    }
    let mut parts = Vec::new();
    let mut start = 0;
    let mut prev: Option<char> = None;
    let mut chars = value.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let next = chars.peek().map(|&(_, n)| n);
        let decimal_comma = c == ','
            && prev.is_some_and(|p| p.is_ascii_digit())
            && next.is_some_and(|n| n.is_ascii_digit());
        if SEPARATORS.contains(&c) && !decimal_comma {
            parts.push(&value[start..i]);
            start = i + c.len_utf8();
        }
        prev = Some(c);
    }
    parts.push(&value[start..]);
    parts
}

/// The medicines of the consultation, from the product up: the active ones as
/// items of the catalog and the others only as an index.
#[derive(Debug)]
pub struct Medicines {
    /// One item per active product, ordered by `source_identifier`.
    pub items: Vec<Value>,
    /// The `source_identifier` of each inactive product (no active line), sorted
    /// and without repetition.
    pub inactive: Vec<String>,
    /// The class codes of the active products that the reference does not have,
    /// with the number of products that have each one.
    pub unknown_classes: BTreeMap<String, usize>,
    /// The identifiers whose lines have more than one `CO_SEQ_PRODUTO`, sorted.
    pub several_sequences: Vec<String>,
}

impl Medicines {
    /// The aggregated warnings of the normalization, one line each and only
    /// when there is something to say.
    fn report_warnings(&self) {
        if !self.several_sequences.is_empty() {
            eprintln!(
                "Medicamentos: {} identificadores com mais de um CO_SEQ_PRODUTO (mantidos como um produto): {}",
                self.several_sequences.len(),
                log_list(&self.several_sequences, |id| log_text(id))
            );
        }
        if !self.unknown_classes.is_empty() {
            let codes = self.unknown_classes.keys().cloned().collect::<Vec<_>>();
            eprintln!(
                "Medicamentos: {} códigos de classe terapêutica fora da referência, publicados como vieram, em {} produtos ativos: {}",
                self.unknown_classes.len(),
                self.unknown_classes.values().sum::<usize>(),
                log_list(&codes, |code| log_text(code))
            );
        }
    }
}

/// The identifier of a product as `(kind, number)`: its registration, else its
/// notification number, else its process, as the source has them (no zero added
/// or dropped); the `source_identifier` is `kind:number`. `None` when the line
/// has none of the three.
fn medicine_identifier(row: &CsvRow) -> Option<(&'static str, String)> {
    [
        ("registration", "NU_REGISTRO_PRODUTO"),
        ("notification", "CO_SEQ_NOTIFICACAO"),
        ("process", "NU_PROCESSO"),
    ]
    .into_iter()
    .find_map(|(kind, column)| {
        let number = get(row, column);
        (!number.is_empty()).then_some((kind, number))
    })
}

/// The lines of one product.
struct ProductRows {
    kind: &'static str,
    number: String,
    rows: Vec<CsvRow>,
}

/// `NU_CNPJ_EMPRESA` as 14 digits, or `""`.
fn company_cnpj(value: &str) -> String {
    let digits = value
        .chars()
        .filter(char::is_ascii_digit)
        .collect::<String>();
    if digits.len() == 14 {
        digits
    } else {
        String::new()
    }
}

/// The product of the consultation, the PMC list joined to it and the
/// references; see the ADR 0006.
pub fn normalize_medicines(
    consult: &[u8],
    pmc: &PmcList,
    root: &Path,
    portaria_lists: &[Value],
) -> Result<Medicines, Box<dyn std::error::Error>> {
    normalize_medicines_with(consult, pmc, root, portaria_lists, &csv_limits)
}

/// `normalize_medicines` with the CSV limits of the consultation given by
/// `limits_of`, for the tests (which have headers of their own).
fn normalize_medicines_with(
    consult: &[u8],
    pmc: &PmcList,
    root: &Path,
    portaria_lists: &[Value],
    limits_of: &dyn Fn(&str) -> CsvLimits,
) -> Result<Medicines, Box<dyn std::error::Error>> {
    let source = "medicines_consultation";
    let consult_rows = csv_rows_with(consult, b';', source, &limits_of(source))?;
    eprintln!(
        "Medicamentos: {} linhas de consulta, {} apresentações da lista PMC",
        consult_rows.len(),
        pmc.rows.len()
    );
    let mappings = load_anvisa_mappings(root)?;
    let portaria_classifier = PortariaClassifier::new(portaria_lists);
    let retention_list = RetentionList::embedded()?;
    let description_expander = PresentationDescriptionExpander::load(root)?;
    let mut by_product: BTreeMap<String, ProductRows> = BTreeMap::new();
    let mut unidentified = 0usize;
    for row in consult_rows {
        match medicine_identifier(&row) {
            Some((kind, number)) => by_product
                .entry(format!("{kind}:{number}"))
                .or_insert_with(|| ProductRows {
                    kind,
                    number,
                    rows: Vec::new(),
                })
                .rows
                .push(row),
            None => unidentified += 1,
        }
    }
    // One identifier is one product, so its lines have one `CO_SEQ_PRODUTO`:
    // more than one would be two products in one item. Nothing is split or
    // dropped for it; it is reported.
    let several_sequences: Vec<String> = by_product
        .iter()
        .filter(|(_, product)| {
            product
                .rows
                .iter()
                .map(|row| get(row, "CO_SEQ_PRODUTO"))
                .filter(|sequence| !sequence.is_empty())
                .collect::<BTreeSet<_>>()
                .len()
                > 1
        })
        .map(|(id, _)| id.clone())
        .collect();

    eprintln!(
        "Medicamentos: {} produtos agrupados, {unidentified} linhas sem registro, notificação nem processo descartadas",
        by_product.len()
    );
    // The presentations of the list by the 9 first digits of the registration
    // (`REGISTRO` has exactly 13 digits). The join is by equality with the
    // registration of the product: no prefix and no completion with zeros.
    let mut presentations_by_registration: HashMap<&str, Vec<usize>> = HashMap::new();
    for (index, row) in pmc.rows.iter().enumerate() {
        presentations_by_registration
            .entry(&row.registration[..9])
            .or_default()
            .push(index);
    }
    let is_active = |row: &CsvRow| get(row, "VALIDADE_SITUACAO") == "Ativo";
    let mut items = Vec::new();
    let mut inactive = Vec::new();
    let mut linked = 0usize;
    let mut linked_products = 0usize;
    let mut active_by_kind: BTreeMap<&str, usize> = BTreeMap::new();
    let product_count = by_product.len();
    let mut unknown_classes: BTreeMap<String, usize> = BTreeMap::new();
    for (product_index, (source_id, product)) in by_product.into_iter().enumerate() {
        let ProductRows { kind, number, rows } = product;
        if product_index == 0
            || (product_index + 1) % 5_000 == 0
            || product_index + 1 == product_count
        {
            eprintln!(
                "Medicamentos: conciliando produto {} de {}",
                product_index + 1,
                product_count
            );
        }
        // The scalar fields come from the first active line; the sets, from all.
        let Some(first) = rows.iter().find(|row| is_active(row)) else {
            inactive.push(source_id);
            continue;
        };
        let kind_label = match kind {
            "registration" => "registro",
            "notification" => "notificação",
            _ => "processo",
        };
        *active_by_kind.entry(kind_label).or_default() += 1;
        let mut forms = BTreeSet::new();
        let mut restrictions = BTreeSet::new();
        let mut restriction_types = BTreeSet::new();
        let mut prescription_restrictions = BTreeSet::new();
        let mut tarjas = BTreeSet::new();
        let mut ingredients = BTreeSet::new();
        let mut synonyms = BTreeSet::new();
        let mut therapeutic_classes = BTreeSet::new();
        let mut unknown_of_product = BTreeSet::new();
        // The sets are those of the lines of the active situation: a line that
        // ended carries what the product no longer is.
        for r in rows.iter().filter(|row| is_active(row)) {
            for (field, target) in [
                ("CO_FORMA_FISICA", &mut forms),
                ("CO_RESTRICAO", &mut restrictions),
                ("CO_TARJA", &mut tarjas),
                ("SINONIMOS", &mut synonyms),
                ("SUBSTANCIAS_MEDICAMENTOS", &mut ingredients),
                ("CO_CATEGORIA_PRODUTO", &mut therapeutic_classes),
            ] {
                for code in split_multivalued(field, &get(r, field))
                    .into_iter()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "-")
                {
                    let val = if let Some(map) = mappings.get(field) {
                        map.get(code).cloned().unwrap_or_else(|| {
                            if field == "CO_CATEGORIA_PRODUTO" {
                                unknown_of_product.insert(code.to_string());
                            }
                            code.to_string()
                        })
                    } else {
                        code.to_string()
                    };
                    target.insert(val);
                }
            }
            for code in get(r, "CO_RESTRICAO")
                .split([',', ';', '|', '+'])
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "-")
            {
                if let Some(kind) = mappings.get("CO_RESTRICAO_TYPE").and_then(|m| m.get(code)) {
                    restriction_types.insert(kind.clone());
                    if kind == "P" {
                        if let Some(description) =
                            mappings.get("CO_RESTRICAO").and_then(|m| m.get(code))
                        {
                            prescription_restrictions.insert(description.clone());
                        }
                    }
                }
            }
        }
        for code in unknown_of_product {
            *unknown_classes.entry(code).or_default() += 1;
        }
        let registration = get(first, "NU_REGISTRO_PRODUTO");
        let mut presentations = Vec::new();
        if let Some(indices) = presentations_by_registration.get(registration.as_str()) {
            for &index in indices {
                let row = &pmc.rows[index];
                let (concentration, physical_form) = description_expander.extract(&row.description);
                let prices = row
                    .pmc
                    .iter()
                    .map(|(key, price)| ((*key).to_string(), json!(price)))
                    .collect::<serde_json::Map<_, _>>();
                presentations.push(json!({
                    "registration_number": row.registration,
                    "ggrem": row.ggrem,
                    "ean": row.ean,
                    "additional_eans": row.additional_eans,
                    "description": row.description,
                    "expanded_description": description_expander.expand(&row.description),
                    "concentration": concentration,
                    "physical_form": physical_form,
                    "active_ingredient": row.substance,
                    "hospital_restricted": row.hospital_restricted,
                    "icms_exempt": row.icms_exempt,
                    "pmc": prices,
                }));
            }
            linked += presentations.len();
            linked_products += 1;
        }
        let portaria_344_lists =
            portaria_classifier.classify(&prescription_restrictions, &ingredients);
        // The verdict of the IN 360/2025 reads every restriction text (the
        // destinations are not of type P) and the presentations.
        let retention = retention_list.verdict(&ingredients, &restrictions, &presentations);
        let sncr_prescription_types = classify_prescriptions(
            &prescription_restrictions,
            &portaria_344_lists,
            &ingredients,
            &forms,
            &presentations,
            &retention,
        );
        let process = get(first, "NU_PROCESSO");
        let product_type = match get(first, "CO_TIPO_PRODUTO").as_str() {
            "1" => "MEDICAMENTO".to_string(),
            other => other.to_string(),
        };
        items.push(json!({
            "source_identifier": source_id,
            "regulatory_identifier": number,
            "process_number": null_if_empty(process),
            "authorization_type": null_if_empty(get(first, "TIPO_AUTORIZACAO")),
            // The product of a notification, as the source has it (ADR 0008); only the
            // broken placeholder is repaired.
            "notified_product": null_if_empty(product_text(
                get(first, "DS_PRODUTO_NOTIFICADO").trim().to_string(),
            )),
            "name": product_text(get(first, "NO_PRODUTO")),
            "manufacturer": get(first, "NO_RAZAO_SOCIAL_EMPRESA"),
            "manufacturer_cnpj": company_cnpj(&get(first, "NU_CNPJ_EMPRESA")),
            "regulatory_status": "Ativo",
            "therapeutic_classes": therapeutic_classes,
            "regulatory_category": category_text(get(first, "DS_TIPO_CATEGORIA_REGULATORIA")),
            "reference": get(first, "DS_REFERENCIA"),
            "synonyms": synonyms,
            "indications": get(first, "INDICACOES"),
            "physical_forms": forms,
            "regulatory_restrictions": restrictions,
            "regulatory_restriction_types": restriction_types,
            "portaria_344_lists": portaria_344_lists,
            "sncr_prescription_types": sncr_prescription_types,
            "retention_list": retention.to_json(),
            "tarja": tarjas,
            "fractional_dispensing": get(first, "ST_DISPENSA_FRACIONADA")
                .split([',', ';', '+'])
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .collect::<Vec<_>>(),
            "active_ingredients": get(first, "SUBSTANCIAS_MEDICAMENTOS"),
            "product_type": product_type,
            "presentations": presentations,
        }));
    }
    // A registration is the identifier of one product, so a row is linked once.
    let outside = pmc.rows.len() - linked;
    eprintln!(
        "Medicamentos: {} ativos ({}), {} inativos; {linked} apresentações ligadas a {linked_products} registros; {outside} linhas da lista PMC fora dos registros ativos",
        items.len(),
        active_by_kind
            .iter()
            .map(|(kind, count)| format!("{kind}: {count}"))
            .collect::<Vec<_>>()
            .join(", "),
        inactive.len()
    );
    let medicines = Medicines {
        items,
        inactive,
        unknown_classes,
        several_sequences,
    };
    medicines.report_warnings();
    Ok(medicines)
}

/// The `id` of a reference entry: a number or a text (the codes of the
/// therapeutic classes are texts such as `0109045` or `V03AB27`).
fn reference_id(entry: &Value) -> Option<String> {
    match entry.get("id")? {
        Value::String(text) => Some(text.trim().to_string()),
        Value::Number(number) => number.as_i64().map(|id| id.to_string()),
        _ => None,
    }
}

fn load_anvisa_mappings(
    root: &Path,
) -> Result<HashMap<String, HashMap<String, String>>, Box<dyn std::error::Error>> {
    let mut all = HashMap::new();
    for (field, file) in [
        ("CO_FORMA_FISICA", "formas_fisicas.json"),
        ("CO_RESTRICAO", "restricao.json"),
        ("CO_TARJA", "tarja.json"),
        ("CO_CATEGORIA_PRODUTO", "classe_terapeutica.json"),
    ] {
        let path = root.join("references/anvisa").join(file);
        let data: Vec<Value> = serde_json::from_slice(&fs::read(path)?)?;
        let map: HashMap<String, String> = data
            .iter()
            .filter_map(|v| {
                Some((
                    reference_id(v)?,
                    v.get("descricao")?.as_str()?.trim().to_string(),
                ))
            })
            .collect();
        if map.is_empty() {
            return Err(format!("referência vazia ou ilegível: references/anvisa/{file}").into());
        }
        all.insert(field.into(), map);
        if file == "restricao.json" {
            let types = data
                .iter()
                .filter_map(|v| {
                    Some((
                        reference_id(v)?,
                        v.get("tipoClassificacao")?.as_str()?.trim().to_string(),
                    ))
                })
                .collect();
            all.insert("CO_RESTRICAO_TYPE".into(), types);
        }
    }
    Ok(all)
}
pub fn normalize_cannabis(bytes: &[u8]) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    normalize_cannabis_with(bytes, &csv_limits("cannabis"))
}

/// `normalize_cannabis` with explicit CSV limits, for the tests.
fn normalize_cannabis_with(
    bytes: &[u8],
    limits: &CsvLimits,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let rows = csv_rows_with(bytes, b';', "cannabis", limits)?;
    eprintln!("Cannabis: {} linhas lidas", rows.len());
    let result = rows.iter().enumerate().map(|(i, r)| {
        let name = get(r, "NO_PRODUTO");
        let id = first_nonempty(&[
            get(r, "NU_PROCESSO"),
            get(r, "NU_REGISTRO_PRODUTO"),
            get(r, "CO_SEQ_PRODUTO"),
        ]);
        let reg = get(r, "NU_REGISTRO_PRODUTO");
        if name.is_empty() || id.is_empty() || reg.is_empty() {
            return Err(format!("produto de cannabis incompleto na linha {}", i + 2).into());
        }
        let category = get(r, "CO_TIPO_CAT_REGULATORIA");
        Ok(json!({"regulatory_code":id,"name":name,"manufacturer":get(r,"NO_RAZAO_SOCIAL_EMPRESA"),"regulatory_status":get(r,"SITUACAO_VALIDADE"),"active_ingredients":get(r,"PRINCIPIOS_ATIVOS"),"product_type":get(r,"CO_TIPO_PRODUTO"),"registration_number":reg,"regulatory_category":if category=="9"{"Produto de Cannabis"}else{&category},"source_updated_at":date_br(&get(r,"DT_ATUALIZACAO"))}))
    }).collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
    eprintln!("Cannabis: {} produtos normalizados", result.len());
    Ok(result)
}
pub fn normalize_portaria(bytes: &[u8]) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    normalize_portaria_with(bytes, &PORTARIA_BLOCKS)
}

/// What [`portaria_blocks`] measured, next to the blocks. The measures are read
/// by the tests, which take the limits from the real pages.
struct PortariaBlocks {
    blocks: Vec<String>,
    /// Most `p` and `tr` elements inside one another (the element counts).
    #[allow(dead_code)]
    nesting: usize,
    /// Bytes of text the blocks were gathered from.
    #[allow(dead_code)]
    text_bytes: u64,
}

/// The text of every `p` and `tr` of the page (`select` order), one block each,
/// with the whitespace collapsed; empty blocks are dropped.
///
/// A block holds the text of its whole subtree, so elements nested in each
/// other copy the same text once per level: the copies grow with the square of
/// the depth. Two limits hold that (ADR 0005): the nesting of `p`/`tr` is
/// counted first, walking the tree without recursion, and the text is charged
/// to a byte budget text node by text node while it is gathered, before it is
/// joined.
fn portaria_blocks(
    html: &scraper::Html,
    limits: &BlockLimits,
) -> Result<PortariaBlocks, Box<dyn std::error::Error>> {
    let selector = Selector::parse("p, tr")?;
    let source = "portaria_344";
    let matches = |node| ElementRef::wrap(node).is_some_and(|element| selector.matches(&element));
    let mut nesting = 0;
    let mut depth = 0usize;
    let mut node = html.tree.root();
    loop {
        if matches(node) {
            depth += 1;
            nesting = nesting.max(depth);
            if depth > limits.max_nesting {
                return Err(LimitExceeded::new(
                    source,
                    "p/tr aninhados",
                    depth as u64,
                    limits.max_nesting as u64,
                )
                .into());
            }
        }
        if let Some(child) = node.first_child() {
            node = child;
            continue;
        }
        // At the end of a subtree: leave every element that ends here.
        loop {
            if matches(node) {
                depth -= 1;
            }
            if let Some(next) = node.next_sibling() {
                node = next;
                break;
            }
            match node.parent() {
                Some(parent) => node = parent,
                None => {
                    return portaria_text(html, &selector, limits, nesting);
                }
            }
        }
    }
}

fn portaria_text(
    html: &scraper::Html,
    selector: &Selector,
    limits: &BlockLimits,
    nesting: usize,
) -> Result<PortariaBlocks, Box<dyn std::error::Error>> {
    let mut budget = ByteBudget::new(
        "portaria_344",
        "bytes de texto dos blocos",
        limits.max_text_bytes,
    );
    let mut blocks = Vec::new();
    for element in html.select(selector) {
        let mut parts = Vec::new();
        for text in element.text() {
            // The text and the separator that joins it.
            budget.charge(text.len() as u64 + 1)?;
            parts.push(text);
        }
        let block = parts
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if !block.is_empty() {
            blocks.push(block);
        }
    }
    Ok(PortariaBlocks {
        blocks,
        nesting,
        text_bytes: budget.used(),
    })
}

/// `normalize_portaria` with explicit limits, for the tests.
fn normalize_portaria_with(
    bytes: &[u8],
    limits: &BlockLimits,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let html = parse_html(&decode(bytes), "portaria_344", HTML_PARSE_LIMIT)?;
    let blocks = portaria_blocks(&html, limits)?.blocks;
    eprintln!("Portaria 344: {} blocos HTML lidos", blocks.len());
    let header = Regex::new(r"(?i)^LISTA\s*[-–]?\s*(A[1-3]|B[1-2]|C[1-5]|D[1-2]|E|F[1-4]?)\b")?;
    let item = Regex::new(r"^(\d+(?:\.\d+)*)[.)]\s*(.*)$")?;
    let mut lists = Vec::new();
    let mut current: Option<Value> = None;
    let mut in_addenda = false;
    for b in blocks {
        if let Some(c) = header.captures(&b) {
            if let Some(v) = current.take() {
                lists.push(v)
            }
            in_addenda = false;
            let code = c[1].to_uppercase();
            current = Some(
                json!({"code":code,"title":b,"label":format!("Lista {code}"),"prescription_notice":"","is_active":true,"is_group":code=="F","entries":[],"addenda":[]}),
            );
            continue;
        }
        if b.to_uppercase().starts_with("ANEXO II") {
            break;
        }
        if let Some(v) = current.as_mut() {
            let normalized = crate::portaria::normalize_text(&b);
            if normalized.starts_with("ADENDO") {
                in_addenda = true;
                continue;
            }
            if in_addenda {
                let number = item
                    .captures(&b)
                    .map(|m| m[1].to_string())
                    .unwrap_or_default();
                v["addenda"].as_array_mut().unwrap().push(json!({
                    "item_number": number, "text": b,
                    "rule_type": crate::portaria::addendum_rule_type(&b),
                    "target_substance_name": ""
                }));
            } else if let Some(m) = item.captures(&b) {
                let n = m[1].to_string();
                let name = m[2].trim().to_string();
                if !name.is_empty() && !normalized.contains("EXCLUIDO") {
                    v["entries"].as_array_mut().unwrap().push(json!({"item_number":n,"name":name,"aliases":name.split(" ou ").skip(1).collect::<Vec<_>>(),"source_text":b,"kind":"SUBSTANCE"}));
                }
            } else if normalized.contains("SUJEIT") && v["entries"].as_array().unwrap().is_empty() {
                v["prescription_notice"] = json!(b);
            } else if normalized.starts_with("LISTA DAS") || normalized.starts_with("LISTA DOS") {
                v["title"] = json!(b);
            }
        }
    }
    if let Some(v) = current {
        lists.push(v)
    }
    if lists.is_empty() {
        return Err("Portaria 344: Anexo I/listas não encontradas".into());
    };
    eprintln!("Portaria 344: {} listas normalizadas", lists.len());
    Ok(lists)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmed::{PMC_COLUMNS, PmcRow};
    use crate::source_limits::{expected_header_sha256, scan_csv};

    /// Limits with room everywhere but where a test squeezes them.
    fn roomy_limits() -> CsvLimits {
        CsvLimits {
            max_columns: 512,
            max_header_bytes: 16 * 1024,
            max_cells: 100_000_000,
            max_materialized_bytes: u64::MAX,
            header_sha256: None,
        }
    }

    /// The production limits of `source` without the header hash: the tests of
    /// the shape limits have headers of their own.
    fn unchecked_limits(source: &str) -> CsvLimits {
        CsvLimits {
            header_sha256: None,
            ..csv_limits(source)
        }
    }

    fn error_of(csv: &[u8], source: &str, limits: &CsvLimits) -> String {
        match csv_rows_with(csv, b';', source, limits) {
            Ok(rows) => panic!("expected an error, got {} rows", rows.len()),
            Err(error) => error.to_string(),
        }
    }

    /// `printf 'A;B;C' | sha256sum`
    const ABC_SHA256: &str = "7cd48513adc915506cbac82595a82f69a6e525bf3051c7503abb1ecd79a163f7";

    fn abc_limits() -> CsvLimits {
        CsvLimits {
            header_sha256: Some(ABC_SHA256),
            ..roomy_limits()
        }
    }

    #[test]
    fn csv_rows_accept_the_expected_header_whatever_the_terminator_or_bom() {
        for csv in [
            &b"A;B;C\n1;2;3\n"[..],
            b"A;B;C\r\n1;2;3\r\n",
            b"A;B;C\r1;2;3\r",
            b"\xEF\xBB\xBFA;B;C\n1;2;3\n",
            b"A;B;C",
        ] {
            let rows = csv_rows_with(csv, b';', "cannabis", &abc_limits())
                .unwrap_or_else(|error| panic!("{csv:?}: {error}"));
            assert_eq!(rows.len(), usize::from(csv.len() > 5), "{csv:?}");
        }
    }

    #[test]
    fn csv_rows_refuse_a_renamed_removed_reordered_or_extra_column() {
        // The found hashes come from `printf '<header>' | sha256sum`.
        for (header, found) in [
            (
                "A;B;D",
                "4ee84d98376a6b36e43d8f16a61ed399b272ff02bdd63a8dd2b899eaee42bbfe",
            ),
            (
                "A;B",
                "159aed3b6861f78093fed68e5893c226a098d4615070443d9019b89ee95df5eb",
            ),
            (
                "B;A;C",
                "382a32431cef24472fa984ca775dd86088071441bb2d32beaa75693807c9db6c",
            ),
            (
                "A;B;C;D",
                "e6dca88f95b3dde2188cdc6363edc939acd6c3bc4b198d3db8fa9d27de3e4d2a",
            ),
        ] {
            let csv = format!("{header}\n1;2;3\n");
            let error = error_of(csv.as_bytes(), "cannabis", &abc_limits());
            assert!(
                error.contains("Fonte cannabis")
                    && error.contains(&format!("esperado {ABC_SHA256}"))
                    && error.contains(&format!("encontrado {found}"))
                    && error.contains("a fonte foi recusada")
                    && error.contains("atualize o hash"),
                "{header}: {error}"
            );
        }
    }

    #[test]
    fn csv_rows_check_the_header_before_the_shape_of_the_rows() {
        // A refused header is the error even when the rows are over a limit.
        let limits = CsvLimits {
            max_cells: 1,
            ..abc_limits()
        };
        let error = error_of(b"A;B;D\n1;2;3\n1;2;3\n", "cannabis", &limits);
        assert!(error.contains("cabeçalho do CSV diferente"), "{error}");
    }

    #[test]
    fn the_public_readers_refuse_a_header_that_is_not_the_recorded_one() {
        let hash = expected_header_sha256("cannabis");
        let error = normalize_cannabis(b"A;B;C\n1;2;3\n")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Fonte cannabis") && error.contains(&format!("esperado {hash}")),
            "{error}"
        );
        // The consultation is checked against its own hash and named in its own
        // error: here only it has a hash (of `A;B;C`).
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let toy = b"A;B;D\n1;2;3\n";
        let limits_of = |source: &str| CsvLimits {
            header_sha256: (source == "medicines_consultation").then_some(ABC_SHA256),
            ..csv_limits(source)
        };
        let error = normalize_medicines_with(toy, &PmcList::default(), root, &[], &limits_of)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Fonte medicines_consultation: cabeçalho do CSV diferente"),
            "{error}"
        );
        // And through the public function the real hash is the one that counts.
        let error = normalize_medicines(toy, &PmcList::default(), root, &[])
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Fonte medicines_consultation: cabeçalho"),
            "{error}"
        );
    }

    #[test]
    fn csv_rows_rejects_inflated_shape_before_parsing() {
        let columns = (0..50)
            .map(|n| format!("C{n}"))
            .collect::<Vec<_>>()
            .join(";");
        // 1.000 lines made of separators only: tiny lines, 50 cells each.
        let line = ";".repeat(49);
        let csv = format!("{columns}\n{}", format!("{line}\n").repeat(1000));
        let limits = CsvLimits {
            max_cells: 10_000,
            ..roomy_limits()
        };
        let error = error_of(csv.as_bytes(), "medicines_consultation", &limits);
        // It stops at the 201st record of 50 columns, not at the end.
        assert!(
            error.contains("Fonte medicines_consultation")
                && error.contains("registros x colunas")
                && error.contains("10050 > 10000"),
            "{error}"
        );
        let wide = CsvLimits {
            max_columns: 49,
            ..limits
        };
        let error = error_of(csv.as_bytes(), "cannabis", &wide);
        assert!(
            error.contains("campos em um registro") && error.contains("50 > 49"),
            "{error}"
        );
        let roomy = CsvLimits {
            max_cells: 60_000,
            ..limits
        };
        assert_eq!(
            csv_rows_with(csv.as_bytes(), b';', "cannabis", &roomy)
                .unwrap()
                .len(),
            1000
        );
    }

    #[test]
    fn csv_rows_rejects_cr_terminated_inflation() {
        // 512 columns and 2.000 records ended by a lone CR: the lines were
        // counted by line feeds, so this was one line to the old check.
        let columns = (0..512)
            .map(|n| format!("C{n}"))
            .collect::<Vec<_>>()
            .join(";");
        let row = vec!["1"; 512].join(";");
        let csv = format!("{columns}\r{}", format!("{row}\r").repeat(2000));
        let limits = CsvLimits {
            max_cells: 10_000,
            ..roomy_limits()
        };
        let error = error_of(csv.as_bytes(), "medicines_consultation", &limits);
        assert!(
            error.contains("registros x colunas") && error.contains("> 10000"),
            "{error}"
        );
    }

    #[test]
    fn csv_rows_rejects_a_wide_header_before_the_parser_builds_it() {
        // 1 MiB of separators is a header of a million empty columns; with the
        // production limits it fails at the 513th, not after the parser built
        // them (about 42 bytes of memory per byte of header).
        let csv = ";".repeat(1024 * 1024);
        let started = std::time::Instant::now();
        let error = error_of(
            csv.as_bytes(),
            "medicines_consultation",
            &unchecked_limits("medicines_consultation"),
        );
        assert!(started.elapsed().as_secs_f64() < 1.0);
        assert!(
            error.contains("campos em um registro") && error.contains("513 > 512"),
            "{error}"
        );
        // A header of few columns but 20 KiB of text.
        let long = format!("A;{}\n1;2\n", "B".repeat(20 * 1024));
        let error = error_of(long.as_bytes(), "cannabis", &unchecked_limits("cannabis"));
        assert!(error.contains("bytes do cabeçalho"), "{error}");
    }

    #[test]
    fn csv_rows_rejects_a_wide_record_after_a_valid_header() {
        let wide = vec!["x"; 600].join(";");
        let csv = format!("A;B;C\n1;2;3\n{wide}\n");
        let error = error_of(csv.as_bytes(), "cannabis", &unchecked_limits("cannabis"));
        assert!(
            error.contains("campos em um registro") && error.contains("513 > 512"),
            "{error}"
        );
    }

    #[test]
    fn csv_rows_budget_rejects_tiny_row_amplification() {
        // One column and many records of two bytes: small input, but every
        // record costs a fixed amount of memory.
        let csv = format!("A\n{}", "1\n".repeat(50_000));
        let limits = CsvLimits {
            max_materialized_bytes: 300_000,
            ..roomy_limits()
        };
        let error = error_of(csv.as_bytes(), "cannabis", &limits);
        assert!(
            error.contains("bytes materializados") && error.contains("> 300000"),
            "{error}"
        );
        let roomy = CsvLimits {
            max_materialized_bytes: 50_000 * 200,
            ..limits
        };
        assert_eq!(
            csv_rows_with(csv.as_bytes(), b';', "cannabis", &roomy)
                .unwrap()
                .len(),
            50_000
        );
    }

    /// The reading of the rows before the header was shared: a map from the
    /// header to the trimmed field of each record. `csv_rows` has to give the
    /// same value for every key.
    fn reference_rows(decoded: &[u8]) -> Vec<HashMap<String, String>> {
        let mut reader = csv::ReaderBuilder::new()
            .delimiter(b';')
            .flexible(true)
            .from_reader(decoded);
        let headers = reader
            .headers()
            .unwrap()
            .iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        reader
            .records()
            .map(|result| {
                let rec = result.unwrap();
                headers
                    .iter()
                    .enumerate()
                    .map(|(i, h)| (h.clone(), rec.get(i).unwrap_or("").trim().to_string()))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn csv_rows_match_the_hashmap_reference() {
        let cases: &[&str] = &[
            // Repeated header: the last column wins, as in the map.
            "A;B;A\n1;2;3\n4;5;6\n",
            // Short and long records, empty lines and Windows line ends.
            "A;B;C\r\n1;2\r\n\r\n4;5;6;7;8\r\n;;\r\n",
            // Unicode spaces and tabs around fields, quotes with line breaks.
            "A;B\n\u{a0}x\u{a0};\t y \t\n\"a\nb\";\"c;d\"\n",
            // A lone CR as terminator and a quote that opens in the middle.
            "A;B\r1;2\rx\"y;z\r",
            // Header only, no final line end, and accented text.
            "A;B",
            "NOME;AÇÃO\nCafé;Não\n",
        ];
        for case in cases {
            // Windows-1252 text, like the sources, decoded the way csv_rows does.
            let bytes = WINDOWS_1252.encode(case).0.into_owned();
            let rows = csv_rows_with(&bytes, b';', "cannabis", &roomy_limits()).unwrap();
            let expected = reference_rows(decode(&bytes).as_bytes());
            assert_eq!(rows.len(), expected.len(), "{case:?}");
            let keys = ["A", "B", "C", "NOME", "AÇÃO", "ABSENT", ""];
            for (row, wanted) in rows.iter().zip(&expected) {
                for key in keys {
                    assert_eq!(
                        get(row, key),
                        wanted.get(key).cloned().unwrap_or_default(),
                        "{case:?} key {key:?}"
                    );
                }
            }
        }
    }

    #[test]
    #[ignore = "reads the real sources of CATALOGO_REAL_SOURCES"]
    fn csv_rows_match_the_reference_on_real_sources() {
        let folder = std::env::var("CATALOGO_REAL_SOURCES")
            .expect("set CATALOGO_REAL_SOURCES to a folder with the preserved sources");
        let mut compared = 0;
        for source in ["cannabis", "medicines_consultation"] {
            let path = std::fs::read_dir(&folder)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .find(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with(&format!("{source}-"))
                })
                .unwrap_or_else(|| panic!("{source} not in {folder}"));
            let bytes = std::fs::read(&path).unwrap();
            let limits = csv_limits(source);
            let (rows, estimate) = csv_rows_measured(&bytes, b';', source, &limits).unwrap();
            let decoded = decode(&bytes);
            // The old shape, one row at a time so that it does not take the
            // memory the shared header saves.
            let mut reader = csv::ReaderBuilder::new()
                .delimiter(b';')
                .flexible(true)
                .from_reader(decoded.as_bytes());
            let headers = reader
                .headers()
                .unwrap()
                .iter()
                .map(str::to_string)
                .collect::<Vec<_>>();
            let mut count = 0;
            for (index, result) in reader.records().enumerate() {
                let rec = result.unwrap();
                let row = &rows[index];
                for (i, header) in headers.iter().enumerate() {
                    // The last column of a repeated name wins in both.
                    let expected = rec.get(i).unwrap_or("").trim();
                    if headers.iter().rposition(|other| other == header) == Some(i) {
                        assert_eq!(get(row, header), expected, "{source} row {index} {header}");
                    }
                }
                count += 1;
            }
            assert_eq!(count, rows.len(), "{source}");
            eprintln!(
                "{source}: {} bytes, {} rows, {} columns, estimate {} bytes, budget {} ({:.2}x the estimate)",
                bytes.len(),
                rows.len(),
                headers.len(),
                estimate,
                limits.max_materialized_bytes,
                limits.max_materialized_bytes as f64 / estimate as f64
            );
            compared += 1;
        }
        assert_eq!(compared, 2);
    }

    /// Resident memory of this process, in bytes (Linux).
    fn resident_bytes() -> u64 {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        let line = status.lines().find(|l| l.starts_with("VmRSS:")).unwrap();
        line.split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u64>()
            .unwrap()
            * 1024
    }

    #[test]
    #[ignore = "measures the resident memory of this process (Linux)"]
    fn csv_rows_estimate_tracks_the_memory_of_a_hostile_shape() {
        // One column, one record of 512 fields (cut to the column) and
        // 200.000 records of one byte: the shape the units limits let through.
        let wide = vec!["x"; 512].join(";");
        let csv = format!("A\n{wide}\n{}", "1\n".repeat(200_000));
        let before = resident_bytes();
        let (rows, estimate) =
            csv_rows_measured(csv.as_bytes(), b';', "cannabis", &roomy_limits()).unwrap();
        let after = resident_bytes();
        // The input and its decoded copy are part of what was charged.
        let held = after.saturating_sub(before);
        eprintln!(
            "{} rows, estimate {estimate} bytes, resident memory grew {held} bytes ({:.2}x the estimate)",
            rows.len(),
            held as f64 / estimate as f64
        );
        assert!(held < 3 * estimate, "{held} bytes against {estimate}");
        drop(rows);
    }

    #[test]
    fn scan_csv_counts_like_the_csv_reader_of_csv_rows() {
        // A field bigger than the scanner buffer is one field, not many.
        let big = format!("A;B\n{};2\n", "x".repeat(200 * 1024));
        let cases: Vec<Vec<u8>> = vec![
            b"A;B\n1;2\n3;4\n".to_vec(),
            b"A;B\r\n1;2\r\n\r\n3;4".to_vec(),
            b"A;B\r1;2\r3;4\r".to_vec(),
            b"A;B\n\"x\ny\";\"z\r\nw\"\n\n\n1;2\n".to_vec(),
            // A UTF-8 BOM followed by a quote: after the decoding of the
            // source it is three characters, and the quote still opens a field.
            b"\xef\xbb\xbf\"A\";B\n1;2\n".to_vec(),
            big.into_bytes(),
            Vec::new(),
            b"\n\n".to_vec(),
        ];
        for case in cases {
            let decoded = decode(&case);
            let shape = scan_csv(decoded.as_bytes(), b';', &roomy_limits(), "cannabis").unwrap();
            let mut reader = csv::ReaderBuilder::new()
                .delimiter(b';')
                .flexible(true)
                .from_reader(decoded.as_bytes());
            let header_columns = reader.headers().unwrap().len();
            let data_records = reader.records().count() as u64;
            assert_eq!(shape.header_columns, header_columns, "{case:?}");
            let header_records = u64::from(header_columns > 0);
            assert_eq!(shape.records, data_records + header_records, "{case:?}");
        }
    }

    #[test]
    fn medicine_and_cannabis_sources_are_checked_by_name() {
        let wide = (0..513)
            .map(|n| format!("C{n}"))
            .collect::<Vec<_>>()
            .join(";");
        let unchecked = |source: &str| CsvLimits {
            header_sha256: None,
            ..csv_limits(source)
        };
        let error = normalize_cannabis_with(wide.as_bytes(), &unchecked("cannabis"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Fonte cannabis") && error.contains("513 > 512"),
            "{error}"
        );
        let error = normalize_medicines_with(
            wide.as_bytes(),
            &PmcList::default(),
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")),
            &[],
            &unchecked,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("Fonte medicines_consultation"), "{error}");
    }

    fn split_synonyms(value: &str) -> Vec<&str> {
        split_multivalued("SINONIMOS", value)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "-")
            .collect()
    }

    #[test]
    fn synonyms_keep_decimal_comma_and_still_split_on_other_separators() {
        assert_eq!(
            split_synonyms("Solução de cloreto de sódio 0,9%"),
            ["Solução de cloreto de sódio 0,9%"]
        );
        assert_eq!(
            split_synonyms("Soro fisiológico, Solução de cloreto de sódio 0,9%"),
            ["Soro fisiológico", "Solução de cloreto de sódio 0,9%"]
        );
        assert_eq!(
            split_synonyms("Melissa, Erva-cidreira"),
            ["Melissa", "Erva-cidreira"]
        );
        assert_eq!(
            split_synonyms("Macela; Marcela; Marcela do campo"),
            ["Macela", "Marcela", "Marcela do campo"]
        );
        assert_eq!(split_synonyms("A|B+C"), ["A", "B", "C"]);
    }

    #[test]
    fn other_multivalued_fields_split_on_every_comma() {
        assert_eq!(
            split_multivalued("SUBSTANCIAS_MEDICAMENTOS", "A 0,9, B"),
            ["A 0", "9", " B"]
        );
    }

    #[test]
    fn presentations_extract_strength_without_packaging_and_preserve_unknown_codes() {
        let parser =
            PresentationDescriptionExpander::load(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        for (description, concentration, form) in [
            (
                "50 MCG/ML SOL INJ CX 5 AMP VD INC X 10 ML",
                Some("50 MCG/ML"),
                Some("Solução Injetável"),
            ),
            (
                "5 MG COM REV CT BL AL AL X 30",
                Some("5 MG"),
                Some("Comprimido Revestido"),
            ),
            (
                "4 MG/ML SOL OR CT FR X 10 ML",
                Some("4 MG/ML"),
                Some("Solução Oral"),
            ),
            (
                "600 MG + 200 UI COM REV CT FR X 60",
                Some("600 MG + 200 UI"),
                Some("Comprimido Revestido"),
            ),
            (
                "(30+500+500)MG CAP CT X 14",
                Some("(30+500+500)MG"),
                Some("Cápsula"),
            ),
            (
                "11,7 MG/2,7 MG ANEL VAG CT X 3",
                Some("11,7 MG/2,7 MG"),
                Some("Anel Vaginal"),
            ),
            ("0,1 % GEL CT BG X 30 G", Some("0,1 %"), Some("Gel")),
            ("SOL INJ CX AMP X 10 ML", None, Some("Solução Injetável")),
            ("20 ML CT FR VD X 1", None, None),
            ("250MG COMP CX 3 BLX10", Some("250MG"), None),
        ] {
            let (strength, physical_form) = parser.extract(description);
            assert_eq!(strength.as_deref(), concentration, "{description}");
            assert_eq!(physical_form.as_deref(), form, "{description}");
        }
    }

    /// `levels` tables nested in each other, with one letter of text per level:
    /// every `tr` holds the text of all the levels below it.
    fn nested_tables(levels: usize) -> String {
        "<table><tr><td>x".repeat(levels)
    }

    #[test]
    fn portaria_refuses_nested_tables_before_their_text_is_copied_per_level() {
        // About 70 KB: the text each `tr` gathers is the sum of the levels
        // below it, so the copies add up to the square of the depth.
        let html = nested_tables(4_000);
        let started = std::time::Instant::now();
        let error = normalize_portaria(html.as_bytes())
            .expect_err("nested tables are refused")
            .to_string();
        assert!(
            error.contains("Fonte portaria_344") && error.contains("excede o teto"),
            "{error}"
        );
        assert!(
            started.elapsed().as_secs_f64() < 2.0,
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn portaria_block_limits_name_what_exceeded_them_and_hold_at_the_limit() {
        let tight = BlockLimits {
            max_nesting: 5,
            max_text_bytes: 1_000_000,
        };
        // The sixth `tr` inside the others is the first one over.
        let error = normalize_portaria_with(nested_tables(10).as_bytes(), &tight)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Fonte portaria_344: p/tr aninhados excede o teto (6 > 5)"),
            "{error}"
        );
        // A `p` inside a `tr` counts like a `tr` inside a `tr`.
        let mixed = format!("{}<p>x", "<table><tr><td>".repeat(5));
        let error = normalize_portaria_with(mixed.as_bytes(), &tight)
            .unwrap_err()
            .to_string();
        assert!(error.contains("(6 > 5)"), "{error}");
        // At the limit it is read (the lists are not there, which is later).
        let error = normalize_portaria_with(nested_tables(5).as_bytes(), &tight)
            .unwrap_err()
            .to_string();
        assert!(error.contains("listas não encontradas"), "{error}");
        // Siblings do not add up as nesting.
        let siblings = "<table><tr><td>x</td></tr></table>".repeat(100);
        let blocks = portaria_blocks(
            &parse_html(&siblings, "portaria_344", HTML_PARSE_LIMIT).unwrap(),
            &tight,
        )
        .unwrap();
        assert_eq!((blocks.nesting, blocks.blocks.len()), (1, 100));

        // The text is charged text node by text node: 5 bytes per `<p>aaaa`.
        let flat = "<p>aaaa</p>".repeat(100);
        let small = BlockLimits {
            max_nesting: 5,
            max_text_bytes: 50,
        };
        let error = normalize_portaria_with(flat.as_bytes(), &small)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("Fonte portaria_344: bytes de texto dos blocos excede o teto (55 > 50)"),
            "{error}"
        );
    }

    #[test]
    fn portaria_text_budget_stops_nested_copies_early() {
        // Nesting under the limit but a page that repeats its text at every
        // level (16 times 200 KB): the budget, not the end of the page, ends
        // the work.
        let html = format!("{}{}", "<table><tr><td>".repeat(16), "x".repeat(200_000));
        let limits = BlockLimits {
            max_nesting: 16,
            max_text_bytes: 400_000,
        };
        let started = std::time::Instant::now();
        let error = normalize_portaria_with(html.as_bytes(), &limits)
            .unwrap_err()
            .to_string();
        assert!(error.contains("bytes de texto dos blocos"), "{error}");
        assert!(started.elapsed().as_secs_f64() < 2.0);
    }

    /// The blocks as they were gathered before the limits: `select` and the
    /// text of each element whole.
    fn reference_blocks(html: &scraper::Html) -> Vec<String> {
        let selector = Selector::parse("p, tr").unwrap();
        html.select(&selector)
            .map(|e| {
                e.text()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|s| !s.is_empty())
            .collect()
    }

    fn assert_same_blocks_as_the_reference(bytes: &[u8]) -> PortariaBlocks {
        let html = parse_html(&decode(bytes), "portaria_344", HTML_PARSE_LIMIT).unwrap();
        let roomy = BlockLimits {
            max_nesting: usize::MAX,
            max_text_bytes: u64::MAX,
        };
        let measured = portaria_blocks(&html, &roomy).unwrap();
        assert_eq!(measured.blocks, reference_blocks(&html));
        measured
    }

    #[test]
    fn portaria_blocks_equal_the_reference_on_the_committed_page_and_on_odd_markup() {
        let measured = assert_same_blocks_as_the_reference(include_bytes!(
            "../tests/fixtures/portaria_344/portaria_344-20261111T135336.000Z.html"
        ));
        assert!(measured.blocks.len() > 100);
        // Markup the parser rearranges (misnested tags, text between table
        // rows) and elements nested in each other.
        for html in [
            "<p>a<p>b<table><tr><td>c<table><tr><td>d</table><td>e</table>f",
            "<table>x<tr><td>y</td></tr>z<tr><td><p>w</td></tr></table><p><b>q</p></b>r",
            "<p>one <i>two<p>three</i> four",
            "<svg><p>a</p><tr>b</tr></svg><p>c",
            "",
            "<div>no blocks</div>",
        ] {
            assert_same_blocks_as_the_reference(html.as_bytes());
        }
    }

    /// The pages preserved by earlier runs, to take the limits from and to
    /// compare: `CATALOGO_PORTARIA_PAGES` is a list of paths separated by `:`.
    #[test]
    #[ignore = "reads the real pages of CATALOGO_PORTARIA_PAGES"]
    fn portaria_blocks_equal_the_reference_on_the_real_pages() {
        let paths = std::env::var("CATALOGO_PORTARIA_PAGES")
            .expect("set CATALOGO_PORTARIA_PAGES to the paths of the preserved pages");
        for path in paths.split(':') {
            let measured = assert_same_blocks_as_the_reference(&std::fs::read(path).unwrap());
            eprintln!(
                "{path}: {} blocks, nesting {}, text {} bytes",
                measured.blocks.len(),
                measured.nesting,
                measured.text_bytes
            );
            // The real pages are inside the limits of the program.
            let html = parse_html(
                &decode(&std::fs::read(path).unwrap()),
                "portaria_344",
                HTML_PARSE_LIMIT,
            )
            .unwrap();
            portaria_blocks(&html, &PORTARIA_BLOCKS).unwrap();
        }
    }

    #[test]
    fn portaria_keeps_prescription_and_numbered_addenda_separate() {
        let html = br#"<p>LISTA - A1</p><p>LISTA DAS SUBSTANCIAS ENTORPECENTES</p>
            <p>(Sujeitas a Notificacao de Receita "A")</p><p>1. Morfina</p>
            <p>ADENDO:</p><p>1) ficam tambem sob controle:</p>
            <p>1.1. os sais e isomeros das substancias enumeradas acima</p>
            <p>2) preparacoes a base de morfina</p>
            <p>LISTA - B1</p><p>(Sujeitas a Notificacao de Receita "B")</p>
            <p>1. Diazepam</p><p>2. (Excluido)</p><p>ANEXO II</p><p>1. Ignorar</p>"#;
        let lists = normalize_portaria(html).unwrap();
        assert_eq!(lists.len(), 2);
        assert_eq!(lists[0]["entries"].as_array().unwrap().len(), 1);
        assert_eq!(lists[0]["title"], "LISTA DAS SUBSTANCIAS ENTORPECENTES");
        assert_eq!(
            lists[0]["prescription_notice"],
            "(Sujeitas a Notificacao de Receita \"A\")"
        );
        assert_eq!(lists[0]["addenda"].as_array().unwrap().len(), 3);
        assert_eq!(
            lists[0]["addenda"][1]["rule_type"],
            "INCLUDE_SALTS_AND_ISOMERS"
        );
        assert_eq!(lists[1]["entries"].as_array().unwrap().len(), 1);
    }

    const ROOT: &str = env!("CARGO_MANIFEST_DIR");

    fn unchecked(source: &str) -> CsvLimits {
        CsvLimits {
            header_sha256: None,
            ..csv_limits(source)
        }
    }

    /// A consultation CSV: the header is the columns of the rows in order of
    /// first appearance, and a row leaves empty the columns it does not name.
    fn consultation(rows: &[&[(&str, &str)]]) -> Vec<u8> {
        let mut columns: Vec<&str> = Vec::new();
        for row in rows {
            for (column, _) in *row {
                if !columns.contains(column) {
                    columns.push(column);
                }
            }
        }
        let mut csv = format!("{}\n", columns.join(";"));
        for row in rows {
            let cells = columns
                .iter()
                .map(|column| {
                    row.iter()
                        .find(|(name, _)| name == column)
                        .map_or("", |(_, value)| *value)
                })
                .collect::<Vec<_>>();
            csv.push_str(&cells.join(";"));
            csv.push('\n');
        }
        csv.into_bytes()
    }

    /// A presentation of the PMC list with the given 13-digit registration.
    fn pmc_row(registration: &str, description: &str) -> PmcRow {
        PmcRow {
            registration: registration.to_string(),
            ggrem: Some(format!("g{registration}")),
            ean: Some(format!("e{registration}")),
            additional_eans: Vec::new(),
            description: description.to_string(),
            substance: "substância".to_string(),
            hospital_restricted: Some(false),
            icms_exempt: Some(false),
            pmc: PMC_COLUMNS.map(|(key, _)| (key, None)),
        }
    }

    fn pmc_list(rows: Vec<PmcRow>) -> PmcList {
        PmcList {
            rows,
            ..PmcList::default()
        }
    }

    fn medicines(rows: &[&[(&str, &str)]], pmc: Vec<PmcRow>, lists: &[Value]) -> Medicines {
        normalize_medicines_with(
            &consultation(rows),
            &pmc_list(pmc),
            Path::new(ROOT),
            lists,
            &unchecked,
        )
        .unwrap()
    }

    fn ids(medicines: &Medicines) -> Vec<&str> {
        medicines
            .items
            .iter()
            .map(|item| item["source_identifier"].as_str().unwrap())
            .collect()
    }

    fn item<'a>(medicines: &'a Medicines, id: &str) -> &'a Value {
        medicines
            .items
            .iter()
            .find(|item| item["source_identifier"] == id)
            .unwrap_or_else(|| panic!("{id} not in {:?}", ids(medicines)))
    }

    /// An active registered product.
    fn registered<'a>(registration: &'a str, process: &'a str) -> Vec<(&'a str, &'a str)> {
        vec![
            ("NU_REGISTRO_PRODUTO", registration),
            ("NU_PROCESSO", process),
            ("TIPO_AUTORIZACAO", "REGISTRADO"),
            ("VALIDADE_SITUACAO", "Ativo"),
        ]
    }

    #[test]
    fn a_product_is_identified_by_registration_then_notification_then_process() {
        let registered = registered("012345678", "0001");
        let both = [
            ("NU_REGISTRO_PRODUTO", ""),
            ("CO_SEQ_NOTIFICACAO", "77"),
            ("NU_PROCESSO", "0002"),
            ("VALIDADE_SITUACAO", "Ativo"),
        ];
        let process_only = [
            ("NU_REGISTRO_PRODUTO", ""),
            ("CO_SEQ_NOTIFICACAO", ""),
            ("NU_PROCESSO", "02554000123202030"),
            ("TIPO_AUTORIZACAO", "NOTIFICADO"),
            ("VALIDADE_SITUACAO", "Ativo"),
        ];
        let none = [
            ("NU_REGISTRO_PRODUTO", ""),
            ("NU_PROCESSO", ""),
            ("VALIDADE_SITUACAO", "Ativo"),
        ];
        let result = medicines(&[&registered, &both, &process_only, &none], vec![], &[]);
        // The numbers are kept as the source has them: the zero is not dropped.
        assert_eq!(
            ids(&result),
            [
                "notification:77",
                "process:02554000123202030",
                "registration:012345678"
            ]
        );
        let reg = item(&result, "registration:012345678");
        assert_eq!(reg["regulatory_identifier"], "012345678");
        assert_eq!(reg["process_number"], "0001");
        assert_eq!(reg["authorization_type"], "REGISTRADO");
        let notified = item(&result, "notification:77");
        assert_eq!(notified["regulatory_identifier"], "77");
        assert_eq!(notified["process_number"], "0002");
        let process = item(&result, "process:02554000123202030");
        assert_eq!(process["regulatory_identifier"], "02554000123202030");
        assert_eq!(process["process_number"], "02554000123202030");
        assert_eq!(process["authorization_type"], "NOTIFICADO");
        // A product with none of the three is not published nor listed.
        assert!(result.inactive.is_empty());
    }

    #[test]
    fn a_notified_product_publishes_the_text_of_its_first_active_line_trimmed_and_the_others_null()
    {
        let line = |notification: &'static str, text: &'static str, status: &'static str| {
            vec![
                ("CO_SEQ_NOTIFICACAO", notification),
                ("TIPO_AUTORIZACAO", "NOTIFICADO"),
                ("DS_PRODUTO_NOTIFICADO", text),
                ("VALIDADE_SITUACAO", status),
            ]
        };
        // The first line is inactive: the text is the one of the first active line.
        let ended = line("1", "OLD TEXT C", "Inativo");
        let first = line("1", "  CINA 1C  ", "Ativo");
        let second = line("1", "OTHER TEXT", "Ativo");
        let blank = line("2", "   ", "Ativo");
        let empty = line("3", "", "Ativo");
        let registered = registered("012345678", "0001");
        let result = medicines(
            &[&ended, &first, &second, &blank, &empty, &registered],
            vec![],
            &[],
        );
        assert_eq!(
            item(&result, "notification:1")["notified_product"],
            "CINA 1C"
        );
        assert!(item(&result, "notification:2")["notified_product"].is_null());
        assert!(item(&result, "notification:3")["notified_product"].is_null());
        // The key is always there: `null` for a product that is not a notification.
        let registration = item(&result, "registration:012345678");
        assert!(registration.get("notified_product").is_some());
        assert!(registration["notified_product"].is_null());
    }

    #[test]
    fn the_placeholder_with_a_lost_accent_is_published_with_its_accent() {
        // The source writes `NÃO DECLARADO` as `N?O DECLARADO` (byte 0x3F, not a
        // decoding artefact); the exact value is repaired, wherever it is read.
        let line = |notification: &'static str, name: &'static str, text: &'static str| {
            vec![
                ("CO_SEQ_NOTIFICACAO", notification),
                ("TIPO_AUTORIZACAO", "NOTIFICADO"),
                ("VALIDADE_SITUACAO", "Ativo"),
                ("NO_PRODUTO", name),
                ("DS_PRODUTO_NOTIFICADO", text),
            ]
        };
        let lost = line("1", "N?O DECLARADO", "N?O DECLARADO");
        let padded = line("2", "  N?O DECLARADO  ", "CINA 1C");
        // Only the whole value is repaired: a `?` in another text stays.
        let other = line("3", "N?O DECLARADO 2", "ABC?DEF");
        let result = medicines(&[&lost, &padded, &other], vec![], &[]);
        assert_eq!(item(&result, "notification:1")["name"], "NÃO DECLARADO");
        assert_eq!(
            item(&result, "notification:1")["notified_product"],
            "NÃO DECLARADO"
        );
        assert_eq!(item(&result, "notification:2")["name"], "NÃO DECLARADO");
        assert_eq!(item(&result, "notification:3")["name"], "N?O DECLARADO 2");
        assert_eq!(
            item(&result, "notification:3")["notified_product"],
            "ABC?DEF"
        );
    }

    #[test]
    fn the_category_with_a_lost_accent_is_published_with_its_accent() {
        // The source writes the category `FITOTERÁPICO` as `FITOTER?PICO` (byte 0x3F,
        // as in the placeholder above); the whole value is repaired, and only it.
        let line = |notification: &'static str, category: &'static str| {
            vec![
                ("CO_SEQ_NOTIFICACAO", notification),
                ("TIPO_AUTORIZACAO", "NOTIFICADO"),
                ("VALIDADE_SITUACAO", "Ativo"),
                ("NO_PRODUTO", "CINA"),
                ("DS_TIPO_CATEGORIA_REGULATORIA", category),
            ]
        };
        let lost = line("1", "FITOTER?PICO");
        let padded = line("2", "  FITOTER?PICO  ");
        let other = line("3", "FITOTER?PICO 2");
        let kept = line("4", "Novo");
        let result = medicines(&[&lost, &padded, &other, &kept], vec![], &[]);
        let category = |id: &str| item(&result, id)["regulatory_category"].clone();
        assert_eq!(category("notification:1"), "FITOTERÁPICO");
        assert_eq!(category("notification:2"), "FITOTERÁPICO");
        assert_eq!(category("notification:3"), "FITOTER?PICO 2");
        assert_eq!(category("notification:4"), "Novo");
        // The placeholder of the products is not repaired in a category.
        let placeholder = line("5", "N?O DECLARADO");
        let result = medicines(&[&placeholder], vec![], &[]);
        assert_eq!(
            item(&result, "notification:5")["regulatory_category"],
            "N?O DECLARADO"
        );
    }

    #[test]
    fn only_a_product_with_an_active_line_is_published_and_the_others_are_only_indexed() {
        let mixed_inactive = [
            ("NU_REGISTRO_PRODUTO", "111111111"),
            ("VALIDADE_SITUACAO", "Inativo"),
            ("NO_PRODUTO", "Old line"),
        ];
        let mixed_active = [
            ("NU_REGISTRO_PRODUTO", "111111111"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("NO_PRODUTO", "Active line"),
        ];
        let off = [
            ("NU_REGISTRO_PRODUTO", "222222222"),
            ("VALIDADE_SITUACAO", "Inativo"),
            ("NO_PRODUTO", "Cancelled"),
            ("NU_PROCESSO", "9"),
        ];
        let off_notified = [
            ("CO_SEQ_NOTIFICACAO", "5"),
            ("VALIDADE_SITUACAO", "Inativo"),
        ];
        let off_process = [
            ("NU_PROCESSO", "02554000123202030"),
            ("VALIDADE_SITUACAO", "Inativo"),
        ];
        let off_again = [
            ("NU_REGISTRO_PRODUTO", "222222222"),
            ("VALIDADE_SITUACAO", "Inativo"),
        ];
        let notified = [("CO_SEQ_NOTIFICACAO", "6"), ("VALIDADE_SITUACAO", "Ativo")];
        let result = medicines(
            &[
                &mixed_inactive,
                &mixed_active,
                &off,
                &off_notified,
                &off_process,
                &off_again,
                &notified,
            ],
            vec![],
            &[],
        );
        assert_eq!(ids(&result), ["notification:6", "registration:111111111"]);
        // The scalar fields come from the first active line, not the first line.
        assert_eq!(
            item(&result, "registration:111111111")["name"],
            "Active line"
        );
        assert_eq!(
            item(&result, "registration:111111111")["regulatory_status"],
            "Ativo"
        );
        // The index has the identifiers only, sorted and without repetition.
        assert_eq!(
            result.inactive,
            [
                "notification:5",
                "process:02554000123202030",
                "registration:222222222"
            ]
        );
    }

    #[test]
    fn a_registration_gets_the_presentations_of_exactly_its_nine_digits() {
        let pmc = vec![
            pmc_row("1234567890001", "10 MG COM CT BL X 10"),
            pmc_row("1234567890002", "20 MG COM CT BL X 10"),
            pmc_row("1234567800015", "other"),
            pmc_row("0123456780001", "zero on the left"),
            pmc_row("1500000000001", "starts with 15"),
            pmc_row("1234500000001", "starts with 12345"),
        ];
        let full = registered("123456789", "1");
        let eight = registered("12345678", "2");
        let short = registered("15", "3");
        let five = registered("12345", "4");
        let left_zero = registered("012345678", "5");
        let result = medicines(&[&full, &eight, &short, &five, &left_zero], pmc, &[]);
        let descriptions = |id: &str| -> Vec<String> {
            item(&result, id)["presentations"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["description"].as_str().unwrap().to_string())
                .collect()
        };
        // Both presentations, in the order of the list.
        assert_eq!(
            descriptions("registration:123456789"),
            ["10 MG COM CT BL X 10", "20 MG COM CT BL X 10"]
        );
        // The 9 digits are compared whole: a short number is not completed with
        // zeros (not on the left, not on the right) and is not a prefix.
        for id in [
            "registration:12345678",
            "registration:15",
            "registration:12345",
        ] {
            assert!(descriptions(id).is_empty(), "{id}");
            // And it is published as it came.
            assert_eq!(
                item(&result, id)["regulatory_identifier"],
                id.trim_start_matches("registration:")
            );
        }
        assert_eq!(descriptions("registration:012345678"), ["zero on the left"]);
    }

    #[test]
    fn a_presentation_has_the_codes_the_expanded_text_and_the_whole_pmc_object() {
        let mut row = pmc_row("1234567890001", "10 MG COM CT BL X 10");
        row.additional_eans = vec!["789".to_string()];
        row.hospital_restricted = Some(true);
        row.icms_exempt = None;
        row.pmc[0].1 = Some(1050);
        row.pmc[8].1 = Some(1225);
        let product = registered("123456789", "1");
        let result = medicines(&[&product], vec![row], &[]);
        let presentation = &item(&result, "registration:123456789")["presentations"][0];
        assert_eq!(presentation["registration_number"], "1234567890001");
        assert_eq!(presentation["ggrem"], "g1234567890001");
        assert_eq!(presentation["ean"], "e1234567890001");
        assert_eq!(presentation["additional_eans"], json!(["789"]));
        assert_eq!(presentation["description"], "10 MG COM CT BL X 10");
        assert_ne!(
            presentation["expanded_description"],
            presentation["description"]
        );
        assert_eq!(presentation["concentration"], "10 MG");
        assert_eq!(presentation["active_ingredient"], "substância");
        assert_eq!(presentation["hospital_restricted"], true);
        assert_eq!(presentation["icms_exempt"], Value::Null);
        assert!(presentation.get("maximum_price").is_none());
        let pmc = presentation["pmc"].as_object().unwrap();
        assert_eq!(pmc.len(), 26);
        assert_eq!(pmc["without_taxes"], 1050);
        assert_eq!(pmc["icms_18"], 1225);
        assert_eq!(pmc["icms_12"], Value::Null);
        for (key, _) in PMC_COLUMNS {
            assert!(pmc.contains_key(key), "{key}");
        }
    }

    #[test]
    fn the_therapeutic_classes_are_all_those_of_the_consultation_codes() {
        let multi = [
            ("NU_REGISTRO_PRODUTO", "111111111"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("CO_CATEGORIA_PRODUTO", "0109045, 0109037"),
        ];
        let another_line = [
            ("NU_REGISTRO_PRODUTO", "111111111"),
            ("VALIDADE_SITUACAO", "Inativo"),
            ("CO_CATEGORIA_PRODUTO", "0109045"),
        ];
        // A code the reference does not have is kept as it came, never guessed.
        let unknown = [
            ("NU_REGISTRO_PRODUTO", "222222222"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("CO_CATEGORIA_PRODUTO", "L01AA, 0109045"),
        ];
        let empty = [
            ("CO_SEQ_NOTIFICACAO", "3"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("CO_CATEGORIA_PRODUTO", ""),
        ];
        let result = medicines(&[&multi, &another_line, &unknown, &empty], vec![], &[]);
        assert_eq!(
            item(&result, "registration:111111111")["therapeutic_classes"],
            json!(["ANTIDIABETICOS", "ANTILIPEMICOS"])
        );
        assert_eq!(
            item(&result, "registration:222222222")["therapeutic_classes"],
            json!(["ANTILIPEMICOS", "L01AA"])
        );
        assert_eq!(
            item(&result, "notification:3")["therapeutic_classes"],
            json!([])
        );
    }

    #[test]
    fn the_product_fields_come_from_the_consultation() {
        let product = [
            ("NU_REGISTRO_PRODUTO", "111111111"),
            ("NU_PROCESSO", "25351"),
            ("TIPO_AUTORIZACAO", "REGISTRADO"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("NO_PRODUTO", "MOUNJARO"),
            ("NO_RAZAO_SOCIAL_EMPRESA", "ELI LILLY DO BRASIL LTDA"),
            ("NU_CNPJ_EMPRESA", "43940618000144"),
            ("DS_TIPO_CATEGORIA_REGULATORIA", "Novo"),
            ("CO_TIPO_PRODUTO", "1"),
            ("SUBSTANCIAS_MEDICAMENTOS", "tirzepatida"),
        ];
        let odd = [
            ("NU_REGISTRO_PRODUTO", "222222222"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("NU_CNPJ_EMPRESA", "123"),
            ("CO_TIPO_PRODUTO", "7"),
        ];
        let blank = [
            ("NU_REGISTRO_PRODUTO", "333333333"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("NU_CNPJ_EMPRESA", "43.940.618/0001-44"),
            ("CO_TIPO_PRODUTO", ""),
        ];
        let result = medicines(&[&product, &odd, &blank], vec![], &[]);
        let mounjaro = item(&result, "registration:111111111");
        assert_eq!(mounjaro["name"], "MOUNJARO");
        assert_eq!(mounjaro["manufacturer"], "ELI LILLY DO BRASIL LTDA");
        assert_eq!(mounjaro["manufacturer_cnpj"], "43940618000144");
        assert_eq!(mounjaro["regulatory_category"], "Novo");
        assert_eq!(mounjaro["product_type"], "MEDICAMENTO");
        assert_eq!(mounjaro["active_ingredients"], "tirzepatida");
        assert_eq!(mounjaro["regulatory_status"], "Ativo");
        let odd = item(&result, "registration:222222222");
        assert_eq!(odd["manufacturer_cnpj"], "");
        assert_eq!(odd["product_type"], "7");
        assert_eq!(odd["process_number"], Value::Null);
        let blank = item(&result, "registration:333333333");
        assert_eq!(blank["product_type"], "");
        assert_eq!(blank["manufacturer_cnpj"], "43940618000144");
    }

    #[test]
    fn an_inactive_product_is_not_joined_to_anything() {
        let off = [
            ("NU_REGISTRO_PRODUTO", "123456789"),
            ("VALIDADE_SITUACAO", "Inativo"),
        ];
        let result = medicines(&[&off], vec![pmc_row("1234567890001", "10 MG COM")], &[]);
        assert!(result.items.is_empty());
        assert_eq!(result.inactive, ["registration:123456789"]);
    }

    #[test]
    fn medicines_classify_only_p_restrictions_and_use_all_product_substances() {
        let line = |reg: &'static str,
                    name: &'static str,
                    restriction: &'static str,
                    substance: &'static str|
         -> Vec<(&'static str, &'static str)> {
            vec![
                ("NU_PROCESSO", reg),
                ("NU_REGISTRO_PRODUTO", reg),
                ("VALIDADE_SITUACAO", "Ativo"),
                ("NO_PRODUTO", name),
                ("CO_RESTRICAO", restriction),
                ("SUBSTANCIAS_MEDICAMENTOS", substance),
            ]
        };
        let rows = [
            line("111111111", "Example", "536", "paracetamol"),
            line("111111111", "Example", "536", "cloridrato de tramadol"),
            line("222222222", "Fallback", "536", ""),
            line("333333333", "No P", "530", "tramadol"),
            line("444444444", "Prescription", "538", ""),
        ];
        let refs = rows.iter().map(Vec::as_slice).collect::<Vec<_>>();
        let lists = vec![
            json!({"code":"A2","prescription_notice":"Notificacao de Receita A", "entries":[{"name":"tramadol"}], "addenda":[{"text":"os sais das substancias enumeradas acima"}]}),
            json!({"code":"B1","prescription_notice":"Notificacao de Receita B", "entries":[{"name":"diazepam"}], "addenda":[]}),
        ];
        let result = medicines(&refs, vec![], &lists);
        let by = |id: &str| item(&result, &format!("registration:{id}"));
        assert_eq!(by("111111111")["portaria_344_lists"], json!(["A2"]));
        assert_eq!(by("111111111")["active_ingredients"], "paracetamol");
        // Without the open data (no longer read) there is no other source of the substance.
        assert_eq!(by("222222222")["active_ingredients"], "");
        assert_eq!(by("222222222")["portaria_344_lists"], json!([]));
        assert_eq!(by("333333333")["portaria_344_lists"], json!([]));
        assert_eq!(by("444444444")["portaria_344_lists"], json!(["B1"]));
        assert_eq!(by("444444444")["sncr_prescription_types"], json!(["NRB"]));
        assert_eq!(by("222222222")["sncr_prescription_types"], json!([]));
    }

    #[test]
    fn the_item_publishes_the_verdict_of_the_in_360_and_ret_follows_it() {
        let line = |reg: &'static str,
                    restrictions: &'static str,
                    substance: &'static str|
         -> Vec<(&'static str, &'static str)> {
            vec![
                ("NU_PROCESSO", reg),
                ("NU_REGISTRO_PRODUTO", reg),
                ("VALIDADE_SITUACAO", "Ativo"),
                ("NO_PRODUTO", "Example"),
                ("CO_RESTRICAO", restrictions),
                ("SUBSTANCIAS_MEDICAMENTOS", substance),
            ]
        };
        // 536 sold under prescription, 535 sold without, 542 commercial, 543 hospital.
        let rows = [
            line(
                "100000001",
                "536, 542",
                "amoxicilina, amoxicilina tri-hidratada",
            ),
            line(
                "100000002",
                "535, 542",
                "sulfato de neomicina, bacitracina zíncica",
            ),
            line("100000003", "536, 543", "meropenem"),
            line("100000004", "536, 542", "paracetamol"),
            line("100000005", "542", "semaglutida"),
            line("100000006", "536, 543", "semaglutida"),
        ];
        let refs = rows.iter().map(Vec::as_slice).collect::<Vec<_>>();
        let mut hospital = pmc_row("1000000030001", "1 G INJ");
        hospital.hospital_restricted = Some(true);
        let mut hospital_glp1 = pmc_row("1000000060001", "1 MG INJ");
        hospital_glp1.hospital_restricted = Some(true);
        let result = medicines(&refs, vec![hospital, hospital_glp1], &[]);
        let by = |id: &str| item(&result, &format!("registration:{id}"));

        assert_eq!(by("100000001")["sncr_prescription_types"], json!(["RET"]));
        assert_eq!(
            by("100000001")["retention_list"],
            json!({
                "norm": "in_360_2025",
                "applies": true,
                "exclusions": [],
                "items": [{"article": 1, "item": 7, "name": "amoxicilina"}],
            })
        );
        // Sold without prescription: the listed antimicrobials are not RET.
        assert_eq!(by("100000002")["sncr_prescription_types"], json!([]));
        assert_eq!(by("100000002")["retention_list"]["applies"], false);
        assert_eq!(
            by("100000002")["retention_list"]["exclusions"],
            json!(["prescription_exempt"])
        );
        // Exclusive hospital use (the only presentation is of hospital use).
        assert_eq!(by("100000003")["sncr_prescription_types"], json!([]));
        assert_eq!(
            by("100000003")["retention_list"]["exclusions"],
            json!(["hospital_only"])
        );
        // No listed substance: null, as before.
        assert_eq!(by("100000004")["retention_list"], Value::Null);
        assert_eq!(by("100000004")["sncr_prescription_types"], json!([]));
        // No restriction of sale at all: RET by the substance.
        assert_eq!(by("100000005")["sncr_prescription_types"], json!(["RET"]));
        // The hospital exclusion does not reach the GLP-1 article.
        assert_eq!(by("100000006")["sncr_prescription_types"], json!(["RET"]));
        assert_eq!(
            by("100000006")["retention_list"]["exclusions"],
            json!(["hospital_only"])
        );
        assert_eq!(by("100000006")["retention_list"]["applies"], true);
    }

    #[test]
    fn the_sets_of_an_active_product_come_only_from_its_active_lines() {
        let active = [
            ("NU_REGISTRO_PRODUTO", "111111111"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("CO_FORMA_FISICA", "1"),
            ("CO_TARJA", "1"),
            ("CO_RESTRICAO", "27823"),
            ("SINONIMOS", "aaa"),
            ("CO_CATEGORIA_PRODUTO", "0109045"),
            ("SUBSTANCIAS_MEDICAMENTOS", "dipirona"),
        ];
        // The line of a situation that ended: its forms, tarja, restrictions,
        // synonyms, classes and substances are not the product's.
        let ended = [
            ("NU_REGISTRO_PRODUTO", "111111111"),
            ("VALIDADE_SITUACAO", "Inativo"),
            ("CO_FORMA_FISICA", "376"),
            ("CO_TARJA", "2"),
            ("CO_RESTRICAO", "27414"),
            ("SINONIMOS", "bbb"),
            ("CO_CATEGORIA_PRODUTO", "0109037, L01AA"),
            ("SUBSTANCIAS_MEDICAMENTOS", "tramadol"),
        ];
        // A second active line adds to the first.
        let second = [
            ("NU_REGISTRO_PRODUTO", "111111111"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("CO_FORMA_FISICA", "1, 376"),
            ("SINONIMOS", "ccc"),
        ];
        let lists = vec![
            json!({"code":"A2","prescription_notice":"Notificacao de Receita A", "entries":[{"name":"tramadol"}], "addenda":[]}),
        ];
        let result = medicines(&[&active, &ended, &second], vec![], &lists);
        let product = item(&result, "registration:111111111");
        assert_eq!(
            product["physical_forms"],
            json!(["ADESIVO TRANSDERMICO", "SOLUÇAO DERMATOLOGICA"])
        );
        assert_eq!(product["tarja"], json!(["Sem Tarja"]));
        assert_eq!(
            product["regulatory_restrictions"],
            json!(["Embalagem múltipla"])
        );
        assert_eq!(product["regulatory_restriction_types"], json!(["D"]));
        assert_eq!(product["synonyms"], json!(["aaa", "ccc"]));
        assert_eq!(product["therapeutic_classes"], json!(["ANTILIPEMICOS"]));
        // The substances that classify the product are the active lines' too:
        // the tramadol of the ended line does not put it in a list of the Portaria.
        assert_eq!(product["portaria_344_lists"], json!([]));
        assert_eq!(product["sncr_prescription_types"], json!([]));
        // The fields that were always the first active line's do not change.
        assert_eq!(product["active_ingredients"], "dipirona");
    }

    #[test]
    fn a_class_code_the_reference_does_not_have_is_counted_by_product() {
        let known = [
            ("NU_REGISTRO_PRODUTO", "111111111"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("CO_CATEGORIA_PRODUTO", "0109045"),
        ];
        let unknown_a = [
            ("NU_REGISTRO_PRODUTO", "222222222"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("CO_CATEGORIA_PRODUTO", "L01AA, 0109045, L01AA"),
        ];
        let unknown_b = [
            ("CO_SEQ_NOTIFICACAO", "3"),
            ("VALIDADE_SITUACAO", "Ativo"),
            ("CO_CATEGORIA_PRODUTO", "L01AA, A02"),
        ];
        // An unknown code only of an ended line is not the product's.
        let ended = [
            ("NU_REGISTRO_PRODUTO", "111111111"),
            ("VALIDADE_SITUACAO", "Inativo"),
            ("CO_CATEGORIA_PRODUTO", "ZZZ"),
        ];
        let result = medicines(&[&known, &unknown_a, &unknown_b, &ended], vec![], &[]);
        // The products that have each code, not the lines or the repetitions.
        assert_eq!(
            result.unknown_classes,
            BTreeMap::from([("A02".to_string(), 1), ("L01AA".to_string(), 2)])
        );
        assert!(medicines(&[&known], vec![], &[]).unknown_classes.is_empty());
    }

    #[test]
    fn an_identifier_with_more_than_one_product_sequence_is_reported() {
        let line =
            |id: &'static str, sequence: &'static str| -> Vec<(&'static str, &'static str)> {
                vec![
                    ("NU_REGISTRO_PRODUTO", id),
                    ("CO_SEQ_PRODUTO", sequence),
                    ("VALIDADE_SITUACAO", "Ativo"),
                ]
            };
        let rows = [
            line("111111111", "1"),
            line("111111111", "2"),
            line("222222222", "3"),
            line("222222222", "3"),
            // An empty sequence is no sequence.
            line("333333333", ""),
            line("333333333", "4"),
            // An inactive product is checked too: the identifier is the unit.
            vec![
                ("NU_REGISTRO_PRODUTO", "444444444"),
                ("CO_SEQ_PRODUTO", "5"),
                ("VALIDADE_SITUACAO", "Inativo"),
            ],
            vec![
                ("NU_REGISTRO_PRODUTO", "444444444"),
                ("CO_SEQ_PRODUTO", "6"),
                ("VALIDADE_SITUACAO", "Inativo"),
            ],
        ];
        let refs = rows.iter().map(Vec::as_slice).collect::<Vec<_>>();
        let result = medicines(&refs, vec![], &[]);
        assert_eq!(
            result.several_sequences,
            ["registration:111111111", "registration:444444444"]
        );
        // Nothing is dropped or merged because of it.
        assert_eq!(
            ids(&result),
            [
                "registration:111111111",
                "registration:222222222",
                "registration:333333333"
            ]
        );
        assert!(
            medicines(&[refs[2]], vec![], &[])
                .several_sequences
                .is_empty()
        );
    }
}
