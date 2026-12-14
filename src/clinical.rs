//! Clinical medicines: groups of registrations by DCB substance and dosage form.

use crate::{
    log_text::log_list,
    package::{PackageRules, Reading, Unread, read},
    portaria::{PortariaClassifier, normalize_text},
    prescription::{
        DoseEvidence, NO_SUBSTANCE_BASIS, Status, Suggestion, Types, check_against_portaria,
        portaria_rule, resolve_by_registrations, restriction_text_types, retention_rule,
        types_json,
    },
    retention::{self, RetentionList, Signals},
    substance_match::{MatchLayer, MatchRules, SubstanceIndex},
};
use regex::Regex;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    error::Error,
    fs,
    path::Path,
    sync::OnceLock,
};

const RULES_FILE: &str = "references/clinical_medicines.json";

/// Token tables of the dosage form key.
#[derive(Debug, Default)]
pub(crate) struct FormRules {
    replacements: BTreeMap<String, String>,
    ignored: Vec<String>,
    /// The replacements marked as abbreviations: `P` for `PARA`.
    abbreviations: BTreeMap<String, String>,
}

impl FormRules {
    /// The canonical form is only a grouping key: the source text is kept apart.
    pub(crate) fn canonical(&self, form: &str) -> String {
        normalize_text(form)
            .split_whitespace()
            .map(|token| {
                self.replacements
                    .get(token)
                    .map(String::as_str)
                    .unwrap_or(token)
            })
            .filter(|token| !self.ignored.iter().any(|ignored| ignored == token))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Comparison key of a form text for the variants of its label: the normalized
    /// tokens with only the abbreviations spelled out (`p/` as `PARA`). The words
    /// the canonical form replaces or ignores are kept, so `Simples` or a gender
    /// agreement does not make two texts the same variant.
    fn spelled_out_key(&self, text: &str) -> String {
        normalize_text(text)
            .split_whitespace()
            .map(|token| {
                self.abbreviations
                    .get(token)
                    .map(String::as_str)
                    .unwrap_or(token)
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Whether the text has an abbreviation (`p/`) that a spelled-out text would not.
    fn is_abbreviated(&self, text: &str) -> bool {
        normalize_text(text)
            .split_whitespace()
            .any(|token| self.abbreviations.contains_key(token))
    }
}

/// Reviewable tables read from `references/clinical_medicines.json`.
#[derive(Debug)]
pub(crate) struct ClinicalRules {
    forms: FormRules,
    matching: MatchRules,
    packages: PackageRules,
}

impl ClinicalRules {
    pub(crate) fn forms(&self) -> &FormRules {
        &self.forms
    }

    pub(crate) fn matching(&self) -> &MatchRules {
        &self.matching
    }

    pub(crate) fn packages(&self) -> &PackageRules {
        &self.packages
    }
}

fn entries<'a>(
    root: &'a Value,
    table: &str,
    path: &Path,
) -> Result<&'a Vec<Value>, Box<dyn Error>> {
    let entries = root[table]
        .as_array()
        .ok_or_else(|| format!("{}: tabela `{table}` ausente", path.display()))?;
    for (index, entry) in entries.iter().enumerate() {
        if entry["reason"]
            .as_str()
            .is_none_or(|reason| reason.trim().is_empty())
        {
            return Err(format!(
                "{}: entrada {} de `{table}` sem justificativa (`reason`)",
                path.display(),
                index + 1
            )
            .into());
        }
    }
    Ok(entries)
}

fn text_field(
    entry: &Value,
    field: &str,
    table: &str,
    path: &Path,
) -> Result<String, Box<dyn Error>> {
    let value = entry[field].as_str().unwrap_or_default().trim();
    if value.is_empty() || normalize_text(value) != value {
        return Err(format!(
            "{}: `{field}` de `{table}` deve ser texto normalizado (maiúsculas, sem acentos): {entry}",
            path.display()
        )
        .into());
    }
    Ok(value.to_string())
}

/// Reads and validates the rules. The file is not part of the references
/// required by every catalog: when it is missing or invalid, only
/// `clinical_medicines` fails.
pub(crate) fn load_rules(root: &Path) -> Result<ClinicalRules, Box<dyn Error>> {
    let path = root.join(RULES_FILE);
    let bytes = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let json: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("{}: JSON inválido: {error}", path.display()))?;
    if json["schema_version"] != 2 {
        return Err(format!(
            "{}: schema_version {} não suportado (esperado 2)",
            path.display(),
            json["schema_version"]
        )
        .into());
    }
    let pairs =
        |table: &str, from: &str, to: &str| -> Result<Vec<(String, String)>, Box<dyn Error>> {
            entries(&json, table, &path)?
                .iter()
                .map(|entry| {
                    Ok((
                        text_field(entry, from, table, &path)?,
                        text_field(entry, to, table, &path)?,
                    ))
                })
                .collect()
        };
    let singles = |table: &str, field: &str| -> Result<Vec<String>, Box<dyn Error>> {
        entries(&json, table, &path)?
            .iter()
            .map(|entry| text_field(entry, field, table, &path))
            .collect()
    };
    let forms = FormRules {
        replacements: pairs("form_token_replacements", "from", "to")?
            .into_iter()
            .collect(),
        ignored: singles("form_tokens_ignored", "token")?,
        abbreviations: entries(&json, "form_token_replacements", &path)?
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match entry.get("abbreviation") {
                None | Some(Value::Bool(false)) => None,
                Some(Value::Bool(true)) => Some(Ok((
                    text_field(entry, "from", "form_token_replacements", &path),
                    text_field(entry, "to", "form_token_replacements", &path),
                ))),
                // `"true"` or `1` must not read as "not an abbreviation" without a word.
                Some(other) => Some(Err(format!(
                    "{}: entrada {} de `form_token_replacements`: `abbreviation` precisa ser true ou false (veio {})",
                    path.display(),
                    index + 1,
                    crate::log_text::log_text(&other.to_string())
                ))),
            })
            .map(|entry| {
                let (from, to) = entry?;
                Ok((from?, to?))
            })
            .collect::<Result<_, Box<dyn Error>>>()?,
    };
    let matching = MatchRules::new(
        singles("hydrate_prefixes", "prefix")?,
        pairs("spelling_replacements", "from", "to")?,
        pairs("salt_name_forms", "noun", "adjective")?,
        singles("ignored_qualifiers", "token")?,
    );
    // The unit is published as written (`mL`), so it is checked against the closed
    // set of the reader and not for normalization.
    let units = entries(&json, "package_units", &path)?
        .iter()
        .map(|entry| {
            Ok((
                text_field(entry, "code", "package_units", &path)?,
                entry["unit"].as_str().unwrap_or_default().to_string(),
            ))
        })
        .collect::<Result<Vec<_>, Box<dyn Error>>>()?;
    let packages = PackageRules::new(singles("package_containers", "code")?, units)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(ClinicalRules {
        forms,
        matching,
        packages,
    })
}

/// Substances of a registration: `active_ingredients` split like `medicines` does.
pub(crate) fn split_ingredients(text: &str) -> Vec<&str> {
    text.split([',', ';', '|', '+'])
        .map(str::trim)
        .filter(|name| !name.is_empty() && *name != "-")
        .collect()
}

fn string_set(value: &Value) -> BTreeSet<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item.as_str().map(str::to_string))
        .collect()
}

/// The hospital-restriction flag of a presentation of `medicines`, where it is
/// already a boolean (the CMED `Sim` is `true`, `Não` is `false`, ADR 0006): a
/// boolean is copied; anything else, a missing flag included, is `None`
/// (unknown), never a guess.
fn hospital_restricted(value: &Value) -> Option<bool> {
    value.as_bool()
}

/// The fields of a `medicines` row the grouping reads, with the reading of the
/// restriction text, as the projection of every catalog that uses the group
/// format (ADR 0008). `active_ingredients` is not among them: only the catalog
/// that groups by substance reads it.
pub(crate) fn project_fields(row: &Value) -> serde_json::Map<String, Value> {
    // The text is read from every restriction of the registration, not only
    // from those of type P; a guard test over the restriction table keeps this equal.
    let text = restriction_text_types(&string_set(&row["regulatory_restrictions"]));
    let mut out = serde_json::Map::new();
    for field in [
        "source_identifier",
        "regulatory_identifier",
        "name",
        "manufacturer",
        "manufacturer_cnpj",
        "regulatory_category",
        "reference",
        "tarja",
        "therapeutic_classes",
        "regulatory_restrictions",
        "synonyms",
        "portaria_344_lists",
        "sncr_prescription_types",
        "physical_forms",
        "presentations",
    ] {
        out.insert(field.into(), row[field].clone());
    }
    out.insert(
        "explicit_prescription_types".into(),
        text.explicit.iter().copied().collect::<Vec<_>>().into(),
    );
    out.insert("prescription_retention".into(), text.retention.into());
    out
}

/// Compact copy of an active `medicines` row with a principal ingredient: only
/// what the grouping needs, plus the reading of the restriction text. The
/// published `medicines` rows are not touched.
pub(crate) fn project(row: &Value) -> Option<Value> {
    if row["regulatory_status"] != "Ativo" {
        return None;
    }
    let ingredients = row["active_ingredients"].as_str().unwrap_or_default();
    if split_ingredients(ingredients).is_empty() {
        return None;
    }
    let mut out = project_fields(row);
    out.insert(
        "active_ingredients".into(),
        row["active_ingredients"].clone(),
    );
    Some(Value::Object(out))
}

/// Largest brand name (`name`) or manufacturer a registration can have, in UTF-8
/// bytes. Both are copied into every offer of the group, so an unbounded text
/// would be multiplied by the offers of the registration (ADR 0007). The largest
/// real ones are 173 and 118 bytes (2026-11-11).
pub(crate) const MAX_NAME_BYTES: usize = 1024;

/// Largest number of distinct values a registration can have in each multivalued
/// field the grouping reads: the forms (`physical_forms`, `CO_FORMA_FISICA`) make a
/// group each, and the classes, restrictions and tarjas are copied into every group
/// of the registration (and into every brand of it), so without a cap their product
/// is the output (ADR 0007). The largest real ones are 8, 4, 9 and 3 (2026-11-11):
/// 4, 4, 5.3 and 5.3 times of room.
const MAX_FORMS: usize = 32;
const MAX_CLASSES: usize = 16;
const MAX_RESTRICTIONS: usize = 48;
const MAX_TARJAS: usize = 16;

/// Largest number of distinct synonyms a registration can have. They are copied
/// into every group of the registration, one per form, so they need a cap of
/// their own (ADR 0008). The largest real one is 5 (2026-11-11): 6.4 times of room.
const MAX_SYNONYMS: usize = 32;

/// Largest size of each of the other single-valued texts copied into every group
/// (and brand) of a registration, in UTF-8 bytes: the identifiers, the CNPJ, the
/// regulatory category and the reference. Without a cap one of them of a few MB
/// is multiplied by the groups of the registration, up to the cap of the output
/// (ADR 0007, ADR 0008). The largest real ones are 25, 17, 14, 28 and 104 bytes
/// (2026-11-11): 5.1, 7.5, 4.6, 4.6 and 4.9 times of room.
pub(crate) const TEXT_FIELD_CAPS: [(&str, usize); 5] = [
    ("source_identifier", 128),
    ("regulatory_identifier", 128),
    ("manufacturer_cnpj", 64),
    ("regulatory_category", 128),
    ("reference", 512),
];

/// Largest value of those multivalued fields, in UTF-8 bytes. A value is copied
/// with the registration into each group (and brand) it makes, so the count cap
/// alone still lets a few dozen long values multiply into hundreds of megabytes
/// (ADR 0007). The largest real value is 93 bytes (2026-11-11): 11 times of room.
const MAX_VALUE_BYTES: usize = 1024;

/// Largest number of distinct substances (names of `active_ingredients`) a
/// registration can have, and largest size of that text, in UTF-8 bytes. The
/// substances are cloned into every group of the registration before the groups
/// are rendered, so without a cap a text of a few MB makes the memory grow by the
/// number of groups, outside the cap of the output (ADR 0007). The largest real
/// ones are 43 substances and 1,506 bytes (2026-11-11): 5.9 and 10.9 times of room.
const MAX_SUBSTANCES: usize = 256;
const MAX_INGREDIENTS_BYTES: usize = 16 * 1024;

// The caps of count keep 4 to 8 times of room over the largest real values (8, 4,
// 9 and 3); the cap of size, at least 4 times over the largest real one.
const _: () = {
    assert!(MAX_FORMS >= 4 * 8 && MAX_FORMS <= 8 * 8);
    assert!(MAX_CLASSES >= 4 * 4 && MAX_CLASSES <= 8 * 4);
    assert!(MAX_RESTRICTIONS >= 4 * 9 && MAX_RESTRICTIONS <= 8 * 9);
    assert!(MAX_TARJAS >= 4 * 3 && MAX_TARJAS <= 8 * 3);
    assert!(MAX_SYNONYMS >= 4 * 5 && MAX_SYNONYMS <= 8 * 5);
    assert!(MAX_VALUE_BYTES >= 4 * 93);
    // source_identifier, regulatory_identifier, manufacturer_cnpj,
    // regulatory_category and reference: the real maxima are 25, 17, 14, 28, 104.
    let real = [25, 17, 14, 28, 104];
    let mut field = 0;
    while field < real.len() {
        assert!(TEXT_FIELD_CAPS[field].1 >= 4 * real[field]);
        assert!(TEXT_FIELD_CAPS[field].1 <= 8 * real[field]);
        field += 1;
    }
    assert!(MAX_SUBSTANCES >= 4 * 43);
    assert!(MAX_INGREDIENTS_BYTES >= 4 * 1506);
};

/// Largest output of the catalog, in the bytes `write_batches` writes. It is
/// counted group by group while the groups are generated, so a catalog that would
/// pass it is refused before the rest of it is built (ADR 0007). The caps of the
/// fields bound each value, not the product of the values, the groups and the
/// offers; this one bounds the product. The real output is 82.8 MB (2026-11-11,
/// with the fields of ADR 0008 and the rule of the IN 360/2025, ADR 0009; 82.2 MB
/// before it and 81.3 MB before the fields of ADR 0008): 4.8 times of room.
const MAX_OUTPUT_BYTES: usize = 400_000_000;

const _: () = assert!(MAX_OUTPUT_BYTES >= 4 * 82_806_758);

/// Fewest bytes a group and a member of a group take in a batch file, whatever
/// the texts: the groups and the brands of the group format have these many bytes
/// of keys and layout even with every text empty and the shortest form, one
/// character (a test measures them: 2,338 and 857 at the least, rounded down
/// here). So a catalog of more groups than `max_output /
/// MIN_GROUP_BYTES`, or of more members (the brands of all the groups) than
/// `max_output / MIN_MEMBER_BYTES`, passes its cap of the output for certain, and
/// it is refused while it is grouped, before the memory of the groups is spent
/// (ADR 0008). The same holds for the entries of substances in the groups (a
/// substance is cloned into each group of its registration, and a group writes
/// one entry per substance, at least `MIN_SUBSTANCE_BYTES`: measured 234 with a
/// one-character name the DCB has, 244 with one it does not) against
/// `max_output / MIN_SUBSTANCE_BYTES`.
pub(crate) const MIN_GROUP_BYTES: usize = 2_300;
pub(crate) const MIN_MEMBER_BYTES: usize = 800;
pub(crate) const MIN_SUBSTANCE_BYTES: usize = 230;

/// What tells one catalog that shares the group format (ADR 0008) from the
/// other: the name the groups carry, the prefix of their `id`, the words of its
/// refusals and its cap of the output. The formats, the checks and the layout are
/// the same code for both.
#[derive(Clone, Copy)]
pub(crate) struct Identity {
    /// The `--catalog` value; it is published in each group as `catalog`.
    pub(crate) catalog: &'static str,
    /// Prefix of the `id` of a group; no two catalogs share one.
    pub(crate) id_prefix: &'static str,
    /// Hexadecimals of the SHA-256 of the `key` in the `id` of a group.
    pub(crate) id_digits: usize,
    /// Start of the message of a refusal, before the colon.
    pub(crate) refusal: &'static str,
    /// The ADR a refusal cites.
    pub(crate) adr: &'static str,
    /// The text fields copied into the groups whose size and control characters
    /// are checked, each with its cap in UTF-8 bytes, and how the refusal calls
    /// them.
    pub(crate) text_fields: &'static [(&'static str, usize)],
    pub(crate) text_fields_label: &'static str,
    /// Largest output of the catalog, in bytes.
    pub(crate) max_output: usize,
}

/// The `clinical_medicines` catalog.
pub(crate) const CLINICAL: Identity = Identity {
    catalog: "clinical_medicines",
    id_prefix: "cm-",
    id_digits: 16,
    refusal: "Medicamentos clínicos recusados",
    adr: "ADR 0007",
    text_fields: &[("name", MAX_NAME_BYTES), ("manufacturer", MAX_NAME_BYTES)],
    text_fields_label: "marca (name) ou fabricante (manufacturer)",
    max_output: MAX_OUTPUT_BYTES,
};

const UNKNOWN_FORM: &str = "NAO INFORMADA";
const NO_CONCENTRATION: &str = "SEM CONCENTRACAO";

/// A substance of a registration, after the DCB matching.
#[derive(Clone, Debug)]
pub(crate) struct Substance {
    key: String,
    layer: MatchLayer,
    number: Option<String>,
    dcb_name: Option<String>,
    cas: Value,
    classification: Value,
    dcb_lists: BTreeSet<String>,
    candidates: Vec<String>,
    source_names: BTreeSet<String>,
}

impl Substance {
    fn display_name(&self) -> String {
        self.dcb_name
            .clone()
            .or_else(|| self.source_names.iter().next().cloned())
            .unwrap_or_default()
    }

    fn merge(&mut self, other: &Substance) {
        self.source_names.extend(other.source_names.iter().cloned());
        if layer_rank(other.layer) < layer_rank(self.layer) {
            self.layer = other.layer;
        }
    }
}

fn layer_rank(layer: MatchLayer) -> u8 {
    match layer {
        MatchLayer::Exact => 0,
        MatchLayer::Spelling => 1,
        MatchLayer::Qualifier => 2,
        MatchLayer::Ambiguous => 3,
        MatchLayer::Unmatched => 4,
    }
}

/// A registration in the catalog, with the derived facts used by every group.
pub(crate) struct Registration<'a> {
    pub(crate) row: &'a Value,
    id: &'a str,
    explicit: Types,
    retention: bool,
    /// What the registration says that the IN 360/2025 excludes (exclusive
    /// hospital use, sold without prescription).
    signals: Signals,
    substances: Vec<Substance>,
    /// Canonical forms declared by the registration.
    declared_forms: BTreeSet<String>,
    /// Presentation indexes by the canonical form of the group they go to.
    assigned: BTreeMap<String, Vec<usize>>,
    unassigned: Vec<usize>,
    /// Concentration texts (normalized) whose thousands dot is decimal in this
    /// registration, with their key ([`decimal_dot_texts`]).
    decimal_dots: HashMap<String, String>,
}

impl Registration<'_> {
    /// The key of the concentration of one of its presentations.
    fn concentration_key(&self, concentration: Option<&str>) -> String {
        concentration
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .and_then(|text| self.decimal_dots.get(&normalized_concentration(text)))
            .cloned()
            .unwrap_or_else(|| concentration_key(concentration))
    }

    pub(crate) fn name(&self) -> &str {
        self.row["name"].as_str().unwrap_or_default()
    }

    fn presentations(&self) -> &[Value] {
        self.row["presentations"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
}

/// `true` when one form is a prefix, by tokens, of the other.
fn compatible_forms(a: &str, b: &str) -> bool {
    let (a, b): (Vec<_>, Vec<_>) = (
        a.split_whitespace().collect(),
        b.split_whitespace().collect(),
    );
    a.starts_with(&b) || b.starts_with(&a)
}

/// Gives each presentation of a registration the canonical form of the group
/// it belongs to: the declared form, the only compatible declared form, the
/// single form of the registration, the unknown form, or nowhere.
fn assign_presentations(
    presentation_forms: &[Option<String>],
    declared: &BTreeSet<String>,
) -> (BTreeMap<String, Vec<usize>>, Vec<usize>) {
    let own_forms = presentation_forms
        .iter()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>();
    let mut assigned: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut unassigned = Vec::new();
    for (index, form) in presentation_forms.iter().enumerate() {
        let target = match form {
            Some(form) if declared.contains(form) => Some(form.clone()),
            Some(form) => {
                let compatible = declared
                    .iter()
                    .filter(|declared| compatible_forms(form, declared))
                    .collect::<Vec<_>>();
                // The form declared by the registration prevails when it is unambiguous.
                Some(match compatible.as_slice() {
                    [only] => (*only).clone(),
                    _ => form.clone(),
                })
            }
            None if declared.len() == 1 => declared.iter().next().cloned(),
            None if declared.is_empty() && own_forms.len() == 1 => own_forms.iter().next().cloned(),
            None if declared.is_empty() && own_forms.is_empty() => Some(UNKNOWN_FORM.to_string()),
            None => None,
        };
        match target {
            Some(target) => assigned.entry(target).or_default().push(index),
            None => unassigned.push(index),
        }
    }
    (assigned, unassigned)
}

/// Upper case without spaces: "20  MG" and "20 MG" are the same concentration.
fn normalized_concentration(text: &str) -> String {
    text.to_uppercase().split_whitespace().collect()
}

/// The key of a concentration text, from what the text says alone (the reading of
/// the dots, below): "2.5 MG/ML" and "2,5 MG/ML" are one dose, and so are "5.000
/// UI" and "5000 UI". A registration that writes the same dose both ways adds
/// the evidence of [`decimal_dot_texts`].
fn concentration_key(concentration: Option<&str>) -> String {
    match concentration.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => read_dots(&normalized_concentration(text), Thousands::Drop),
        None => NO_CONCENTRATION.to_string(),
    }
}

/// What a dot after a digit and before exactly three digits is (ADR 0007, decision 8).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Thousands {
    /// The thousands separator of the source: dropped (`1.000MG` is `1000MG`).
    Drop,
    /// A decimal separator: a comma (`17.602G` is `17,602G`). Only a registration
    /// that writes the same dose both ways says so.
    Decimal,
}

/// Reads the dots of a normalized concentration (decision 8):
/// - after a digit and before one or two digits, a decimal separator: a comma
///   ("2.5MG/ML" is "2,5MG/ML"); the dots after it, up to the next character that
///   is neither a digit nor a dot, are inside the fraction and keep the dot, with
///   any number of digits ("1.23.456MG" is "1,23.456MG", "1.5.25MG" is "1,5.25MG");
///   the dots after a comma of the source are inside a fraction too ("1,5.25MG");
/// - the dot of a number that starts with `0` ("0.333MG/ML" is "0,333MG/ML"): no
///   thousands group starts with zero, so it is a decimal whatever the digits
///   after it;
/// - after a digit and before exactly three digits, a thousands separator, which
///   `thousands` drops or reads as a decimal comma. Three digits after a comma
///   are the fraction of a number, not a group, and keep the dot ("1,0.333MG");
/// - any other dot stays as it came.
fn read_dots(text: &str, thousands: Thousands) -> String {
    let characters = text.chars().collect::<Vec<_>>();
    let mut key = String::with_capacity(text.len());
    // The last character that is neither a digit nor a dot was a comma: the dots
    // that follow, up to the next such character, are inside a fraction.
    let mut in_fraction = false;
    for (position, &character) in characters.iter().enumerate() {
        match character {
            ',' => in_fraction = true,
            '0'..='9' | '.' => {}
            _ => in_fraction = false,
        }
        if character != '.' {
            key.push(character);
            continue;
        }
        // The digits after the dot are counted only at a dot that follows a digit.
        let after_digit = position > 0 && characters[position - 1].is_ascii_digit();
        let following = if after_digit {
            characters[position + 1..]
                .iter()
                .take_while(|next| next.is_ascii_digit())
                .count()
        } else {
            0
        };
        // The whole integer part is a single `0`: the character before it is
        // the start or neither a digit nor a separator of a number.
        let leading_zero = after_digit
            && characters[position - 1] == '0'
            && (position == 1 || !matches!(characters[position - 2], '0'..='9' | '.' | ','));
        // Inside a fraction a dot is never read again: `1.5.25` is `1,5.25`, not two
        // decimals (the dots after a comma of the source are left as they came too).
        let decimal = after_digit
            && !in_fraction
            && (matches!(following, 1 | 2) || (leading_zero && following > 0));
        let grouping = after_digit && !decimal && following == 3 && !in_fraction;
        match (decimal, grouping, thousands) {
            (true, _, _) | (_, true, Thousands::Decimal) => {
                key.push(',');
                // What follows a decimal separator is a fraction, as after a comma
                // of the source: `1.23.456` is `1,23.456`, not `1,23456`.
                in_fraction = true;
            }
            (_, true, Thousands::Drop) => {}
            _ => key.push('.'),
        }
    }
    key
}

/// The texts of a registration whose thousands dots are decimal: the registration
/// writes the same concentration both ways (`17.602 G` and `17,602 G`), and the
/// text with the dot is that of the comma. The key is that of the comma text, so
/// the dose is one; the map goes from the normalized text to its key. The other
/// texts of the registration, and the texts of other registrations, keep the
/// thousands rule (a plain `1000 G` next to `1.000 G` and `1,000 G` stays 1000 g).
fn decimal_dot_texts<'a>(concentrations: impl Iterator<Item = &'a str>) -> HashMap<String, String> {
    let texts = concentrations
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(normalized_concentration)
        .collect::<HashSet<_>>();
    let keys = texts
        .iter()
        .map(|text| read_dots(text, Thousands::Drop))
        .collect::<HashSet<_>>();
    texts
        .into_iter()
        .filter_map(|text| {
            let decimal = read_dots(&text, Thousands::Decimal);
            (decimal != read_dots(&text, Thousands::Drop) && keys.contains(&decimal))
                .then_some((text, decimal))
        })
        .collect()
}

/// Dose per unit in mg of a plain concentration ("50MG", "0,5G", "1000MG").
/// Ratios ("50MG/ML"), percentages and associations ("37,5MG+325MG") have none.
fn dose_mg(key: &str) -> Option<f64> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN
        .get_or_init(|| Regex::new(r"^(\d+(?:,\d+)?)(MG|G|MCG)$").expect("valid dose pattern"));
    let captures = pattern.captures(key)?;
    let number = captures[1].replace(',', ".").parse::<f64>().ok()?;
    Some(match &captures[2] {
        "G" => number * 1000.0,
        "MCG" => number / 1000.0,
        _ => number,
    })
}

#[derive(Debug, PartialEq, PartialOrd)]
enum NaturalPart {
    Number(f64),
    Text(String),
}

/// Natural order: numbers compare by value, so "5MG" < "10MG".
fn natural_key(key: &str) -> Vec<NaturalPart> {
    static NUMBER: OnceLock<Regex> = OnceLock::new();
    let number = NUMBER.get_or_init(|| Regex::new(r"\d+(?:,\d+)?").expect("valid number pattern"));
    let mut parts = Vec::new();
    let mut last = 0;
    for found in number.find_iter(key) {
        if found.start() > last {
            parts.push(NaturalPart::Text(key[last..found.start()].to_string()));
        }
        parts.push(NaturalPart::Number(
            found.as_str().replace(',', ".").parse().unwrap_or(0.0),
        ));
        last = found.end();
    }
    if last < key.len() {
        parts.push(NaturalPart::Text(key[last..].to_string()));
    }
    parts
}

fn compare_concentrations(a: &str, b: &str) -> Ordering {
    // Presentations without a concentration go last.
    (a == NO_CONCENTRATION)
        .cmp(&(b == NO_CONCENTRATION))
        .then_with(|| {
            natural_key(a)
                .partial_cmp(&natural_key(b))
                .unwrap_or(Ordering::Equal)
        })
        .then_with(|| a.cmp(b))
}

/// The `id` of a group: the prefix of its catalog and the first `digits`
/// hexadecimals of the SHA-256 of its `key`.
pub(crate) fn group_id(prefix: &str, digits: usize, key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    let hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("{prefix}{}", &hex[..digits])
}

/// One registration inside a group, with the presentations that go to the group.
struct Member {
    registration: usize,
    presentations: Vec<usize>,
}

pub(crate) struct GroupBuilder {
    form: String,
    /// The `name` of the group when it is not the name of its substances.
    title: Option<String>,
    substances: BTreeMap<String, Substance>,
    source_forms: BTreeSet<String>,
    members: Vec<Member>,
}

/// One concentration of a group.
struct PresentationAggregate {
    display: Option<String>,
    /// Every text the dose was written with (trimmed), for the audit: the dose is
    /// one even when its texts differ (`5.000 UI`, `5000 UI`).
    texts: BTreeSet<String>,
    registrations: BTreeSet<usize>,
    items: Vec<(usize, usize)>,
}

/// Counters for the log.
#[derive(Debug, Default)]
pub(crate) struct Summary {
    pub(crate) registrations: usize,
    pub(crate) groups: usize,
    pub(crate) mentions: BTreeMap<&'static str, usize>,
    pub(crate) fully_matched_registrations: usize,
    pub(crate) unassigned_presentations: usize,
    pub(crate) groups_with_divergence: usize,
    /// DCB numbers repeated with different names; they match nothing.
    pub(crate) dcb_conflicts: usize,
    /// Packages published, and the offers whose description gives no number.
    pub(crate) packages: usize,
    pub(crate) offers_without_number: usize,
    pub(crate) unread_no_number: usize,
    pub(crate) unread_kit: usize,
    pub(crate) unread_no_packaging: usize,
    pub(crate) unread_overflow: usize,
    pub(crate) groups_without_form_label: usize,
    /// The bytes the groups take in the batch files, counted for the cap.
    pub(crate) output_bytes: usize,
    /// Items (`article.item`) of the IN 360/2025 whose DCB number is not in the
    /// loaded DCB or has another name there.
    pub(crate) retention_dcb_mismatches: Vec<String>,
}

