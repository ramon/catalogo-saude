use crate::portaria::PortariaClassifier;
use crate::prescription::classify_prescriptions;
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
fn medicine_source_identifier(row: &CsvRow) -> String {
    let process = get(row, "NU_PROCESSO");
    if !process.is_empty() {
        return format!("process:{}", normalized_id(&process));
    }
    let registration = get(row, "NU_REGISTRO_PRODUTO");
    if !registration.is_empty() {
        return format!("registration:{}", normalized_id(&registration));
    }
    let sequence = get(row, "CO_SEQ_PRODUTO");
    let normalize_text = |field: &str| {
        get(row, field)
            .to_uppercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    format!(
        "sequence:{sequence}:{}:{}:{}",
        normalize_text("NO_PRODUTO"),
        normalize_text("NO_RAZAO_SOCIAL_EMPRESA"),
        normalize_text("DS_TIPO_CATEGORIA_REGULATORIA")
    )
}
fn normalized_id(s: &str) -> String {
    let n = s.trim_start_matches('0');
    if n.is_empty() { "0".into() } else { n.into() }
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
fn decimal_price(value: &str) -> Value {
    value
        .replace(".", "")
        .replace(",", ".")
        .parse::<f64>()
        .map(|n| json!(n))
        .unwrap_or(Value::Null)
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

fn manufacturer_parts(value: &str) -> (String, String) {
    let Some((candidate, name)) = value.split_once(" - ") else {
        return (String::new(), value.trim().to_string());
    };
    let digits = candidate
        .chars()
        .filter(char::is_ascii_digit)
        .collect::<String>();
    if digits.len() == 14 {
        (digits, name.trim().to_string())
    } else {
        (String::new(), value.trim().to_string())
    }
}
pub fn normalize_medicines(
    open: &[u8],
    consult: &[u8],
    prices: &[u8],
    root: &Path,
    portaria_lists: &[Value],
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    normalize_medicines_with(open, consult, prices, root, portaria_lists, &csv_limits)
}

/// `normalize_medicines` with the CSV limits of each source given by
/// `limits_of`, for the tests (which have headers of their own).
fn normalize_medicines_with(
    open: &[u8],
    consult: &[u8],
    prices: &[u8],
    root: &Path,
    portaria_lists: &[Value],
    limits_of: &dyn Fn(&str) -> CsvLimits,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let rows_of =
        |bytes: &[u8], source: &str| csv_rows_with(bytes, b';', source, &limits_of(source));
    let open_rows = rows_of(open, "medicines_open")?;
    let consult_rows = rows_of(consult, "medicines_consultation")?;
    let price_rows = rows_of(prices, "medicines_prices")?;
    eprintln!(
        "Medicamentos: {} registros abertos, {} de consulta, {} preços",
        open_rows.len(),
        consult_rows.len(),
        price_rows.len()
    );
    let mut open_by_id: HashMap<String, Vec<Rc<CsvRow>>> = HashMap::new();
    for r in open_rows {
        let r = Rc::new(r);
        for k in ["NUMERO_PROCESSO", "NUMERO_REGISTRO_PRODUTO"] {
            let id = get(&r, k);
            if !id.is_empty() {
                open_by_id
                    .entry(normalized_id(&id))
                    .or_default()
                    .push(Rc::clone(&r));
            }
        }
    }
    let mappings = load_anvisa_mappings(root)?;
    let portaria_classifier = PortariaClassifier::new(portaria_lists);
    let description_expander = PresentationDescriptionExpander::load(root)?;
    let mut by_product: BTreeMap<String, Vec<CsvRow>> = BTreeMap::new();
    for r in consult_rows {
        let id = medicine_source_identifier(&r);
        by_product.entry(id).or_default().push(r);
    }
    eprintln!("Medicamentos: {} produtos agrupados", by_product.len());
    let registration_prefixes = by_product
        .values()
        .flatten()
        .map(|row| get(row, "NU_REGISTRO_PRODUTO"))
        .filter(|prefix| !prefix.is_empty())
        .collect::<BTreeSet<_>>();
    let prefix_lengths = registration_prefixes
        .iter()
        .map(String::len)
        .collect::<BTreeSet<_>>();
    let mut prices_by_prefix: HashMap<String, Vec<usize>> = HashMap::new();
    for (price_index, price) in price_rows.iter().enumerate() {
        let registration = get(price, "NU_REGISTRO");
        for prefix_length in &prefix_lengths {
            if let Some(prefix) = registration.get(..*prefix_length) {
                if registration_prefixes.contains(prefix) {
                    prices_by_prefix
                        .entry(prefix.to_string())
                        .or_default()
                        .push(price_index);
                }
            }
        }
    }
    eprintln!(
        "Medicamentos: índice de preços criado ({} prefixos) a partir de {} linhas",
        prices_by_prefix.len(),
        price_rows.len()
    );
    let mut out = Vec::new();
    let product_count = by_product.len();
    for (product_index, (source_id, rows)) in by_product.into_iter().enumerate() {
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
        let first = &rows[0];
        let process = get(first, "NU_PROCESSO");
        let reg = get(first, "NU_REGISTRO_PRODUTO");
        let matching = [process.as_str(), reg.as_str()]
            .iter()
            .filter(|id| !id.is_empty())
            .find_map(|id| open_by_id.get(&normalized_id(id)).and_then(|v| v.first()))
            .map(Rc::as_ref);
        let mut therapeutic_classes = BTreeSet::new();
        for row in &rows {
            let matched_rows = [get(row, "NU_PROCESSO"), get(row, "NU_REGISTRO_PRODUTO")]
                .iter()
                .filter(|id| !id.is_empty())
                .find_map(|id| open_by_id.get(&normalized_id(id)));
            for matched in matched_rows.into_iter().flatten() {
                let class = get(matched, "CLASSE_TERAPEUTICA");
                if !class.is_empty() && class != "-" {
                    therapeutic_classes.insert(class);
                }
            }
        }
        let name = matching
            .map(|r| get(r, "NOME_PRODUTO"))
            .filter(|s| !s.is_empty())
            .unwrap_or(get(first, "NO_PRODUTO"));
        let mut forms = BTreeSet::new();
        let mut restrictions = BTreeSet::new();
        let mut restriction_types = BTreeSet::new();
        let mut prescription_restrictions = BTreeSet::new();
        let mut tarjas = BTreeSet::new();
        let mut ingredients = BTreeSet::new();
        let mut synonyms = BTreeSet::new();
        for r in &rows {
            for (field, target) in [
                ("CO_FORMA_FISICA", &mut forms),
                ("CO_RESTRICAO", &mut restrictions),
                ("CO_TARJA", &mut tarjas),
                ("SINONIMOS", &mut synonyms),
                ("SUBSTANCIAS_MEDICAMENTOS", &mut ingredients),
            ] {
                for code in split_multivalued(field, &get(r, field))
                    .into_iter()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != "-")
                {
                    let val = if let Some(map) = mappings.get(field) {
                        map.get(code).cloned().unwrap_or_else(|| code.to_string())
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
        let mut presentations = Vec::new();
        let reg_prefixes = rows
            .iter()
            .map(|r| get(r, "NU_REGISTRO_PRODUTO"))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        let matching_price_indices = reg_prefixes
            .iter()
            .filter_map(|prefix| prices_by_prefix.get(prefix))
            .flatten()
            .copied()
            .collect::<BTreeSet<_>>();
        for price_index in matching_price_indices {
            let p = &price_rows[price_index];
            let p_reg = get(p, "NU_REGISTRO");
            let description = get(p, "DS_APRESENTACAO");
            let (concentration, physical_form) = description_expander.extract(&description);
            presentations.push(json!({"concentration":concentration,"physical_form":physical_form,"ggrem":null_if_empty(get(p,"CO_GGREM")),"ean":null_if_empty(get(p,"CO_EAN")),"registration_number":p_reg,"description":description,"expanded_description":description_expander.expand(&description),"active_ingredient":get(p,"DS_SUBSTANCIA"),"hospital_restricted":get(p,"ST_REST_HOSP"),"maximum_price":decimal_price(&get(p,"NU_PF18_INTEIRO"))}));
        }
        if ingredients.is_empty() {
            ingredients.extend(
                get(matching.unwrap_or(first), "PRINCIPIO_ATIVO")
                    .split([';', '|', '+'])
                    .map(str::trim)
                    .filter(|value| !value.is_empty() && *value != "-")
                    .map(str::to_string),
            );
        }
        let portaria_344_lists =
            portaria_classifier.classify(&prescription_restrictions, &ingredients);
        let sncr_prescription_types = classify_prescriptions(
            &prescription_restrictions,
            &portaria_344_lists,
            &ingredients,
            &forms,
            &presentations,
        );
        let raw_manufacturer = first_nonempty(&[
            get(matching.unwrap_or(first), "EMPRESA_DETENTORA_REGISTRO"),
            get(first, "NO_RAZAO_SOCIAL_EMPRESA"),
        ]);
        let (manufacturer_cnpj, manufacturer) = manufacturer_parts(&raw_manufacturer);
        out.push(json!({"source_identifier":source_id,"regulatory_identifier":first_nonempty(&[get(matching.unwrap_or(first),"NUMERO_PROCESSO"),get(matching.unwrap_or(first),"NUMERO_REGISTRO_PRODUTO"),process,reg]),"name":name,"manufacturer":manufacturer,"manufacturer_cnpj":manufacturer_cnpj,"regulatory_status":first_nonempty(&[get(matching.unwrap_or(first),"SITUACAO_REGISTRO"),get(first,"VALIDADE_SITUACAO")]),"therapeutic_classes":therapeutic_classes,"regulatory_category":first_nonempty(&[get(matching.unwrap_or(first),"CATEGORIA_REGULATORIA"),get(first,"DS_TIPO_CATEGORIA_REGULATORIA")]),"reference":get(first,"DS_REFERENCIA"),"synonyms":synonyms,"indications":get(first,"INDICACOES"),"physical_forms":forms,"regulatory_restrictions":restrictions,"regulatory_restriction_types":restriction_types,"portaria_344_lists":portaria_344_lists,"sncr_prescription_types":sncr_prescription_types,"tarja":tarjas,"fractional_dispensing":get(first,"ST_DISPENSA_FRACIONADA").split([',',';','+']).map(str::trim).filter(|x|!x.is_empty()).collect::<Vec<_>>(),"active_ingredients":first_nonempty(&[get(first,"SUBSTANCIAS_MEDICAMENTOS"),get(matching.unwrap_or(first),"PRINCIPIO_ATIVO")]),"product_type":get(matching.unwrap_or(first),"TIPO_PRODUTO"),"presentations":presentations}));
    }
    eprintln!(
        "Medicamentos: normalização concluída ({} produtos)",
        out.len()
    );
    Ok(out)
}
fn load_anvisa_mappings(
    root: &Path,
) -> Result<HashMap<String, HashMap<String, String>>, Box<dyn std::error::Error>> {
    let mut all = HashMap::new();
    for (field, file) in [
        ("CO_FORMA_FISICA", "formas_fisicas.json"),
        ("CO_RESTRICAO", "restricao.json"),
        ("CO_TARJA", "tarja.json"),
    ] {
        let path = root.join("references/anvisa").join(file);
        let data: Vec<Value> = serde_json::from_slice(&fs::read(path)?)?;
        let map = data
            .iter()
            .filter_map(|v| {
                Some((
                    v.get("id")?.as_i64()?.to_string(),
                    v.get("descricao")?.as_str()?.trim().to_string(),
                ))
            })
            .collect();
        all.insert(field.into(), map);
        if file == "restricao.json" {
            let types = data
                .iter()
                .filter_map(|v| {
                    Some((
                        v.get("id")?.as_i64()?.to_string(),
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
        // Each medicine file is checked against its own hash and named in its
        // own error: here only `target` has a hash (of `A;B;C`), the others
        // are read as they come.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let toy = b"A;B;D\n1;2;3\n";
        let ok = b"A;B;C\n1;2;3\n";
        for target in [
            "medicines_open",
            "medicines_consultation",
            "medicines_prices",
        ] {
            let limits_of = |source: &str| CsvLimits {
                header_sha256: (source == target).then_some(ABC_SHA256),
                ..csv_limits(source)
            };
            let given = |source: &str| if source == target { &toy[..] } else { &ok[..] };
            let error = normalize_medicines_with(
                given("medicines_open"),
                given("medicines_consultation"),
                given("medicines_prices"),
                root,
                &[],
                &limits_of,
            )
            .unwrap_err()
            .to_string();
            assert!(
                error.contains(&format!("Fonte {target}: cabeçalho do CSV diferente")),
                "{target}: {error}"
            );
        }
        // And through the public function the first one to be read is refused.
        let error = normalize_medicines(toy, ok, ok, root, &[])
            .unwrap_err()
            .to_string();
        assert!(error.contains("Fonte medicines_open: cabeçalho"), "{error}");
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
        let error = error_of(csv.as_bytes(), "medicines_open", &limits);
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
        for source in [
            "cannabis",
            "medicines_prices",
            "medicines_open",
            "medicines_consultation",
        ] {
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
        assert_eq!(compared, 4);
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
            b"A;B\n1;2\n",
            wide.as_bytes(),
            b"A;B\n1;2\n",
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

    #[test]
    fn medicines_classify_only_p_restrictions_and_use_all_product_substances() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let open = b"NUMERO_PROCESSO;PRINCIPIO_ATIVO;CLASSE_TERAPEUTICA\n2;tramadol;ANALGESICOS\n2;tramadol;OUTROS, ASSOCIACOES\n2;tramadol;ANALGESICOS\n";
        let consult = b"NU_PROCESSO;NO_PRODUTO;CO_RESTRICAO;SUBSTANCIAS_MEDICAMENTOS\n1;Example;536;paracetamol\n1;Example;536;cloridrato de tramadol\n2;Fallback;536;\n3;No P;530;tramadol\n4;Prescription;538;\n";
        let prices = b"NU_REGISTRO;DS_SUBSTANCIA\n";
        let lists = vec![
            json!({"code":"A2","prescription_notice":"Notificacao de Receita A", "entries":[{"name":"tramadol"}], "addenda":[{"text":"os sais das substancias enumeradas acima"}]}),
            json!({"code":"B1","prescription_notice":"Notificacao de Receita B", "entries":[{"name":"diazepam"}], "addenda":[]}),
        ];
        let unchecked = |source: &str| CsvLimits {
            header_sha256: None,
            ..csv_limits(source)
        };
        let rows =
            normalize_medicines_with(open, consult, prices, root, &lists, &unchecked).unwrap();
        assert_eq!(rows[0]["portaria_344_lists"], json!(["A2"]));
        assert_eq!(rows[0]["active_ingredients"], "paracetamol");
        assert_eq!(rows[1]["portaria_344_lists"], json!(["A2"]));
        assert_eq!(
            rows[1]["therapeutic_classes"],
            json!(["ANALGESICOS", "OUTROS, ASSOCIACOES"])
        );
        assert_eq!(rows[0]["therapeutic_classes"], json!([]));
        assert_eq!(rows[2]["portaria_344_lists"], json!([]));
        assert_eq!(rows[3]["portaria_344_lists"], json!(["B1"]));
        assert_eq!(rows[3]["sncr_prescription_types"], json!(["NRB"]));
        assert_eq!(rows[2]["sncr_prescription_types"], json!([]));
    }
}