impl Summary {
    pub(crate) fn log_line(&self) -> String {
        let layers = ["exact", "spelling", "qualifier", "ambiguous", "unmatched"]
            .iter()
            .map(|layer| format!("{layer} {}", self.mentions.get(layer).copied().unwrap_or(0)))
            .collect::<Vec<_>>()
            .join(", ");
        let conflicts = if self.dcb_conflicts > 0 {
            format!(
                "; {} números DCB repetidos com nomes diferentes (não casam com nenhuma substância)",
                self.dcb_conflicts
            )
        } else {
            String::new()
        };
        let retention = if self.retention_dcb_mismatches.is_empty() {
            String::new()
        } else {
            format!(
                "; {} itens da IN 360/2025 com número DCB ausente ou com outro nome no DCB carregado (artigo.item: {})",
                self.retention_dcb_mismatches.len(),
                log_list(&self.retention_dcb_mismatches, |item| item.clone())
            )
        };
        format!(
            "Medicamentos clínicos: {} registros em {} grupos; casamento DCB por menção ({layers}); {} registros com todas as substâncias casadas; {} apresentações sem atribuição; {} grupos com divergência; embalagens: {} ({} ofertas sem número: {} sem número legível, {} kits, {} sem embalagem reconhecida, {} estouros); {} grupos sem form_label; saída de {} bytes (teto de {MAX_OUTPUT_BYTES}){conflicts}{retention}",
            self.registrations,
            self.groups,
            self.fully_matched_registrations,
            self.unassigned_presentations,
            self.groups_with_divergence,
            self.packages,
            self.offers_without_number,
            self.unread_no_number,
            self.unread_kit,
            self.unread_no_packaging,
            self.unread_overflow,
            self.groups_without_form_label,
            self.output_bytes
        )
    }
}

pub(crate) struct Built {
    pub(crate) groups: Vec<Value>,
    pub(crate) summary: Summary,
}

fn lists_json(lists: &BTreeSet<String>) -> Value {
    Value::from(lists.iter().cloned().collect::<Vec<_>>())
}

/// Refuses the catalog when a brand name, a manufacturer or, in the notified
/// catalog, the text of the product is longer than the cap of its field (the
/// `text_fields` of the identity; [`MAX_NAME_BYTES`] for a brand and a
/// manufacturer): they are copied into every offer, so their size times the
/// offers of the catalog bounds the output. The message names the field, the
/// first registration over the limit, its size and the cap, and counts the
/// others; it never prints the text.
pub(crate) fn check_name_sizes(inputs: &[Value], identity: &Identity) -> Result<(), String> {
    let mut first = None;
    let mut registrations = 0;
    for row in inputs {
        let largest = identity
            .text_fields
            .iter()
            .copied()
            .map(|(field, cap)| (field, cap, row[field].as_str().map_or(0, str::len)))
            .filter(|(_, cap, size)| size > cap)
            .max_by_key(|(_, _, size)| *size);
        if let Some((field, cap, size)) = largest {
            registrations += 1;
            first.get_or_insert((field, cap, size, registration_id(row)));
        }
    }
    match first {
        Some((field, cap, size, id)) => Err(format!(
            "{}: {registrations} {} com {} acima do teto do seu campo ({}); o primeiro é {id}, campo {field}, com {size} bytes (teto de {cap} bytes)",
            identity.refusal,
            registrations_noun(registrations),
            identity.text_fields_label,
            identity.adr
        )),
        None => Ok(()),
    }
}

/// `"registro"` or `"registros"`, for the count of the refusal messages.
fn registrations_noun(count: usize) -> &'static str {
    if count == 1 { "registro" } else { "registros" }
}

/// Refuses a registration with a reference, a regulatory category, a CNPJ or an
/// identifier longer than its cap in [`TEXT_FIELD_CAPS`]: they are copied into
/// every group and brand of the registration. The message names the field, the
/// first registration and its size, and counts the others; it never prints the
/// text.
pub(crate) fn check_text_field_sizes(inputs: &[Value], identity: &Identity) -> Result<(), String> {
    let mut first = None;
    let mut registrations = 0;
    for row in inputs {
        let over = TEXT_FIELD_CAPS.into_iter().find_map(|(field, cap)| {
            let size = row[field].as_str().map_or(0, str::len);
            (size > cap).then_some((field, size, cap))
        });
        if let Some((field, size, cap)) = over {
            registrations += 1;
            first.get_or_insert((field, size, cap, registration_id(row)));
        }
    }
    match first {
        Some((field, size, cap, id)) => Err(format!(
            "{}: {registrations} {} com um texto acima do teto do seu campo (referência, categoria, CNPJ ou identificador) ({}); o primeiro é {id}, campo {field}, com {size} bytes (teto de {cap} bytes)",
            identity.refusal,
            registrations_noun(registrations),
            identity.adr
        )),
        None => Ok(()),
    }
}

/// Refuses a control character (Unicode category `Cc`: the C0 and C1 controls and
/// DEL) in the brand or the manufacturer of a registration. The JSON writer
/// escapes it as `\u00XX`, six bytes for one, so a text under the cap of
/// [`MAX_NAME_BYTES`] could still grow six times in each offer; no real text has
/// one (ADR 0007). The message names the field, the first registration and the
/// count; it never prints the text.
pub(crate) fn check_control_characters(
    inputs: &[Value],
    identity: &Identity,
) -> Result<(), String> {
    let mut first = None;
    let mut registrations = 0;
    for row in inputs {
        let in_text = identity
            .text_fields
            .iter()
            .chain(TEXT_FIELD_CAPS.iter())
            .map(|(field, _)| *field)
            .find(|field| {
                row[*field]
                    .as_str()
                    .is_some_and(|text| text.chars().any(char::is_control))
            });
        let in_synonyms = row["synonyms"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|text| text.chars().any(char::is_control))
            .then_some("synonyms");
        let field = in_text.or(in_synonyms);
        if let Some(field) = field {
            registrations += 1;
            first.get_or_insert((field, registration_id(row)));
        }
    }
    match first {
        Some((field, id)) => Err(format!(
            "{}: {registrations} {} com caractere de controle em {}, sinônimo (synonyms), referência, categoria, CNPJ ou identificador ({}); o primeiro é {id}, campo {field}",
            identity.refusal,
            registrations_noun(registrations),
            identity.text_fields_label,
            identity.adr
        )),
        None => Ok(()),
    }
}

/// Refuses a registration with more distinct values than the cap in a multivalued
/// field the grouping copies ([`MAX_FORMS`] and the others): the forms make the
/// groups of the registration and the other values are copied into each of them.
/// The message names the field, the first registration, its count and the cap, and
/// counts the registrations over a cap; it never prints a value.
pub(crate) fn check_value_counts(inputs: &[Value], identity: &Identity) -> Result<(), String> {
    const CAPS: [(&str, usize); 5] = [
        ("physical_forms", MAX_FORMS),
        ("therapeutic_classes", MAX_CLASSES),
        ("regulatory_restrictions", MAX_RESTRICTIONS),
        ("tarja", MAX_TARJAS),
        ("synonyms", MAX_SYNONYMS),
    ];
    let mut first = None;
    let mut registrations = 0;
    for row in inputs {
        let over = CAPS.into_iter().find_map(|(field, cap)| {
            let count = string_set(&row[field]).len();
            (count > cap).then_some((field, count, cap))
        });
        if let Some((field, count, cap)) = over {
            registrations += 1;
            first.get_or_insert((field, count, cap, registration_id(row)));
        }
    }
    match first {
        Some((field, count, cap, id)) => Err(format!(
            "{}: {registrations} {} com mais valores distintos do que o teto em um campo multivalorado ({}); o primeiro é {id}, campo {field}, com {count} valores distintos (teto de {cap})",
            identity.refusal,
            registrations_noun(registrations),
            identity.adr
        )),
        None => Ok(()),
    }
}

/// Refuses a registration with a value longer than [`MAX_VALUE_BYTES`] in a
/// multivalued field the grouping copies (forms, classes, restrictions and
/// tarjas). The message names the field, the first registration and the size of
/// its longest value, and counts the registrations over the cap; it never prints
/// a value.
pub(crate) fn check_value_sizes(inputs: &[Value], identity: &Identity) -> Result<(), String> {
    const FIELDS: [&str; 5] = [
        "physical_forms",
        "therapeutic_classes",
        "regulatory_restrictions",
        "tarja",
        "synonyms",
    ];
    let mut first = None;
    let mut registrations = 0;
    for row in inputs {
        let over = FIELDS.into_iter().find_map(|field| {
            let size = row[field]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::len)
                .max()?;
            (size > MAX_VALUE_BYTES).then_some((field, size))
        });
        if let Some((field, size)) = over {
            registrations += 1;
            first.get_or_insert((field, size, registration_id(row)));
        }
    }
    match first {
        Some((field, size, id)) => Err(format!(
            "{}: {registrations} {} com um valor acima do teto de {MAX_VALUE_BYTES} bytes em um campo multivalorado ({}); o primeiro é {id}, campo {field}, com {size} bytes",
            identity.refusal,
            registrations_noun(registrations),
            identity.adr
        )),
        None => Ok(()),
    }
}

/// Refuses a registration with more distinct substances than [`MAX_SUBSTANCES`] or
/// an `active_ingredients` text longer than [`MAX_INGREDIENTS_BYTES`]: the
/// substances are cloned into every group of the registration. The message names
/// what passed the cap, the first registration and its size, and counts the
/// registrations over a cap; it never prints a name.
fn check_substances(inputs: &[Value], identity: &Identity) -> Result<(), String> {
    let mut first = None;
    let mut registrations = 0;
    for row in inputs {
        let text = row["active_ingredients"].as_str().unwrap_or_default();
        let over = if text.len() > MAX_INGREDIENTS_BYTES {
            Some(format!(
                "{} bytes em active_ingredients (teto de {MAX_INGREDIENTS_BYTES})",
                text.len()
            ))
        } else {
            let count = split_ingredients(text)
                .into_iter()
                .collect::<BTreeSet<_>>()
                .len();
            (count > MAX_SUBSTANCES)
                .then(|| format!("{count} substâncias distintas (teto de {MAX_SUBSTANCES})"))
        };
        if let Some(over) = over {
            registrations += 1;
            first.get_or_insert((over, registration_id(row)));
        }
    }
    match first {
        Some((over, id)) => Err(format!(
            "{}: {registrations} {} com mais substâncias ou texto de substâncias maior do que o teto ({}); o primeiro é {id}, com {over}",
            identity.refusal,
            registrations_noun(registrations),
            identity.adr
        )),
        None => Ok(()),
    }
}

/// The identifier of a registration, as safe text for the log.
fn registration_id(row: &Value) -> String {
    row["source_identifier"]
        .as_str()
        .map(crate::log_text::log_text)
        .unwrap_or_default()
}

/// Counts the bytes written to it, and its line breaks.
#[derive(Default)]
struct CountingWriter {
    bytes: usize,
    lines: usize,
}

impl std::io::Write for CountingWriter {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        self.bytes += buffer.len();
        self.lines += buffer.iter().filter(|&&byte| byte == b'\n').count();
        Ok(buffer.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The bytes a group takes in a batch file: the pretty JSON of the group, two
/// spaces of indent on each of its lines (it is an element of the array of the
/// batch), and the comma and line break that end it. A batch adds 2 more bytes of
/// brackets, which the cap does not count. A JSON string never holds a raw line
/// break, so the line breaks are the layout.
pub(crate) fn written_size(group: &Value) -> usize {
    let mut counter = CountingWriter::default();
    serde_json::to_writer_pretty(&mut counter, group).expect("a counter does not fail");
    counter.bytes + 2 * (counter.lines + 1) + 2
}

/// Builds the groups. Every input must come from [`project`].
pub(crate) fn build(
    inputs: &[Value],
    dcb: &[Value],
    classifier: &PortariaClassifier,
    rules: &ClinicalRules,
) -> Result<Built, Box<dyn Error>> {
    build_with_cap(inputs, dcb, classifier, rules, MAX_OUTPUT_BYTES)
}

impl<'a> Registration<'a> {
    /// A registration with the facts every group of it uses: the forms it
    /// declares, the groups its presentations go to, and the dots of its doses.
    /// The unassigned presentations are counted in `summary`.
    pub(crate) fn new(
        row: &'a Value,
        substances: Vec<Substance>,
        rules: &ClinicalRules,
        summary: &mut Summary,
    ) -> Self {
        let declared_forms = string_set(&row["physical_forms"])
            .iter()
            .map(|form| rules.forms().canonical(form))
            .filter(|form| !form.is_empty())
            .collect::<BTreeSet<_>>();
        let presentations = row["presentations"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let presentation_forms = presentations
            .iter()
            .map(|presentation| {
                presentation["physical_form"]
                    .as_str()
                    .map(|form| rules.forms().canonical(form))
                    .filter(|form| !form.is_empty())
            })
            .collect::<Vec<_>>();
        let (assigned, unassigned) = assign_presentations(&presentation_forms, &declared_forms);
        summary.unassigned_presentations += unassigned.len();
        Registration {
            row,
            id: row["source_identifier"].as_str().unwrap_or_default(),
            explicit: string_set(&row["explicit_prescription_types"]),
            retention: row["prescription_retention"] == true,
            signals: Signals::of(
                string_set(&row["regulatory_restrictions"])
                    .iter()
                    .map(String::as_str),
                presentations,
            ),
            substances,
            declared_forms,
            assigned,
            unassigned,
            decimal_dots: decimal_dot_texts(
                presentations
                    .iter()
                    .filter_map(|presentation| presentation["concentration"].as_str()),
            ),
        }
    }
}

/// Puts the registrations in the order the groups are built in: by name and then
/// by identifier, so no group depends on the order of the source.
pub(crate) fn sort_registrations(registrations: &mut [Registration]) {
    registrations.sort_by(|a, b| (a.name(), a.id).cmp(&(b.name(), b.id)));
}

/// What a catalog says about the group of a registration: the part of the key
/// before the form, and the title of the group when it is not the name of its
/// substances.
pub(crate) struct GroupKey {
    pub(crate) prefix: String,
    pub(crate) title: Option<String>,
}

/// Groups the registrations (already sorted) by key and form: a registration
/// goes to the group of each form it declares or its presentations are assigned
/// to, or to the unknown form. The title of a group is the one of its first
/// registration.
pub(crate) fn group_registrations(
    registrations: &[Registration],
    key_of: impl Fn(&Registration) -> GroupKey,
    rules: &ClinicalRules,
    identity: &Identity,
) -> Result<BTreeMap<String, GroupBuilder>, String> {
    let max_groups = identity.max_output / MIN_GROUP_BYTES;
    let max_members = identity.max_output / MIN_MEMBER_BYTES;
    let max_substances = identity.max_output / MIN_SUBSTANCE_BYTES;
    let mut members = 0usize;
    let mut substance_entries = 0usize;
    let mut builders: BTreeMap<String, GroupBuilder> = BTreeMap::new();
    for (position, registration) in registrations.iter().enumerate() {
        let mut forms = registration.declared_forms.clone();
        forms.extend(registration.assigned.keys().cloned());
        if forms.is_empty() {
            forms.insert(UNKNOWN_FORM.to_string());
        }
        let group_key = key_of(registration);
        for form in forms {
            let key = format!("{}|{form}", group_key.prefix);
            let refusal = |what: &str, reached: usize, limit: usize| {
                format!(
                    "{}: o catálogo passaria de {limit} {what} ({}), o máximo que o teto de {} bytes da saída comporta; ao agrupar o registro {} ele chegou a {reached}; nenhum lote foi gravado",
                    identity.refusal,
                    identity.adr,
                    identity.max_output,
                    crate::log_text::log_text(registration.id)
                )
            };
            if builders.len() >= max_groups && !builders.contains_key(&key) {
                return Err(refusal("grupos", builders.len() + 1, max_groups));
            }
            members += 1;
            if members > max_members {
                return Err(refusal("marcas nos grupos", members, max_members));
            }
            let builder = builders.entry(key).or_insert_with(|| GroupBuilder {
                form: form.clone(),
                title: group_key.title.clone(),
                substances: BTreeMap::new(),
                source_forms: BTreeSet::new(),
                members: Vec::new(),
            });
            for substance in &registration.substances {
                match builder.substances.get_mut(&substance.key) {
                    Some(existing) => existing.merge(substance),
                    None => {
                        // Counted before the clone: a registration of many
                        // substances in many forms multiplies them by its groups.
                        substance_entries += 1;
                        if substance_entries > max_substances {
                            return Err(refusal(
                                "entradas de substância nos grupos",
                                substance_entries,
                                max_substances,
                            ));
                        }
                        builder
                            .substances
                            .insert(substance.key.clone(), substance.clone());
                    }
                }
            }
            for text in string_set(&registration.row["physical_forms"]) {
                if rules.forms().canonical(&text) == form {
                    builder.source_forms.insert(text);
                }
            }
            let presentations = registration
                .assigned
                .get(&form)
                .cloned()
                .unwrap_or_default();
            for &presentation in &presentations {
                if let Some(text) =
                    registration.presentations()[presentation]["physical_form"].as_str()
                {
                    builder.source_forms.insert(text.to_string());
                }
            }
            builder.members.push(Member {
                registration: position,
                presentations,
            });
        }
    }
    Ok(builders)
}

/// Renders the groups of a catalog, in the order of their keys. The size of each
/// group is added as the group is generated and the catalog is refused at the
/// group that passes its cap, so the groups of a refused catalog are never all in
/// memory and none is written. Two groups with the same `id` refuse the catalog.
pub(crate) fn assemble(
    builders: &BTreeMap<String, GroupBuilder>,
    registrations: &[Registration],
    form_labels: &HashMap<String, String>,
    identity: &Identity,
    classifier: &PortariaClassifier,
    rules: &ClinicalRules,
    summary: &mut Summary,
) -> Result<Vec<Value>, Box<dyn Error>> {
    let retention = RetentionList::embedded()?;
    let mut groups = Vec::with_capacity(builders.len());
    let mut ids = BTreeSet::new();
    let mut output_bytes = 0usize;
    for (key, builder) in builders {
        let id = group_id(identity.id_prefix, identity.id_digits, key);
        if !ids.insert(id.clone()) {
            return Err(format!(
                "Identificador de grupo duplicado: {id} ({})",
                crate::log_text::log_text(key)
            )
            .into());
        }
        let facts = group_facts(
            classifier,
            rules.matching(),
            retention,
            key,
            &id,
            builder,
            registrations,
        );
        if facts.has_divergence() {
            summary.groups_with_divergence += 1;
        }
        let group = render(
            &facts,
            form_labels,
            identity.catalog,
            rules.packages(),
            summary,
        );
        output_bytes = output_bytes.saturating_add(written_size(&group));
        if output_bytes > identity.max_output {
            return Err(format!(
                "{}: a saída passaria do teto de {} bytes ({}); ao gerar o grupo {} de {} ({id}) ela chegou a {output_bytes} bytes; nenhum lote foi gravado",
                identity.refusal,
                identity.max_output,
                identity.adr,
                groups.len() + 1,
                builders.len()
            )
            .into());
        }
        groups.push(group);
    }
    summary.groups = groups.len();
    summary.output_bytes = output_bytes;
    Ok(groups)
}

/// The items of the IN 360/2025 list whose DCB number is not in `dcb` or is there
/// with another name (`normalize_text`), as `article.item`. A warning, never an
/// error: the list also matches by name (ADR 0009, decision 2). It prints no text
/// of the sources.
fn retention_dcb_mismatches(list: &RetentionList, dcb: &[Value]) -> Vec<String> {
    let names = dcb
        .iter()
        .filter_map(|row| Some((row["dcb_number"].as_str()?, row["name"].as_str()?)))
        .collect::<HashMap<_, _>>();
    list.substances()
        .iter()
        .filter_map(|substance| {
            let number = substance.dcb_number.as_deref()?;
            let same = names
                .get(number)
                .is_some_and(|name| normalize_text(name) == normalize_text(&substance.name));
            (!same).then(|| format!("{}.{}", substance.article, substance.item))
        })
        .collect()
}

/// [`build`] with the cap of the output as a parameter.
fn build_with_cap(
    inputs: &[Value],
    dcb: &[Value],
    classifier: &PortariaClassifier,
    rules: &ClinicalRules,
    max_output: usize,
) -> Result<Built, Box<dyn Error>> {
    let identity = Identity {
        max_output,
        ..CLINICAL
    };
    check_name_sizes(inputs, &identity)?;
    check_text_field_sizes(inputs, &identity)?;
    check_control_characters(inputs, &identity)?;
    check_value_counts(inputs, &identity)?;
    check_value_sizes(inputs, &identity)?;
    check_substances(inputs, &identity)?;
    let index = SubstanceIndex::new(rules.matching(), dcb);
    let mut summary = Summary {
        dcb_conflicts: index.conflicting_numbers().len(),
        retention_dcb_mismatches: retention_dcb_mismatches(RetentionList::embedded()?, dcb),
        ..Summary::default()
    };
    let mut registrations = Vec::with_capacity(inputs.len());
    for row in inputs {
        let names = split_ingredients(row["active_ingredients"].as_str().unwrap_or_default());
        let mut substances: BTreeMap<String, Substance> = BTreeMap::new();
        let mut fully_matched = true;
        for name in names {
            let found = index.find(name);
            *summary.mentions.entry(found.layer.as_str()).or_default() += 1;
            fully_matched &= matches!(
                found.layer,
                MatchLayer::Exact | MatchLayer::Spelling | MatchLayer::Qualifier
            );
            let substance = Substance {
                key: match found.entry {
                    Some(entry) => format!("dcb:{}", entry.number),
                    None => format!("nome:{}", found.key),
                },
                layer: found.layer,
                number: found.entry.map(|entry| entry.number.clone()),
                dcb_name: found.entry.map(|entry| entry.name.clone()),
                cas: found
                    .entry
                    .map(|entry| entry.cas.clone())
                    .unwrap_or(Value::Null),
                classification: found
                    .entry
                    .map(|entry| entry.classification.clone())
                    .unwrap_or(Value::Null),
                dcb_lists: found
                    .entry
                    .map(|entry| entry.lists.clone())
                    .unwrap_or_default(),
                candidates: found.candidates,
                source_names: BTreeSet::from([name.to_string()]),
            };
            match substances.get_mut(&substance.key) {
                Some(existing) => existing.merge(&substance),
                None => {
                    substances.insert(substance.key.clone(), substance);
                }
            }
        }
        if substances.is_empty() {
            continue;
        }
        summary.fully_matched_registrations += usize::from(fully_matched);
        registrations.push(Registration::new(
            row,
            substances.into_values().collect(),
            rules,
            &mut summary,
        ));
    }
    sort_registrations(&mut registrations);
    summary.registrations = registrations.len();

    let builders = group_registrations(
        &registrations,
        |registration| GroupKey {
            prefix: registration
                .substances
                .iter()
                .map(|substance| substance.key.as_str())
                .collect::<Vec<_>>()
                .join("+"),
            title: None,
        },
        rules,
        &identity,
    )?;
    let form_labels = form_labels(
        registrations.iter().map(|registration| registration.row),
        rules.forms(),
    );
    let groups = assemble(
        &builders,
        &registrations,
        &form_labels,
        &identity,
        classifier,
        rules,
        &mut summary,
    )?;
    Ok(Built { groups, summary })
}

/// Rule of a registration that has no presentation in a dose-dependent group.
fn indeterminate_rule(group_rule: &Suggestion) -> Suggestion {
    let mut candidates = group_rule.types.clone();
    candidates.extend(group_rule.candidate_types.iter().cloned());
    Suggestion::new(
        Status::Indeterminate,
        Types::new(),
        candidates,
        "portaria_344_dose",
        group_rule.rules.clone(),
    )
}

/// Union of the rules of the presentations of a registration: resolved when all
/// of them are, indeterminate otherwise.
fn combine_rules(rules: &[&Suggestion], group_rule: &Suggestion) -> Suggestion {
    let mut types = Types::new();
    let mut candidates = Types::new();
    let mut resolved = true;
    for rule in rules {
        resolved &= rule.status == Status::Resolved;
        types.extend(rule.types.iter().cloned());
        candidates.extend(rule.candidate_types.iter().cloned());
    }
    if resolved {
        Suggestion::new(
            Status::Resolved,
            types.clone(),
            types,
            "portaria_344_dose",
            group_rule.rules.clone(),
        )
    } else {
        candidates.extend(types);
        Suggestion::new(
            Status::Indeterminate,
            Types::new(),
            candidates,
            "portaria_344_dose",
            group_rule.rules.clone(),
        )
    }
}

fn declared_types(registration: &Registration, group_has_no_list: bool) -> Types {
    if !registration.explicit.is_empty() {
        registration.explicit.clone()
    } else if registration.retention && group_has_no_list {
        // "Retenção de receita" is an SNCR-less type only outside the Portaria 344.
        Types::from(["RET".to_string()])
    } else {
        Types::new()
    }
}

/// `true` when more than one option has a declared vote.
fn declared_disagreement(suggestion: &Suggestion) -> bool {
    suggestion
        .votes
        .as_ref()
        .is_some_and(|votes| votes.iter().filter(|vote| vote.declared > 0).count() > 1)
}

/// A registration of a group with the suggestion of the chosen brand.
struct MemberFacts {
    /// Position in the registrations of the catalog.
    registration: usize,
    /// Types the registration declares (empty when none).
    declared: Types,
    suggestion: Suggestion,
}

/// Everything the rules, the votes and the suggestions say about a group, apart
/// from the JSON they are published in.
struct GroupFacts<'a> {
    id: &'a str,
    key: &'a str,
    name: String,
    builder: &'a GroupBuilder,
    registrations: &'a [Registration<'a>],
    dcb_complete: bool,
    substances: Vec<Value>,
    lists: BTreeSet<String>,
    group_rule: Suggestion,
    group_suggestion: Suggestion,
    /// Concentration keys, in the natural order.
    keys: Vec<String>,
    aggregates: BTreeMap<String, PresentationAggregate>,
    presentation_rules: BTreeMap<String, Suggestion>,
    presentation_suggestions: BTreeMap<String, Suggestion>,
    members: Vec<MemberFacts>,
    /// Registrations by the set of types they declare.
    indicated: BTreeMap<Types, Vec<String>>,
    /// More than one option has a declared vote somewhere in the group.
    disagree: bool,
    differs: Vec<Value>,
    divergent_lists: Vec<Value>,
}

impl GroupFacts<'_> {
    fn has_divergence(&self) -> bool {
        self.disagree || !self.differs.is_empty() || !self.divergent_lists.is_empty()
    }
}

fn group_facts<'a>(
    classifier: &PortariaClassifier,
    matching: &MatchRules,
    retention: &RetentionList,
    key: &'a str,
    id: &'a str,
    builder: &'a GroupBuilder,
    registrations: &'a [Registration<'a>],
) -> GroupFacts<'a> {
    let substances = builder.substances.values().collect::<Vec<_>>();
    let mut lists = BTreeSet::new();
    let mut ingredients = BTreeSet::new();
    let mut substances_json = Vec::new();
    for substance in &substances {
        let mut substance_lists = substance.dcb_lists.clone();
        substance_lists.extend(classifier.classify_substances(&substance.source_names));
        lists.extend(substance_lists.iter().cloned());
        ingredients.extend(substance.source_names.iter().cloned());
        ingredients.extend(substance.dcb_name.iter().cloned());
        let mut json = serde_json::json!({
            "dcb_number": substance.number,
            "name": substance.display_name(),
            "cas": substance.cas,
            "classification": substance.classification,
            "match": substance.layer.as_str(),
            "source_names": substance.source_names.iter().collect::<Vec<_>>(),
            "portaria_344_lists": lists_json(&substance_lists),
        });
        if substance.layer == MatchLayer::Ambiguous {
            json["candidates"] = substance.candidates.clone().into();
        }
        substances_json.push(json);
    }
    // A group without a substance has none to be complete.
    let dcb_complete = !substances.is_empty()
        && substances
            .iter()
            .all(|substance| substance.number.is_some());
    let forms = BTreeSet::from([builder.form.clone()]);
    // The grouping keeps a hydrate and its salt apart (distinct DCB numbers),
    // but the dose addenda speak of preparations of a substance, so for the
    // dose rule they are one substance.
    let dose_substances = substances
        .iter()
        .map(|substance| matching.hydration_free_key(&substance.display_name()))
        .collect::<BTreeSet<_>>()
        .len();
    let evidence = |dose_mg| DoseEvidence {
        substances: dose_substances,
        form: &builder.form,
        dose_mg,
    };
    let mut portaria_base = portaria_rule(&lists, &ingredients, &forms, &evidence(None));
    if substances.is_empty() {
        // Nothing to check against the Portaria 344: `no_rule` would claim a check.
        portaria_base.basis = NO_SUBSTANCE_BASIS;
    }
    // "Retenção de receita" is an SNCR-less type only outside the Portaria 344: the
    // condition is the lack of a list, not the status of the rule, which the
    // IN 360/2025 may turn into `RET`.
    let has_no_list = lists.is_empty();
    // The listed substances of the IN 360/2025, by the name of the group's
    // substances or by their DCB number (ADR 0009, decision 2).
    let items = retention.matches(
        ingredients.iter().map(String::as_str),
        substances
            .iter()
            .filter_map(|substance| substance.number.as_deref()),
    );
    let signals_of = |registrations_of_scope: &mut dyn Iterator<Item = usize>| {
        registrations_of_scope
            .map(|registration| registrations[registration].signals)
            .collect::<Vec<_>>()
    };
    let group_scope = signals_of(&mut builder.members.iter().map(|member| member.registration));
    let base_rule = retention_rule(portaria_base.clone(), &items, &group_scope);
    let dose_group = base_rule.dose_dependent;

    // Concentrations of the group.
    let mut aggregates: BTreeMap<String, PresentationAggregate> = BTreeMap::new();
    for member in &builder.members {
        let registration = &registrations[member.registration];
        for &presentation in &member.presentations {
            let item = &registration.presentations()[presentation];
            let concentration = item["concentration"].as_str();
            let aggregate = aggregates
                .entry(registration.concentration_key(concentration))
                .or_insert_with(|| PresentationAggregate {
                    display: concentration
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                        .map(str::to_string),
                    texts: BTreeSet::new(),
                    registrations: BTreeSet::new(),
                    items: Vec::new(),
                });
            aggregate.texts.extend(
                concentration
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_string),
            );
            aggregate.registrations.insert(member.registration);
            aggregate.items.push((member.registration, presentation));
        }
    }
    let mut keys = aggregates.keys().cloned().collect::<Vec<_>>();
    keys.sort_by(|a, b| compare_concentrations(a, b));

    let group_rule = if dose_group && !aggregates.is_empty() {
        let mut candidates = base_rule.types.clone();
        candidates.extend(base_rule.candidate_types.iter().cloned());
        Suggestion::new(
            Status::ByPresentation,
            Types::new(),
            candidates,
            "portaria_344_dose",
            base_rule.rules.clone(),
        )
    } else {
        base_rule.clone()
    };
    let presentation_rule = |key: &str| {
        if dose_group {
            let scope = signals_of(&mut aggregates[key].registrations.iter().copied());
            retention_rule(
                portaria_rule(&lists, &ingredients, &forms, &evidence(dose_mg(key))),
                &items,
                &scope,
            )
        } else {
            base_rule.clone()
        }
    };

    let declared = builder
        .members
        .iter()
        .map(|member| declared_types(&registrations[member.registration], has_no_list))
        .collect::<Vec<_>>();
    let vote = |members: &[usize]| {
        let votes = members
            .iter()
            .map(|&position| &declared[position])
            .filter(|types| !types.is_empty())
            .cloned()
            .collect::<Vec<_>>();
        let without = members.len() - votes.len();
        (votes, without)
    };
    // Position of each registration among the members and the concentrations it
    // offers, computed once: scanning the members or the concentrations for every
    // registration is quadratic in the size of the group.
    let positions = builder
        .members
        .iter()
        .enumerate()
        .map(|(position, member)| (member.registration, position))
        .collect::<HashMap<_, _>>();
    let member_position = |registration: usize| positions[&registration];
    let mut keys_of: HashMap<usize, Vec<&String>> = HashMap::new();
    for key in &keys {
        for &registration in &aggregates[key].registrations {
            keys_of.entry(registration).or_default().push(key);
        }
    }

    // Suggestion of the group and of each presentation.
    let mut presentation_suggestions: BTreeMap<String, Suggestion> = BTreeMap::new();
    let mut presentation_rules: BTreeMap<String, Suggestion> = BTreeMap::new();
    let mut disagree = false;
    let group_suggestion = if !dose_group {
        let all = (0..builder.members.len()).collect::<Vec<_>>();
        let (votes, without) = vote(&all);
        let suggestion = resolve_by_registrations(&votes, without, &group_rule);
        disagree |= declared_disagreement(&suggestion);
        for key in &keys {
            presentation_rules.insert(key.clone(), base_rule.clone());
            presentation_suggestions.insert(key.clone(), suggestion.clone());
        }
        suggestion
    } else if aggregates.is_empty() {
        let all = (0..builder.members.len()).collect::<Vec<_>>();
        let (votes, without) = vote(&all);
        let suggestion = resolve_by_registrations(&votes, without, &group_rule);
        disagree |= declared_disagreement(&suggestion);
        suggestion
    } else {
        let mut candidates = Types::new();
        for key in &keys {
            let rule = presentation_rule(key);
            let members = aggregates[key]
                .registrations
                .iter()
                .map(|&registration| member_position(registration))
                .collect::<Vec<_>>();
            let (votes, without) = vote(&members);
            let suggestion = resolve_by_registrations(&votes, without, &rule);
            disagree |= declared_disagreement(&suggestion);
            candidates.extend(suggestion.types.iter().cloned());
            candidates.extend(suggestion.candidate_types.iter().cloned());
            presentation_rules.insert(key.clone(), rule);
            presentation_suggestions.insert(key.clone(), suggestion);
        }
        // Informational: every registration of the group, declared types only.
        let all = (0..builder.members.len()).collect::<Vec<_>>();
        let (votes, without) = vote(&all);
        let informational = resolve_by_registrations(&votes, without, &group_rule);
        let mut suggestion = Suggestion::new(
            Status::ByPresentation,
            Types::new(),
            candidates,
            "portaria_344_dose",
            group_rule.rules.clone(),
        );
        suggestion.votes = informational.votes;
        suggestion.counts = informational.counts;
        suggestion
    };

    // Suggestion of each registration (the chosen brand).
    let mut members = Vec::new();
    let mut differs = Vec::new();
    let mut divergent_lists = Vec::new();
    let mut indicated: BTreeMap<Types, Vec<String>> = BTreeMap::new();
    for (position, member) in builder.members.iter().enumerate() {
        let registration = &registrations[member.registration];
        let own = &declared[position];
        indicated
            .entry(own.clone())
            .or_default()
            .push(registration.id.to_string());
        let own_rules = keys_of
            .get(&member.registration)
            .into_iter()
            .flatten()
            .filter_map(|key| presentation_rules.get(*key))
            .collect::<Vec<_>>();
        let reference_rule = if !dose_group {
            group_rule.clone()
        } else if own_rules.is_empty() {
            indeterminate_rule(&group_rule)
        } else {
            combine_rules(&own_rules, &group_rule)
        };
        let suggestion = if !own.is_empty() {
            let mut suggestion = Suggestion::new(
                Status::Resolved,
                own.clone(),
                own.clone(),
                "registration",
                reference_rule.rules.clone(),
            );
            suggestion.portaria_check = Some(check_against_portaria(own, &reference_rule));
            suggestion
        } else if dose_group {
            if own_rules.is_empty() {
                reference_rule.clone()
            } else {
                let mut candidates = reference_rule.types.clone();
                candidates.extend(reference_rule.candidate_types.iter().cloned());
                Suggestion::new(
                    Status::ByPresentation,
                    Types::new(),
                    candidates,
                    "portaria_344_dose",
                    group_rule.rules.clone(),
                )
            }
        } else if !items.is_empty()
            && registration.signals.prescription_exempt
            && group_rule.basis == retention::BASIS
        {
            // The registration sold without prescription of a group that is `RET`
            // by the norm (a group mixed with registrations under prescription):
            // its brand gets the rule of its own registration, as `medicines` does.
            retention_rule(portaria_base.clone(), &items, &[registration.signals])
        } else {
            group_rule.clone()
        };
        if let Some(check) = &suggestion.portaria_check
            && check.result == "differs"
        {
            differs.push(serde_json::json!({
                "registration": registration.id,
                "indicated": types_json(own),
                "expected": types_json(&check.expected),
                "candidate_types": types_json(&check.candidate_types),
                "rules": check.rules,
            }));
        }
        let own_lists = string_set(&registration.row["portaria_344_lists"]);
        if !own_lists.is_empty() && own_lists != lists {
            divergent_lists.push(serde_json::json!({
                "registration": registration.id,
                "indicated": lists_json(&own_lists),
                "expected": lists_json(&lists),
            }));
        }
        members.push(MemberFacts {
            registration: member.registration,
            declared: own.clone(),
            suggestion,
        });
    }

    let name = builder.title.clone().unwrap_or_else(|| {
        substances
            .iter()
            .map(|substance| substance.display_name())
            .collect::<Vec<_>>()
            .join(" + ")
    });
    GroupFacts {
        id,
        key,
        name,
        builder,
        registrations,
        dcb_complete,
        substances: substances_json,
        lists,
        group_rule,
        group_suggestion,
        keys,
        aggregates,
        presentation_rules,
        presentation_suggestions,
        members,
        indicated,
        disagree,
        differs,
        divergent_lists,
    }
}

/// The text of each canonical form for the whole catalog (ADR 0007, decision 6):
/// among the texts of the forms of the presentations and of the registrations
/// that read as the form, the mixed-case ones if there is any (else the ones in
/// capitals, as they came); a text with an abbreviation (`p/`) gives way to a
/// spelled-out text of the same words (`para`), even a less frequent one; then
/// the most frequent text, a tie going to the order of the text. The label is
/// always a text of the source, never an expansion. The unknown form has no text.
pub(crate) fn form_labels<'a>(
    rows: impl IntoIterator<Item = &'a Value>,
    forms: &FormRules,
) -> HashMap<String, String> {
    let mut counts: HashMap<String, HashMap<String, usize>> = HashMap::new();
    let mut see = |text: &str| {
        // The label is published in every group of the form. The forms of a
        // registration are checked by the caps, but the text of a presentation
        // and the rows of the other catalog are not: a text over the cap of a
        // value, or with a control character, is never a candidate.
        if text.len() > MAX_VALUE_BYTES || text.chars().any(char::is_control) {
            return;
        }
        let canonical = forms.canonical(text);
        if !canonical.is_empty() && canonical != UNKNOWN_FORM {
            *counts
                .entry(canonical)
                .or_default()
                .entry(text.to_string())
                .or_default() += 1;
        }
    };
    for row in rows {
        for text in string_set(&row["physical_forms"]) {
            see(&text);
        }
        for presentation in row["presentations"].as_array().into_iter().flatten() {
            if let Some(text) = presentation["physical_form"].as_str() {
                see(text);
            }
        }
    }
    counts
        .into_iter()
        .filter_map(|(canonical, found)| {
            let mixed_case = found.keys().any(|text| *text != text.to_uppercase());
            let candidates = found
                .into_iter()
                .filter(|(text, _)| !mixed_case || *text != text.to_uppercase())
                .collect::<Vec<_>>();
            // The keys that have a spelled-out text: the abbreviated ones of the
            // same key are not candidates.
            let spelled_out = candidates
                .iter()
                .filter(|(text, _)| !forms.is_abbreviated(text))
                .map(|(text, _)| forms.spelled_out_key(text))
                .collect::<HashSet<_>>();
            candidates
                .into_iter()
                .filter(|(text, _)| {
                    !forms.is_abbreviated(text)
                        || !spelled_out.contains(&forms.spelled_out_key(text))
                })
                .min_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)))
                .map(|(text, _)| (canonical, text))
        })
        .collect()
}

/// A package of a dose while its offers are being collected.
struct PackageBuilder {
    /// `None` when the description gives no number.
    reading: Option<Reading>,
    hospital_restricted: Option<bool>,
    key: String,
    offers: Vec<Value>,
    /// Registration of each offer, in the same order.
    registrations: Vec<usize>,
}

impl PackageBuilder {
    fn order(&self) -> impl Ord + '_ {
        let hospital = match self.hospital_restricted {
            Some(false) => 0,
            Some(true) => 1,
            None => 2,
        };
        (
            self.reading.is_none(),
            self.reading.map(|reading| reading.unit),
            self.reading.map(|reading| reading.total()),
            self.reading.map(|reading| reading.containers),
            hospital,
            &self.key,
        )
    }

    fn to_json(&self) -> Value {
        let mut json = match &self.reading {
            Some(reading) => serde_json::json!({
                "containers": reading.containers,
                "quantity": reading.quantity.to_json(),
                "unit": reading.unit.as_str(),
                "total": reading.total().to_json(),
                "label": reading.label(),
            }),
            None => serde_json::json!({
                "containers": null,
                "quantity": null,
                "unit": null,
                "total": null,
                "label": null,
            }),
        };
        json["key"] = self.key.clone().into();
        json["hospital_restricted"] = self.hospital_restricted.into();
        json["offers"] = self.offers.clone().into();
        json
    }
}

/// A dose a brand offers, with the packages of the brand in it.
struct BrandDose {
    concentration_key: String,
    suggestion: Value,
    packages: Vec<String>,
}

/// The group in the layout of ADR 0007: doses with packages and offers for the
/// screen, the brands, and the audit.
fn render(
    facts: &GroupFacts,
    form_labels: &HashMap<String, String>,
    catalog: &str,
    package_rules: &PackageRules,
    summary: &mut Summary,
) -> Value {
    let registrations = facts.registrations;
    let builder = facts.builder;
    let member_of = facts
        .members
        .iter()
        .enumerate()
        .map(|(position, member)| (member.registration, position))
        .collect::<HashMap<_, _>>();
    let mut brand_doses: Vec<Vec<BrandDose>> = facts.members.iter().map(|_| Vec::new()).collect();

    // Only a brand with an offer in the group is a manufacturer to prescribe from.
    let mut manufacturers = BTreeSet::new();
    let mut doses_json = Vec::with_capacity(facts.keys.len());
    for key in &facts.keys {
        let aggregate = &facts.aggregates[key];
        let mut packages: Vec<PackageBuilder> = Vec::new();
        let mut position_of: HashMap<String, usize> = HashMap::new();
        for &(registration, presentation) in &aggregate.items {
            let brand = &registrations[registration];
            let item = &brand.presentations()[presentation];
            if let Some(manufacturer) = brand.row["manufacturer"]
                .as_str()
                .filter(|text| !text.is_empty())
            {
                manufacturers.insert(manufacturer.to_string());
            }
            let hospital_restricted = hospital_restricted(&item["hospital_restricted"]);
            let reading = match read(
                item["description"].as_str().unwrap_or_default(),
                package_rules,
            ) {
                Ok(reading) => Some(reading.canonical()),
                Err(reason) => {
                    summary.offers_without_number += 1;
                    match reason {
                        Unread::NoNumber => summary.unread_no_number += 1,
                        Unread::Kit => summary.unread_kit += 1,
                        Unread::NoPackaging => summary.unread_no_packaging += 1,
                        Unread::Overflow => summary.unread_overflow += 1,
                    }
                    None
                }
            };
            let package_key = format!(
                "{}{}",
                reading.map_or_else(|| "SEM QUANTIDADE".to_string(), |reading| reading.key()),
                match hospital_restricted {
                    Some(false) => "",
                    Some(true) => "|HOSPITALAR",
                    None => "|HOSPITALAR DESCONHECIDO",
                }
            );
            let at = *position_of.entry(package_key.clone()).or_insert_with(|| {
                packages.push(PackageBuilder {
                    reading,
                    hospital_restricted,
                    key: package_key,
                    offers: Vec::new(),
                    registrations: Vec::new(),
                });
                packages.len() - 1
            });
            packages[at].offers.push(serde_json::json!({
                "registration": brand.id,
                "brand": brand.row["name"],
                "manufacturer": brand.row["manufacturer"],
                "registration_number": item["registration_number"],
                "ean": item["ean"],
                "ggrem": item["ggrem"],
                "description": item["description"],
                "expanded_description": item["expanded_description"],
                "physical_form": item["physical_form"],
                "hospital_restricted": hospital_restricted,
                "pmc": item["pmc"],
            }));
            packages[at].registrations.push(registration);
        }
        packages.sort_by(|a, b| a.order().cmp(&b.order()));
        summary.packages += packages.len();

        for package in &packages {
            let mut seen = HashSet::new();
            for &registration in &package.registrations {
                if !seen.insert(registration) {
                    continue;
                }
                let member = member_of[&registration];
                let doses = &mut brand_doses[member];
                if doses
                    .last()
                    .is_none_or(|dose| dose.concentration_key != *key)
                {
                    // A brand without a declared type under a dose rule is decided by
                    // the rule of the dose it offers.
                    let own = &facts.members[member].suggestion;
                    let decision = if own.status == Status::ByPresentation {
                        facts.presentation_rules[key].decision_json()
                    } else {
                        own.decision_json()
                    };
                    doses.push(BrandDose {
                        concentration_key: key.clone(),
                        suggestion: decision,
                        packages: Vec::new(),
                    });
                }
                if let Some(dose) = doses.last_mut() {
                    dose.packages.push(package.key.clone());
                }
            }
        }

        doses_json.push(serde_json::json!({
            "concentration": aggregate.display,
            "concentration_key": key,
            "sncr_suggestion": facts.presentation_suggestions[key].decision_json(),
            "registrations": aggregate
                .registrations
                .iter()
                .map(|&registration| registrations[registration].id)
                .collect::<BTreeSet<_>>(),
            "packages": packages.iter().map(PackageBuilder::to_json).collect::<Vec<_>>(),
        }));
    }

    let mut tarjas = BTreeSet::new();
    let mut brands_json = Vec::with_capacity(facts.members.len());
    let mut audit_brands = Vec::with_capacity(facts.members.len());
    for (member, doses) in facts.members.iter().zip(brand_doses) {
        let registration = &registrations[member.registration];
        let row = registration.row;
        tarjas.extend(string_set(&row["tarja"]));
        brands_json.push(serde_json::json!({
            "source_identifier": row["source_identifier"],
            "regulatory_identifier": row["regulatory_identifier"],
            "name": row["name"],
            "manufacturer": row["manufacturer"],
            "manufacturer_cnpj": row["manufacturer_cnpj"],
            "regulatory_category": row["regulatory_category"],
            "reference": row["reference"],
            "tarja": row["tarja"],
            "therapeutic_classes": row["therapeutic_classes"],
            "regulatory_restrictions": row["regulatory_restrictions"],
            "synonyms": row["synonyms"],
            // No dose in the group: the physician gives the dose and the package.
            "free_entry": doses.is_empty(),
            "sncr_suggestion": member.suggestion.decision_json(),
            "doses": doses
                .iter()
                .map(|dose| serde_json::json!({
                    "concentration_key": dose.concentration_key,
                    "sncr_suggestion": dose.suggestion,
                    "packages": dose.packages,
                }))
                .collect::<Vec<_>>(),
        }));
        audit_brands.push(serde_json::json!({
            "source_identifier": row["source_identifier"],
            "declared_prescription_types": types_json(&member.declared),
            "sncr_prescription_types": row["sncr_prescription_types"],
            "portaria_344_lists": row["portaria_344_lists"],
            "sncr_suggestion": member.suggestion.evidence_json(),
            "unassigned_presentations": registration
                .unassigned
                .iter()
                .map(|&index| registration.presentations()[index]["description"].clone())
                .collect::<Vec<_>>(),
        }));
    }

    let audit_doses = facts
        .keys
        .iter()
        .map(|key| {
            serde_json::json!({
                "concentration_key": key,
                "source_concentrations": facts.aggregates[key].texts,
                "portaria_rule": facts.presentation_rules[key].to_json(),
                "sncr_suggestion": facts.presentation_suggestions[key].evidence_json(),
            })
        })
        .collect::<Vec<_>>();
    let indicated_json = facts
        .indicated
        .iter()
        .map(|(types, ids)| {
            serde_json::json!({"types": types_json(types), "count": ids.len(), "registrations": ids})
        })
        .collect::<Vec<_>>();
    let form_label = if builder.form == UNKNOWN_FORM {
        None
    } else {
        form_labels.get(&builder.form)
    };
    if form_label.is_none() {
        summary.groups_without_form_label += 1;
    }
    serde_json::json!({
        "id": facts.id,
        "catalog": catalog,
        "key": facts.key,
        "name": facts.name,
        "form": builder.form,
        "form_label": form_label,
        "source_forms": builder.source_forms,
        "dcb_complete": facts.dcb_complete,
        "substances": facts.substances,
        "portaria_344_lists": lists_json(&facts.lists),
        // No offer in the group: the physician gives the dose and the package.
        "free_entry": facts.keys.is_empty(),
        "summary": {
            "manufacturers": manufacturers,
            "doses": facts.keys.iter().map(|key| facts.aggregates[key].display.clone()).collect::<Vec<_>>(),
            "tarjas": tarjas,
            "sncr_suggestion": facts.group_suggestion.decision_json(),
        },
        "doses": doses_json,
        "brands": brands_json,
        "audit": {
            "portaria_rule": facts.group_rule.to_json(),
            "sncr_suggestion": facts.group_suggestion.evidence_json(),
            "doses": audit_doses,
            "brands": audit_brands,
            "divergences": {
                "has_divergence": facts.has_divergence(),
                "sncr_types": {
                    "indicated": indicated_json,
                    "registrations_disagree": facts.disagree,
                    "differs_from_portaria": facts.differs,
                },
                "portaria_344_lists": {"divergent": facts.divergent_lists},
            },
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp_root(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("catalogo-clinical-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("references")).unwrap();
        root
    }

    fn repository_root() -> &'static Path {
        Path::new(env!("CARGO_MANIFEST_DIR"))
    }

    #[test]
    fn hospital_restriction_flag_is_copied_when_it_is_a_boolean() {
        use serde_json::json;
        assert_eq!(hospital_restricted(&json!(true)), Some(true));
        assert_eq!(hospital_restricted(&json!(false)), Some(false));
        // Anything else is unknown, never guessed: the CMED text is read by
        // `medicines`, not here.
        assert_eq!(hospital_restricted(&Value::Null), None);
        assert_eq!(hospital_restricted(&json!("S")), None);
        assert_eq!(hospital_restricted(&json!("Sim")), None);
        assert_eq!(hospital_restricted(&json!("")), None);
        assert_eq!(hospital_restricted(&json!(1)), None);
    }

    #[test]
    fn missing_rules_file_names_its_path() {
        let root = temp_root("missing");
        let error = load_rules(&root).unwrap_err().to_string();
        assert!(
            error.contains("references/clinical_medicines.json"),
            "{error}"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unsupported_schema_and_entries_without_reason_are_rejected() {
        let root = temp_root("invalid");
        let file = root.join(RULES_FILE);
        fs::write(&file, r#"{"schema_version": 3}"#).unwrap();
        let error = load_rules(&root).unwrap_err().to_string();
        assert!(error.contains("schema_version"), "{error}");

        let valid = fs::read_to_string(repository_root().join(RULES_FILE)).unwrap();
        let mut json: Value = serde_json::from_str(&valid).unwrap();
        json["form_tokens_ignored"][0]["reason"] = Value::String("  ".into());
        fs::write(&file, serde_json::to_vec(&json).unwrap()).unwrap();
        let error = load_rules(&root).unwrap_err().to_string();
        assert!(error.contains("form_tokens_ignored"), "{error}");
        assert!(error.contains("reason"), "{error}");

        fs::write(&file, "not json").unwrap();
        assert!(load_rules(&root).unwrap_err().to_string().contains("JSON"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn repository_rules_load_and_canonicalize_forms() {
        let rules = load_rules(repository_root()).unwrap();
        let forms = rules.forms();
        assert_eq!(forms.canonical("Comprimido Simples"), "COMPRIMIDO");
        assert_eq!(forms.canonical("CAPSULA GELATINOSA DURA"), "CAPSULA DURA");
        assert_eq!(
            forms.canonical("SOLUCAO P DILUICAO INJETAVEL"),
            "SOLUCAO PARA DILUICAO INJETAVEL"
        );
        assert_eq!(
            forms.canonical("PO LIOFILO INJETAVEL"),
            "PO LIOFILIZADO INJETAVEL"
        );
        // Distinct spellings of the source stay in distinct groups.
        assert_ne!(forms.canonical("SOLUCAO"), forms.canonical("SOLUCAO ORAL"));
    }

    #[test]
    fn repository_rules_mark_p_as_the_only_abbreviation_of_the_form_texts() {
        let rules = load_rules(repository_root()).unwrap();
        let forms = rules.forms();
        assert!(forms.is_abbreviated("Solução p/ Infusão"));
        assert!(!forms.is_abbreviated("Solução para Infusão"));
        assert_eq!(
            forms.spelled_out_key("Solução p/ Diluição p/ Infusão"),
            forms.spelled_out_key("Solução Para Diluição para Infusão")
        );
        // Only the abbreviations are spelled out, not the other replacements.
        assert_ne!(
            forms.spelled_out_key("PO LIOFILO INJETAVEL"),
            forms.spelled_out_key("PO LIOFILIZADO INJETAVEL")
        );
    }

    #[test]
    fn an_abbreviation_flag_that_is_not_a_boolean_is_refused_naming_file_and_entry() {
        for wrong in [
            serde_json::json!("true"),
            serde_json::json!(1),
            serde_json::json!(null),
        ] {
            let error = rules_error_after("abbreviation-type", |json| {
                json["form_token_replacements"][1]["abbreviation"] = wrong.clone();
            });
            assert!(error.contains("clinical_medicines.json"), "{error}");
            assert!(error.contains("form_token_replacements"), "{error}");
            assert!(error.contains("entrada 2"), "{error}");
            assert!(error.contains("abbreviation"), "{error}");
        }
        // Absent and `false` are valid: only `true` marks an abbreviation.
        for flag in [None, Some(false)] {
            let root = temp_root("abbreviation-valid");
            let mut json: Value =
                serde_json::from_slice(&fs::read(repository_root().join(RULES_FILE)).unwrap())
                    .unwrap();
            let entry = &mut json["form_token_replacements"][1];
            match flag {
                Some(flag) => entry["abbreviation"] = flag.into(),
                None => {
                    entry.as_object_mut().unwrap().remove("abbreviation");
                }
            }
            fs::write(root.join(RULES_FILE), serde_json::to_vec(&json).unwrap()).unwrap();
            let rules = load_rules(&root).unwrap();
            fs::remove_dir_all(root).unwrap();
            assert!(!rules.forms().is_abbreviated("Pomada Dermatológica"));
        }
    }

    fn rules_error_after(name: &str, change: impl FnOnce(&mut Value)) -> String {
        let root = temp_root(name);
        let valid = fs::read_to_string(repository_root().join(RULES_FILE)).unwrap();
        let mut json: Value = serde_json::from_str(&valid).unwrap();
        change(&mut json);
        fs::write(root.join(RULES_FILE), serde_json::to_vec(&json).unwrap()).unwrap();
        let error = load_rules(&root).unwrap_err().to_string();
        fs::remove_dir_all(root).unwrap();
        error
    }

    #[test]
    fn package_tables_load_from_the_repository_rules() {
        use crate::package::Unit;
        let rules = load_rules(repository_root()).unwrap();
        let packages = rules.packages();
        for container in ["CT", "CX", "FA", "SER", "CARP", "CANETAS", "ENVOL"] {
            assert!(packages.is_container(container), "{container}");
        }
        assert!(!packages.is_container("ML"));
        assert!(!packages.is_container("XYZ"));
        assert_eq!(packages.unit("ML"), Some(Unit::Milliliter));
        assert_eq!(packages.unit("ML").map(Unit::as_str), Some("mL"));
        assert_eq!(packages.unit("DOSES").map(Unit::as_str), Some("dose"));
        assert_eq!(
            packages.unit("ACION").map(Unit::as_str),
            Some("acionamento")
        );
        assert_eq!(packages.unit("JATOS").map(Unit::as_str), Some("jato"));
        assert_eq!(packages.unit("EMB").map(Unit::as_str), Some("unidade"));
        assert_eq!(packages.unit("CT"), None);
        assert_eq!(packages.unit("XYZ"), None);
    }

    #[test]
    fn schema_version_1_is_refused_with_the_file_path() {
        let error = rules_error_after("rules-1", |json| json["schema_version"] = 1.into());
        assert!(
            error.contains("references/clinical_medicines.json"),
            "{error}"
        );
        assert!(error.contains("schema_version 1"), "{error}");
        assert!(error.contains("esperado 2"), "{error}");
    }

    #[test]
    fn package_entries_need_a_reason_a_normalized_code_and_a_known_unit() {
        let error = rules_error_after("rules-2", |json| {
            json["package_containers"][0]["reason"] = " ".into();
        });
        assert!(error.contains("package_containers"), "{error}");
        assert!(error.contains("reason"), "{error}");

        let error = rules_error_after("rules-3", |json| {
            json["package_containers"][0]["code"] = "ct".into();
        });
        assert!(error.contains("package_containers"), "{error}");
        assert!(error.contains("normalizado"), "{error}");

        let error = rules_error_after("rules-4", |json| {
            json["package_units"][0]["unit"] = "litro".into();
        });
        assert!(error.contains("package_units"), "{error}");
        assert!(error.contains("litro"), "{error}");

        let error = rules_error_after("rules-5", |json| {
            json.as_object_mut().unwrap().remove("package_units");
        });
        assert!(error.contains("package_units"), "{error}");
    }

    #[test]
    fn a_code_cannot_be_both_a_container_and_a_unit_or_be_repeated() {
        let error = rules_error_after("rules-6", |json| {
            json["package_units"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!(
                    {"code": "CT", "unit": "unidade", "reason": "test"}
                ));
        });
        assert!(error.contains("CT"), "{error}");
        assert!(error.contains("recipiente"), "{error}");

        let error = rules_error_after("rules-7", |json| {
            json["package_containers"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!(
                    {"code": "FA", "reason": "test"}
                ));
        });
        assert!(error.contains("FA"), "{error}");
        assert!(error.contains("repetido"), "{error}");
    }

    // Fixtures of the registrations, the DCB and the Portaria 344.

    const RCE_TEXT: &str = "Venda Sob Receita de Controle Especial";
    const NRA_TEXT: &str = "Venda Sob Prescrição Médica Sujeita a Notificação de Receita \"A\"";
    const RET_TEXT: &str = "Venda sob prescrição médica com retenção de receita";

    fn list(code: &str, entries: &[&str]) -> Value {
        serde_json::json!({
            "code": code,
            "is_active": true,
            "entries": entries.iter().map(|name| serde_json::json!({"name": name})).collect::<Vec<_>>(),
            "addenda": [{"text": "os sais das substâncias enumeradas acima"}],
        })
    }

    fn classifier() -> PortariaClassifier {
        PortariaClassifier::new(&[
            list("C1", &["escitalopram", "buspirona"]),
            list("A2", &["tramadol", "codeína"]),
            list("B1", &["fenobarbital"]),
            list("C3", &["lenalidomida"]),
            list("A1", &["oxicodona"]),
        ])
    }

    fn dcb_row(number: &str, name: &str, lists: &[&str]) -> Value {
        serde_json::json!({"dcb_number": number, "name": name, "cas": "1-1-1",
            "classification": "IFA", "portaria_344_lists": lists})
    }

    fn dcb() -> Vec<Value> {
        vec![
            dcb_row("3513", "oxalato de escitalopram", &["C1"]),
            dcb_row("812", "cloridrato de buspirona", &["C1"]),
            dcb_row("3980", "cloridrato de tramadol", &["A2"]),
            dcb_row("2900", "paracetamol", &[]),
            dcb_row("2050", "fenobarbital", &["B1"]),
            dcb_row("100", "amoxicilina", &[]),
            // C2 only to exercise a topical route (the IN 360/2025 gives it RET).
            dcb_row("37", "clindamicina", &["C2"]),
            dcb_row("4100", "lenalidomida", &["C3"]),
            dcb_row("5000", "cloridrato de oxicodona", &["A1"]),
            dcb_row("2557", "fosfato de codeína", &["A2"]),
            dcb_row("10802", "fosfato de codeína hemi-hidratado", &["A2"]),
        ]
    }

    #[allow(clippy::too_many_arguments)]
    fn medicine(
        id: &str,
        name: &str,
        ingredients: &str,
        forms: &[&str],
        restrictions: &[&str],
        lists: &[&str],
        published: &[&str],
        presentations: &[(&str, &str)],
    ) -> Value {
        let presentations = presentations
            .iter()
            .map(|(concentration, form)| {
                serde_json::json!({
                    "concentration": if concentration.is_empty() { Value::Null } else { (*concentration).into() },
                    "physical_form": if form.is_empty() { Value::Null } else { (*form).into() },
                    "registration_number": format!("{id}-{concentration}"),
                    "description": format!("{concentration} {form}"),
                    "hospital_restricted": false,
                    "pmc": {"without_taxes": 125, "icms_18": 150, "icms_12": null},
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({
            "source_identifier": id,
            "regulatory_identifier": id.trim_start_matches("registration:"),
            "name": name,
            "manufacturer": "FABRICANTE",
            "manufacturer_cnpj": "1",
            "regulatory_status": "Ativo",
            "regulatory_category": "Genérico",
            "reference": "",
            "tarja": ["Vermelha"],
            "therapeutic_classes": [],
            "regulatory_restrictions": restrictions,
            "portaria_344_lists": lists,
            "sncr_prescription_types": published,
            "physical_forms": forms,
            "active_ingredients": ingredients,
            "presentations": presentations,
            "indications": "dropped by the projection",
        })
    }

    /// The groups of the rows in the layout of ADR 0007.
    fn groups_of(rows: &[Value]) -> Vec<Value> {
        build_with(rows).groups
    }

    /// The groups of the rows read back in the layout that `master` published
    /// before ADR 0007 (`presentations`, `items`, `registrations`, the whole
    /// `sncr_suggestion` in each scope). The behavior tests of the grouping and of
    /// the suggestion keep their expected values and read them through this view:
    /// what the new layout publishes must hold everything the old one held.
    fn legacy_groups_of(rows: &[Value]) -> Vec<Value> {
        groups_of(rows).iter().map(legacy_view).collect()
    }

    fn merged(decision: &Value, evidence: &Value) -> Value {
        let mut whole = decision.as_object().unwrap().clone();
        whole.extend(evidence.as_object().unwrap().clone());
        Value::Object(whole)
    }

    fn legacy_view(group: &Value) -> Value {
        let audit = &group["audit"];
        let evidence_of = |scope: &Value| -> Value { scope["sncr_suggestion"].clone() };
        let audit_dose = |key: &Value| -> &Value {
            audit["doses"]
                .as_array()
                .unwrap()
                .iter()
                .find(|dose| dose["concentration_key"] == *key)
                .unwrap()
        };
        let presentations = group["doses"]
            .as_array()
            .unwrap()
            .iter()
            .map(|dose| {
                let audited = audit_dose(&dose["concentration_key"]);
                let items = dose["packages"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|package| package["offers"].as_array().unwrap().clone())
                    .map(|mut offer| {
                        let object = offer.as_object_mut().unwrap();
                        object.remove("brand");
                        object.remove("manufacturer");
                        Value::Object(object.clone())
                    })
                    .collect::<Vec<_>>();
                serde_json::json!({
                    "concentration": dose["concentration"],
                    "concentration_key": dose["concentration_key"],
                    "portaria_rule": audited["portaria_rule"],
                    "sncr_suggestion": merged(&dose["sncr_suggestion"], &evidence_of(audited)),
                    "registrations": dose["registrations"],
                    "items": items,
                })
            })
            .collect::<Vec<_>>();
        let registrations = group["brands"]
            .as_array()
            .unwrap()
            .iter()
            .zip(audit["brands"].as_array().unwrap())
            .map(|(brand, audited)| {
                assert_eq!(brand["source_identifier"], audited["source_identifier"]);
                let mut concentrations = Vec::new();
                for dose in brand["doses"].as_array().unwrap() {
                    let published = presentations
                        .iter()
                        .find(|presentation| {
                            presentation["concentration_key"] == dose["concentration_key"]
                        })
                        .unwrap();
                    if let Some(text) = published["concentration"].as_str() {
                        concentrations.push(Value::from(text));
                    }
                }
                let mut legacy = brand.as_object().unwrap().clone();
                legacy.remove("doses");
                // Fields of the format of ADR 0008, absent from the layout read here.
                legacy.remove("free_entry");
                legacy.remove("synonyms");
                legacy.insert(
                    "sncr_suggestion".into(),
                    merged(&brand["sncr_suggestion"], &evidence_of(audited)),
                );
                for field in [
                    "declared_prescription_types",
                    "sncr_prescription_types",
                    "portaria_344_lists",
                    "unassigned_presentations",
                ] {
                    legacy.insert(field.into(), audited[field].clone());
                }
                legacy.insert("concentrations".into(), concentrations.into());
                Value::Object(legacy)
            })
            .collect::<Vec<_>>();
        serde_json::json!({
            "id": group["id"],
            "key": group["key"],
            "name": group["name"],
            "form": group["form"],
            "form_label": group["form_label"],
            "source_forms": group["source_forms"],
            "dcb_complete": group["dcb_complete"],
            "substances": group["substances"],
            "portaria_344_lists": group["portaria_344_lists"],
            "portaria_rule": audit["portaria_rule"],
            "sncr_suggestion": merged(&group["summary"]["sncr_suggestion"], &evidence_of(audit)),
            "presentations": presentations,
            "registrations": registrations,
            "divergences": audit["divergences"],
        })
    }

    fn build_with(rows: &[Value]) -> Built {
        let rules = load_rules(repository_root()).unwrap();
        let inputs = rows.iter().filter_map(project).collect::<Vec<_>>();
        build(&inputs, &dcb(), &classifier(), &rules).unwrap()
    }

    fn group<'a>(groups: &'a [Value], key: &str) -> &'a Value {
        groups
            .iter()
            .find(|group| group["key"] == key)
            .unwrap_or_else(|| {
                panic!(
                    "no group {key}; have {:?}",
                    groups.iter().map(|group| &group["key"]).collect::<Vec<_>>()
                )
            })
    }

    fn presentation<'a>(group: &'a Value, key: &str) -> &'a Value {
        group["presentations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|presentation| presentation["concentration_key"] == key)
            .unwrap_or_else(|| panic!("no presentation {key}"))
    }

    fn registration<'a>(group: &'a Value, id: &str) -> &'a Value {
        group["registrations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|registration| registration["source_identifier"] == id)
            .unwrap_or_else(|| panic!("no registration {id}"))
    }

    fn vote_json(types: &[&str], count: u64, declared: u64, fallback: u64, matches: bool) -> Value {
        serde_json::json!({"types": types, "count": count, "declared": declared,
            "portaria_fallback": fallback, "matches_portaria": matches})
    }

    fn counts_json(registrations: u64, with: u64, without: u64, fallback: u64) -> Value {
        serde_json::json!({"registrations": registrations, "with_type": with,
            "without_type": without, "portaria_fallback": fallback})
    }

    fn escitalopram_rows() -> Vec<Value> {
        let tablet = "COMPRIMIDO REVESTIDO";
        let ingredient = "oxalato de escitalopram";
        vec![
            medicine(
                "registration:a",
                "ESCITA A",
                ingredient,
                &[tablet],
                &[RCE_TEXT],
                &["C1"],
                &["RCE"],
                &[
                    ("10 MG", "Comprimido Revestido"),
                    ("20 MG", "Comprimido Revestido"),
                ],
            ),
            medicine(
                "registration:b",
                "ESCITA B",
                ingredient,
                &[tablet],
                &[RET_TEXT],
                &["C1"],
                &["RCE"],
                &[("10 MG", "Comprimido Revestido")],
            ),
            medicine(
                "registration:c",
                "LEXAPRASS",
                ingredient,
                &[tablet],
                &[NRA_TEXT],
                &["C1"],
                &["NRA"],
                &[("20  MG", "Comprimido Revestido")],
            ),
            medicine(
                "registration:d",
                "ESCITA SOL D",
                ingredient,
                &["SOLUCAO"],
                &[NRA_TEXT],
                &["C1"],
                &["NRA"],
                &[("20 MG/ML", "Solução")],
            ),
            medicine(
                "registration:e",
                "ESCITA SOL E",
                ingredient,
                &["SOLUCAO"],
                &[RET_TEXT],
                &["C1"],
                &["RCE"],
                &[("20 MG/ML", "Solução")],
            ),
        ]
    }

    #[test]
    fn escitalopram_forms_one_group_and_suggests_rce_by_the_portaria_tiebreak() {
        let groups = legacy_groups_of(&escitalopram_rows());
        let tablet = group(&groups, "dcb:3513|COMPRIMIDO REVESTIDO");
        assert_eq!(tablet["id"].as_str().unwrap().len(), 3 + 16);
        assert_eq!(tablet["name"], "oxalato de escitalopram");
        assert_eq!(tablet["form_label"], "Comprimido Revestido");
        assert_eq!(tablet["dcb_complete"], true);
        assert_eq!(tablet["substances"][0]["dcb_number"], "3513");
        assert_eq!(tablet["substances"][0]["match"], "exact");
        assert_eq!(tablet["portaria_344_lists"], serde_json::json!(["C1"]));
        let rule = &tablet["portaria_rule"];
        assert_eq!(rule["status"], "resolved");
        assert_eq!(rule["types"], serde_json::json!(["RCE"]));
        assert_eq!(rule["rules"], serde_json::json!(["C1"]));

        let suggestion = &tablet["sncr_suggestion"];
        assert_eq!(suggestion["types"], serde_json::json!(["RCE"]));
        assert_eq!(suggestion["basis"], "registrations_portaria_tiebreak");
        assert_eq!(
            suggestion["votes"],
            serde_json::json!([
                vote_json(&["RCE"], 2, 1, 1, true),
                vote_json(&["NRA"], 1, 1, 0, false)
            ])
        );
        assert_eq!(suggestion["counts"], counts_json(3, 2, 1, 1));
        assert_eq!(suggestion["portaria_check"]["result"], "agrees");
        // Without a dose rule the presentations take the suggestion of the group.
        for key in ["10MG", "20MG"] {
            assert_eq!(
                presentation(tablet, key)["sncr_suggestion"],
                *suggestion,
                "{key}"
            );
        }
        assert_eq!(presentation(tablet, "20MG")["concentration"], "20 MG");

        let a = registration(tablet, "registration:a");
        assert_eq!(a["declared_prescription_types"], serde_json::json!(["RCE"]));
        assert_eq!(a["sncr_suggestion"]["basis"], "registration");
        assert_eq!(a["sncr_suggestion"]["portaria_check"]["result"], "agrees");
        // Only the restriction text is a declared type: the published type is audit data.
        let b = registration(tablet, "registration:b");
        assert_eq!(b["declared_prescription_types"], serde_json::json!([]));
        assert_eq!(b["sncr_prescription_types"], serde_json::json!(["RCE"]));
        assert_eq!(b["sncr_suggestion"]["types"], serde_json::json!(["RCE"]));
        assert_eq!(b["sncr_suggestion"]["basis"], "portaria_344_list");
        assert!(b["sncr_suggestion"].get("portaria_check").is_none());
        let c = registration(tablet, "registration:c");
        assert_eq!(c["sncr_suggestion"]["types"], serde_json::json!(["NRA"]));
        let check = &c["sncr_suggestion"]["portaria_check"];
        assert_eq!(check["result"], "differs");
        assert_eq!(check["expected"], serde_json::json!(["RCE"]));
        assert_eq!(check["rules"], serde_json::json!(["C1"]));

        let divergences = &tablet["divergences"];
        assert_eq!(divergences["has_divergence"], true);
        assert_eq!(divergences["sncr_types"]["registrations_disagree"], true);
        let differs = divergences["sncr_types"]["differs_from_portaria"]
            .as_array()
            .unwrap();
        assert_eq!(differs.len(), 1);
        assert_eq!(differs[0]["registration"], "registration:c");
        assert_eq!(differs[0]["indicated"], serde_json::json!(["NRA"]));
        let indicated = divergences["sncr_types"]["indicated"].as_array().unwrap();
        let by_types = indicated
            .iter()
            .map(|entry| (entry["types"].to_string(), entry["count"].as_u64().unwrap()))
            .collect::<Vec<_>>();
        assert_eq!(
            by_types,
            [
                ("[]".to_string(), 1),
                ("[\"NRA\"]".to_string(), 1),
                ("[\"RCE\"]".to_string(), 1)
            ]
        );
    }

    #[test]
    fn items_carry_the_hospital_restriction_as_a_boolean_or_null() {
        let mut rows = escitalopram_rows();
        rows[0]["presentations"][0]["hospital_restricted"] = true.into();
        rows[0]["presentations"][1]["hospital_restricted"] = Value::Null;
        rows[1]["presentations"][0]["hospital_restricted"] = false.into();
        let groups = legacy_groups_of(&rows);
        let tablet = group(&groups, "dcb:3513|COMPRIMIDO REVESTIDO");
        let flag = |registration: &str, description: &str| -> Value {
            tablet["presentations"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|presentation| presentation["items"].as_array().unwrap())
                .find(|item| {
                    item["registration"] == registration && item["description"] == description
                })
                .unwrap_or_else(|| panic!("no item {registration} {description}"))
                ["hospital_restricted"]
                .clone()
        };
        assert_eq!(
            flag("registration:a", "10 MG Comprimido Revestido"),
            Value::Bool(true)
        );
        assert_eq!(
            flag("registration:a", "20 MG Comprimido Revestido"),
            Value::Null
        );
        assert_eq!(
            flag("registration:b", "10 MG Comprimido Revestido"),
            Value::Bool(false)
        );
    }

    #[test]
    fn items_carry_the_pmc_object_of_the_presentation_and_no_maximum_price() {
        let groups = legacy_groups_of(&escitalopram_rows());
        let tablet = group(&groups, "dcb:3513|COMPRIMIDO REVESTIDO");
        let items = tablet["presentations"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|presentation| presentation["items"].as_array().unwrap())
            .collect::<Vec<_>>();
        assert!(!items.is_empty());
        for item in items {
            assert_eq!(
                item["pmc"],
                serde_json::json!({"without_taxes": 125, "icms_18": 150, "icms_12": null})
            );
            assert!(item.get("maximum_price").is_none());
        }
    }

    #[test]
    fn escitalopram_solution_is_a_separate_group() {
        let groups = legacy_groups_of(&escitalopram_rows());
        let solution = group(&groups, "dcb:3513|SOLUCAO");
        let suggestion = &solution["sncr_suggestion"];
        assert_eq!(suggestion["types"], serde_json::json!(["RCE"]));
        assert_eq!(suggestion["basis"], "registrations_portaria_tiebreak");
        assert_eq!(
            suggestion["votes"],
            serde_json::json!([
                vote_json(&["NRA"], 1, 1, 0, false),
                vote_json(&["RCE"], 1, 0, 1, true)
            ])
        );
        assert_eq!(suggestion["counts"], counts_json(2, 1, 1, 1));
        assert_eq!(suggestion["portaria_check"]["result"], "agrees");
        assert_eq!(
            presentation(solution, "20MG/ML")["sncr_suggestion"]["portaria_check"]["result"],
            "agrees"
        );
        let d = registration(solution, "registration:d");
        assert_eq!(d["sncr_suggestion"]["types"], serde_json::json!(["NRA"]));
        assert_eq!(d["sncr_suggestion"]["portaria_check"]["result"], "differs");
        let e = registration(solution, "registration:e");
        assert_eq!(e["sncr_suggestion"]["types"], serde_json::json!(["RCE"]));
        // A single declared type is not a disagreement between registrations.
        assert_eq!(
            solution["divergences"]["sncr_types"]["registrations_disagree"],
            false
        );
        assert_eq!(solution["divergences"]["has_divergence"], true);
    }

    #[test]
    fn group_ids_do_not_depend_on_the_order_of_the_registrations() {
        let rows = escitalopram_rows();
        let mut shuffled = rows.clone();
        shuffled.reverse();
        shuffled.swap(0, 2);
        let first = legacy_groups_of(&rows);
        let second = legacy_groups_of(&shuffled);
        assert_eq!(first, second);
        let ids = first
            .iter()
            .map(|group| group["id"].to_string())
            .collect::<BTreeSet<_>>()
            .len();
        assert_eq!(ids, first.len());
    }

    #[test]
    fn buspirone_joins_the_brand_with_declared_nra_to_the_generics() {
        let ingredient = "cloridrato de buspirona";
        let rows = [
            medicine(
                "registration:ansitec",
                "ANSITEC",
                ingredient,
                &["COMPRIMIDO SIMPLES"],
                &[NRA_TEXT],
                &["C1"],
                &["NRA"],
                &[("5 MG", "Comprimido"), ("10 MG", "Comprimido")],
            ),
            medicine(
                "registration:g1",
                "BUSPIRONA G1",
                ingredient,
                &["COMPRIMIDO"],
                &[RET_TEXT],
                &["C1"],
                &["RCE"],
                &[],
            ),
            medicine(
                "registration:g2",
                "BUSPIRONA G2",
                ingredient,
                &["COMPRIMIDO"],
                &[RET_TEXT],
                &["C1"],
                &["RCE"],
                &[],
            ),
        ];
        let groups = legacy_groups_of(&rows);
        assert_eq!(groups.len(), 1);
        let tablet = group(&groups, "dcb:812|COMPRIMIDO");
        assert_eq!(tablet["registrations"].as_array().unwrap().len(), 3);
        let suggestion = &tablet["sncr_suggestion"];
        assert_eq!(suggestion["types"], serde_json::json!(["RCE"]));
        assert_eq!(suggestion["basis"], "registrations_portaria_tiebreak");
        assert_eq!(
            suggestion["votes"],
            serde_json::json!([
                vote_json(&["RCE"], 2, 0, 2, true),
                vote_json(&["NRA"], 1, 1, 0, false)
            ])
        );
        assert_eq!(suggestion["counts"], counts_json(3, 1, 2, 2));
        assert_eq!(suggestion["portaria_check"]["result"], "agrees");
        for key in ["5MG", "10MG"] {
            let presentation = presentation(tablet, key);
            assert_eq!(presentation["sncr_suggestion"], *suggestion, "{key}");
            assert_eq!(
                presentation["registrations"],
                serde_json::json!(["registration:ansitec"])
            );
        }
        let ansitec = registration(tablet, "registration:ansitec");
        assert_eq!(ansitec["name"], "ANSITEC");
        assert_eq!(
            ansitec["sncr_suggestion"]["types"],
            serde_json::json!(["NRA"])
        );
        assert_eq!(ansitec["sncr_suggestion"]["basis"], "registration");
        assert_eq!(
            ansitec["sncr_suggestion"]["portaria_check"]["result"],
            "differs"
        );
        assert_eq!(
            ansitec["sncr_suggestion"]["portaria_check"]["expected"],
            serde_json::json!(["RCE"])
        );
        let generic = registration(tablet, "registration:g1");
        assert_eq!(
            generic["declared_prescription_types"],
            serde_json::json!([])
        );
        assert_eq!(
            generic["sncr_suggestion"]["types"],
            serde_json::json!(["RCE"])
        );
        assert_eq!(generic["sncr_suggestion"]["basis"], "portaria_344_list");
        assert!(generic["sncr_suggestion"].get("portaria_check").is_none());
        let divergences = &tablet["divergences"];
        assert_eq!(divergences["sncr_types"]["registrations_disagree"], false);
        assert_eq!(divergences["has_divergence"], true);
        assert_eq!(
            divergences["sncr_types"]["differs_from_portaria"][0]["registration"],
            "registration:ansitec"
        );
    }

    fn tramadol_rows() -> Vec<Value> {
        let tramadol = "cloridrato de tramadol";
        let capsule = "CAPSULA GELATINOSA DURA";
        let coated = "COMPRIMIDO REVESTIDO";
        vec![
            medicine(
                "registration:t1",
                "T1",
                tramadol,
                &[capsule],
                &[RET_TEXT],
                &["A2"],
                &[],
                &[("50 MG", "Cápsula Dura")],
            ),
            medicine(
                "registration:t2",
                "T2",
                tramadol,
                &[capsule],
                &[NRA_TEXT],
                &["A2"],
                &["NRA"],
                &[("50 MG", "Cápsula Dura")],
            ),
            medicine(
                "registration:t3",
                "T3",
                tramadol,
                &[capsule],
                &[RCE_TEXT],
                &["A2"],
                &["RCE"],
                &[("50 MG", "Cápsula Dura")],
            ),
            medicine(
                "registration:t4",
                "T4",
                tramadol,
                &[capsule],
                &[NRA_TEXT],
                &["A2"],
                &["NRA"],
                &[],
            ),
            medicine(
                "registration:t5",
                "T5",
                tramadol,
                &[coated],
                &[RET_TEXT],
                &["A2"],
                &[],
                &[
                    ("150 MG", "Comprimido Revestido"),
                    ("200 MG", "Comprimido Revestido"),
                ],
            ),
            medicine(
                "registration:t6",
                "T6",
                tramadol,
                &["SOLUCAO ORAL"],
                &[NRA_TEXT],
                &["A2"],
                &["NRA"],
                &[("100 MG/ML", "Solução Oral")],
            ),
            medicine(
                "registration:t7",
                "T7",
                "cloridrato de tramadol, paracetamol",
                &[coated],
                &[RET_TEXT],
                &["A2"],
                &[],
                &[("37,5 MG + 325 MG", "Comprimido Revestido")],
            ),
        ]
    }

    #[test]
    fn tramadol_capsule_is_decided_by_presentation_not_collapsed() {
        let groups = legacy_groups_of(&tramadol_rows());
        let capsule = group(&groups, "dcb:3980|CAPSULA DURA");
        assert_eq!(capsule["portaria_rule"]["status"], "by_presentation");
        assert_eq!(
            capsule["portaria_rule"]["candidate_types"],
            serde_json::json!(["NRA", "RCE"])
        );
        let suggestion = &capsule["sncr_suggestion"];
        assert_eq!(suggestion["status"], "by_presentation");
        assert_eq!(suggestion["candidate_types"], serde_json::json!(["RCE"]));
        assert_eq!(
            suggestion["votes"],
            serde_json::json!([
                vote_json(&["NRA"], 2, 2, 0, true),
                vote_json(&["RCE"], 1, 1, 0, true)
            ])
        );
        assert_eq!(suggestion["counts"], counts_json(4, 3, 1, 0));
        let fifty = presentation(capsule, "50MG");
        assert_eq!(fifty["portaria_rule"]["types"], serde_json::json!(["RCE"]));
        let fifty = &fifty["sncr_suggestion"];
        assert_eq!(fifty["types"], serde_json::json!(["RCE"]));
        assert_eq!(fifty["basis"], "registrations_portaria_tiebreak");
        assert_eq!(
            fifty["votes"],
            serde_json::json!([
                vote_json(&["RCE"], 2, 1, 1, true),
                vote_json(&["NRA"], 1, 1, 0, false)
            ])
        );
        assert_eq!(fifty["counts"], counts_json(3, 2, 1, 1));
        assert_eq!(
            registration(capsule, "registration:t2")["sncr_suggestion"]["portaria_check"]["result"],
            "differs"
        );
        assert_eq!(
            registration(capsule, "registration:t2")["sncr_suggestion"]["portaria_check"]["expected"],
            serde_json::json!(["RCE"])
        );
        assert_eq!(
            registration(capsule, "registration:t3")["sncr_suggestion"]["portaria_check"]["result"],
            "agrees"
        );
        // No presentation: compared with the indeterminate rule of the group.
        assert_eq!(
            registration(capsule, "registration:t4")["sncr_suggestion"]["portaria_check"]["result"],
            "compatible"
        );
        // "Retenção de receita" in an A2 group is no declared type: the brand follows the presentation.
        let t1 = registration(capsule, "registration:t1");
        assert_eq!(t1["declared_prescription_types"], serde_json::json!([]));
        assert_eq!(t1["sncr_suggestion"]["status"], "by_presentation");
        assert!(t1["sncr_suggestion"].get("portaria_check").is_none());
        assert_eq!(
            capsule["divergences"]["sncr_types"]["registrations_disagree"],
            true
        );
    }

    #[test]
    fn tramadol_dose_and_solution_and_association() {
        let groups = legacy_groups_of(&tramadol_rows());
        let coated = group(&groups, "dcb:3980|COMPRIMIDO REVESTIDO");
        for key in ["150MG", "200MG"] {
            let suggestion = &presentation(coated, key)["sncr_suggestion"];
            assert_eq!(suggestion["types"], serde_json::json!(["NRA"]), "{key}");
            assert_eq!(suggestion["basis"], "portaria_344_dose", "{key}");
            assert_eq!(
                suggestion["votes"],
                serde_json::json!([vote_json(&["NRA"], 1, 0, 1, true)])
            );
        }
        assert_eq!(
            coated["divergences"]["sncr_types"]["registrations_disagree"],
            false
        );

        let solution = group(&groups, "dcb:3980|SOLUCAO ORAL");
        let suggestion = &presentation(solution, "100MG/ML")["sncr_suggestion"];
        assert_eq!(suggestion["types"], serde_json::json!(["NRA"]));
        assert_eq!(suggestion["basis"], "registrations_unanimous");
        assert_eq!(suggestion["portaria_check"]["result"], "compatible");
        let t6 = registration(solution, "registration:t6");
        assert_eq!(
            t6["sncr_suggestion"]["portaria_check"]["result"],
            "compatible"
        );
        assert!(
            solution["divergences"]["sncr_types"]["differs_from_portaria"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let association = group(&groups, "dcb:2900+dcb:3980|COMPRIMIDO REVESTIDO");
        assert_eq!(association["portaria_rule"]["status"], "by_presentation");
        let item = &presentation(association, "37,5MG+325MG")["sncr_suggestion"];
        assert_eq!(item["status"], "indeterminate");
        assert_eq!(item["candidate_types"], serde_json::json!(["NRA", "RCE"]));
        assert_eq!(item["basis"], "portaria_344_dose");
        assert_eq!(item["votes"], serde_json::json!([]));
    }

    fn oxycodone(id: &str, form: &str, concentration: &str) -> Value {
        medicine(
            id,
            &id.to_uppercase(),
            "cloridrato de oxicodona",
            &[form],
            &[],
            &["A1"],
            &[],
            &[(concentration, form)],
        )
    }

    #[test]
    fn plain_oxycodone_tablets_have_no_dose_rule_and_inherit_the_group() {
        // The addendum only concerns controlled release: plain tablets are NRA at any dose.
        let groups = legacy_groups_of(&[
            oxycodone("registration:o1", "COMPRIMIDO", "10 MG"),
            oxycodone("registration:o2", "COMPRIMIDO", "80 MG"),
        ]);
        let tablet = group(&groups, "dcb:5000|COMPRIMIDO");
        assert_eq!(tablet["portaria_rule"]["status"], "resolved");
        assert_eq!(tablet["portaria_rule"]["types"], serde_json::json!(["NRA"]));
        assert_eq!(tablet["portaria_rule"]["basis"], "portaria_344_dose");
        assert_eq!(
            tablet["sncr_suggestion"]["types"],
            serde_json::json!(["NRA"])
        );
        for key in ["10MG", "80MG"] {
            let item = presentation(tablet, key);
            assert_eq!(item["portaria_rule"]["types"], serde_json::json!(["NRA"]));
            assert_eq!(item["sncr_suggestion"]["types"], serde_json::json!(["NRA"]));
            assert_eq!(item["sncr_suggestion"]["basis"], "portaria_344_dose");
        }
    }

    #[test]
    fn controlled_release_oxycodone_is_decided_by_dose_and_prolonged_release_is_not() {
        let groups = legacy_groups_of(&[
            oxycodone(
                "registration:c1",
                "COMPRIMIDO DE LIBERACAO CONTROLADA",
                "20 MG",
            ),
            oxycodone(
                "registration:c2",
                "COMPRIMIDO DE LIBERACAO CONTROLADA",
                "80 MG",
            ),
            oxycodone(
                "registration:p1",
                "COMPRIMIDO DE LIBERACAO PROLONGADA",
                "20 MG",
            ),
        ]);
        let controlled = group(&groups, "dcb:5000|COMPRIMIDO DE LIBERACAO CONTROLADA");
        assert_eq!(controlled["portaria_rule"]["status"], "by_presentation");
        assert_eq!(controlled["sncr_suggestion"]["status"], "by_presentation");
        for (key, expected) in [("20MG", "RCE"), ("80MG", "NRA")] {
            assert_eq!(
                presentation(controlled, key)["sncr_suggestion"]["types"],
                serde_json::json!([expected]),
                "{key}"
            );
        }
        let prolonged = group(&groups, "dcb:5000|COMPRIMIDO DE LIBERACAO PROLONGADA");
        assert_eq!(prolonged["portaria_rule"]["status"], "by_presentation");
        let item = presentation(prolonged, "20MG");
        assert_eq!(item["portaria_rule"]["status"], "indeterminate");
        assert_eq!(item["sncr_suggestion"]["status"], "indeterminate");
        assert_eq!(
            item["sncr_suggestion"]["candidate_types"],
            serde_json::json!(["NRA", "RCE"])
        );
    }

    #[test]
    fn registrations_without_a_type_abstain_under_an_indeterminate_rule() {
        let mut rows = tramadol_rows();
        rows.push(medicine(
            "registration:t8",
            "T8",
            "cloridrato de tramadol",
            &["SOLUCAO ORAL"],
            &[RET_TEXT],
            &["A2"],
            &[],
            &[("100 MG/ML", "Solução Oral")],
        ));
        let groups = legacy_groups_of(&rows);
        let solution = group(&groups, "dcb:3980|SOLUCAO ORAL");
        let suggestion = &presentation(solution, "100MG/ML")["sncr_suggestion"];
        assert_eq!(suggestion["types"], serde_json::json!(["NRA"]));
        assert_eq!(suggestion["basis"], "registrations_unanimous");
        assert_eq!(suggestion["counts"], counts_json(2, 1, 1, 0));
    }

    #[test]
    fn untyped_registrations_vote_no_special_recipe_under_a_rule_resolved_without_types() {
        // Lenalidomide is C3 without the thalidomide addendum: the Portaria gives no SNCR type.
        let ingredient = "lenalidomida";
        let mut rows = vec![medicine(
            "registration:rev",
            "REV",
            ingredient,
            &["CAPSULA DURA"],
            &[RCE_TEXT],
            &["C3"],
            &[],
            &[("25 MG", "Cápsula Dura")],
        )];
        for id in ["a", "b"] {
            rows.push(medicine(
                &format!("registration:{id}"),
                &id.to_uppercase(),
                ingredient,
                &["CAPSULA DURA"],
                &[],
                &["C3"],
                &[],
                &[("25 MG", "Cápsula Dura")],
            ));
        }
        let groups = legacy_groups_of(&rows);
        let capsule = group(&groups, "dcb:4100|CAPSULA DURA");
        assert_eq!(capsule["portaria_rule"]["status"], "resolved");
        assert_eq!(capsule["portaria_rule"]["types"], serde_json::json!([]));
        let suggestion = &capsule["sncr_suggestion"];
        assert_eq!(suggestion["status"], "resolved");
        assert_eq!(suggestion["types"], serde_json::json!([]));
        assert_eq!(suggestion["basis"], "registrations_portaria_tiebreak");
        assert_eq!(suggestion["portaria_check"]["result"], "agrees");
        assert_eq!(suggestion["counts"], counts_json(3, 1, 2, 2));
        assert_eq!(
            suggestion["votes"],
            serde_json::json!([
                vote_json(&[], 2, 0, 2, true),
                vote_json(&["RCE"], 1, 1, 0, false)
            ])
        );
        // The chosen brand keeps its own declared type, with the warning.
        let brand = registration(capsule, "registration:rev");
        assert_eq!(
            brand["sncr_suggestion"]["types"],
            serde_json::json!(["RCE"])
        );
        assert_eq!(
            brand["sncr_suggestion"]["portaria_check"]["result"],
            "differs"
        );
        let differs = &capsule["divergences"]["sncr_types"]["differs_from_portaria"];
        assert_eq!(differs.as_array().unwrap().len(), 1);
        assert_eq!(differs[0]["registration"], "registration:rev");
        // An untyped brand follows the rule.
        assert_eq!(
            registration(capsule, "registration:a")["sncr_suggestion"]["types"],
            serde_json::json!([])
        );
        assert_eq!(
            presentation(capsule, "25MG")["sncr_suggestion"]["types"],
            serde_json::json!([])
        );
    }

    #[test]
    fn a_presentation_without_a_dose_rule_inherits_the_suggestion_of_the_group() {
        let ingredient = "cloridrato de buspirona";
        let rows = [
            medicine(
                "registration:r",
                "R",
                ingredient,
                &["COMPRIMIDO"],
                &[RCE_TEXT],
                &["C1"],
                &["RCE"],
                &[],
            ),
            medicine(
                "registration:n",
                "N",
                ingredient,
                &["COMPRIMIDO"],
                &[NRA_TEXT],
                &["C1"],
                &["NRA"],
                &[("5 MG", "Comprimido")],
            ),
        ];
        let groups = legacy_groups_of(&rows);
        let tablet = group(&groups, "dcb:812|COMPRIMIDO");
        // The only registration that offers 5 MG declares NRA, but the type belongs to the medicine.
        assert_eq!(
            presentation(tablet, "5MG")["sncr_suggestion"]["types"],
            serde_json::json!(["RCE"])
        );
        assert_eq!(
            presentation(tablet, "5MG")["registrations"],
            serde_json::json!(["registration:n"])
        );
    }

    #[test]
    fn declared_type_comes_from_the_restriction_text_only() {
        let rows = [
            // Retention without a list is the RET type, and RET votes as a declared type.
            medicine(
                "registration:r1",
                "R1",
                "paracetamol",
                &["COMPRIMIDO"],
                &[RET_TEXT],
                &[],
                &["RET"],
                &[("500 MG", "Comprimido")],
            ),
            medicine(
                "registration:r2",
                "R2",
                "paracetamol",
                &["COMPRIMIDO"],
                &[RET_TEXT],
                &[],
                &["RET"],
                &[],
            ),
            // The text prevails even where `medicines` ignores it (B1 special).
            medicine(
                "registration:f1",
                "F1",
                "fenobarbital",
                &["COMPRIMIDO"],
                &["Notificação de Receita \"B\""],
                &["B1"],
                &["RCE"],
                &[],
            ),
            // A type published only because of the list is not a declared type.
            medicine(
                "registration:f2",
                "F2",
                "fenobarbital",
                &["COMPRIMIDO"],
                &["Venda sob prescrição médica"],
                &["B1"],
                &["RCE"],
                &[],
            ),
        ];
        let groups = legacy_groups_of(&rows);
        let amoxicillin = group(&groups, "dcb:2900|COMPRIMIDO");
        assert_eq!(amoxicillin["portaria_rule"]["status"], "none");
        assert_eq!(amoxicillin["portaria_rule"]["basis"], "no_rule");
        let r1 = registration(amoxicillin, "registration:r1");
        assert_eq!(
            r1["declared_prescription_types"],
            serde_json::json!(["RET"])
        );
        assert_eq!(
            r1["sncr_suggestion"]["portaria_check"]["result"],
            "not_applicable"
        );
        assert_eq!(
            amoxicillin["sncr_suggestion"]["types"],
            serde_json::json!(["RET"])
        );
        assert_eq!(
            amoxicillin["sncr_suggestion"]["basis"],
            "registrations_unanimous"
        );
        assert_eq!(amoxicillin["divergences"]["has_divergence"], false);

        let phenobarbital = group(&groups, "dcb:2050|COMPRIMIDO");
        let f1 = registration(phenobarbital, "registration:f1");
        assert_eq!(
            f1["declared_prescription_types"],
            serde_json::json!(["NRB"])
        );
        assert_eq!(f1["sncr_suggestion"]["portaria_check"]["result"], "differs");
        assert_eq!(
            f1["sncr_suggestion"]["portaria_check"]["expected"],
            serde_json::json!(["RCE"])
        );
        let f2 = registration(phenobarbital, "registration:f2");
        assert_eq!(f2["declared_prescription_types"], serde_json::json!([]));
        assert_eq!(f2["sncr_prescription_types"], serde_json::json!(["RCE"]));
        // The reserve gives the registration without a type the rule of the Portaria.
        assert_eq!(f2["sncr_suggestion"]["types"], serde_json::json!(["RCE"]));
    }

    #[test]
    fn only_restriction_texts_of_type_p_mention_a_prescription() {
        let table: Vec<Value> = serde_json::from_slice(
            &fs::read(repository_root().join("references/anvisa/restricao.json")).unwrap(),
        )
        .unwrap();
        let mut checked = 0;
        for entry in table {
            let text = entry["descricao"].as_str().unwrap_or_default().to_string();
            let read = restriction_text_types(&BTreeSet::from([text.clone()]));
            if !read.explicit.is_empty() || read.retention {
                assert_eq!(entry["tipoClassificacao"], "P", "{text}");
                checked += 1;
            }
        }
        assert!(checked >= 5, "the guard read {checked} prescription texts");
    }

    #[test]
    fn registrations_with_several_forms_go_to_the_group_of_each_presentation() {
        let ingredient = "oxalato de escitalopram";
        let rows = [medicine(
            "registration:m",
            "MULTI",
            ingredient,
            &["COMPRIMIDO REVESTIDO", "SOLUCAO"],
            &[],
            &["C1"],
            &[],
            &[
                ("10 MG", "Comprimido Revestido"),
                ("20 MG/ML", "Solução"),
                ("", ""),
            ],
        )];
        let built = build_with(&rows);
        let tablet = group(&built.groups, "dcb:3513|COMPRIMIDO REVESTIDO");
        let solution = group(&built.groups, "dcb:3513|SOLUCAO");
        assert_eq!(tablet["doses"].as_array().unwrap().len(), 1);
        assert_eq!(solution["doses"].as_array().unwrap().len(), 1);
        // The presentation without a form cannot choose between the two forms.
        assert_eq!(built.summary.unassigned_presentations, 1);
        assert_eq!(
            tablet["audit"]["brands"][0]["unassigned_presentations"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn presentation_forms_follow_the_form_declared_by_the_registration() {
        let rules = load_rules(repository_root()).unwrap();
        let declared = BTreeSet::from(["CAPSULA DURA".to_string()]);
        let forms = |texts: &[&str]| {
            texts
                .iter()
                .map(|text| (!text.is_empty()).then(|| rules.forms().canonical(text)))
                .collect::<Vec<_>>()
        };
        // "Cápsula" is a prefix of the only declared form.
        let (assigned, unassigned) =
            assign_presentations(&forms(&["Cápsula", "Cápsula Dura", ""]), &declared);
        assert_eq!(assigned["CAPSULA DURA"], [0, 1, 2]);
        assert!(unassigned.is_empty());
        // Two compatible forms are ambiguous: the presentation keeps its own form.
        let two = BTreeSet::from(["CAPSULA DURA".to_string(), "CAPSULA MOLE".to_string()]);
        let (assigned, _) = assign_presentations(&forms(&["Cápsula"]), &two);
        assert_eq!(assigned["CAPSULA"], [0]);
        let (assigned, unassigned) = assign_presentations(&forms(&[""]), &two);
        assert!(assigned.is_empty());
        assert_eq!(unassigned, [0]);
        // Without a declared form, the single form of the presentations is used.
        let (assigned, _) = assign_presentations(&forms(&["Comprimido", ""]), &BTreeSet::new());
        assert_eq!(assigned["COMPRIMIDO"], [0, 1]);
    }

    #[test]
    fn presentations_without_a_form_follow_the_rules_of_assignment() {
        let forms = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        let unknown = |names: &[Option<&str>]| {
            names
                .iter()
                .map(|name| name.map(str::to_string))
                .collect::<Vec<_>>()
        };
        // No form anywhere in the registration: the unknown form takes them all.
        let (assigned, unassigned) = assign_presentations(&unknown(&[None, None]), &forms(&[]));
        assert_eq!(
            assigned,
            BTreeMap::from([(UNKNOWN_FORM.to_string(), vec![0, 1])])
        );
        assert!(unassigned.is_empty());
        // One own form and none declared: the form of the presentations.
        let (assigned, unassigned) =
            assign_presentations(&unknown(&[Some("COMPRIMIDO"), None]), &forms(&[]));
        assert_eq!(
            assigned,
            BTreeMap::from([("COMPRIMIDO".to_string(), vec![0, 1])])
        );
        assert!(unassigned.is_empty());
        // Several own forms and none declared: the presentation cannot choose.
        let (assigned, unassigned) = assign_presentations(
            &unknown(&[Some("COMPRIMIDO"), Some("CAPSULA"), None]),
            &forms(&[]),
        );
        assert_eq!(assigned.len(), 2);
        assert_eq!(unassigned, vec![2]);
        // One declared form: the presentation without a form takes it.
        let (assigned, _) = assign_presentations(&unknown(&[None]), &forms(&["CAPSULA DURA"]));
        assert_eq!(
            assigned,
            BTreeMap::from([("CAPSULA DURA".to_string(), vec![0])])
        );
        // Several declared forms: it stays unassigned.
        let (assigned, unassigned) =
            assign_presentations(&unknown(&[None]), &forms(&["CAPSULA DURA", "SOLUCAO"]));
        assert!(assigned.is_empty());
        assert_eq!(unassigned, vec![0]);
    }

    #[test]
    fn a_registration_without_forms_goes_to_the_unknown_form() {
        let rows = [medicine(
            "registration:u",
            "U",
            "amoxicilina",
            &[],
            &[],
            &[],
            &[],
            &[],
        )];
        let groups = legacy_groups_of(&rows);
        assert_eq!(groups.len(), 1);
        assert_eq!(
            group(&groups, "dcb:100|NAO INFORMADA")["form_label"],
            Value::Null
        );
    }

    #[test]
    fn substances_without_a_dcb_match_are_keyed_by_name() {
        let rows = [medicine(
            "registration:x",
            "X",
            "substancia rara",
            &["COMPRIMIDO"],
            &[],
            &[],
            &[],
            &[],
        )];
        let groups = legacy_groups_of(&rows);
        let unmatched = group(&groups, "nome:SUBSTANCIA RARA|COMPRIMIDO");
        assert_eq!(unmatched["dcb_complete"], false);
        assert_eq!(unmatched["substances"][0]["dcb_number"], Value::Null);
        assert_eq!(unmatched["substances"][0]["match"], "unmatched");
        assert_eq!(unmatched["substances"][0]["name"], "substancia rara");
        assert_eq!(unmatched["portaria_rule"]["status"], "none");
    }

    #[test]
    fn inactive_registrations_and_registrations_without_ingredient_are_left_out() {
        let mut inactive = medicine(
            "registration:i",
            "I",
            "amoxicilina",
            &["COMPRIMIDO"],
            &[],
            &[],
            &[],
            &[],
        );
        inactive["regulatory_status"] = "Inativo".into();
        let no_ingredient = medicine(
            "registration:n",
            "N",
            " - ",
            &["COMPRIMIDO"],
            &[],
            &[],
            &[],
            &[],
        );
        assert!(project(&inactive).is_none());
        assert!(project(&no_ingredient).is_none());
        let kept = project(&medicine(
            "registration:k",
            "K",
            "amoxicilina",
            &["COMPRIMIDO"],
            &[RET_TEXT],
            &[],
            &[],
            &[],
        ))
        .unwrap();
        assert!(kept.get("indications").is_none());
        assert_eq!(kept["prescription_retention"], true);
        assert_eq!(kept["explicit_prescription_types"], serde_json::json!([]));
    }

    #[test]
    fn concentrations_are_keyed_without_spaces_and_sorted_naturally() {
        assert_eq!(concentration_key(Some("20  MG")), "20MG");
        assert_eq!(concentration_key(Some("50 MG/ ML")), "50MG/ML");
        assert_eq!(concentration_key(Some("100mg")), "100MG");
        assert_eq!(concentration_key(None), NO_CONCENTRATION);
        assert_eq!(concentration_key(Some(" ")), NO_CONCENTRATION);
        let mut keys = ["100MG", NO_CONCENTRATION, "5MG", "20MG", "5,5MG"]
            .map(String::from)
            .to_vec();
        keys.sort_by(|a, b| compare_concentrations(a, b));
        assert_eq!(keys, ["5MG", "5,5MG", "20MG", "100MG", NO_CONCENTRATION]);
    }

    #[test]
    fn a_dot_is_a_decimal_comma_before_one_or_two_digits_and_a_thousands_mark_before_three_is_dropped()
     {
        for (text, key) in [
            ("2.5 MG/ML", "2,5MG/ML"),
            ("2,5 MG/ML", "2,5MG/ML"),
            ("0.05 MG/ML", "0,05MG/ML"),
            ("20 MG/G + 1.0 MG/G", "20MG/G+1,0MG/G"),
            (
                "(99.65 + 1.5 + 2.5 + 1.0) MEQ/L",
                "(99,65+1,5+2,5+1,0)MEQ/L",
            ),
            ("250 MG/1.25 G", "250MG/1,25G"),
            // Exactly three digits after the dot: the thousands separator of the source,
            // dropped from the key (`5.000UI` and `5000UI` are one dose).
            ("1.000 MG", "1000MG"),
            ("1.200.000 UI", "1200000UI"),
            ("5.000.000 UI", "5000000UI"),
            ("100.000 UI/G", "100000UI/G"),
            ("10.000 UI/G + 25 MG/G", "10000UI/G+25MG/G"),
            ("1.000,5 MG", "1000,5MG"),
            // A dot that does not follow a digit, or is followed by no digit, stays.
            ("25.000 U.I./G", "25000U.I./G"),
            ("U.I. 5", "U.I.5"),
            ("5.", "5."),
            // More than three digits: neither a decimal nor a thousands group; as it came.
            ("1.1234 MG", "1.1234MG"),
            // A number that starts with `0.` is a decimal whatever the digits after the
            // dot: no thousands group starts with zero.
            ("0.333 MG/ML", "0,333MG/ML"),
            ("0.1234 MG", "0,1234MG"),
            (
                "20 MG/ML + 0.333 MG/ML + 1.0 MCG/ML",
                "20MG/ML+0,333MG/ML+1,0MCG/ML",
            ),
            ("(0.125 + 9.532) MG", "(0,125+9532)MG"),
            ("50 MG/0.333 ML", "50MG/0,333ML"),
            ("2-0.333 MG", "2-0,333MG"),
            // A zero inside a number, or after a digit or a comma, does not start one.
            ("10.500 MG", "10500MG"),
            ("100.250 MG", "100250MG"),
            ("9.532 MG", "9532MG"),
            // The three digits after a comma are the fraction of a number, not a group.
            ("1,0.333 MG", "1,0.333MG"),
            ("1,25.333 MG", "1,25.333MG"),
            // Four digits or more after the dot (and not after a leading zero): as it came.
            ("2.5000 MG", "2.5000MG"),
            // After a dot read as a decimal, the dots that follow are inside the fraction:
            // `.456` is no thousands group of `1,23`, and the text stays as it came.
            ("1.23.456MG", "1,23.456MG"),
            ("0.0.250 MG", "0,0.250MG"),
            ("1.0.000 MG", "1,0.000MG"),
            ("0.5.000 MG", "0,5.000MG"),
            // Whatever the digits after it, 1 or 2 included: `1.5.25` is not two decimals.
            ("1.5.25MG", "1,5.25MG"),
            ("1.5.2MG", "1,5.2MG"),
            ("1,5.25MG", "1,5.25MG"),
            ("0.5.25 MG", "0,5.25MG"),
            // A new number starts after a character that is not a digit or a dot.
            ("1.5 MG + 5.000 UI", "1,5MG+5000UI"),
            ("1.5/5.000 UI", "1,5/5000UI"),
        ] {
            assert_eq!(concentration_key(Some(text)), key, "{text}");
        }
        // The dose rule reads the strength once the separator is a comma.
        assert_eq!(dose_mg(&concentration_key(Some("2.5 MG"))), Some(2.5));
        assert_eq!(dose_mg(&concentration_key(Some("1.000 MG"))), Some(1000.0));
        assert_eq!(
            dose_mg(&concentration_key(Some("10.500 MG"))),
            Some(10500.0)
        );
        // A leading `0.` is read as a decimal by the dose rule too, not as thousands.
        assert_eq!(dose_mg(&concentration_key(Some("0.125 MG"))), Some(0.125));
    }

    #[test]
    fn the_same_dose_written_with_a_dot_and_with_a_comma_is_one_dose() {
        let one = |id: &str, name: &str, concentration: &str| {
            amoxicillin(
                id,
                name,
                "LAB",
                &[],
                vec![offer(
                    concentration,
                    "Comprimido",
                    &format!("{concentration} COM CT BL X 30"),
                    false.into(),
                )],
            )
        };
        let groups = groups_of(&[
            one("registration:a", "A", "2.5 MG"),
            one("registration:b", "B", "2,5 MG"),
            one("registration:c", "C", "1.000 MG"),
        ]);
        let group = group(&groups, "dcb:100|COMPRIMIDO");
        let doses = group["doses"].as_array().unwrap();
        assert_eq!(doses.len(), 2);
        // The order is the natural one of the keys: `1000MG` is after `2,5MG`.
        assert_eq!(doses[0]["concentration_key"], "2,5MG");
        assert_eq!(doses[1]["concentration_key"], "1000MG");
        let dose = doses
            .iter()
            .find(|dose| dose["concentration_key"] == "2,5MG")
            .unwrap();
        // The text shown is the first one, as written.
        assert_eq!(dose["concentration"], "2.5 MG");
        assert_eq!(
            dose["registrations"],
            serde_json::json!(["registration:a", "registration:b"])
        );
        assert_eq!(dose["packages"].as_array().unwrap().len(), 1);
        assert_eq!(dose["packages"][0]["offers"].as_array().unwrap().len(), 2);
        assert_eq!(
            group["summary"]["doses"],
            serde_json::json!(["2.5 MG", "1.000 MG"])
        );
    }

    fn doses_of(rows: &[Value]) -> Vec<Value> {
        let groups = groups_of(rows);
        group(&groups, "dcb:100|COMPRIMIDO")["doses"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn registration_with(id: &str, concentrations: &[&str]) -> Value {
        amoxicillin(
            id,
            id,
            "LAB",
            &[],
            concentrations
                .iter()
                .map(|concentration| {
                    offer(
                        concentration,
                        "Comprimido",
                        &format!("{concentration} COM CT BL X 30"),
                        false.into(),
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn the_thousands_dot_is_dropped_so_5_000_ui_and_5000_ui_are_one_dose() {
        let doses = doses_of(&[
            registration_with("registration:a", &["5.000 UI"]),
            registration_with("registration:b", &["5000 UI"]),
            registration_with("registration:c", &["1.250 MG", "1.250MG"]),
            registration_with("registration:d", &["1250 MG"]),
        ]);
        let keys = doses
            .iter()
            .map(|dose| dose["concentration_key"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(keys, ["1250MG", "5000UI"]);
        let dose = |key: &str| {
            doses
                .iter()
                .find(|dose| dose["concentration_key"] == key)
                .unwrap()
        };
        // The text shown is the first one as written; no dose is lost.
        assert_eq!(dose("5000UI")["concentration"], "5.000 UI");
        assert_eq!(
            dose("5000UI")["registrations"],
            serde_json::json!(["registration:a", "registration:b"])
        );
        assert_eq!(
            dose("1250MG")["registrations"],
            serde_json::json!(["registration:c", "registration:d"])
        );
        let offers = |key: &str| {
            dose(key)["packages"]
                .as_array()
                .unwrap()
                .iter()
                .map(|package| package["offers"].as_array().unwrap().len())
                .sum::<usize>()
        };
        assert_eq!(offers("5000UI"), 2);
        // The audit keeps every text a merged dose was written with.
        let audited = |key: &str| {
            let groups = groups_of(&[
                registration_with("registration:a", &["5.000 UI"]),
                registration_with("registration:b", &["5000  UI", "5000 UI"]),
                registration_with("registration:c", &[""]),
            ]);
            let group = group(&groups, "dcb:100|COMPRIMIDO");
            group["audit"]["doses"]
                .as_array()
                .unwrap()
                .iter()
                .find(|dose| dose["concentration_key"] == key)
                .unwrap()["source_concentrations"]
                .clone()
        };
        assert_eq!(
            audited("5000UI"),
            serde_json::json!(["5.000 UI", "5000  UI", "5000 UI"])
        );
        assert_eq!(audited(NO_CONCENTRATION), serde_json::json!([]));
        assert_eq!(offers("1250MG"), 3);
    }

    #[test]
    fn a_registration_that_writes_one_dose_with_a_dot_and_with_a_comma_reads_the_dot_as_decimal() {
        let doses = doses_of(&[
            // The same registration writes `17.602 G` and `17,602 G`: one dose, 17,602 g.
            registration_with("registration:a", &["17.602 G", "17,602 G"]),
            // Another registration that writes only `17.602 G` has no such evidence:
            // the dot is a thousands mark there (17602 g), as the rule of the key says.
            registration_with("registration:b", &["17.602 G"]),
            // `1.000 G` and `1,000 G` in one registration: the dot is decimal (1 g)...
            registration_with("registration:c", &["1.000 G", "1,000 G", "1000 G"]),
        ]);
        let keys = doses
            .iter()
            .map(|dose| dose["concentration_key"].as_str().unwrap())
            .collect::<Vec<_>>();
        // ...and the plain `1000 G` of the same registration stays 1000 g.
        assert_eq!(keys, ["1,000G", "17,602G", "1000G", "17602G"]);
        let dose = |key: &str| {
            doses
                .iter()
                .find(|dose| dose["concentration_key"] == key)
                .unwrap()
        };
        assert_eq!(
            dose("17,602G")["registrations"],
            serde_json::json!(["registration:a"])
        );
        assert_eq!(
            dose("17602G")["registrations"],
            serde_json::json!(["registration:b"])
        );
        assert_eq!(
            dose("1,000G")["registrations"],
            serde_json::json!(["registration:c"])
        );
        assert_eq!(
            dose("1000G")["registrations"],
            serde_json::json!(["registration:c"])
        );
        // Two offers of registration a (`17.602 G` and `17,602 G`) are in the one dose.
        let offers = dose("17,602G")["packages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|package| package["offers"].as_array().unwrap().len())
            .sum::<usize>();
        assert_eq!(offers, 2);
    }

    #[test]
    fn the_registration_rule_reads_whole_associations_and_leaves_other_dots_alone() {
        let doses = doses_of(&[
            registration_with(
                "registration:a",
                &[
                    "3,0 G + 0.352 G + 17.602 G + 11,735 G",
                    "3,0 G + 0,352 G + 17,602 G + 11,735 G",
                ],
            ),
            // The rule changes nothing when no other text of the registration matches
            // after swapping every thousands dot for a comma.
            registration_with("registration:b", &["1.200.000 UI", "1,200 UI"]),
        ]);
        let keys = doses
            .iter()
            .map(|dose| dose["concentration_key"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(keys.len(), 3, "{keys:?}");
        assert!(keys.contains(&"1,200UI"), "{keys:?}");
        assert!(keys.contains(&"1200000UI"), "{keys:?}");
        assert!(keys.contains(&"3,0G+0,352G+17,602G+11,735G"), "{keys:?}");
    }

    #[test]
    fn dose_reads_plain_strengths_only() {
        assert_eq!(dose_mg("100MG"), Some(100.0));
        assert_eq!(dose_mg("0,5G"), Some(500.0));
        assert_eq!(dose_mg("1000MG"), Some(1000.0));
        assert_eq!(dose_mg("250MCG"), Some(0.25));
        assert_eq!(dose_mg("50MG/ML"), None);
        assert_eq!(dose_mg("37,5MG+325MG"), None);
        assert_eq!(dose_mg("2%"), None);
        assert_eq!(dose_mg(NO_CONCENTRATION), None);
    }

    /// Times `build` on inputs of the small and of the large size and fails when the
    /// time grows much faster than the size. The proof is the ratio between two
    /// sizes on the same machine, not an absolute time, so it does not depend on the
    /// speed or on the load of the machine: going from the small to the large size
    /// (8 times larger) a linear build grows about 8 times and a quadratic one about
    /// 64 times, and the limit sits at twice the linear growth. Each size keeps its
    /// fastest run, which discards the noise of a busy machine. Returns the build of
    /// the large size.
    ///
    /// The proof sees a superlinear step whose cost is comparable to the rest of the
    /// build (the scan of every key for every member that once made a 20,000 group
    /// take minutes). A scan of cheap comparisons, such as a linear
    /// `member_position`, is lost in the cost of the rest and is not caught.
    fn assert_build_grows_linearly(
        small_size: usize,
        large_size: usize,
        rows_of: impl Fn(usize) -> Vec<Value>,
    ) -> Built {
        let limit = 2.0 * large_size as f64 / small_size as f64;
        let rules = load_rules(repository_root()).unwrap();
        let dcb = dcb();
        let classifier = classifier();
        let fastest = |size: usize, runs: usize| {
            let inputs = rows_of(size).iter().filter_map(project).collect::<Vec<_>>();
            let mut best = None::<(std::time::Duration, Built)>;
            for _ in 0..runs {
                let started = std::time::Instant::now();
                let built = build(&inputs, &dcb, &classifier, &rules).unwrap();
                let elapsed = started.elapsed();
                if best.as_ref().is_none_or(|(time, _)| elapsed < *time) {
                    best = Some((elapsed, built));
                }
            }
            best.unwrap()
        };
        let (small, _) = fastest(small_size, 3);
        let (large, built) = fastest(large_size, 2);
        let growth = large.as_secs_f64() / small.as_secs_f64();
        assert!(
            growth < limit,
            "{small_size} -> {large_size} items took {small:?} -> {large:?}, {growth:.1} times (limit {limit})"
        );
        built
    }

    /// One group with a registration per item, each with its own concentration.
    fn assert_large_group_is_built_in_linear_time(ingredient: &str, lists: &[&str]) {
        let built = assert_build_grows_linearly(500, 4_000, |size| {
            (0..size)
                .map(|index| {
                    medicine(
                        &format!("registration:{index}"),
                        &format!("P{index}"),
                        ingredient,
                        &["COMPRIMIDO"],
                        &[],
                        lists,
                        &[],
                        &[(&format!("{} MG", index + 1), "Comprimido")],
                    )
                })
                .collect()
        });
        assert_eq!(built.groups.len(), 1);
        assert_eq!(built.groups[0]["doses"].as_array().unwrap().len(), 4_000);
    }

    #[test]
    fn a_group_of_thousands_of_registrations_is_built_in_linear_time() {
        assert_large_group_is_built_in_linear_time("amoxicilina", &[]);
    }

    #[test]
    fn a_dose_group_of_thousands_of_registrations_is_built_in_linear_time() {
        // Covers the per-presentation vote of a dose group, whose cost is dominated
        // by `keys_of`.
        assert_large_group_is_built_in_linear_time("cloridrato de tramadol", &["A2"]);
    }

    #[test]
    fn a_registration_with_thousands_of_distinct_concentrations_is_built_in_linear_time() {
        let built = assert_build_grows_linearly(1_000, 8_000, |size| {
            let mut offered = (0..size)
                .map(|index| format!("{} MG", index + 1))
                .collect::<Vec<_>>();
            // Repeats, with and without padding, must not be published twice.
            offered.push("5 MG".to_string());
            offered.push(" 7 MG ".to_string());
            let presentations = offered
                .iter()
                .map(|concentration| (concentration.as_str(), "Comprimido"))
                .collect::<Vec<_>>();
            vec![medicine(
                "registration:a",
                "A",
                "amoxicilina",
                &["COMPRIMIDO"],
                &[],
                &[],
                &[],
                &presentations,
            )]
        });
        let published = built.groups[0]["brands"][0]["doses"].as_array().unwrap();
        assert_eq!(published.len(), 8_000);
        assert_eq!(published[0]["concentration_key"], "1MG");
        assert_eq!(published[7_999]["concentration_key"], "8000MG");
        let doses = built.groups[0]["doses"].as_array().unwrap();
        assert_eq!(doses[0]["concentration"], "1 MG");
        assert_eq!(doses[7_999]["concentration"], "8000 MG");
    }

    #[test]
    fn a_dcb_number_with_two_names_is_reported_and_keeps_the_substances_apart() {
        let rules = load_rules(repository_root()).unwrap();
        let rows = [
            medicine(
                "registration:m",
                "M",
                "morfina",
                &["COMPRIMIDO"],
                &[],
                &[],
                &[],
                &[],
            ),
            medicine(
                "registration:p",
                "P",
                "paracetamol",
                &["COMPRIMIDO"],
                &[],
                &[],
                &[],
                &[],
            ),
        ];
        let inputs = rows.iter().filter_map(project).collect::<Vec<_>>();
        let dcb = [
            dcb_row("1", "morfina", &["A1"]),
            dcb_row("1", "paracetamol", &[]),
        ];
        let built = build(&inputs, &dcb, &classifier(), &rules).unwrap();
        assert_eq!(built.summary.dcb_conflicts, 1);
        assert!(built.summary.log_line().contains("1 números DCB repetidos"));
        let keys = built
            .groups
            .iter()
            .map(|group| group["key"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            keys,
            ["nome:MORFINA|COMPRIMIDO", "nome:PARACETAMOL|COMPRIMIDO"]
        );
    }

    #[test]
    fn group_id_is_a_stable_hash_of_the_key() {
        assert_eq!(
            group_id("cm-", 16, "dcb:1|COMPRIMIDO"),
            group_id("cm-", 16, "dcb:1|COMPRIMIDO")
        );
        assert_ne!(
            group_id("cm-", 16, "dcb:1|COMPRIMIDO"),
            group_id("cm-", 16, "dcb:1|CAPSULA")
        );
        // SHA-256 of the key, first 16 hexadecimal digits.
        assert_eq!(group_id("cm-", 16, "a"), "cm-ca978112ca1bbdca");
        // The notified catalog takes 32 digits: the same hash, a longer prefix of it.
        assert_eq!(
            group_id("cn-", 32, "a"),
            "cn-ca978112ca1bbdcafac231b39a23dc4d"
        );
    }

    #[test]
    fn registrations_with_listed_lists_that_differ_from_the_group_are_reported() {
        let rows = [medicine(
            "registration:l",
            "L",
            "oxalato de escitalopram",
            &["COMPRIMIDO"],
            &[],
            &["A1", "C1"],
            &[],
            &[],
        )];
        let groups = legacy_groups_of(&rows);
        let tablet = group(&groups, "dcb:3513|COMPRIMIDO");
        let divergent = &tablet["divergences"]["portaria_344_lists"]["divergent"];
        assert_eq!(divergent[0]["registration"], "registration:l");
        assert_eq!(divergent[0]["indicated"], serde_json::json!(["A1", "C1"]));
        assert_eq!(divergent[0]["expected"], serde_json::json!(["C1"]));
        assert_eq!(tablet["divergences"]["has_divergence"], true);
    }

    #[test]
    fn hydrate_and_plain_salt_count_as_one_substance_for_the_dose_rule() {
        let codeine = |id: &str, ingredients: &str| {
            medicine(
                id,
                &id.to_uppercase(),
                ingredients,
                &["COMPRIMIDO"],
                &[],
                &["A2"],
                &[],
                &[("30 MG", "COMPRIMIDO"), ("150 MG", "COMPRIMIDO")],
            )
        };
        let groups = legacy_groups_of(&[codeine(
            "registration:h",
            "fosfato de codeína hemi-hidratado; fosfato de codeína",
        )]);
        // The grouping still keeps the two DCB denominations apart.
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["key"], "dcb:10802+dcb:2557|COMPRIMIDO");
        assert_eq!(groups[0]["substances"].as_array().unwrap().len(), 2);
        // The dose rule reads them as one substance: A2 addendum 2 (up to 100 mg).
        let low = &presentation(&groups[0], "30MG")["portaria_rule"];
        assert_eq!(low["status"], "resolved");
        assert_eq!(low["types"], serde_json::json!(["RCE"]));
        let high = &presentation(&groups[0], "150MG")["portaria_rule"];
        assert_eq!(high["status"], "resolved");
        assert_eq!(high["types"], serde_json::json!(["NRA"]));

        // A real association of two substances stays undecided.
        let groups =
            legacy_groups_of(&[codeine("registration:a", "fosfato de codeína; paracetamol")]);
        let low =
            &presentation(group(&groups, "dcb:2557+dcb:2900|COMPRIMIDO"), "30MG")["portaria_rule"];
        assert_eq!(low["status"], "indeterminate");
    }

    #[test]
    fn one_substance_spelled_two_ways_in_a_registration_is_a_single_substance() {
        let rows = [medicine(
            "registration:s",
            "S",
            "cloridrato de buspirona; CLORIDRATO DE BUSPIRONA",
            &["COMPRIMIDO"],
            &[],
            &["C1"],
            &[],
            &[],
        )];
        let groups = legacy_groups_of(&rows);
        assert_eq!(groups.len(), 1);
        let substances = groups[0]["substances"].as_array().unwrap();
        assert_eq!(substances.len(), 1);
        assert_eq!(
            substances[0]["source_names"],
            serde_json::json!(["CLORIDRATO DE BUSPIRONA", "cloridrato de buspirona"])
        );
        assert_eq!(groups[0]["key"], "dcb:812|COMPRIMIDO");
    }

    // The layout of ADR 0007: doses, packages, offers, brands and the audit.

    const PMC_KEYS: [&str; 26] = [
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
        "icms_23_alc",
    ];

    fn full_pmc(base: u64) -> Value {
        Value::Object(
            PMC_KEYS
                .iter()
                .enumerate()
                .map(|(index, key)| ((*key).to_string(), Value::from(base + index as u64)))
                .collect(),
        )
    }

    fn offer(concentration: &str, form: &str, description: &str, hospital: Value) -> Value {
        serde_json::json!({
            "concentration": concentration,
            "physical_form": form,
            "registration_number": format!("RN {description}"),
            "ean": format!("EAN {description}"),
            "ggrem": format!("GGREM {description}"),
            "description": description,
            "expanded_description": format!("expanded {description}"),
            "hospital_restricted": hospital,
            "pmc": full_pmc(1_000),
        })
    }

    /// A registration of `amoxicilina` (no Portaria list) with the given offers.
    fn amoxicillin(
        id: &str,
        name: &str,
        manufacturer: &str,
        tarja: &[&str],
        offers: Vec<Value>,
    ) -> Value {
        let mut row = medicine(id, name, "amoxicilina", &["COMPRIMIDO"], &[], &[], &[], &[]);
        row["manufacturer"] = manufacturer.into();
        row["tarja"] = tarja.into();
        row["presentations"] = offers.into();
        row
    }

    /// A registration of `paracetamol` (no Portaria list and not in the IN 360/2025)
    /// with the given offers: the fixture of "a substance with no rule".
    fn paracetamol(
        id: &str,
        name: &str,
        manufacturer: &str,
        tarja: &[&str],
        offers: Vec<Value>,
    ) -> Value {
        let mut row = amoxicillin(id, name, manufacturer, tarja, offers);
        row["active_ingredients"] = "paracetamol".into();
        row
    }

    fn tablet_offer(description: &str, hospital: Value) -> Value {
        offer("500 MG", "Comprimido", description, hospital)
    }

    fn packages_of<'a>(groups: &'a [Value], dose: &str) -> &'a Vec<Value> {
        let group = group(groups, "dcb:100|COMPRIMIDO");
        group["doses"]
            .as_array()
            .unwrap()
            .iter()
            .find(|candidate| candidate["concentration_key"] == dose)
            .unwrap_or_else(|| panic!("no dose {dose}"))["packages"]
            .as_array()
            .unwrap()
    }

    fn package_keys(packages: &[Value]) -> Vec<&str> {
        packages
            .iter()
            .map(|package| package["key"].as_str().unwrap())
            .collect()
    }

    #[test]
    fn offers_of_a_dose_are_grouped_by_total_units() {
        let groups = groups_of(&[
            amoxicillin(
                "registration:a",
                "A",
                "LAB A",
                &["Vermelha"],
                vec![
                    tablet_offer("500 MG COM CT BL AL PLAS X 30", false.into()),
                    tablet_offer("500 MG COM CT 2 BL AL PLAS X 15", false.into()),
                    tablet_offer("500 MG COM CT BL AL PLAS X 60", false.into()),
                ],
            ),
            amoxicillin(
                "registration:b",
                "B",
                "LAB B",
                &[],
                vec![tablet_offer(
                    "500 MG COM CX BL AL PLAS OPC X 30",
                    false.into(),
                )],
            ),
        ]);
        let packages = packages_of(&groups, "500MG");
        assert_eq!(package_keys(packages), ["30UN", "60UN"]);
        let thirty = &packages[0];
        // A package in units is its total, whichever way the description counts it.
        assert_eq!(thirty["containers"], 1);
        assert_eq!(thirty["quantity"], 30);
        assert_eq!(thirty["unit"], "unidade");
        assert_eq!(thirty["total"], 30);
        assert_eq!(thirty["label"], "30 unidades");
        assert_eq!(thirty["hospital_restricted"], false);
        assert_eq!(thirty["offers"].as_array().unwrap().len(), 3);
        assert_eq!(packages[1]["offers"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn liquid_packages_keep_containers_apart() {
        let solution =
            |description: &str| offer("5 MG/ML", "Solução Injetável", description, false.into());
        let mut row = amoxicillin(
            "registration:s",
            "S",
            "LAB S",
            &[],
            vec![
                solution("5 MG/ML SOL INJ CT 4 SER PREENC VD TRANS X 0,5 ML + 4 CAN APLIC"),
                solution("5 MG/ML SOL INJ CT 4 FA VD TRANS X 0,5 ML"),
                solution("5 MG/ML SOL INJ CT FA VD TRANS X 2 ML"),
                solution("5 MG/ML SOL INJ CT FA VD TRANS X 0,5 ML"),
            ],
        );
        row["physical_forms"] = serde_json::json!(["SOLUCAO INJETAVEL"]);
        let groups = groups_of(&[row]);
        let group = group(&groups, "dcb:100|SOLUCAO INJETAVEL");
        let packages = group["doses"][0]["packages"].as_array().unwrap();
        // Seringa preenchida and frasco-ampola with the same quantity share a package.
        // By total and then by containers: 2 mL in one container comes before 4 x 0,5 mL.
        assert_eq!(package_keys(packages), ["1X0,5ML", "1X2ML", "4X0,5ML"]);
        assert_eq!(packages[2]["offers"].as_array().unwrap().len(), 2);
        assert_eq!(packages[2]["label"], "4 × 0,5 mL");
        assert_eq!(packages[2]["quantity"], serde_json::json!(0.5));
        assert_eq!(packages[2]["total"], 2);
        assert_eq!(packages[2]["unit"], "mL");
        assert_eq!(packages[1]["label"], "2 mL");
        assert_eq!(group["form_label"], "Solução Injetável");
    }

    #[test]
    fn hospital_and_retail_offers_never_share_a_package() {
        let groups = groups_of(&[amoxicillin(
            "registration:a",
            "A",
            "LAB A",
            &[],
            vec![
                tablet_offer("500 MG COM CX BL X 60", Value::Null),
                tablet_offer("500 MG COM CX BL X 60", true.into()),
                tablet_offer("500 MG COM CT BL X 60", false.into()),
            ],
        )]);
        let packages = packages_of(&groups, "500MG");
        assert_eq!(
            package_keys(packages),
            ["60UN", "60UN|HOSPITALAR", "60UN|HOSPITALAR DESCONHECIDO"]
        );
        let flags = packages
            .iter()
            .map(|package| package["hospital_restricted"].clone())
            .collect::<Vec<_>>();
        assert_eq!(flags, [Value::Bool(false), Value::Bool(true), Value::Null]);
        // The label is the same; the key and the flag tell them apart.
        assert_eq!(packages[0]["label"], packages[1]["label"]);
    }

    #[test]
    fn offers_without_a_number_form_their_own_package() {
        let groups = groups_of(&[amoxicillin(
            "registration:a",
            "A",
            "LAB A",
            &[],
            vec![
                tablet_offer("500 MG COM CT FA VD TRANS", false.into()),
                tablet_offer("500 MG COM CT BL X 28 +14 + 42", false.into()),
                tablet_offer("500 MG COM CT BL X 10", false.into()),
                tablet_offer("500 MG COM CX FA VD", true.into()),
            ],
        )]);
        let packages = packages_of(&groups, "500MG");
        assert_eq!(
            package_keys(packages),
            ["10UN", "SEM QUANTIDADE", "SEM QUANTIDADE|HOSPITALAR"]
        );
        let unread = &packages[1];
        for field in ["containers", "quantity", "unit", "total", "label"] {
            assert_eq!(unread[field], Value::Null, "{field}");
        }
        assert_eq!(unread["hospital_restricted"], false);
        assert_eq!(unread["offers"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn packages_are_ordered_by_unit_total_and_hospital_flag() {
        let spray = |description: &str| offer("500 MG", "Comprimido", description, false.into());
        let row = amoxicillin(
            "registration:a",
            "A",
            "LAB A",
            &[],
            vec![
                tablet_offer("500 MG SOL CT FR X 120 ML", false.into()),
                tablet_offer("500 MG COM CT BL X 100", true.into()),
                tablet_offer("500 MG COM CT BL X 100", false.into()),
                tablet_offer("500 MG COM CT BL X 20", false.into()),
                tablet_offer("500 MG SOL CT 2 FR X 60 ML", false.into()),
                tablet_offer("500 MG SOL CT FR X 60 ML", false.into()),
                tablet_offer("500 MG SOL CT FR X 1,5 L", false.into()),
                tablet_offer("500 MG PO CT FR X 30 G", false.into()),
                spray("500 MG SPRAY CT FR X 200 JATOS"),
                spray("500 MG SPRAY CT FR X 120 DOSES"),
                tablet_offer("500 MG COM CT FA VD", false.into()),
            ],
        );
        let groups = groups_of(&[row]);
        let packages = packages_of(&groups, "500MG");
        assert_eq!(
            package_keys(packages),
            [
                "20UN",
                "100UN",
                "100UN|HOSPITALAR",
                "1X60ML",
                "1X120ML",
                "2X60ML",
                "1X1,5L",
                "1X30G",
                "1X120DOSE",
                "1X200JATO",
                "SEM QUANTIDADE"
            ]
        );
    }

    #[test]
    fn offers_carry_brand_and_manufacturer_and_the_whole_pmc() {
        let groups = groups_of(&[amoxicillin(
            "registration:a",
            "Marca A",
            "LAB A S/A",
            &[],
            vec![tablet_offer("500 MG COM CT BL X 30", false.into())],
        )]);
        let offer = &packages_of(&groups, "500MG")[0]["offers"][0];
        assert_eq!(offer["registration"], "registration:a");
        assert_eq!(offer["brand"], "Marca A");
        assert_eq!(offer["manufacturer"], "LAB A S/A");
        assert_eq!(offer["registration_number"], "RN 500 MG COM CT BL X 30");
        assert_eq!(offer["ean"], "EAN 500 MG COM CT BL X 30");
        assert_eq!(offer["ggrem"], "GGREM 500 MG COM CT BL X 30");
        assert_eq!(offer["description"], "500 MG COM CT BL X 30");
        assert_eq!(
            offer["expanded_description"],
            "expanded 500 MG COM CT BL X 30"
        );
        assert_eq!(offer["physical_form"], "Comprimido");
        assert_eq!(offer["hospital_restricted"], false);
        assert_eq!(offer["pmc"], full_pmc(1_000));
        assert_eq!(offer["pmc"].as_object().unwrap().len(), 26);
    }

    #[test]
    fn brands_list_the_doses_and_packages_they_offer() {
        let both = |concentration: &str, description: &str| {
            offer(concentration, "Comprimido", description, false.into())
        };
        let groups = groups_of(&[
            amoxicillin(
                "registration:a",
                "A",
                "LAB A",
                &[],
                vec![
                    both("250 MG", "250 MG COM CT BL X 10"),
                    both("500 MG", "500 MG COM CT BL X 30"),
                    both("500 MG", "500 MG COM CT BL X 60"),
                ],
            ),
            amoxicillin(
                "registration:b",
                "B",
                "LAB B",
                &[],
                vec![both("500 MG", "500 MG COM CT BL X 30")],
            ),
            amoxicillin("registration:c", "C", "LAB C", &[], vec![]),
        ]);
        let group = group(&groups, "dcb:100|COMPRIMIDO");
        let brand = |id: &str| -> &Value {
            group["brands"]
                .as_array()
                .unwrap()
                .iter()
                .find(|brand| brand["source_identifier"] == id)
                .unwrap()
        };
        let a = brand("registration:a")["doses"].as_array().unwrap();
        assert_eq!(a.len(), 2);
        assert_eq!(a[0]["concentration_key"], "250MG");
        assert_eq!(a[0]["packages"], serde_json::json!(["10UN"]));
        assert_eq!(a[1]["concentration_key"], "500MG");
        assert_eq!(a[1]["packages"], serde_json::json!(["30UN", "60UN"]));
        let b = brand("registration:b")["doses"].as_array().unwrap();
        assert_eq!(b.len(), 1);
        assert_eq!(b[0]["packages"], serde_json::json!(["30UN"]));
        // A brand without an offer has no doses, and the group is still its own.
        assert_eq!(brand("registration:c")["doses"], serde_json::json!([]));
        assert_eq!(
            group["doses"][1]["registrations"],
            serde_json::json!(["registration:a", "registration:b"])
        );
    }

    #[test]
    fn a_by_presentation_brand_gets_the_dose_rule_in_each_dose() {
        let groups = groups_of(&tramadol_rows());
        let capsule = group(&groups, "dcb:3980|CAPSULA DURA");
        let brand = capsule["brands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|brand| brand["source_identifier"] == "registration:t1")
            .unwrap();
        // The brand has no declared type: under a dose rule it is decided by dose.
        assert_eq!(brand["sncr_suggestion"]["status"], "by_presentation");
        let doses = brand["doses"].as_array().unwrap();
        assert!(!doses.is_empty());
        for dose in doses {
            let audited = capsule["audit"]["doses"]
                .as_array()
                .unwrap()
                .iter()
                .find(|audited| audited["concentration_key"] == dose["concentration_key"])
                .unwrap();
            let rule = &audited["portaria_rule"];
            assert_ne!(dose["sncr_suggestion"]["status"], "by_presentation");
            assert_eq!(dose["sncr_suggestion"]["status"], rule["status"]);
            assert_eq!(dose["sncr_suggestion"]["types"], rule["types"]);
            assert_eq!(dose["sncr_suggestion"]["basis"], "portaria_344_dose");
            assert!(dose["sncr_suggestion"].get("rules").is_none());
        }
    }

    #[test]
    fn a_brand_with_a_declared_type_keeps_it_in_every_dose() {
        let groups = groups_of(&escitalopram_rows());
        let tablet = group(&groups, "dcb:3513|COMPRIMIDO REVESTIDO");
        let a = tablet["brands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|brand| brand["source_identifier"] == "registration:a")
            .unwrap();
        assert_eq!(a["sncr_suggestion"]["basis"], "registration");
        let doses = a["doses"].as_array().unwrap();
        assert_eq!(doses.len(), 2);
        for dose in doses {
            assert_eq!(dose["sncr_suggestion"], a["sncr_suggestion"]);
        }
    }

    #[test]
    fn summary_lists_manufacturers_doses_and_tarjas() {
        let groups = groups_of(&[
            paracetamol(
                "registration:a",
                "A",
                "LAB B",
                &["Vermelha"],
                vec![tablet_offer("500 MG COM CT BL X 30", false.into())],
            ),
            paracetamol(
                "registration:b",
                "B",
                "LAB A",
                &["Vermelha", "Preta"],
                vec![offer(
                    "250 MG",
                    "Comprimido",
                    "250 MG COM CT BL X 30",
                    false.into(),
                )],
            ),
            paracetamol(
                "registration:c",
                "C",
                "LAB A",
                &[],
                vec![tablet_offer("500 MG COM CT BL X 30", false.into())],
            ),
        ]);
        let summary = &group(&groups, "dcb:2900|COMPRIMIDO")["summary"];
        assert_eq!(
            summary["manufacturers"],
            serde_json::json!(["LAB A", "LAB B"])
        );
        assert_eq!(summary["doses"], serde_json::json!(["250 MG", "500 MG"]));
        assert_eq!(summary["tarjas"], serde_json::json!(["Preta", "Vermelha"]));
        assert_eq!(summary["sncr_suggestion"]["status"], "none");
        assert!(summary["sncr_suggestion"].get("votes").is_none());
        // A group without offers has no doses and, with no tarja, an empty list.
        let groups = groups_of(&[paracetamol("registration:d", "D", "LAB D", &[], vec![])]);
        let empty = group(&groups, "dcb:2900|COMPRIMIDO");
        assert_eq!(empty["summary"]["doses"], serde_json::json!([]));
        assert_eq!(empty["summary"]["tarjas"], serde_json::json!([]));
        assert_eq!(empty["doses"], serde_json::json!([]));
    }

    /// A registration with the given number of distinct values in each multivalued
    /// field the grouping copies.
    fn with_values(id: &str, field: &str, count: usize) -> Value {
        let mut row = amoxicillin(
            id,
            "A",
            "LAB",
            &[],
            vec![tablet_offer("500 MG COM CT BL X 30", false.into())],
        );
        row[field] = (0..count)
            .map(|number| format!("{field}-{number}"))
            .collect::<Vec<_>>()
            .into();
        row
    }

    #[test]
    fn a_registration_with_more_distinct_values_than_the_cap_in_a_multivalued_field_refuses_the_catalog()
     {
        for (field, cap) in [
            ("physical_forms", MAX_FORMS),
            ("therapeutic_classes", MAX_CLASSES),
            ("regulatory_restrictions", MAX_RESTRICTIONS),
            ("tarja", MAX_TARJAS),
        ] {
            // Exactly the cap passes; one more refuses, naming field, registration,
            // count and cap, and never printing a value.
            assert_eq!(
                build_error_of(&[with_values("registration:big", field, cap)]),
                None,
                "{field}"
            );
            let error = build_error_of(&[with_values("registration:big", field, cap + 1)]).unwrap();
            assert!(
                error.starts_with("Medicamentos clínicos recusados: "),
                "{error}"
            );
            assert!(error.contains(&format!("campo {field}")), "{error}");
            assert!(error.contains(" 1 registro com"), "{error}");
            assert!(error.contains("registration:big"), "{error}");
            assert!(
                error.contains(&format!("{} valores distintos", cap + 1)),
                "{error}"
            );
            assert!(error.contains(&format!("teto de {cap}")), "{error}");
            assert!(error.contains("ADR 0007"), "{error}");
            assert!(!error.contains(&format!("{field}-0")), "{error}");
            assert!(error.len() < 400, "{error}");
        }
    }

    /// A registration whose `active_ingredients` is the given text.
    fn with_ingredients(id: &str, ingredients: &str) -> Value {
        let mut row = with_values(id, "tarja", 1);
        row["active_ingredients"] = ingredients.into();
        row
    }

    #[test]
    fn a_registration_with_more_distinct_substances_than_the_cap_refuses_the_catalog() {
        let names = |count: usize| {
            (0..count)
                .map(|number| format!("SUBSTANCIA {number}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        // Exactly the cap passes; one more refuses, naming the registration, the
        // count and the cap, and never printing a name.
        assert_eq!(
            build_error_of(&[with_ingredients("registration:big", &names(MAX_SUBSTANCES))]),
            None
        );
        let error = build_error_of(&[with_ingredients(
            "registration:big",
            &names(MAX_SUBSTANCES + 1),
        )])
        .unwrap();
        assert!(
            error.starts_with("Medicamentos clínicos recusados: "),
            "{error}"
        );
        assert!(error.contains(" 1 registro com"), "{error}");
        assert!(error.contains("registration:big"), "{error}");
        assert!(
            error.contains(&format!("{} substâncias distintas", MAX_SUBSTANCES + 1)),
            "{error}"
        );
        assert!(
            error.contains(&format!("teto de {MAX_SUBSTANCES}")),
            "{error}"
        );
        assert!(error.contains("ADR 0007"), "{error}");
        assert!(!error.contains("SUBSTANCIA 0"), "{error}");
        assert!(error.len() < 400, "{error}");
        // The same name repeated many times is one substance.
        let repeated = vec!["SUBSTANCIA"; 4 * MAX_SUBSTANCES].join(", ");
        assert_eq!(
            build_error_of(&[with_ingredients("registration:same", &repeated)]),
            None
        );
    }

    #[test]
    fn active_ingredients_over_sixteen_kib_refuse_the_catalog() {
        // One substance with a long name: exactly 16 KiB passes, one byte more refuses.
        assert_eq!(
            build_error_of(&[with_ingredients(
                "registration:long",
                &"S".repeat(MAX_INGREDIENTS_BYTES)
            )]),
            None
        );
        let error = build_error_of(&[with_ingredients(
            "registration:long",
            &"S".repeat(MAX_INGREDIENTS_BYTES + 1),
        )])
        .unwrap();
        assert!(
            error.starts_with("Medicamentos clínicos recusados: "),
            "{error}"
        );
        assert!(error.contains("registration:long"), "{error}");
        assert!(
            error.contains(&format!("{} bytes", MAX_INGREDIENTS_BYTES + 1)),
            "{error}"
        );
        assert!(
            error.contains(&format!("teto de {MAX_INGREDIENTS_BYTES}")),
            "{error}"
        );
        assert!(error.contains("ADR 0007"), "{error}");
        assert!(!error.contains("SSSS"), "{error}");
        assert!(error.len() < 400, "{error}");
        // Bytes, not characters: 8 KiB of two-byte letters is 16 KiB.
        assert_eq!(
            build_error_of(&[with_ingredients(
                "registration:accent",
                &"é".repeat(MAX_INGREDIENTS_BYTES / 2)
            )]),
            None
        );
        assert!(
            build_error_of(&[with_ingredients(
                "registration:accent",
                &"é".repeat(MAX_INGREDIENTS_BYTES / 2 + 1)
            )])
            .is_some()
        );
        // The same name repeated is one substance, but it still has the bytes.
        let repeated = vec!["SUBSTANCIA"; MAX_INGREDIENTS_BYTES / 4].join(", ");
        assert!(repeated.len() > MAX_INGREDIENTS_BYTES);
        assert!(build_error_of(&[with_ingredients("registration:rep", &repeated)]).is_some());
    }

    #[test]
    fn the_cap_counts_distinct_values_and_the_catalog_refuses_before_any_group_is_built() {
        // The same value repeated many times is one value.
        let mut row = with_values("registration:same", "physical_forms", 1);
        row["physical_forms"] = vec!["COMPRIMIDO"; 10 * MAX_FORMS].into();
        assert_eq!(build_error_of(&[row]), None);
        // Several registrations over a cap are counted, with the first one named.
        let error = build_error_of(&[
            with_values("registration:a", "tarja", MAX_TARJAS + 1),
            with_values("registration:b", "physical_forms", MAX_FORMS + 1),
        ])
        .unwrap();
        assert!(error.contains(" 2 registros com"), "{error}");
        assert!(error.contains("registration:a"), "{error}");
        assert!(error.contains("campo tarja"), "{error}");
    }

    #[test]
    fn a_value_over_one_kib_in_a_multivalued_field_refuses_the_catalog() {
        for field in [
            "physical_forms",
            "therapeutic_classes",
            "regulatory_restrictions",
            "tarja",
        ] {
            let with_value = |id: &str, value: &str| {
                let mut row = with_values(id, field, 2);
                row[field][1] = value.into();
                row
            };
            // Exactly 1 KiB passes; one byte more refuses, naming field,
            // registration and size, and never printing the value.
            let at_limit = "V".repeat(MAX_VALUE_BYTES);
            assert_eq!(
                build_error_of(&[with_value("registration:big", &at_limit)]),
                None,
                "{field}"
            );
            let over = "V".repeat(MAX_VALUE_BYTES + 1);
            let error = build_error_of(&[with_value("registration:big", &over)]).unwrap();
            assert!(
                error.starts_with("Medicamentos clínicos recusados: "),
                "{error}"
            );
            assert!(error.contains(&format!("campo {field}")), "{error}");
            assert!(error.contains(" 1 registro com"), "{error}");
            assert!(error.contains("registration:big"), "{error}");
            assert!(error.contains("1025 bytes"), "{error}");
            assert!(error.contains("teto de 1024 bytes"), "{error}");
            assert!(error.contains("ADR 0007"), "{error}");
            assert!(!error.contains("VVVV"), "{error}");
            assert!(error.len() < 400, "{error}");
            // The limit counts bytes (UTF-8), not characters.
            let accented = "é".repeat(MAX_VALUE_BYTES / 2 + 1);
            assert!(accented.chars().count() < MAX_VALUE_BYTES);
            let error = build_error_of(&[with_value("registration:big", &accented)]).unwrap();
            assert!(error.contains("1026 bytes"), "{error}");
            let accented = "é".repeat(MAX_VALUE_BYTES / 2);
            assert_eq!(
                build_error_of(&[with_value("registration:big", &accented)]),
                None
            );
        }
        // Every registration over the limit is counted, with the first one named.
        let big = |id: &str, field: &str| {
            let mut row = with_values(id, field, 1);
            row[field][0] = "V".repeat(MAX_VALUE_BYTES + 1).into();
            row
        };
        let error = build_error_of(&[
            big("registration:a", "tarja"),
            big("registration:b", "physical_forms"),
        ])
        .unwrap();
        assert!(error.contains(" 2 registros com"), "{error}");
        assert!(error.contains("registration:a"), "{error}");
        assert!(error.contains("campo tarja"), "{error}");
    }

    #[test]
    fn a_reference_category_cnpj_or_identifier_over_its_cap_refuses_the_catalog() {
        for (field, cap) in TEXT_FIELD_CAPS {
            let with_text = |id: &str, size: usize| {
                let mut row = with_values(id, "tarja", 1);
                row[field] = "V".repeat(size).into();
                row
            };
            // Exactly the cap passes; one byte more refuses, naming the field, the
            // first registration and the size, and never printing the text.
            assert_eq!(
                build_error_of(&[with_text("registration:big", cap)]),
                None,
                "{field}"
            );
            let error = build_error_of(&[with_text("registration:big", cap + 1)]).unwrap();
            assert!(
                error.starts_with("Medicamentos clínicos recusados: "),
                "{error}"
            );
            assert!(error.contains(&format!("campo {field}")), "{error}");
            assert!(error.contains(" 1 registro com"), "{error}");
            assert!(error.contains(&format!("{} bytes", cap + 1)), "{error}");
            assert!(error.contains(&format!("teto de {cap} bytes")), "{error}");
            assert!(error.contains("ADR 0007"), "{error}");
            // The identifier of the registration is printed, shortened by the log
            // rule: when it is the long text, that is all that shows of it.
            assert!(
                field == "source_identifier" || !error.contains("VVVV"),
                "{error}"
            );
            assert!(error.len() < 400, "{error}");
            // The cap counts bytes (UTF-8), not characters.
            let mut accented = with_values("registration:big", "tarja", 1);
            accented[field] = "é".repeat(cap / 2 + 1).into();
            assert!(build_error_of(&[accented]).is_some(), "{field}");
        }
        // Every registration over a cap is counted, with the first one named.
        let big = |id: &str, field: &str| {
            let mut row = with_values(id, "tarja", 1);
            row[field] = "V".repeat(1_000_000).into();
            row
        };
        let error = build_error_of(&[
            big("registration:a", "reference"),
            big("registration:b", "regulatory_category"),
        ])
        .unwrap();
        assert!(error.contains(" 2 registros com"), "{error}");
        assert!(error.contains("registration:a"), "{error}");
        assert!(error.contains("campo reference"), "{error}");
    }

    #[test]
    fn a_control_character_in_a_reference_category_cnpj_or_identifier_refuses_the_catalog() {
        for (field, _) in TEXT_FIELD_CAPS {
            for control in ['\u{1}', '\n', '\u{1b}', '\u{7f}', '\u{9f}'] {
                let mut row = with_values("registration:ctl", "tarja", 1);
                row[field] = format!("A{control}B").into();
                let error = build_error_of(&[row]).unwrap();
                assert!(error.contains("caractere de controle"), "{error}");
                assert!(error.contains(&format!("campo {field}")), "{error}");
                assert!(error.contains(" 1 registro com"), "{error}");
                assert!(!error.contains(control), "{error:?}");
                assert!(error.len() < 400, "{error}");
            }
        }
    }

    #[test]
    fn a_control_character_in_the_brand_or_the_manufacturer_refuses_the_catalog() {
        let row = |name: &str, manufacturer: &str| {
            amoxicillin(
                "registration:ctl",
                name,
                manufacturer,
                &[],
                vec![tablet_offer("500 MG COM CT BL X 30", false.into())],
            )
        };
        // Characters that are not controls pass: spaces, a no-break space, accents,
        // a zero-width joiner and an emoji.
        assert_eq!(
            build_error_of(&[row("Ação\u{a0}Forte\u{200d} \u{1f48a}", "LAB  S/A")]),
            None
        );
        // Every character of the Unicode category Cc refuses, in either field: C0
        // (tab, line feed, the escape), DEL and C1.
        for control in [
            '\u{1}', '\t', '\n', '\r', '\u{1b}', '\u{7f}', '\u{85}', '\u{9f}',
        ] {
            for (name, manufacturer, field) in [
                (format!("A{control}B"), "LAB".to_string(), "name"),
                ("A".to_string(), format!("{control}LAB"), "manufacturer"),
            ] {
                let error = build_error_of(&[row(&name, &manufacturer)]).unwrap();
                assert!(
                    error.starts_with("Medicamentos clínicos recusados: "),
                    "{error}"
                );
                assert!(error.contains("caractere de controle"), "{error}");
                assert!(error.contains(&format!("campo {field}")), "{error}");
                assert!(error.contains(" 1 registro com"), "{error}");
                assert!(error.contains("registration:ctl"), "{error}");
                assert!(error.contains("ADR 0007"), "{error}");
                // The text is never printed.
                assert!(!error.contains(control), "{error:?}");
                assert!(error.len() < 400, "{error}");
            }
        }
        // Every registration with a control character is counted.
        let error = build_error_of(&[row("A\u{1}", "LAB"), row("A", "L\u{2}")]).unwrap();
        assert!(error.contains(" 2 registros com"), "{error}");
    }

    #[test]
    fn an_output_over_the_global_cap_refuses_the_catalog_while_the_groups_are_generated() {
        let rules = load_rules(repository_root()).unwrap();
        let inputs = escitalopram_rows()
            .iter()
            .filter_map(project)
            .collect::<Vec<_>>();
        let built = build(&inputs, &dcb(), &classifier(), &rules).unwrap();
        let count = built.groups.len();
        assert!(count > 1);
        // What the batch writer writes for these groups, taken from really
        // serializing them: "[\n" and "\n]" are the only bytes the cap does not count.
        let written = serde_json::to_vec_pretty(&built.groups).unwrap().len() - 2;
        assert_eq!(built.summary.output_bytes, written);
        assert!(
            built
                .summary
                .log_line()
                .contains(&format!("saída de {written} bytes"))
        );
        let build_capped = |cap: usize| build_with_cap(&inputs, &dcb(), &classifier(), &rules, cap);
        // The size itself passes.
        assert_eq!(build_capped(written).unwrap().groups.len(), count);
        // One byte less refuses at the last group, with the cap, the bytes reached,
        // the group and its identifier, and no value of the source.
        let error = build_capped(written - 1).err().unwrap().to_string();
        assert!(
            error.starts_with("Medicamentos clínicos recusados: "),
            "{error}"
        );
        assert!(
            error.contains(&format!("teto de {} bytes", written - 1)),
            "{error}"
        );
        assert!(
            error.contains(&format!("grupo {count} de {count}")),
            "{error}"
        );
        assert!(error.contains(&built.groups[count - 1]["id"].as_str().unwrap().to_string()));
        assert!(!error.contains("ESCITA"), "{error}");
        // A cap that many groups cannot fit is refused while they are grouped,
        // before any of them is generated (the memory stays under the cap).
        let error = build_capped(1).err().unwrap().to_string();
        assert!(error.contains("passaria de 0 grupos"), "{error}");
        assert!(!error.contains("grupo 1 de"), "{error}");
    }

    fn build_error_of(rows: &[Value]) -> Option<String> {
        let rules = load_rules(repository_root()).unwrap();
        let inputs = rows.iter().filter_map(project).collect::<Vec<_>>();
        build(&inputs, &dcb(), &classifier(), &rules)
            .err()
            .map(|error| error.to_string())
    }

    #[test]
    fn a_brand_or_manufacturer_name_over_one_kib_refuses_the_catalog_naming_field_registration_and_size()
     {
        let row = |name: &str, manufacturer: &str| {
            amoxicillin(
                "registration:big",
                name,
                manufacturer,
                &[],
                vec![tablet_offer("500 MG COM CT BL X 30", false.into())],
            )
        };
        // Exactly 1 KiB passes, in either field.
        let at_limit = "N".repeat(MAX_NAME_BYTES);
        assert_eq!(build_error_of(&[row(&at_limit, "LAB")]), None);
        assert_eq!(build_error_of(&[row("A", &at_limit)]), None);
        // One byte more refuses, and the message names the field, the registration
        // and the size, never the whole value.
        let over = "N".repeat(MAX_NAME_BYTES + 1);
        let error = build_error_of(&[row(&over, "LAB")]).unwrap();
        assert!(error.contains("campo name"), "{error}");
        assert!(error.contains(" 1 registro com"), "{error}");
        assert!(error.contains("registration:big"), "{error}");
        assert!(error.contains("1025"), "{error}");
        assert!(error.contains("1024"), "{error}");
        assert!(error.len() < 400, "{error}");
        let error = build_error_of(&[row("A", &over)]).unwrap();
        assert!(error.contains("campo manufacturer"), "{error}");
        assert!(error.contains("1025"), "{error}");
        // The limit counts bytes (UTF-8), not characters: 513 two-byte letters are 1026 bytes.
        let accented = "é".repeat(MAX_NAME_BYTES / 2 + 1);
        assert!(accented.chars().count() < MAX_NAME_BYTES);
        let error = build_error_of(&[row(&accented, "LAB")]).unwrap();
        assert!(error.contains("1026"), "{error}");
        assert_eq!(
            build_error_of(&[row(&"é".repeat(MAX_NAME_BYTES / 2), "LAB")]),
            None
        );
        // Every registration over the limit is counted, with the first one named.
        let other = {
            let mut row = row("A", "LAB");
            row["source_identifier"] = "registration:other".into();
            row["manufacturer"] = over.clone().into();
            row
        };
        let error = build_error_of(&[row(&over, "LAB"), other]).unwrap();
        assert!(error.contains("2 registros"), "{error}");
        assert!(error.contains("registration:big"), "{error}");
    }

    #[test]
    fn summary_manufacturers_are_only_those_of_the_brands_with_an_offer() {
        let groups = groups_of(&[
            amoxicillin(
                "registration:a",
                "A",
                "LAB WITH OFFER",
                &[],
                vec![tablet_offer("500 MG COM CT BL X 30", false.into())],
            ),
            // A brand without any presentation in the group: it stays in `brands[]`
            // with no doses, but its manufacturer offers nothing to prescribe.
            amoxicillin("registration:b", "B", "LAB WITHOUT OFFER", &[], vec![]),
        ]);
        let only = group(&groups, "dcb:100|COMPRIMIDO");
        assert_eq!(
            only["summary"]["manufacturers"],
            serde_json::json!(["LAB WITH OFFER"])
        );
        let brands = only["brands"].as_array().unwrap();
        assert_eq!(brands.len(), 2);
        let without = brands
            .iter()
            .find(|brand| brand["source_identifier"] == "registration:b")
            .unwrap();
        assert_eq!(without["manufacturer"], "LAB WITHOUT OFFER");
        assert_eq!(without["doses"], serde_json::json!([]));
        // The manufacturers of the offers are the manufacturers of the summary.
        let offered = only["doses"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|dose| dose["packages"].as_array().unwrap())
            .flat_map(|package| package["offers"].as_array().unwrap())
            .map(|offer| offer["manufacturer"].as_str().unwrap().to_string())
            .collect::<BTreeSet<_>>();
        let published = only["summary"]["manufacturers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|name| name.as_str().unwrap().to_string())
            .collect::<BTreeSet<_>>();
        assert_eq!(published, offered);
        // A group without offers has no manufacturers either.
        let groups = groups_of(&[amoxicillin("registration:c", "C", "LAB C", &[], vec![])]);
        assert_eq!(
            group(&groups, "dcb:100|COMPRIMIDO")["summary"]["manufacturers"],
            serde_json::json!([])
        );
    }

    #[test]
    fn form_label_prefers_the_mixed_case_text_then_frequency_then_order() {
        // Canonical `COMPRIMIDO` has three texts: `COMPRIMIDO SIMPLES` and `COMPRIMIDO`
        // in capitals (the most frequent), and two mixed-case spellings that tie.
        let mut rows = vec![
            amoxicillin(
                "registration:a",
                "A",
                "LAB",
                &[],
                vec![
                    offer(
                        "500 MG",
                        "COMPRIMIDO",
                        "500 MG COM CT BL X 30",
                        false.into(),
                    ),
                    offer(
                        "500 MG",
                        "COMPRIMIDO",
                        "500 MG COM CT BL X 60",
                        false.into(),
                    ),
                    offer(
                        "500 MG",
                        "Comprimido Simples",
                        "500 MG COM CT BL X 10",
                        false.into(),
                    ),
                    offer(
                        "500 MG",
                        "comprimido",
                        "500 MG COM CT BL X 20",
                        false.into(),
                    ),
                ],
            ),
            amoxicillin("registration:b", "B", "LAB", &[], vec![]),
        ];
        rows[0]["physical_forms"] = serde_json::json!(["COMPRIMIDO"]);
        rows[1]["physical_forms"] = serde_json::json!(["COMPRIMIDO", "Comprimido Simples"]);
        let groups = groups_of(&rows);
        // Mixed case wins over the more frequent capitals; between the two mixed
        // spellings `Comprimido Simples` (2) beats `comprimido` (1).
        assert_eq!(
            group(&groups, "dcb:100|COMPRIMIDO")["form_label"],
            "Comprimido Simples"
        );
        // The same count falls to the order of the text (`C` comes before `c`).
        rows[0]["presentations"][2]["physical_form"] = "Comprimido".into();
        let groups = groups_of(&rows);
        assert_eq!(
            group(&groups, "dcb:100|COMPRIMIDO")["form_label"],
            "Comprimido"
        );
    }

    /// One registration whose offers carry the given form texts, one offer per text.
    fn forms_rows(texts: &[&str]) -> Vec<Value> {
        let offers = texts
            .iter()
            .enumerate()
            .map(|(index, text)| {
                offer(
                    "500 MG",
                    text,
                    &format!("500 MG SOL INJ CT FA X {}", index + 1),
                    false.into(),
                )
            })
            .collect();
        vec![amoxicillin("registration:a", "A", "LAB", &[], offers)]
    }

    #[test]
    fn form_label_prefers_the_spelled_out_variant_of_an_abbreviated_text_even_when_less_frequent() {
        // `p/` is the more frequent text (3 against 1), but the catalog has the same
        // form spelled out: the label is the spelled-out one, a text of the source.
        let groups = groups_of(&forms_rows(&[
            "Solução p/ Infusão",
            "Solução p/ Infusão",
            "Solução p/ Infusão",
            "Solução para Infusão",
        ]));
        assert_eq!(
            group(&groups, "dcb:100|SOLUCAO PARA INFUSAO")["form_label"],
            "Solução para Infusão"
        );
        // Among several spelled-out spellings the most frequent one wins, as before,
        // and the case of the text does not matter for the match.
        let groups = groups_of(&forms_rows(&[
            "Solução p/ Infusão",
            "Solução p/ Infusão",
            "Solução p/ Infusão",
            "Solução Para Infusão",
            "Solução Para Infusão",
            "Solução para Infusão",
        ]));
        assert_eq!(
            group(&groups, "dcb:100|SOLUCAO PARA INFUSAO")["form_label"],
            "Solução Para Infusão"
        );
    }

    #[test]
    fn form_label_keeps_the_abbreviation_when_the_catalog_has_no_spelled_out_variant() {
        // Only `p/` exists: it stays as it came, nothing is expanded.
        let groups = groups_of(&forms_rows(&["Solução p/ Infusão", "Solução p/ Infusão"]));
        assert_eq!(
            group(&groups, "dcb:100|SOLUCAO PARA INFUSAO")["form_label"],
            "Solução p/ Infusão"
        );
        // Another text of the same canonical form that is not the spelled-out variant
        // (`Simples` is ignored by the canonical form, but the words differ) is not a match.
        let groups = groups_of(&forms_rows(&[
            "Solução p/ Infusão",
            "Solução p/ Infusão",
            "Solução Simples para Infusão",
        ]));
        assert_eq!(
            group(&groups, "dcb:100|SOLUCAO PARA INFUSAO")["form_label"],
            "Solução p/ Infusão"
        );
        // Every abbreviation of the text must be spelled out: a text that still has a
        // `p/` is not a spelled-out variant of one that has two.
        let groups = groups_of(&forms_rows(&[
            "Solução p/ Diluição p/ Infusão",
            "Solução p/ Diluição p/ Infusão",
            "Solução p/ Diluição para Infusão",
        ]));
        assert_eq!(
            group(&groups, "dcb:100|SOLUCAO PARA DILUICAO PARA INFUSAO")["form_label"],
            "Solução p/ Diluição p/ Infusão"
        );
        // A tie of the two abbreviated spellings and no spelled-out text: unchanged rule.
        let groups = groups_of(&forms_rows(&["Solução p/ Infusão", "Solução P/ Infusão"]));
        assert_eq!(
            group(&groups, "dcb:100|SOLUCAO PARA INFUSAO")["form_label"],
            "Solução P/ Infusão"
        );
    }

    #[test]
    fn form_label_keeps_the_mixed_case_priority_over_a_spelled_out_text_in_capitals() {
        let groups = groups_of(&forms_rows(&["Solução p/ Infusão", "SOLUÇÃO PARA INFUSÃO"]));
        assert_eq!(
            group(&groups, "dcb:100|SOLUCAO PARA INFUSAO")["form_label"],
            "Solução p/ Infusão"
        );
    }

    #[test]
    fn form_label_ignores_a_text_over_the_value_cap_or_with_a_control_character() {
        // The presentations are not checked by the caps of the registration, so a
        // text of a presentation must not become the label of every group of the
        // form: the mixed-case rule would pick it over `COMPRIMIDO`.
        let padded = format!("Comprimido{}", " ".repeat(MAX_VALUE_BYTES));
        let controlled = "Comprimido\u{7}";
        let at_cap = format!(
            "Comprimido{}",
            " ".repeat(MAX_VALUE_BYTES - "Comprimido".len())
        );
        for (text, label) in [
            (padded.as_str(), "COMPRIMIDO"),
            (controlled, "COMPRIMIDO"),
            (at_cap.as_str(), at_cap.as_str()),
        ] {
            let groups = groups_of(&forms_rows(&["COMPRIMIDO", text]));
            let found = groups
                .iter()
                .find(|group| group["form"] == "COMPRIMIDO")
                .unwrap_or_else(|| panic!("no COMPRIMIDO group for {text:?}"));
            assert_eq!(found["form_label"], label, "{text:?}");
        }
    }

    #[test]
    fn form_label_is_the_uppercase_text_when_there_is_no_other_and_null_for_unknown_form() {
        let mut row = amoxicillin(
            "registration:a",
            "A",
            "LAB",
            &[],
            vec![offer(
                "500 MG",
                "PO INJETAVEL",
                "500 MG PO CT FA X 1",
                false.into(),
            )],
        );
        row["physical_forms"] = serde_json::json!(["PO INJETAVEL"]);
        let unknown = medicine(
            "registration:u",
            "U",
            "amoxicilina",
            &[],
            &[],
            &[],
            &[],
            &[],
        );
        let groups = groups_of(&[row, unknown]);
        assert_eq!(
            group(&groups, "dcb:100|PO INJETAVEL")["form_label"],
            "PO INJETAVEL"
        );
        assert_eq!(
            group(&groups, "dcb:100|NAO INFORMADA")["form_label"],
            Value::Null
        );
    }

    #[test]
    fn audit_holds_rules_votes_and_divergences_and_nothing_is_lost() {
        for rows in [escitalopram_rows(), tramadol_rows()] {
            for group in groups_of(&rows) {
                let audit = &group["audit"];
                assert!(audit["portaria_rule"].get("rules").is_some());
                assert!(audit["sncr_suggestion"].get("rules").is_some());
                assert!(audit["divergences"].get("has_divergence").is_some());
                // The screen reads decisions only: no rules, votes or counts outside the audit.
                for scope in [&group["summary"]["sncr_suggestion"]]
                    .into_iter()
                    .chain(
                        group["doses"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|dose| &dose["sncr_suggestion"]),
                    )
                    .chain(
                        group["brands"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|brand| &brand["sncr_suggestion"]),
                    )
                {
                    for key in ["rules", "votes", "counts"] {
                        assert!(scope.get(key).is_none(), "{key} outside the audit");
                    }
                }
                // One audit entry per dose and per brand, in the same order.
                let keys = |list: &Value, field: &str| -> Vec<Value> {
                    list.as_array()
                        .unwrap()
                        .iter()
                        .map(|entry| entry[field].clone())
                        .collect()
                };
                assert_eq!(
                    keys(&group["doses"], "concentration_key"),
                    keys(&audit["doses"], "concentration_key")
                );
                assert_eq!(
                    keys(&group["brands"], "source_identifier"),
                    keys(&audit["brands"], "source_identifier")
                );
                for brand in audit["brands"].as_array().unwrap() {
                    for field in [
                        "declared_prescription_types",
                        "sncr_prescription_types",
                        "portaria_344_lists",
                        "sncr_suggestion",
                        "unassigned_presentations",
                    ] {
                        assert!(brand.get(field).is_some(), "{field}");
                    }
                }
            }
        }
        // The votes of the escitalopram tablet are in the audit, with the counts.
        let groups = groups_of(&escitalopram_rows());
        let tablet = group(&groups, "dcb:3513|COMPRIMIDO REVESTIDO");
        assert!(tablet["audit"]["sncr_suggestion"]["votes"].is_array());
        assert!(tablet["audit"]["sncr_suggestion"]["counts"].is_object());
        assert!(tablet["summary"]["sncr_suggestion"]["portaria_check"].is_object());
    }

    #[test]
    fn group_ids_and_keys_do_not_change_with_the_layout() {
        // The id and the key of the tirzepatide group in the output of `master` d95dca8.
        assert_eq!(
            group_id("cm-", 16, "dcb:12651|SOLUCAO INJETAVEL"),
            "cm-1679be8ed55ced45"
        );
        assert_eq!(
            group_id("cm-", 16, "dcb:2300|COMPRIMIDO"),
            "cm-3a4a2199bfafe465"
        );
        for group in groups_of(&escitalopram_rows()) {
            assert_eq!(
                group["id"],
                group_id("cm-", 16, group["key"].as_str().unwrap())
            );
        }
    }

    #[test]
    fn the_counters_of_the_log_read_the_facts_and_the_packages() {
        let built = build_with(&[
            amoxicillin(
                "registration:a",
                "A",
                "LAB",
                &[],
                vec![
                    tablet_offer("500 MG COM CT BL X 30", false.into()),
                    tablet_offer("500 MG COM CT BL X 60", true.into()),
                    tablet_offer("500 MG COM CT FA VD", false.into()),
                    tablet_offer("500 MG COM CT BL X 28 + 14", false.into()),
                    tablet_offer("500 MG COM X 10", false.into()),
                    tablet_offer("500 MG COM CT FA X 99999999999999 ML", false.into()),
                ],
            ),
            medicine(
                "registration:u",
                "U",
                "amoxicilina",
                &[],
                &[],
                &[],
                &[],
                &[],
            ),
        ]);
        let summary = &built.summary;
        assert_eq!(summary.groups, 2);
        // Every offer without a number goes to the one package of its hospital flag.
        assert_eq!(summary.packages, 3);
        assert_eq!(summary.offers_without_number, 4);
        assert_eq!(summary.unread_no_number, 1);
        assert_eq!(summary.unread_kit, 1);
        assert_eq!(summary.unread_no_packaging, 1);
        assert_eq!(summary.unread_overflow, 1);
        assert_eq!(summary.groups_without_form_label, 1);
        let line = summary.log_line();
        assert!(line.contains("embalagens: 3"), "{line}");
        assert!(line.contains("4 ofertas sem número"), "{line}");
        assert!(line.contains("1 grupos sem form_label"), "{line}");
        // The divergence counter reads the facts, not the published JSON.
        let built = build_with(&escitalopram_rows());
        let published = built
            .groups
            .iter()
            .filter(|group| group["audit"]["divergences"]["has_divergence"] == true)
            .count();
        assert!(published > 0);
        assert_eq!(built.summary.groups_with_divergence, published);
    }

    // The group format shared with the notified catalog (ADR 0008).

    #[test]
    fn every_group_names_its_catalog() {
        for group in groups_of(&escitalopram_rows()) {
            assert_eq!(group["catalog"], "clinical_medicines");
            assert!(group["id"].as_str().unwrap().starts_with("cm-"));
        }
    }

    #[test]
    fn a_group_and_a_brand_without_an_offer_are_free_entry() {
        let mut with_synonyms = amoxicillin(
            "registration:c",
            "C",
            "LAB",
            &[],
            vec![tablet_offer("500 MG COM CT BL X 30", false.into())],
        );
        with_synonyms["synonyms"] = serde_json::json!(["Amoxil", "Amox"]);
        let groups = groups_of(&[
            with_synonyms,
            // Declares the form of the group and has no presentation.
            medicine(
                "registration:d",
                "D",
                "amoxicilina",
                &["COMPRIMIDO"],
                &[],
                &[],
                &[],
                &[],
            ),
            // The only registration of its group, and without an offer.
            medicine(
                "registration:e",
                "E",
                "paracetamol",
                &["COMPRIMIDO"],
                &[],
                &[],
                &[],
                &[],
            ),
        ]);
        let offered = group(&groups, "dcb:100|COMPRIMIDO");
        assert_eq!(offered["free_entry"], false);
        let brands = offered["brands"].as_array().unwrap();
        assert_eq!(brands[0]["name"], "C");
        assert_eq!(brands[0]["free_entry"], false);
        assert_eq!(brands[1]["name"], "D");
        assert_eq!(brands[1]["free_entry"], true);
        assert_eq!(brands[1]["doses"], serde_json::json!([]));
        // The synonyms are copied as `medicines` publishes them.
        assert_eq!(brands[0]["synonyms"], serde_json::json!(["Amoxil", "Amox"]));
        let bare = group(&groups, "dcb:2900|COMPRIMIDO");
        assert_eq!(bare["free_entry"], true);
        assert_eq!(bare["doses"], serde_json::json!([]));
        assert_eq!(bare["brands"][0]["free_entry"], true);
    }

    /// The groups the notified catalog builds, with the pieces of this module and
    /// no substance: the text of the product is the title and the key.
    fn untitled_groups_of(rows: &[Value], title: bool) -> Vec<Value> {
        let rules = load_rules(repository_root()).unwrap();
        // The projection of this catalog needs an ingredient; the rows have none.
        let inputs = rows
            .iter()
            .filter_map(project)
            .map(|mut row| {
                row["active_ingredients"] = "".into();
                row
            })
            .collect::<Vec<_>>();
        let mut summary = Summary::default();
        let mut registrations = inputs
            .iter()
            .map(|row| Registration::new(row, Vec::new(), &rules, &mut summary))
            .collect::<Vec<_>>();
        sort_registrations(&mut registrations);
        let builders = group_registrations(
            &registrations,
            |registration| GroupKey {
                prefix: format!("texto:{}", registration.name()),
                title: title.then(|| registration.name().to_string()),
            },
            &rules,
            &CLINICAL,
        )
        .unwrap();
        let labels = form_labels(
            registrations.iter().map(|registration| registration.row),
            rules.forms(),
        );
        assemble(
            &builders,
            &registrations,
            &labels,
            &CLINICAL,
            &classifier(),
            &rules,
            &mut summary,
        )
        .unwrap()
    }

    #[test]
    fn a_group_without_substance_is_titled_and_its_suggestion_has_the_no_substance_basis() {
        let rows = [medicine(
            "notification:1",
            "CINA 1C",
            "x",
            &["COMPRIMIDO"],
            &[],
            &[],
            &[],
            &[],
        )];
        let groups = untitled_groups_of(&rows, true);
        assert_eq!(groups.len(), 1);
        let group = &groups[0];
        assert_eq!(group["name"], "CINA 1C");
        assert_eq!(group["dcb_complete"], false);
        assert_eq!(group["substances"], serde_json::json!([]));
        let none = serde_json::json!({
            "status": "none", "types": [], "candidate_types": [], "basis": "no_substance"
        });
        assert_eq!(group["summary"]["sncr_suggestion"], none);
        assert_eq!(group["brands"][0]["sncr_suggestion"], none);
        assert_eq!(group["audit"]["portaria_rule"]["basis"], "no_substance");
        assert_eq!(
            group["audit"]["portaria_rule"]["rules"],
            serde_json::json!([])
        );
        assert_eq!(
            group["audit"]["sncr_suggestion"]["counts"],
            counts_json(1, 0, 1, 0)
        );
        // Without a title the name is the one of the substances: empty here.
        assert_eq!(untitled_groups_of(&rows, false)[0]["name"], "");
    }

    #[test]
    fn a_group_without_substance_keeps_the_vote_of_a_declared_type() {
        let rows = [medicine(
            "notification:1",
            "CINA 1C",
            "x",
            &["COMPRIMIDO"],
            &[RCE_TEXT],
            &[],
            &[],
            &[],
        )];
        let group = &untitled_groups_of(&rows, true)[0];
        let suggestion = &group["summary"]["sncr_suggestion"];
        assert_eq!(suggestion["status"], "resolved");
        assert_eq!(suggestion["types"], serde_json::json!(["RCE"]));
        assert_eq!(suggestion["basis"], "registrations_unanimous");
        assert_eq!(
            group["brands"][0]["sncr_suggestion"]["basis"],
            "registration"
        );
        // The rule of the Portaria has nothing to check, with a vote or not: the
        // basis of the rule is `no_substance`, not the one of the vote.
        assert_eq!(group["audit"]["portaria_rule"]["basis"], "no_substance");
    }

    #[test]
    fn a_group_of_a_declared_and_an_undeclared_registration_votes_and_keeps_the_rule_basis() {
        let declared = medicine(
            "notification:1",
            "CINA 1C",
            "x",
            &["COMPRIMIDO"],
            &[RCE_TEXT],
            &[],
            &[],
            &[],
        );
        let undeclared = medicine(
            "notification:2",
            "CINA 1C",
            "x",
            &["COMPRIMIDO"],
            &[],
            &[],
            &[],
            &[],
        );
        let groups = untitled_groups_of(&[declared, undeclared], true);
        assert_eq!(groups.len(), 1);
        let group = &groups[0];
        let basis = |brand: usize| group["brands"][brand]["sncr_suggestion"]["basis"].clone();
        // Each brand says what it has: the declared one its registration, the other
        // the missing substance.
        assert_eq!(basis(0), "registration");
        assert_eq!(basis(1), "no_substance");
        // The group follows the vote of the declared registration.
        assert_eq!(group["summary"]["sncr_suggestion"]["status"], "resolved");
        assert_eq!(
            group["summary"]["sncr_suggestion"]["types"],
            serde_json::json!(["RCE"])
        );
        assert_eq!(group["audit"]["portaria_rule"]["basis"], "no_substance");
    }

    #[test]
    fn a_clinical_group_and_member_never_take_less_than_the_bounds_of_the_early_refusal() {
        // The same bounds as the notified catalog, measured here in the shape of
        // this one (a substance, the `cm-` id): every text empty and the shortest
        // substance and form, one character.
        let bare = || {
            let mut row = medicine("registration:1", "", "A", &["A"], &[], &[], &[], &[]);
            for field in [
                "source_identifier",
                "regulatory_identifier",
                "manufacturer",
                "manufacturer_cnpj",
                "regulatory_category",
                "reference",
            ] {
                row[field] = "".into();
            }
            row["tarja"] = serde_json::json!([]);
            row
        };
        let one = build_with(&[bare()]).summary.output_bytes;
        let two = build_with(&[bare(), bare()]).summary.output_bytes;
        assert!(one >= MIN_GROUP_BYTES, "a group takes {one} bytes");
        assert!(
            two - one >= MIN_MEMBER_BYTES,
            "a member takes {} bytes",
            two - one
        );
        // The member bound is the measured size rounded down (the group bound is
        // the notified catalog's, which has no substance, so this group is bigger).
        assert!(
            two - one < MIN_MEMBER_BYTES + MIN_MEMBER_BYTES / 10,
            "{}",
            two - one
        );
    }

    /// A registration of the given forms whose substances are the given names.
    fn with_substances(id: &str, names: &[String], forms: &[&str]) -> Value {
        medicine(id, "A", &names.join(", "), forms, &[], &[], &[], &[])
    }

    #[test]
    fn a_substance_of_a_group_never_takes_less_than_the_bound_of_the_early_refusal() {
        // The bound is exact only if no entry of a substance in a group is smaller:
        // one-character names, every other text empty. An entry takes 244 bytes
        // with a name the DCB does not have and 234 with one it has, in its
        // smallest shape (match `exact`, a one-digit number, empty CAS and
        // classification), which is the one the bound is rounded down from.
        let letter = |n: usize| char::from(b'A' + n as u8).to_string();
        let size = |count: usize, dcb: &[Value]| {
            let names = (0..count).map(letter).collect::<Vec<_>>();
            let mut row = with_substances("registration:1", &names, &["A"]);
            for field in [
                "name",
                "source_identifier",
                "regulatory_identifier",
                "manufacturer",
                "manufacturer_cnpj",
                "regulatory_category",
            ] {
                row[field] = "".into();
            }
            row["tarja"] = serde_json::json!([]);
            let rules = load_rules(repository_root()).unwrap();
            let inputs = [project(&row).unwrap()];
            build(&inputs, dcb, &classifier(), &rules)
                .unwrap()
                .summary
                .output_bytes
        };
        let matched = (0..9)
            .map(|n| {
                serde_json::json!({"dcb_number": (n + 1).to_string(), "name": letter(n),
                "cas": "", "classification": "", "portaria_344_lists": []})
            })
            .collect::<Vec<_>>();
        let mut smallest = usize::MAX;
        for (kind, dcb) in [("unmatched", Vec::new()), ("matched", matched)] {
            let (one, two, nine) = (size(1, &dcb), size(2, &dcb), size(9, &dcb));
            smallest = smallest.min(two - one);
            assert!(
                two - one >= MIN_SUBSTANCE_BYTES,
                "{kind}: a substance takes {} bytes",
                two - one
            );
            assert!(
                (nine - one) / 8 >= MIN_SUBSTANCE_BYTES,
                "{kind}: a substance takes {} bytes",
                (nine - one) / 8
            );
        }
        // Not by much: the bound is the smallest measured size rounded down.
        assert!(
            smallest < MIN_SUBSTANCE_BYTES + MIN_SUBSTANCE_BYTES / 10,
            "{smallest}"
        );
    }

    #[test]
    fn more_substances_in_the_groups_than_the_output_can_hold_are_refused_while_grouping() {
        let cap = 100 * MIN_SUBSTANCE_BYTES;
        let run = |rows: &[Value]| {
            let rules = load_rules(repository_root()).unwrap();
            let inputs = rows.iter().filter_map(project).collect::<Vec<_>>();
            build_with_cap(&inputs, &dcb(), &classifier(), &rules, cap)
                .err()
                .map(|error| error.to_string())
        };
        let names = |count: usize| {
            (0..count)
                .map(|n| format!("SUBSTANCIA {n}"))
                .collect::<Vec<_>>()
        };
        // 101 entries in one group: one over what the cap holds, and the refusal
        // that fires is the early one (the group alone passes the other two).
        let error = run(&[with_substances("registration:a", &names(101), &["A"])]).unwrap();
        assert!(
            error.starts_with("Medicamentos clínicos recusados: "),
            "{error}"
        );
        assert!(
            error.contains("passaria de 100 entradas de substância nos grupos"),
            "{error}"
        );
        assert!(error.contains("chegou a 101"), "{error}");
        assert!(error.contains("registration:a"), "{error}");
        assert!(error.contains("ADR 0007"), "{error}");
        assert!(error.contains("nenhum lote foi gravado"), "{error}");
        // The entries are counted per group: 51 substances in each of 2 forms are
        // 102 entries, although the registration has only 51 substances.
        let error = run(&[with_substances("registration:a", &names(51), &["A", "B"])]).unwrap();
        assert!(error.contains("chegou a 101"), "{error}");
        // Exactly the limit is not refused by it (the output cap may still be).
        let error = run(&[with_substances("registration:a", &names(100), &["A"])]).unwrap();
        assert!(!error.contains("entradas de substância"), "{error}");
        let error = run(&[with_substances("registration:a", &names(50), &["A", "B"])]).unwrap();
        assert!(!error.contains("entradas de substância"), "{error}");
        // A substance that a group already has is merged, not a new entry: many
        // registrations of the same substances in one group are under the limit.
        let same = (0..20)
            .map(|n| with_substances(&format!("registration:{n}"), &names(100), &["A"]))
            .collect::<Vec<_>>();
        let error = run(&same).unwrap();
        assert!(!error.contains("entradas de substância"), "{error}");
    }

    #[test]
    fn a_group_with_a_substance_and_no_list_keeps_the_no_rule_basis() {
        let groups = groups_of(&[paracetamol(
            "registration:a",
            "A",
            "LAB",
            &[],
            vec![tablet_offer("500 MG COM CT BL X 30", false.into())],
        )]);
        let group = group(&groups, "dcb:2900|COMPRIMIDO");
        assert_eq!(group["summary"]["sncr_suggestion"]["basis"], "no_rule");
        assert_eq!(group["audit"]["portaria_rule"]["basis"], "no_rule");
    }

    #[test]
    fn synonyms_are_capped_in_count_and_size_and_refuse_a_control_character() {
        let with_synonyms = |synonyms: Vec<String>| {
            let mut row = amoxicillin(
                "registration:syn",
                "A",
                "LAB",
                &[],
                vec![tablet_offer("500 MG COM CT BL X 30", false.into())],
            );
            row["synonyms"] = synonyms.into();
            row
        };
        let many = |count: usize| (0..count).map(|n| format!("S{n}")).collect::<Vec<_>>();
        assert_eq!(build_error_of(&[with_synonyms(many(MAX_SYNONYMS))]), None);
        let error = build_error_of(&[with_synonyms(many(MAX_SYNONYMS + 1))]).unwrap();
        assert!(error.contains("campo synonyms"), "{error}");
        assert!(
            error.contains(&format!("teto de {MAX_SYNONYMS}")),
            "{error}"
        );
        let at_limit = "V".repeat(MAX_VALUE_BYTES);
        assert_eq!(build_error_of(&[with_synonyms(vec![at_limit])]), None);
        let error =
            build_error_of(&[with_synonyms(vec!["V".repeat(MAX_VALUE_BYTES + 1)])]).unwrap();
        assert!(error.contains("campo synonyms"), "{error}");
        assert!(error.contains("1025 bytes"), "{error}");
        assert!(!error.contains("VVVV"), "{error}");
        let error = build_error_of(&[with_synonyms(vec!["A\u{1}B".into()])]).unwrap();
        assert!(error.contains("caractere de controle"), "{error}");
        assert!(error.contains("campo synonyms"), "{error}");
        assert!(error.contains("registration:syn"), "{error}");
        assert!(!error.contains('\u{1}'), "{error:?}");
    }

    // IN 360/2025 in the clinical catalog (ADR 0009, decision 5).

    const SOLD_UNDER_PRESCRIPTION: &str = "Venda sob Prescrição Médica";
    const SOLD_WITHOUT_PRESCRIPTION: &str = "Venda sem Prescrição Médica";
    const NOTICE_A: &str = "Venda Sob Prescrição Médica Sujeita a Notificação de Receita \"A\"";

    /// A registration of `ingredient` in the given form, with one presentation of
    /// retail (`hospital` false) or of hospital use.
    fn scoped(
        id: &str,
        ingredient: &str,
        restrictions: &[&str],
        hospital: bool,
        lists: &[&str],
    ) -> Value {
        let (form, presentation_form) = if lists.contains(&"C2") {
            ("GEL", "Gel")
        } else {
            ("COMPRIMIDO", "Comprimido")
        };
        let mut row = medicine(
            id,
            id,
            ingredient,
            &[form],
            restrictions,
            lists,
            &[],
            &[("500 MG", presentation_form)],
        );
        for presentation in row["presentations"].as_array_mut().unwrap() {
            presentation["hospital_restricted"] = hospital.into();
        }
        row
    }

    fn group_of<'a>(groups: &'a [Value], substance: &str) -> &'a Value {
        groups
            .iter()
            .find(|group| {
                group["key"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .contains(substance)
            })
            .unwrap_or_else(|| panic!("no group of {substance}"))
    }

    fn brand_of<'a>(group: &'a Value, id: &str) -> &'a Value {
        group["brands"]
            .as_array()
            .unwrap()
            .iter()
            .find(|brand| brand["source_identifier"] == id)
            .unwrap_or_else(|| panic!("no brand {id}"))
    }

    /// `(status, types, basis)` of a suggestion.
    fn decision(suggestion: &Value) -> (String, Vec<String>, String) {
        (
            suggestion["status"].as_str().unwrap().into(),
            suggestion["types"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t.as_str().unwrap().into())
                .collect(),
            suggestion["basis"].as_str().unwrap().into(),
        )
    }

    fn is(suggestion: &Value, status: &str, types: &[&str], basis: &str) {
        assert_eq!(
            decision(suggestion),
            (
                status.to_string(),
                types.iter().map(|t| t.to_string()).collect(),
                basis.to_string()
            ),
            "{suggestion}"
        );
    }

    fn rules_of(suggestion: &Value) -> Vec<&str> {
        suggestion["rules"]
            .as_array()
            .unwrap()
            .iter()
            .map(|rule| rule.as_str().unwrap())
            .collect()
    }

    fn group_rules(group: &Value) -> Vec<&str> {
        rules_of(&group["audit"]["sncr_suggestion"])
    }

    fn portaria_rules(group: &Value) -> Vec<&str> {
        rules_of(&group["audit"]["portaria_rule"])
    }

    /// Every suggestion of a group (group, doses, brands and their doses).
    fn suggestions(group: &Value) -> Vec<&Value> {
        let mut out = vec![&group["summary"]["sncr_suggestion"]];
        for dose in group["doses"].as_array().unwrap() {
            out.push(&dose["sncr_suggestion"]);
        }
        for brand in group["brands"].as_array().unwrap() {
            out.push(&brand["sncr_suggestion"]);
            for dose in brand["doses"].as_array().unwrap() {
                out.push(&dose["sncr_suggestion"]);
            }
        }
        out
    }

    /// The bases of the IN 360/2025 only come in the pairs of the contract.
    fn assert_contract(groups: &[Value]) {
        for group in groups {
            for suggestion in suggestions(group) {
                let (status, types, basis) = decision(suggestion);
                match basis.as_str() {
                    "in_360_2025" => assert_eq!(
                        (status.as_str(), types),
                        ("resolved", vec!["RET".to_string()])
                    ),
                    "in_360_2025_excluded" | "in_360_2025_prescription_exempt" => {
                        assert_eq!((status.as_str(), types.is_empty()), ("none", true))
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn a_listed_antimicrobial_group_with_no_text_is_ret_by_the_norm() {
        let groups = groups_of(&[
            scoped(
                "registration:a",
                "amoxicilina",
                &[SOLD_UNDER_PRESCRIPTION],
                false,
                &[],
            ),
            scoped(
                "registration:b",
                "amoxicilina",
                &[SOLD_UNDER_PRESCRIPTION],
                false,
                &[],
            ),
        ]);
        let group = group_of(&groups, "dcb:100|");
        is(
            &group["summary"]["sncr_suggestion"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
        assert_eq!(group_rules(group), ["IN 360/2025 art. 1º"]);
        is(
            &group["audit"]["portaria_rule"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
        for brand in group["brands"].as_array().unwrap() {
            is(
                &brand["sncr_suggestion"],
                "resolved",
                &["RET"],
                "in_360_2025",
            );
            for dose in brand["doses"].as_array().unwrap() {
                assert_eq!(dose["sncr_suggestion"], brand["sncr_suggestion"]);
            }
        }
        // No registration declares a type: nothing is a vote, the rule is the suggestion.
        assert_eq!(group["audit"]["sncr_suggestion"]["counts"]["with_type"], 0);
        assert_contract(&groups);
    }

    #[test]
    fn a_listed_name_that_the_dcb_does_not_have_is_matched_by_the_source_name() {
        // `cefalexina` is not in the DCB of the fixture: the group has the substance
        // by the name of the source and no DCB number, and the norm still applies.
        let groups = groups_of(&[scoped(
            "registration:a",
            "cefalexina",
            &[SOLD_UNDER_PRESCRIPTION],
            false,
            &[],
        )]);
        let group = group_of(&groups, "cefalexina");
        assert_eq!(group["substances"][0]["dcb_number"], Value::Null);
        assert_eq!(group["dcb_complete"], false);
        is(
            &group["summary"]["sncr_suggestion"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
        is(
            &group["audit"]["portaria_rule"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
        assert_contract(&groups);
    }

    #[test]
    fn a_group_with_the_retention_text_and_a_registration_without_it_is_unanimous() {
        let groups = groups_of(&[
            scoped("registration:a", "amoxicilina", &[RET_TEXT], false, &[]),
            scoped(
                "registration:b",
                "amoxicilina",
                &[SOLD_UNDER_PRESCRIPTION],
                false,
                &[],
            ),
        ]);
        let group = group_of(&groups, "dcb:100|");
        is(
            &group["summary"]["sncr_suggestion"],
            "resolved",
            &["RET"],
            "registrations_unanimous",
        );
        // The registration without a type votes with the rule of the norm.
        assert_eq!(
            group["audit"]["sncr_suggestion"]["counts"]["portaria_fallback"],
            1
        );
        let audit = |id: &str| {
            group["audit"]["brands"]
                .as_array()
                .unwrap()
                .iter()
                .find(|brand| brand["source_identifier"] == id)
                .unwrap()
        };
        // The declared type is still the text only.
        assert_eq!(
            audit("registration:a")["declared_prescription_types"],
            serde_json::json!(["RET"])
        );
        assert_eq!(
            audit("registration:b")["declared_prescription_types"],
            serde_json::json!([])
        );
        // The check against the rule now exists for the declared brand.
        assert_eq!(
            brand_of(group, "registration:a")["sncr_suggestion"]["portaria_check"]["result"],
            "agrees"
        );
        is(
            &brand_of(group, "registration:b")["sncr_suggestion"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
        assert_contract(&groups);
    }

    #[test]
    fn a_text_that_names_another_type_wins_for_the_brand_and_is_flagged() {
        let groups = groups_of(&[
            scoped("registration:a", "amoxicilina", &[NOTICE_A], false, &[]),
            scoped(
                "registration:b",
                "amoxicilina",
                &[SOLD_UNDER_PRESCRIPTION],
                false,
                &[],
            ),
        ]);
        let group = group_of(&groups, "dcb:100|");
        let brand = brand_of(group, "registration:a");
        is(
            &brand["sncr_suggestion"],
            "resolved",
            &["NRA"],
            "registration",
        );
        assert_eq!(
            brand["sncr_suggestion"]["portaria_check"]["result"],
            "differs"
        );
        assert_eq!(
            brand["sncr_suggestion"]["portaria_check"]["expected"],
            serde_json::json!(["RET"])
        );
        // The vote is NRA against the reserve RET, and the norm breaks the tie.
        is(
            &group["summary"]["sncr_suggestion"],
            "resolved",
            &["RET"],
            "registrations_portaria_tiebreak",
        );
        let differs = &group["audit"]["divergences"]["sncr_types"]["differs_from_portaria"];
        assert_eq!(differs.as_array().unwrap().len(), 1);
        assert_eq!(differs[0]["registration"], "registration:a");
        assert_eq!(group["audit"]["divergences"]["has_divergence"], true);
        assert_contract(&groups);
    }

    #[test]
    fn a_group_of_exclusive_hospital_use_is_excluded_without_a_type() {
        let groups = groups_of(&[
            scoped(
                "registration:a",
                "meropenem",
                &[SOLD_UNDER_PRESCRIPTION, "Hospitalar"],
                true,
                &[],
            ),
            scoped("registration:b", "meropenem", &["Hospitalar"], true, &[]),
        ]);
        let group = group_of(&groups, "meropenem");
        is(
            &group["summary"]["sncr_suggestion"],
            "none",
            &[],
            "in_360_2025_excluded",
        );
        assert_eq!(group_rules(group), ["IN 360/2025 art. 1º § 1º"]);
        for brand in group["brands"].as_array().unwrap() {
            is(
                &brand["sncr_suggestion"],
                "none",
                &[],
                "in_360_2025_excluded",
            );
        }
        assert_contract(&groups);
    }

    #[test]
    fn the_retention_text_of_a_hospital_registration_wins_the_vote_of_an_excluded_group() {
        // The rule of the scope is the exclusion (every registration is hospital
        // only), but the text of one registration says RET and the vote follows it;
        // the hospital brand without a declared type keeps the exclusion.
        let groups = groups_of(&[
            scoped(
                "registration:a",
                "meropenem",
                &[RET_TEXT, "Hospitalar"],
                true,
                &[],
            ),
            scoped(
                "registration:b",
                "meropenem",
                &[SOLD_UNDER_PRESCRIPTION, "Hospitalar"],
                true,
                &[],
            ),
        ]);
        let group = group_of(&groups, "meropenem");
        is(
            &group["audit"]["portaria_rule"],
            "none",
            &[],
            "in_360_2025_excluded",
        );
        is(
            &group["summary"]["sncr_suggestion"],
            "resolved",
            &["RET"],
            "registrations_unanimous",
        );
        is(
            &brand_of(group, "registration:a")["sncr_suggestion"],
            "resolved",
            &["RET"],
            "registration",
        );
        is(
            &brand_of(group, "registration:b")["sncr_suggestion"],
            "none",
            &[],
            "in_360_2025_excluded",
        );
        assert_contract(&groups);
    }

    #[test]
    fn a_hospital_brand_in_a_group_with_a_commercial_one_follows_the_group() {
        let groups = groups_of(&[
            scoped(
                "registration:a",
                "meropenem",
                &[SOLD_UNDER_PRESCRIPTION, "Hospitalar"],
                true,
                &[],
            ),
            scoped(
                "registration:b",
                "meropenem",
                &[SOLD_UNDER_PRESCRIPTION, "Comercial"],
                false,
                &[],
            ),
        ]);
        let group = group_of(&groups, "meropenem");
        is(
            &group["summary"]["sncr_suggestion"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
        for id in ["registration:a", "registration:b"] {
            is(
                &brand_of(group, id)["sncr_suggestion"],
                "resolved",
                &["RET"],
                "in_360_2025",
            );
        }
        // A hospital registration with a retail presentation is not exclusive.
        let groups = groups_of(&[scoped(
            "registration:c",
            "meropenem",
            &["Hospitalar"],
            false,
            &[],
        )]);
        is(
            &group_of(&groups, "meropenem")["summary"]["sncr_suggestion"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
    }

    #[test]
    fn a_group_sold_without_prescription_has_no_type_and_says_why() {
        let groups = groups_of(&[
            scoped(
                "registration:a",
                "neomicina",
                &[SOLD_WITHOUT_PRESCRIPTION, "Comercial"],
                false,
                &[],
            ),
            scoped(
                "registration:b",
                "neomicina",
                &[SOLD_WITHOUT_PRESCRIPTION],
                false,
                &[],
            ),
        ]);
        let group = group_of(&groups, "neomicina");
        is(
            &group["summary"]["sncr_suggestion"],
            "none",
            &[],
            "in_360_2025_prescription_exempt",
        );
        assert_eq!(
            group_rules(group),
            ["IN 360/2025 art. 1º, caput (uso sob prescrição)"]
        );
        for brand in group["brands"].as_array().unwrap() {
            is(
                &brand["sncr_suggestion"],
                "none",
                &[],
                "in_360_2025_prescription_exempt",
            );
        }
        assert_contract(&groups);
    }

    #[test]
    fn a_mixed_group_is_ret_and_only_the_exempt_brand_has_no_type() {
        let groups = groups_of(&[
            scoped(
                "registration:exempt",
                "neomicina",
                &[SOLD_WITHOUT_PRESCRIPTION, "Comercial"],
                false,
                &[],
            ),
            scoped(
                "registration:rx",
                "neomicina",
                &[SOLD_UNDER_PRESCRIPTION, "Comercial"],
                false,
                &[],
            ),
            scoped(
                "registration:no_text",
                "neomicina",
                &["Comercial"],
                false,
                &[],
            ),
        ]);
        let group = group_of(&groups, "neomicina");
        is(
            &group["summary"]["sncr_suggestion"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
        // The exempt registration, with no declared type, votes the reserve.
        assert_eq!(
            group["audit"]["sncr_suggestion"]["counts"]["portaria_fallback"],
            3
        );
        let exempt = brand_of(group, "registration:exempt");
        is(
            &exempt["sncr_suggestion"],
            "none",
            &[],
            "in_360_2025_prescription_exempt",
        );
        assert!(exempt["sncr_suggestion"].get("portaria_check").is_none());
        for dose in exempt["doses"].as_array().unwrap() {
            assert_eq!(dose["sncr_suggestion"], exempt["sncr_suggestion"]);
        }
        for id in ["registration:rx", "registration:no_text"] {
            is(
                &brand_of(group, id)["sncr_suggestion"],
                "resolved",
                &["RET"],
                "in_360_2025",
            );
        }
        assert_contract(&groups);
    }

    #[test]
    fn a_scope_with_hospital_and_exempt_registrations_only_keeps_the_hospital_basis() {
        let groups = groups_of(&[
            scoped("registration:a", "neomicina", &["Hospitalar"], true, &[]),
            scoped(
                "registration:b",
                "neomicina",
                &[SOLD_WITHOUT_PRESCRIPTION, "Comercial"],
                false,
                &[],
            ),
        ]);
        let group = group_of(&groups, "neomicina");
        is(
            &group["summary"]["sncr_suggestion"],
            "none",
            &[],
            "in_360_2025_excluded",
        );
        assert_eq!(
            group_rules(group),
            [
                "IN 360/2025 art. 1º § 1º",
                "IN 360/2025 art. 1º, caput (uso sob prescrição)"
            ]
        );
        assert_contract(&groups);
    }

    #[test]
    fn the_hospital_exclusion_does_not_reach_the_glp1_article() {
        let groups = groups_of(&[scoped(
            "registration:a",
            "semaglutida",
            &[SOLD_UNDER_PRESCRIPTION, "Hospitalar"],
            true,
            &[],
        )]);
        let group = group_of(&groups, "semaglutida");
        is(
            &group["summary"]["sncr_suggestion"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
        assert_eq!(group_rules(group), ["IN 360/2025 art. 2º"]);
    }

    #[test]
    fn a_topical_c2_substance_gets_ret_with_the_rules_of_both_norms() {
        let groups = groups_of(&[scoped(
            "registration:a",
            "clindamicina",
            &[SOLD_UNDER_PRESCRIPTION],
            false,
            &["C2"],
        )]);
        let group = group_of(&groups, "dcb:37|");
        is(
            &group["summary"]["sncr_suggestion"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
        assert_eq!(group_rules(group), ["C2", "IN 360/2025 art. 1º"]);
        assert_eq!(portaria_rules(group), ["C2", "IN 360/2025 art. 1º"]);
    }

    #[test]
    fn a_topical_c2_scope_with_no_applicable_registration_keeps_the_portaria_rule() {
        // Only hospital: the norm excludes it, and the Portaria resolves with no type.
        let groups = groups_of(&[scoped(
            "registration:a",
            "clindamicina",
            &["Hospitalar"],
            true,
            &["C2"],
        )]);
        let group = group_of(&groups, "dcb:37|");
        is(
            &group["summary"]["sncr_suggestion"],
            "resolved",
            &[],
            "portaria_344_list",
        );
        // Mixed with an exempt registration: the exempt brand has the Portaria rule too.
        let groups = groups_of(&[
            scoped(
                "registration:a",
                "clindamicina",
                &[SOLD_UNDER_PRESCRIPTION],
                false,
                &["C2"],
            ),
            scoped(
                "registration:b",
                "clindamicina",
                &[SOLD_WITHOUT_PRESCRIPTION],
                false,
                &["C2"],
            ),
        ]);
        let group = group_of(&groups, "dcb:37|");
        is(
            &group["summary"]["sncr_suggestion"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
        is(
            &brand_of(group, "registration:b")["sncr_suggestion"],
            "resolved",
            &[],
            "portaria_344_list",
        );
        is(
            &brand_of(group, "registration:a")["sncr_suggestion"],
            "resolved",
            &["RET"],
            "in_360_2025",
        );
        assert_contract(&groups);
    }

    #[test]
    fn a_group_with_a_dose_rule_does_not_change() {
        // Codeine (A2 addendum by dose) with a listed antimicrobial stays with the Portaria.
        let mut row = scoped(
            "registration:a",
            "fosfato de codeína, amoxicilina",
            &[SOLD_UNDER_PRESCRIPTION],
            false,
            &["A2"],
        );
        row["physical_forms"] = serde_json::json!(["COMPRIMIDO"]);
        let groups = groups_of(&[row]);
        let group = groups
            .iter()
            .find(|group| group["audit"]["portaria_rule"]["basis"] == "portaria_344_dose")
            .expect("a group with a dose rule");
        for suggestion in suggestions(group) {
            assert!(
                !decision(suggestion).2.starts_with("in_360_2025"),
                "{suggestion}"
            );
        }
    }

    #[test]
    fn a_substance_outside_the_list_is_unchanged_and_the_notified_catalog_has_no_effect() {
        let groups = groups_of(&[scoped(
            "registration:a",
            "paracetamol",
            &[SOLD_UNDER_PRESCRIPTION],
            false,
            &[],
        )]);
        let group = group_of(&groups, "dcb:2900|");
        is(&group["summary"]["sncr_suggestion"], "none", &[], "no_rule");
    }

    #[test]
    fn a_dcb_number_of_the_list_that_the_dcb_does_not_have_is_one_warning() {
        let built = build_with(&[scoped(
            "registration:a",
            "amoxicilina",
            &[SOLD_UNDER_PRESCRIPTION],
            false,
            &[],
        )]);
        // The test DCB has only a few of the numbers of the list.
        let mismatches = &built.summary.retention_dcb_mismatches;
        assert!(
            mismatches.iter().any(|item| item == "1.6"),
            "{mismatches:?}"
        );
        // The item 7 (amoxicilina, DCB 100 here) is not in the warning only when
        // the name agrees: it is the number 736 in the real DCB, so it is.
        let line = built.summary.log_line();
        assert!(
            line.contains("itens da IN 360/2025 com número DCB ausente"),
            "{line}"
        );
        assert_eq!(line.matches("itens da IN 360/2025").count(), 1);
        // With the DCB that has every number and name, there is no warning.
        let list = RetentionList::embedded().unwrap();
        let complete = list
            .substances()
            .iter()
            .filter_map(|substance| {
                Some(dcb_row(
                    substance.dcb_number.as_deref()?,
                    &substance.name,
                    &[],
                ))
            })
            .collect::<Vec<_>>();
        assert!(retention_dcb_mismatches(list, &complete).is_empty());
        // A number with another name is a mismatch, and the text is never printed.
        let renamed = vec![dcb_row("736", "outro nome", &[])];
        assert!(retention_dcb_mismatches(list, &renamed).contains(&"1.7".to_string()));
    }
}
