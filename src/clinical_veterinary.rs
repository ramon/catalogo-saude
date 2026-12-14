//! Clinical veterinary medicines: the active products of the MAPA export,
//! grouped by the text of their active ingredient and their dosage form
//! (ADR 0012). The groups have the skeleton of `clinical_medicines` (ADR 0007),
//! without the regulatory fields of the human medicines, and a `veterinary` block
//! with what the MAPA publishes.
//!
//! The rows come from `mapa::products_from_xlsx`, the format of the old
//! `mapa_veterinary` catalog, so the control of a product is read in one place
//! (`mapa::normalize_products`). Nothing here reads the DCB, the Portaria 344 or
//! `references/`, and nothing is inferred: a field the export does not have is
//! `null` or empty.

use crate::{
    clinical::{FormRules, form_labels, group_id, written_size},
    portaria::normalize_text,
};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
};

/// The `--catalog` value, published in each group as `catalog`.
pub(crate) const CATALOG: &str = "clinical_veterinary_medicines";

/// Name of the report, written in the root of the run next to the batches.
pub(crate) const REPORT_FILE: &str = "clinical-veterinary-medicines-report.json";

/// Prefix and size of the `id` of a group: the SHA-256 of the `key`, which holds
/// free text of the registrant, so a collision chosen on purpose is out of reach.
const ID_PREFIX: &str = "cv-";
const ID_DIGITS: usize = 32;

/// The form of a product without one.
const UNKNOWN_FORM: &str = "NAO INFORMADA";

/// Fewest rows the groups must hold, counted after the exclusion: below it the
/// export was cut and the catalog is refused (2,276 in 2026-12-14).
const MIN_GROUPED_ROWS: usize = 1_000;

/// The real output of the catalog in 2026-12-14, in the bytes the cap counts
/// (`written_size`, ADR 0012): 1,504 groups of 2,268 brands, 8.1 MB in 2 batches.
const REAL_OUTPUT_BYTES: usize = 8_138_075;

/// Largest output of the catalog, counted group by group while the groups are
/// built. Each row goes to exactly one group, so the output is linear in the
/// input, which ADR 0005 already bounds; this is the last net, with 4.9 times of
/// room over the real output.
const MAX_OUTPUT_BYTES: usize = 40_000_000;

const _: () = assert!(MAX_OUTPUT_BYTES >= 4 * REAL_OUTPUT_BYTES);
const _: () = assert!(MAX_OUTPUT_BYTES <= 8 * REAL_OUTPUT_BYTES);

/// The species values that are not an animal, as `normalize_text` writes them.
const NOT_ANIMAL_SPECIES: [&str; 2] = ["NAO SE APLICA", "INSTALACAO AVIARIOS"];

/// The values of the categories, as `normalize_text` writes them. A category only
/// annotates the report, but `DESINFETANTE` is also in the rule of the exclusion.
const DISINFECTANT_CLASS: &str = "DESINFETANTE";
const ANTISEPTIC_CLASS: &str = "ANTISSEPTICO";
const PESTICIDE_CLASS: &str = "PESTICIDA";
const PESTICIDE_CHARACTERISTIC: &str = "PESTICIDAS";

/// The columns of the export the exclusion reads, by the name of the field they
/// become in the row and the column of the export.
const CLASS_COLUMN: &str = "Classe Farmacêutica";
const SPECIES_COLUMN: &str = "Espécie Animal";

/// The notification of the prescription of a controlled product (Portaria MAPA
/// 837/2025, Art. 3º).
const PRESCRIPTION_RULE: &str = "portaria_mapa_837_2025";
const PRESCRIPTION_TYPE: &str = "veterinary_prescription_notification";

/// A row of the export in the format of `mapa_veterinary`. Every row of the
/// export, whatever its status, is kept: the report counts the ones left out.
#[derive(Debug, Default)]
pub(crate) struct Projection {
    rows: Vec<Value>,
}

/// The rows of the old catalog, kept for this one (ADR 0001).
pub(crate) fn project(rows: &[Value]) -> Projection {
    Projection {
        rows: rows.to_vec(),
    }
}

/// The groups, the report and the numbers of the log.
#[derive(Debug)]
pub(crate) struct Built {
    pub(crate) groups: Vec<Value>,
    pub(crate) report: Value,
    summary: Summary,
}

#[derive(Debug, Default)]
struct Summary {
    active: usize,
    in_groups: usize,
    groups: usize,
    brands: usize,
    without_registration: usize,
    excluded: usize,
    without_grouping_text: usize,
    output_bytes: usize,
}

impl Built {
    pub(crate) fn log_line(&self) -> String {
        let summary = &self.summary;
        format!(
            "Medicamentos veterinários: {} linhas ativas em {} grupos e {} marcas ({} linhas); {} sem registro, {} fora por não serem aplicados no animal, {} sem texto de agrupamento; saída de {} bytes (teto de {MAX_OUTPUT_BYTES})",
            summary.active,
            summary.groups,
            summary.brands,
            summary.in_groups,
            summary.without_registration,
            summary.excluded,
            summary.without_grouping_text,
            summary.output_bytes
        )
    }
}

/// The limits of a build, parameters for the tests.
#[derive(Clone, Copy)]
struct Limits {
    min_grouped_rows: usize,
    max_output: usize,
}

const LIMITS: Limits = Limits {
    min_grouped_rows: MIN_GROUPED_ROWS,
    max_output: MAX_OUTPUT_BYTES,
};

fn refuse(reason: &str) -> Box<dyn Error> {
    format!("Medicamentos veterinários recusados: {reason}; nenhum lote foi gravado").into()
}

// ---------------------------------------------------------------------------
// Reading of a row

fn text<'a>(row: &'a Value, field: &str) -> Option<&'a str> {
    row[field].as_str().filter(|text| !text.is_empty())
}

fn detail<'a>(row: &'a Value, field: &str) -> Option<&'a str> {
    row["veterinary_details"][field]
        .as_str()
        .filter(|text| !text.is_empty())
}

fn strings(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

fn registration(row: &Value) -> &str {
    text(row, "regulatory_identifier").unwrap_or_default()
}

fn name(row: &Value) -> &str {
    text(row, "name").unwrap_or_default()
}

/// The values of a list of the row, normalized, without the empty ones.
fn normalized(value: &Value) -> Vec<String> {
    strings(value)
        .into_iter()
        .map(normalize_text)
        .filter(|text| !text.is_empty())
        .collect()
}

fn species(row: &Value) -> Vec<String> {
    normalized(&row["veterinary_details"]["species"])
}

/// A category of the product. It does not leave the product out by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Category {
    Disinfectant,
    Antiseptic,
    Pesticide,
}

impl Category {
    /// In the order the report writes them.
    const ALL: [Self; 3] = [Self::Disinfectant, Self::Antiseptic, Self::Pesticide];

    fn name(self) -> &'static str {
        match self {
            Self::Disinfectant => "disinfectant",
            Self::Antiseptic => "antiseptic",
            Self::Pesticide => "pesticide",
        }
    }
}

/// The categories of a row, in the fixed order of [`Category::ALL`].
fn categories(row: &Value) -> Vec<Category> {
    let classes = normalized(&row["therapeutic_classes"]);
    let characteristic = detail(row, "additional_characteristic").map(normalize_text);
    let has_class = |class: &str| classes.iter().any(|value| value == class);
    Category::ALL
        .into_iter()
        .filter(|category| match category {
            Category::Disinfectant => has_class(DISINFECTANT_CLASS),
            Category::Antiseptic => has_class(ANTISEPTIC_CLASS),
            Category::Pesticide => {
                has_class(PESTICIDE_CLASS)
                    || characteristic.as_deref() == Some(PESTICIDE_CHARACTERISTIC)
            }
        })
        .collect()
}

/// Why a product is not applied in the animal.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Reason {
    /// Every species is "does not apply" or an installation.
    NoTargetSpecies,
    /// No species, and a disinfectant.
    DisinfectantWithoutSpecies,
}

impl Reason {
    fn name(self) -> &'static str {
        match self {
            Self::NoTargetSpecies => "no_target_species",
            Self::DisinfectantWithoutSpecies => "disinfectant_without_species",
        }
    }
}

/// The one rule of the exclusion (ADR 0012, decision 5 of the human): only a
/// product that is not applied in the animal is left out. The two reasons are
/// exclusive, one needs a species and the other none. A category with an animal
/// species stays, and so does an antiseptic or a pesticide without a species.
fn exclusion(row: &Value) -> Option<Reason> {
    let species = species(row);
    if species.is_empty() {
        categories(row)
            .contains(&Category::Disinfectant)
            .then_some(Reason::DisinfectantWithoutSpecies)
    } else {
        species
            .iter()
            .all(|value| NOT_ANIMAL_SPECIES.contains(&value.as_str()))
            .then_some(Reason::NoTargetSpecies)
    }
}

/// The dosage form of a row, as the text of the source, when there is one.
fn form_text(row: &Value) -> Option<&str> {
    strings(&row["physical_forms"])
        .into_iter()
        .find(|text| !normalize_text(text).is_empty())
}

/// The form key: the normalized text, with no table of tokens, so the `id` does
/// not depend on the rules of the human medicines.
fn form_key(row: &Value) -> String {
    form_text(row)
        .map(|text| FormRules::default().canonical(text))
        .filter(|form| !form.is_empty())
        .unwrap_or_else(|| UNKNOWN_FORM.to_string())
}

/// The normalized names of the active ingredients of a row, sorted and unique.
fn ingredient_keys(row: &Value) -> BTreeSet<String> {
    normalized(&row["active_ingredients"]).into_iter().collect()
}

/// How a group is told from the others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Grouping {
    ActiveIngredients,
    ProductName,
}

impl Grouping {
    fn name(self) -> &'static str {
        match self {
            Self::ActiveIngredients => "active_ingredients",
            Self::ProductName => "product_name",
        }
    }
}

/// The key of the group of a row, or `None` when there is no text to group by.
/// The ingredients make the key when there is one; otherwise the name of the
/// product does (decision 3 of the human). Never a key with an empty text.
fn group_key(row: &Value) -> Option<(String, Grouping)> {
    let form = form_key(row);
    let ingredients = ingredient_keys(row);
    if !ingredients.is_empty() {
        let names = ingredients.into_iter().collect::<Vec<_>>().join("+");
        return Some((
            format!("veterinario:ifa:{names}|{form}"),
            Grouping::ActiveIngredients,
        ));
    }
    let product = normalize_text(name(row));
    (!product.is_empty()).then(|| {
        (
            format!("veterinario:produto:{product}|{form}"),
            Grouping::ProductName,
        )
    })
}

fn prescription(controlled: Option<bool>) -> Value {
    match controlled {
        Some(true) => json!({"type": PRESCRIPTION_TYPE, "basis": PRESCRIPTION_RULE}),
        Some(false) => json!({"type": null, "basis": "not_controlled_without_rule"}),
        None => json!({"type": null, "basis": "control_unknown"}),
    }
}

// ---------------------------------------------------------------------------
// Brands

/// What the brands of the build count for the report.
#[derive(Default)]
struct Counters {
    merged: Vec<Value>,
    control_character_brands: usize,
    control_character_fields: BTreeMap<String, usize>,
    individual_holder: usize,
    invalid_holder_document: usize,
    missing_holder_document: usize,
}

/// Why a holder has no CNPJ to publish.
enum NoCnpj {
    /// 11 digits: a CPF.
    Individual,
    /// Anything else that is written in the field.
    Invalid,
    /// Nothing is written (an empty cell, a dash, or a number cell, which the
    /// export reader does not keep as text).
    Missing,
}

/// The 14 digits of a CNPJ, whether the document is written with its mask
/// (`.`, `-`, `/` and spaces) or not.
fn holder_cnpj(document: Option<&str>) -> Result<String, NoCnpj> {
    let Some(document) = document else {
        return Err(NoCnpj::Missing);
    };
    let digits = document
        .chars()
        .filter(|c| !matches!(c, '.' | '-' | '/') && !c.is_whitespace())
        .collect::<String>();
    match digits.len() {
        14 if digits.chars().all(|c| c.is_ascii_digit()) => Ok(digits),
        11 if digits.chars().all(|c| c.is_ascii_digit()) => Err(NoCnpj::Individual),
        0 => Err(NoCnpj::Missing),
        _ => Err(NoCnpj::Invalid),
    }
}

/// The values of the rows, in order of appearance and without repeating.
fn union<'a>(rows: &[&'a Value], values: impl Fn(&'a Value) -> Vec<&'a str>) -> Vec<&'a str> {
    let mut seen = BTreeSet::new();
    rows.iter()
        .flat_map(|row| values(row))
        .filter(|value| seen.insert(*value))
        .collect()
}

/// Every field of a row and of its `veterinary_details`, by path.
fn flat(row: &Value) -> BTreeMap<String, &Value> {
    let mut fields = BTreeMap::new();
    for (key, value) in row.as_object().into_iter().flatten() {
        if key == "veterinary_details" {
            for (inner, value) in value.as_object().into_iter().flatten() {
                fields.insert(format!("veterinary_details.{inner}"), value);
            }
        } else {
            fields.insert(key.clone(), value);
        }
    }
    fields
}

/// The fields in which the rows of a registration differ.
fn diverging_fields(rows: &[&Value]) -> Vec<String> {
    let flats = rows.iter().map(|row| flat(row)).collect::<Vec<_>>();
    let keys = flats
        .iter()
        .flat_map(|fields| fields.keys().cloned())
        .collect::<BTreeSet<_>>();
    keys.into_iter()
        .filter(|key| {
            flats
                .iter()
                .any(|fields| fields.get(key) != flats[0].get(key))
        })
        .collect()
}

/// The `is_controlled` of the rows of a registration: the rule of `mapa.rs`, a
/// positive evidence wins, then `false`, then unknown.
fn merged_control(values: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    let values = values.collect::<Vec<_>>();
    if values.contains(&Some(true)) {
        Some(true)
    } else if values.contains(&Some(false)) {
        Some(false)
    } else {
        None
    }
}

/// A control character is one of the Unicode category `Cc` but the line breaks
/// and the tab of the free texts.
fn is_control_character(character: char) -> bool {
    character.is_control() && !matches!(character, '\n' | '\r' | '\t')
}

/// The paths of the texts of a published brand that have a control character.
fn control_character_paths(value: &Value, path: &str, found: &mut BTreeSet<String>) {
    match value {
        Value::String(text) => {
            if text.chars().any(is_control_character) {
                found.insert(path.to_string());
            }
        }
        Value::Array(items) => {
            for item in items {
                control_character_paths(item, path, found);
            }
        }
        Value::Object(fields) => {
            for (key, value) in fields {
                let inner = if path.is_empty() {
                    key.clone()
                } else {
                    format!("{path}.{key}")
                };
                control_character_paths(value, &inner, found);
            }
        }
        _ => {}
    }
}

/// A brand of a group: the rows of one registration, fused (ADR 0012).
struct Brand {
    json: Value,
    name: String,
    source_identifier: String,
    species: Vec<String>,
    controlled: Option<bool>,
    control_groups: Vec<String>,
    manufacturer: Option<String>,
    /// The source text of each ingredient of the first row, by normalized name.
    ingredient_texts: Vec<(String, String)>,
}

fn brand(rows: &[&Value], counters: &mut Counters) -> Brand {
    let first = rows[0];
    let registration = registration(first).to_string();
    if rows.len() > 1 {
        counters.merged.push(json!({
            "regulatory_identifier": registration,
            "rows": rows.len(),
            "fields": diverging_fields(rows),
        }));
    }
    let species = union(rows, |row| strings(&row["veterinary_details"]["species"]));
    let classes = union(rows, |row| strings(&row["therapeutic_classes"]));
    let mut control_groups = union(rows, |row| {
        strings(&row["veterinary_details"]["control_groups"])
    });
    control_groups.sort_unstable();
    let ingredients = union(rows, |row| strings(&row["active_ingredients"]));
    let presentations = union(rows, |row| {
        row["presentations"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|presentation| presentation["description"].as_str())
            .collect()
    });
    let controlled = merged_control(
        rows.iter()
            .map(|row| row["veterinary_details"]["is_controlled"].as_bool()),
    );

    // The holder: only a company is published. Whatever is not a CNPJ of 14
    // digits may be a person (a CPF, written with a mask or not, or a number
    // that lost its zeros), and then the names of the holder and of the factory
    // and the number stay out; only the count is kept.
    let (manufacturer, cnpj, factory) = match holder_cnpj(text(first, "manufacturer_cnpj")) {
        Ok(cnpj) => (
            text(first, "manufacturer").map(str::to_string),
            Some(cnpj),
            detail(first, "manufacturer_name").map(str::to_string),
        ),
        Err(kind) => {
            match kind {
                NoCnpj::Individual => counters.individual_holder += 1,
                NoCnpj::Invalid => counters.invalid_holder_document += 1,
                NoCnpj::Missing => counters.missing_holder_document += 1,
            }
            (None, None, None)
        }
    };

    let json = json!({
        "source_identifier": text(first, "source_identifier"),
        "regulatory_identifier": registration,
        "regulatory_status": text(first, "regulatory_status"),
        "name": name(first),
        "manufacturer": manufacturer,
        "manufacturer_cnpj": cnpj,
        "therapeutic_classes": classes,
        "free_entry": true,
        "doses": [],
        "veterinary": {
            "active_ingredients": ingredients,
            "species": species,
            "administration_route": detail(first, "administration_route"),
            "presentations": presentations,
            "indications": text(first, "indications"),
            "directions": text(first, "directions"),
            "warnings": detail(first, "warnings"),
            "manufacturer_name": factory,
            "origin": detail(first, "origin"),
            "product_type": text(first, "product_type"),
            "is_controlled": controlled,
            "control_groups": control_groups,
            "prescription": prescription(controlled),
        },
    });
    let mut found = BTreeSet::new();
    control_character_paths(&json, "", &mut found);
    if !found.is_empty() {
        counters.control_character_brands += 1;
        for path in found {
            *counters.control_character_fields.entry(path).or_default() += 1;
        }
    }
    let ingredient_texts = strings(&first["active_ingredients"])
        .into_iter()
        .map(|source| (normalize_text(source), source.to_string()))
        .filter(|(key, _)| !key.is_empty())
        .collect();
    Brand {
        name: name(first).to_string(),
        source_identifier: text(first, "source_identifier")
            .unwrap_or_default()
            .to_string(),
        species: species.iter().map(|value| value.to_string()).collect(),
        controlled,
        control_groups: control_groups
            .iter()
            .map(|value| value.to_string())
            .collect(),
        manufacturer: json["manufacturer"].as_str().map(str::to_string),
        ingredient_texts,
        json,
    }
}

fn audit_brand(rows: &[&Value]) -> Value {
    let first = rows[0];
    json!({
        "source_identifier": text(first, "source_identifier"),
        "source_rows": rows.len(),
        "controlled_ingredient_flags": union(rows, |row| {
            strings(&row["veterinary_details"]["controlled_ingredient_flags"])
        }),
        "additional_characteristic": detail(first, "additional_characteristic"),
    })
}

// ---------------------------------------------------------------------------
// Groups

/// The rows of a group, before it is rendered.
struct Members<'a> {
    grouping: Grouping,
    rows: Vec<&'a Value>,
}

/// The tri-state of a group: positive evidence of a brand wins, then all `false`.
fn group_control(brands: &[Brand]) -> Option<bool> {
    if brands.iter().any(|brand| brand.controlled == Some(true)) {
        Some(true)
    } else if brands.iter().all(|brand| brand.controlled == Some(false)) {
        Some(false)
    } else {
        None
    }
}

struct RenderedGroup {
    json: Value,
    registrations: Vec<String>,
    brands: usize,
    by: Grouping,
    controlled: Option<bool>,
    key: String,
}

fn render_group(
    key: &str,
    members: &Members,
    labels: &std::collections::HashMap<String, String>,
    counters: &mut Counters,
) -> RenderedGroup {
    // The rows of a registration, in the order of the rows.
    let mut by_registration: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    for row in &members.rows {
        by_registration
            .entry(registration(row))
            .or_default()
            .push(*row);
    }
    let mut brands = Vec::new();
    for rows in by_registration.values() {
        brands.push((brand(rows, counters), audit_brand(rows)));
    }
    brands.sort_by(|a, b| {
        (&a.0.name, &a.0.source_identifier).cmp(&(&b.0.name, &b.0.source_identifier))
    });
    let (brands, audits): (Vec<_>, Vec<_>) = brands.into_iter().unzip();

    let form = form_key(members.rows[0]);
    let source_forms = members
        .rows
        .iter()
        .filter_map(|row| form_text(row))
        .collect::<BTreeSet<_>>();
    let form_label = (form != UNKNOWN_FORM)
        .then(|| labels.get(&form))
        .flatten()
        .cloned();

    let substances: Vec<Value>;
    let title;
    match members.grouping {
        Grouping::ActiveIngredients => {
            let keys = ingredient_keys(members.rows[0]);
            let mut sources: BTreeMap<String, BTreeSet<&str>> = BTreeMap::new();
            for row in &members.rows {
                for source in strings(&row["active_ingredients"]) {
                    let name = normalize_text(source);
                    if !name.is_empty() {
                        sources.entry(name).or_default().insert(source);
                    }
                }
            }
            // The title of a substance is its text in the first brand.
            let first = &brands[0];
            substances = keys
                .iter()
                .map(|substance| {
                    let shown = first
                        .ingredient_texts
                        .iter()
                        .find(|(name, _)| name == substance)
                        .map(|(_, source)| source.clone())
                        .unwrap_or_else(|| substance.clone());
                    json!({
                        "key": substance,
                        "name": shown,
                        "source_names": sources.get(substance).cloned().unwrap_or_default(),
                    })
                })
                .collect();
            title = substances
                .iter()
                .filter_map(|substance| substance["name"].as_str())
                .collect::<Vec<_>>()
                .join(" + ");
        }
        Grouping::ProductName => {
            substances = Vec::new();
            title = brands[0].name.clone();
        }
    }

    let controlled = group_control(&brands);
    let species = brands
        .iter()
        .flat_map(|brand| brand.species.iter().cloned())
        .collect::<BTreeSet<_>>();
    let control_groups = brands
        .iter()
        .flat_map(|brand| brand.control_groups.iter().cloned())
        .collect::<BTreeSet<_>>();
    let manufacturers = brands
        .iter()
        .filter_map(|brand| brand.manufacturer.clone())
        .collect::<BTreeSet<_>>();
    let controlled_values = brands
        .iter()
        .map(|brand| brand.controlled)
        .collect::<BTreeSet<_>>();
    let control_group_sets = brands
        .iter()
        .map(|brand| brand.control_groups.clone())
        .collect::<BTreeSet<_>>();
    let registrations = brands
        .iter()
        .filter_map(|brand| brand.json["regulatory_identifier"].as_str())
        .map(str::to_string)
        .collect::<Vec<_>>();
    let count = brands.len();
    let json = json!({
        "id": group_id(ID_PREFIX, ID_DIGITS, key),
        "catalog": CATALOG,
        "key": key,
        "grouping": members.grouping.name(),
        "name": title,
        "form": form,
        "form_label": form_label,
        "source_forms": source_forms,
        "substances": substances,
        "free_entry": true,
        "doses": [],
        "summary": {
            "manufacturers": manufacturers,
            "doses": [],
            "species": species,
            "controlled": controlled,
            "control_groups": control_groups,
            "prescription": prescription(controlled),
        },
        "brands": brands.into_iter().map(|brand| brand.json).collect::<Vec<_>>(),
        "audit": {
            "brands": audits,
            "divergences": {
                "controlled": controlled_values.len() > 1,
                "control_groups": control_group_sets.len() > 1,
            },
        },
    });
    RenderedGroup {
        json,
        registrations,
        brands: count,
        by: members.grouping,
        controlled,
        key: key.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Build

/// An excluded row, for the report.
struct Excluded<'a> {
    row: &'a Value,
    reason: Reason,
    categories: Vec<Category>,
}

fn count_json(counts: &BTreeMap<String, usize>) -> Value {
    Value::Object(
        counts
            .iter()
            .map(|(key, count)| (key.clone(), json!(count)))
            .collect::<Map<_, _>>(),
    )
}

/// The distinct normalized values of a field and the rows that have them.
fn count_values<'a>(
    rows: impl Iterator<Item = &'a Value>,
    values: impl Fn(&Value) -> Vec<String>,
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for row in rows {
        for value in values(row).into_iter().collect::<BTreeSet<_>>() {
            *counts.entry(value).or_default() += 1;
        }
    }
    counts
}

/// The rule of the exclusion, as the report documents it.
fn rule_json() -> Value {
    json!({
        "reason": {
            "no_target_species": {
                "species": "not empty",
                "every_value_in": NOT_ANIMAL_SPECIES,
            },
            "disinfectant_without_species": {
                "species": "empty",
                "therapeutic_classes_any_of": [DISINFECTANT_CLASS],
            },
        },
        "categories": {
            "disinfectant": {"therapeutic_classes_any_of": [DISINFECTANT_CLASS]},
            "antiseptic": {"therapeutic_classes_any_of": [ANTISEPTIC_CLASS]},
            "pesticide": {
                "therapeutic_classes_any_of": [PESTICIDE_CLASS],
                "additional_characteristic_any_of": [PESTICIDE_CHARACTERISTIC],
            },
        },
        "comparison": "equality of the values after normalize_text (no accent, upper case, punctuation as a space)",
        "fields": {
            "species": "veterinary_details.species (column Espécie Animal)",
            "therapeutic_classes": "therapeutic_classes (column Classe Farmacêutica)",
            "additional_characteristic": "veterinary_details.additional_characteristic (column Característica Adicional)",
        },
    })
}

/// `build` without the floor of rows and the cap, to drive the stage of `main`
/// with a small export.
#[cfg(test)]
pub(crate) fn build_without_floor(projection: &Projection) -> Result<Built, Box<dyn Error>> {
    build_with(
        projection,
        Limits {
            min_grouped_rows: 1,
            max_output: usize::MAX,
        },
    )
}

/// Builds the groups and the report from the rows of the export.
pub(crate) fn build(projection: &Projection) -> Result<Built, Box<dyn Error>> {
    build_with(projection, LIMITS)
}

fn build_with(projection: &Projection, limits: Limits) -> Result<Built, Box<dyn Error>> {
    // A total order, so the same rows in any order give the same bytes.
    let mut rows = projection.rows.iter().collect::<Vec<_>>();
    rows.sort_by_cached_key(|row| (registration(row).to_string(), row.to_string()));

    let mut by_status: BTreeMap<String, usize> = BTreeMap::new();
    let mut without_registration = Vec::new();
    let mut excluded = Vec::new();
    let mut without_text = Vec::new();
    let mut members: BTreeMap<String, Members> = BTreeMap::new();
    let mut active = 0;
    let mut with_registration = Vec::new();
    for row in &rows {
        let status = text(row, "regulatory_status").unwrap_or("(sem situação)");
        if status != "Ativo" {
            *by_status.entry(status.to_string()).or_default() += 1;
            continue;
        }
        active += 1;
        if registration(row) == "-" {
            without_registration.push(*row);
            continue;
        }
        with_registration.push(*row);
        if let Some(reason) = exclusion(row) {
            excluded.push(Excluded {
                row,
                reason,
                categories: categories(row),
            });
            continue;
        }
        match group_key(row) {
            Some((key, grouping)) => members
                .entry(key)
                .or_insert_with(|| Members {
                    grouping,
                    rows: Vec::new(),
                })
                .rows
                .push(*row),
            None => without_text.push(*row),
        }
    }
    if active == 0 {
        return Err("Nenhum medicamento veterinário ativo para agrupar".into());
    }
    // Without a column of the exclusion, every product would pass for one the
    // rule cannot read, and the floor would not see it.
    for (column, empty) in [
        (
            CLASS_COLUMN,
            with_registration
                .iter()
                .all(|row| strings(&row["therapeutic_classes"]).is_empty()),
        ),
        (
            SPECIES_COLUMN,
            with_registration
                .iter()
                .all(|row| strings(&row["veterinary_details"]["species"]).is_empty()),
        ),
    ] {
        if empty && !with_registration.is_empty() {
            return Err(refuse(&format!(
                "coluna \"{column}\" vazia em todas as linhas"
            )));
        }
    }
    let in_groups = members
        .values()
        .map(|group| group.rows.len())
        .sum::<usize>();
    if in_groups + without_registration.len() + excluded.len() + without_text.len() != active {
        return Err(refuse("as linhas ativas não fecham com os destinos"));
    }
    if in_groups < limits.min_grouped_rows {
        return Err(refuse(&format!(
            "{in_groups} linhas nos grupos, abaixo do piso de {} (a exportação veio cortada?)",
            limits.min_grouped_rows
        )));
    }

    let labels = form_labels(
        members
            .values()
            .flat_map(|group| group.rows.iter().copied()),
        &FormRules::default(),
    );
    let mut counters = Counters::default();
    let mut groups = Vec::with_capacity(members.len());
    let mut output_bytes = 0;
    for (key, group) in &members {
        let rendered = render_group(key, group, &labels, &mut counters);
        output_bytes += written_size(&rendered.json);
        if output_bytes > limits.max_output {
            return Err(refuse(&format!(
                "a saída passa do teto de {} bytes (ADR 0012)",
                limits.max_output
            )));
        }
        groups.push(rendered);
    }

    // Registrations with rows on both sides of the exclusion, each counted once
    // over an index of the rows by registration.
    let mut rows_in_groups: BTreeMap<&str, usize> = BTreeMap::new();
    for group in members.values() {
        for row in &group.rows {
            *rows_in_groups.entry(registration(row)).or_default() += 1;
        }
    }
    let mut excluded_rows: BTreeMap<&str, usize> = BTreeMap::new();
    for item in &excluded {
        *excluded_rows.entry(registration(item.row)).or_default() += 1;
    }
    let split_items = excluded_rows
        .iter()
        .filter_map(|(id, excluded_rows)| {
            rows_in_groups.get(id).map(|rows_in_groups| {
                json!({
                    "regulatory_identifier": id,
                    "excluded_rows": excluded_rows,
                    "rows_in_groups": rows_in_groups,
                })
            })
        })
        .collect::<Vec<_>>();

    let report = report(
        &rows,
        &with_registration,
        &by_status,
        &without_registration,
        &excluded,
        &without_text,
        &members,
        &groups,
        &counters,
        &split_items,
        (active, in_groups, output_bytes),
    );
    let summary = Summary {
        active,
        in_groups,
        groups: groups.len(),
        brands: groups.iter().map(|group| group.brands).sum(),
        without_registration: without_registration.len(),
        excluded: excluded.len(),
        without_grouping_text: without_text.len(),
        output_bytes,
    };
    Ok(Built {
        groups: groups.into_iter().map(|group| group.json).collect(),
        report,
        summary,
    })
}

#[allow(clippy::too_many_arguments)]
fn report(
    rows: &[&Value],
    with_registration: &[&Value],
    by_status: &BTreeMap<String, usize>,
    without_registration: &[&Value],
    excluded: &[Excluded],
    without_text: &[&Value],
    members: &BTreeMap<String, Members>,
    groups: &[RenderedGroup],
    counters: &Counters,
    split_items: &[Value],
    (active, in_groups, output_bytes): (usize, usize, usize),
) -> Value {
    let mut without_registration_items = without_registration
        .iter()
        .map(|row| {
            json!({
                "name": name(row),
                "establishment_registration": detail(row, "establishment_registration"),
                "previous_registration": detail(row, "previous_registration"),
            })
        })
        .collect::<Vec<_>>();
    without_registration_items.sort_by_key(Value::to_string);

    let mut excluded_items = excluded
        .iter()
        .map(|item| {
            json!({
                "regulatory_identifier": registration(item.row),
                "name": name(item.row),
                "reason": item.reason.name(),
                "categories": item.categories.iter().map(|category| category.name()).collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();
    excluded_items.sort_by(|a, b| {
        let key = |item: &Value| {
            (
                item["regulatory_identifier"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string(),
                item["name"].as_str().unwrap_or_default().to_string(),
                item["reason"].as_str().unwrap_or_default().to_string(),
            )
        };
        key(a).cmp(&key(b))
    });
    let mut by_reason: BTreeMap<String, usize> = BTreeMap::new();
    let mut by_category: BTreeMap<String, usize> = Category::ALL
        .iter()
        .map(|category| (category.name().to_string(), 0))
        .collect();
    for item in excluded {
        *by_reason.entry(item.reason.name().to_string()).or_default() += 1;
        for category in &item.categories {
            *by_category.entry(category.name().to_string()).or_default() += 1;
        }
    }

    // What the rule kept with a category, by species, to read what it did.
    let mut kept: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    let mut kept_rows = 0;
    for row in members.values().flat_map(|group| group.rows.iter()) {
        let found = categories(row);
        if found.is_empty() {
            continue;
        }
        kept_rows += 1;
        let has_species = !species(row).is_empty();
        for category in found {
            let entry = kept.entry(category.name()).or_default();
            if has_species {
                entry.0 += 1;
            } else {
                entry.1 += 1;
            }
        }
    }
    let kept_with_category = Category::ALL
        .iter()
        .map(|category| {
            let (with_species, without_species) =
                kept.get(category.name()).copied().unwrap_or_default();
            (
                category.name().to_string(),
                json!({"with_species": with_species, "without_species": without_species}),
            )
        })
        .collect::<Map<_, _>>();

    let largest = groups.iter().max_by(|a, b| {
        a.brands
            .cmp(&b.brands)
            // The first key wins a tie.
            .then_with(|| b.key.cmp(&a.key))
    });
    let controlled = |value: Option<bool>| {
        groups
            .iter()
            .filter(|group| group.controlled == value)
            .count()
    };
    let mut merged = counters.merged.clone();
    merged.sort_by_key(Value::to_string);
    let several = {
        let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
        for group in groups {
            for id in &group.registrations {
                *seen.entry(id.as_str()).or_default() += 1;
            }
        }
        seen.values().filter(|count| **count > 1).count()
    };
    let mut without_text_items = without_text
        .iter()
        .map(|row| json!({"regulatory_identifier": registration(row), "name": name(row)}))
        .collect::<Vec<_>>();
    without_text_items.sort_by_key(Value::to_string);

    json!({
        "catalog": CATALOG,
        "rows": {
            "read": rows.len(),
            "active": active,
            "in_groups": in_groups,
            "without_registration": without_registration.len(),
            "excluded": excluded.len(),
            "without_grouping_text": without_text.len(),
        },
        "by_status": count_json(by_status),
        "groups": {
            "total": groups.len(),
            "by_active_ingredients": groups.iter().filter(|group| group.by == Grouping::ActiveIngredients).count(),
            "by_product_name": groups.iter().filter(|group| group.by == Grouping::ProductName).count(),
            "brands": groups.iter().map(|group| group.brands).sum::<usize>(),
            "registrations_in_several_groups": several,
            "largest": largest.map(|group| json!({"key": group.key, "brands": group.brands})),
            "controlled": {
                "true": controlled(Some(true)),
                "false": controlled(Some(false)),
                "null": controlled(None),
            },
            "output_bytes": output_bytes,
        },
        "without_registration": {
            "rows": without_registration.len(),
            "items": without_registration_items,
        },
        "excluded": {
            "rows": excluded.len(),
            "by_reason": count_json(&by_reason),
            "by_category": count_json(&by_category),
            "items": excluded_items,
            "kept_with_category": {
                "rows": kept_rows,
                "by_category": kept_with_category,
            },
            "rule": rule_json(),
            "source_values": {
                "therapeutic_classes": count_json(&count_values(
                    with_registration.iter().copied(),
                    |row| normalized(&row["therapeutic_classes"]),
                )),
                "additional_characteristic": count_json(&count_values(
                    with_registration.iter().copied(),
                    |row| detail(row, "additional_characteristic").map(normalize_text).into_iter().collect(),
                )),
                "species": count_json(&count_values(
                    with_registration.iter().copied(),
                    species,
                )),
            },
        },
        "without_grouping_text": {
            "rows": without_text.len(),
            "items": without_text_items,
        },
        "merged_rows": {
            "brands": merged.len(),
            "items": merged,
        },
        "control_characters": {
            "brands": counters.control_character_brands,
            "fields": count_json(&counters.control_character_fields),
        },
        "individual_holder": counters.individual_holder,
        "invalid_holder_document": counters.invalid_holder_document,
        "missing_holder_document": counters.missing_holder_document,
        "split_registrations": {
            "registrations": split_items.len(),
            "items": split_items,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mapa::{products_from_xlsx, synthetic};

    const NO_LIMITS: Limits = Limits {
        min_grouped_rows: 1,
        max_output: usize::MAX,
    };

    /// An active product with a registration, in the format of `mapa_veterinary`.
    fn product(id: &str, name: &str) -> Value {
        json!({
            "source_identifier": format!("mapa_veterinary:{id}"),
            "regulatory_identifier": id,
            "name": name,
            "manufacturer": "LAB A",
            "manufacturer_cnpj": "12345678000190",
            "regulatory_status": "Ativo",
            "therapeutic_classes": ["ANTIPARASITARIO"],
            "indications": "indicacao",
            "directions": "modo",
            "physical_forms": ["SOLUÇAO"],
            "active_ingredients": ["IVERMECTINA"],
            "product_type": "FABRICANTE",
            "presentations": [{"description": "FRASCO 50 ML", "physical_form": "SOLUÇAO"}],
            "veterinary_details": {
                "is_controlled": false,
                "control_groups": [],
                "controlled_ingredient_flags": ["N"],
                "species": ["BOVINO"],
                "administration_route": "SUBCUTANEA",
                "warnings": "aviso",
                "manufacturer_name": "FAB",
                "origin": "NACIONAL",
                "additional_characteristic": "NÃO CONTROLADO",
                "establishment_registration": "SP-1",
                "previous_registration": null,
                "importer": null,
            },
        })
    }

    fn build_rows(rows: Vec<Value>) -> Built {
        build_with(&project(&rows), NO_LIMITS).unwrap()
    }

    fn error_of(rows: Vec<Value>, limits: Limits) -> String {
        build_with(&project(&rows), limits).unwrap_err().to_string()
    }

    fn group_of<'a>(built: &'a Built, key: &str) -> &'a Value {
        built
            .groups
            .iter()
            .find(|group| group["key"] == key)
            .unwrap_or_else(|| panic!("no group {key}: {:?}", keys(built)))
    }

    fn keys(built: &Built) -> Vec<&str> {
        built
            .groups
            .iter()
            .map(|group| group["key"].as_str().unwrap())
            .collect()
    }

    fn with_species(mut row: Value, species: &[&str]) -> Value {
        row["veterinary_details"]["species"] = json!(species);
        row
    }

    fn with_classes(mut row: Value, classes: &[&str]) -> Value {
        row["therapeutic_classes"] = json!(classes);
        row
    }

    #[test]
    fn the_key_ignores_accent_case_punctuation_and_the_order_of_the_ingredients() {
        let mut a = product("R1", "A");
        a["active_ingredients"] = json!(["Salinomicina (Sódica)", "NARASINA"]);
        let mut b = product("R2", "B");
        b["active_ingredients"] = json!(["narasina", "SALINOMICINA SODICA", "Narasina"]);
        let built = build_rows(vec![a, b]);
        assert_eq!(
            keys(&built),
            ["veterinario:ifa:NARASINA+SALINOMICINA SODICA|SOLUCAO"]
        );
        let group = &built.groups[0];
        assert_eq!(group["grouping"], "active_ingredients");
        assert_eq!(group["brands"].as_array().unwrap().len(), 2);
        // The title is the text of the first brand, in the order of the key.
        assert_eq!(group["name"], "NARASINA + Salinomicina (Sódica)");
        assert_eq!(
            group["substances"][1],
            json!({
                "key": "SALINOMICINA SODICA",
                "name": "Salinomicina (Sódica)",
                "source_names": ["SALINOMICINA SODICA", "Salinomicina (Sódica)"],
            })
        );
        // The ingredients keep the order of the source in the brand.
        assert_eq!(
            group["brands"][0]["veterinary"]["active_ingredients"],
            json!(["Salinomicina (Sódica)", "NARASINA"])
        );
    }

    #[test]
    fn the_id_is_the_sha256_of_the_key_computed_outside_the_program() {
        // printf '%s' 'veterinario:ifa:IVERMECTINA|SOLUCAO' | sha256sum | cut -c1-32
        let built = build_rows(vec![product("R1", "A")]);
        assert_eq!(built.groups[0]["id"], "cv-9c5bc6cc9dcaf95de6f60e121d4649c8");
        assert_eq!(built.groups[0]["catalog"], "clinical_veterinary_medicines");
        assert_eq!(built.groups[0]["form"], "SOLUCAO");
        assert_eq!(built.groups[0]["form_label"], "SOLUÇAO");
        assert_eq!(built.groups[0]["source_forms"], json!(["SOLUÇAO"]));
    }

    #[test]
    fn a_missing_form_is_not_informed_and_has_no_label() {
        let mut a = product("R1", "A");
        a["physical_forms"] = json!([]);
        a["presentations"] = json!([]);
        let built = build_rows(vec![a]);
        assert_eq!(keys(&built), ["veterinario:ifa:IVERMECTINA|NAO INFORMADA"]);
        assert_eq!(built.groups[0]["form"], "NAO INFORMADA");
        assert_eq!(built.groups[0]["form_label"], Value::Null);
        assert_eq!(built.groups[0]["source_forms"], json!([]));
    }

    #[test]
    fn a_product_without_ingredient_is_grouped_by_its_name_and_form() {
        // printf '%s' 'veterinario:produto:SHAMPOO PET|SHAMPOO' | sha256sum | cut -c1-32
        let mut a = product("R1", "Shampoo Pet!");
        a["active_ingredients"] = json!([]);
        a["physical_forms"] = json!(["SHAMPOO"]);
        let mut b = product("R2", "SHAMPOO PET");
        b["active_ingredients"] = json!(["---"]);
        b["physical_forms"] = json!(["Shampoo"]);
        let built = build_rows(vec![a, b]);
        assert_eq!(keys(&built), ["veterinario:produto:SHAMPOO PET|SHAMPOO"]);
        let group = &built.groups[0];
        assert_eq!(group["id"], "cv-20b10e3c1b5fc44a7549d8ce6101afc8");
        assert_eq!(group["grouping"], "product_name");
        assert_eq!(group["substances"], json!([]));
        assert_eq!(group["name"], "SHAMPOO PET");
        // The text of the form is the one that came, the mixed-case one first.
        assert_eq!(group["form_label"], "Shampoo");
        assert_eq!(group["source_forms"], json!(["SHAMPOO", "Shampoo"]));
    }

    #[test]
    fn the_destination_of_every_row_is_the_first_that_takes_it() {
        let mut cancelled = product("R1", "CANCELADO");
        cancelled["regulatory_status"] = json!("Cancelado");
        let mut suspended = product("R2", "SUSPENSO");
        suspended["regulatory_status"] = json!("Suspenso");
        let mut dash = product("-", "SEM REGISTRO");
        dash["veterinary_details"]["previous_registration"] = json!("SP-OLD");
        // A row without a registration that is also not applied in the animal
        // is only in the first report.
        let mut dash_not_applied = with_species(product("-", "CLOROFENOL PO"), &["NAO SE APLICA"]);
        dash_not_applied["therapeutic_classes"] = json!(["DESINFETANTE"]);
        let excluded = with_species(product("R3", "FORA"), &["NAO SE APLICA"]);
        let kept = product("R4", "FICA");
        let built = build_rows(vec![
            cancelled,
            suspended,
            dash,
            dash_not_applied,
            excluded,
            kept,
        ]);
        let report = &built.report;
        assert_eq!(report["by_status"], json!({"Cancelado": 1, "Suspenso": 1}));
        assert_eq!(report["rows"]["read"], 6);
        assert_eq!(report["rows"]["active"], 4);
        assert_eq!(report["rows"]["without_registration"], 2);
        assert_eq!(report["rows"]["excluded"], 1);
        assert_eq!(report["rows"]["in_groups"], 1);
        assert_eq!(report["rows"]["without_grouping_text"], 0);
        assert_eq!(
            report["without_registration"]["items"],
            json!([
                {"name": "CLOROFENOL PO", "establishment_registration": "SP-1", "previous_registration": null},
                {"name": "SEM REGISTRO", "establishment_registration": "SP-1", "previous_registration": "SP-OLD"},
            ])
        );
        assert_eq!(report["excluded"]["items"][0]["name"], "FORA");
        assert_eq!(built.groups.len(), 1);
    }

    #[test]
    fn the_rule_leaves_out_only_what_is_not_applied_in_the_animal() {
        type Case<'a> = (&'a str, &'a [&'a str], &'a [&'a str], Option<&'a str>);
        let cases: [Case; 22] = [
            (
                "only does not apply",
                &["NAO SE APLICA"],
                &["ANTIPARASITARIO"],
                Some("no_target_species"),
            ),
            (
                "only an installation",
                &["INSTALACAO/ AVIARIOS"],
                &["ANTIPARASITARIO"],
                Some("no_target_species"),
            ),
            (
                "both",
                &["NAO SE APLICA", "INSTALACAO/ AVIARIOS"],
                &[],
                Some("no_target_species"),
            ),
            (
                "both with a disinfectant",
                &["NAO SE APLICA", "INSTALACAO/ AVIARIOS"],
                &["DESINFETANTE"],
                Some("no_target_species"),
            ),
            (
                "both with an antiseptic",
                &["NAO SE APLICA"],
                &["ANTISSEPTICO"],
                Some("no_target_species"),
            ),
            (
                "a disinfectant without species",
                &[],
                &["DESINFETANTE"],
                Some("disinfectant_without_species"),
            ),
            (
                "a disinfectant with an animal",
                &["BOVINO"],
                &["DESINFETANTE"],
                None,
            ),
            (
                "an antiseptic with an animal",
                &["BOVINO"],
                &["ANTISSEPTICO"],
                None,
            ),
            ("a pesticide with an animal", &["CAO"], &["PESTICIDA"], None),
            (
                "an antiseptic without species",
                &[],
                &["ANTISSEPTICO"],
                None,
            ),
            ("a pesticide without species", &[], &["PESTICIDA"], None),
            (
                "an animal and does not apply",
                &["CAO", "NAO SE APLICA"],
                &[],
                None,
            ),
            (
                "an animal and does not apply with a disinfectant",
                &["CAO", "NAO SE APLICA"],
                &["DESINFETANTE"],
                None,
            ),
            (
                "an animal and an installation",
                &["CAO", "INSTALACAO/ AVIARIOS"],
                &["PESTICIDA"],
                None,
            ),
            (
                "species of punctuation only",
                &["...", "/"],
                &["DESINFETANTE"],
                Some("disinfectant_without_species"),
            ),
            ("no category and no species", &[], &[], None),
            (
                "accent, case and punctuation",
                &["Não se aplica"],
                &[],
                Some("no_target_species"),
            ),
            (
                "an installation in lower case",
                &["instalação/aviários"],
                &[],
                Some("no_target_species"),
            ),
            (
                "a disinfectant in mixed case",
                &[],
                &["Desinfetante"],
                Some("disinfectant_without_species"),
            ),
            (
                "an accented antiseptic is a category, not a reason",
                &["NAO SE APLICA"],
                &["ANTISSÉPTICO"],
                Some("no_target_species"),
            ),
            (
                "a neighbour spelling of the category",
                &[],
                &["DESINFETANTES"],
                None,
            ),
            (
                "a neighbour spelling of the species",
                &["NAO SE APLICA A"],
                &[],
                None,
            ),
        ];
        for (label, species, classes, reason) in cases {
            let row = with_classes(with_species(product("R1", "X"), species), classes);
            assert_eq!(exclusion(&row).map(Reason::name), reason, "{label}");
        }
    }

    #[test]
    fn the_categories_only_annotate_and_are_in_a_fixed_order() {
        let mut row = with_classes(
            product("R1", "X"),
            &["Desinfetante", "ANTISSÉPTICO", "PESTICIDA"],
        );
        assert_eq!(
            categories(&row),
            [
                Category::Disinfectant,
                Category::Antiseptic,
                Category::Pesticide
            ]
        );
        row["therapeutic_classes"] = json!([]);
        assert_eq!(categories(&row), []);
        row["veterinary_details"]["additional_characteristic"] = json!("Pesticidas");
        assert_eq!(categories(&row), [Category::Pesticide]);
        row["veterinary_details"]["additional_characteristic"] = json!("PESTICIDA");
        assert_eq!(categories(&row), []);
    }

    #[test]
    fn every_constant_of_the_rule_is_a_fixed_point_of_the_normalization() {
        for constant in NOT_ANIMAL_SPECIES.iter().chain(&[
            DISINFECTANT_CLASS,
            ANTISEPTIC_CLASS,
            PESTICIDE_CLASS,
            PESTICIDE_CHARACTERISTIC,
            UNKNOWN_FORM,
        ]) {
            assert_eq!(normalize_text(constant), *constant);
        }
    }

    #[test]
    fn the_excluded_are_reported_with_the_reason_and_the_categories() {
        let rows = vec![
            with_classes(with_species(product("R1", "A"), &["NAO SE APLICA"]), &[]),
            with_classes(
                with_species(product("R2", "B"), &["INSTALACAO/ AVIARIOS"]),
                &["DESINFETANTE"],
            ),
            with_classes(
                with_species(product("R3", "C"), &["NAO SE APLICA"]),
                &["PESTICIDA"],
            ),
            with_classes(with_species(product("R4", "D"), &[]), &["DESINFETANTE"]),
            // Kept, with a category, with and without a species.
            with_classes(product("R5", "E"), &["PESTICIDA"]),
            with_classes(with_species(product("R6", "F"), &[]), &["ANTISSEPTICO"]),
            with_classes(product("R7", "G"), &["DESINFETANTE"]),
            product("R8", "H"),
        ];
        let built = build_rows(rows);
        let excluded = &built.report["excluded"];
        assert_eq!(excluded["rows"], 4);
        assert_eq!(
            excluded["by_reason"],
            json!({"disinfectant_without_species": 1, "no_target_species": 3})
        );
        assert_eq!(
            excluded["by_category"],
            json!({"antiseptic": 0, "disinfectant": 2, "pesticide": 1})
        );
        assert_eq!(
            excluded["items"],
            json!([
                {"regulatory_identifier": "R1", "name": "A", "reason": "no_target_species", "categories": []},
                {"regulatory_identifier": "R2", "name": "B", "reason": "no_target_species", "categories": ["disinfectant"]},
                {"regulatory_identifier": "R3", "name": "C", "reason": "no_target_species", "categories": ["pesticide"]},
                {"regulatory_identifier": "R4", "name": "D", "reason": "disinfectant_without_species", "categories": ["disinfectant"]},
            ])
        );
        // The sum of the reasons is the rows.
        let by_reason = excluded["by_reason"].as_object().unwrap();
        assert_eq!(
            by_reason.values().map(|v| v.as_u64().unwrap()).sum::<u64>(),
            excluded["rows"]
        );
        assert_eq!(
            excluded["kept_with_category"],
            json!({
                "rows": 3,
                "by_category": {
                    "disinfectant": {"with_species": 1, "without_species": 0},
                    "antiseptic": {"with_species": 0, "without_species": 1},
                    "pesticide": {"with_species": 1, "without_species": 0},
                },
            })
        );
        assert_eq!(
            excluded["rule"]["categories"]["pesticide"]["therapeutic_classes_any_of"],
            json!(["PESTICIDA"])
        );
        assert_eq!(
            excluded["rule"]["reason"]["no_target_species"]["every_value_in"],
            json!(["NAO SE APLICA", "INSTALACAO AVIARIOS"])
        );
        // The distinct values of the source, so that a new spelling shows up.
        let values = &excluded["source_values"];
        assert_eq!(values["species"]["BOVINO"], 3);
        assert_eq!(values["species"]["NAO SE APLICA"], 2);
        assert_eq!(values["species"]["INSTALACAO AVIARIOS"], 1);
        assert_eq!(values["therapeutic_classes"]["DESINFETANTE"], 3);
        assert_eq!(values["additional_characteristic"]["NAO CONTROLADO"], 8);
    }

    #[test]
    fn a_registration_with_rows_on_both_sides_is_counted_and_the_brand_has_only_the_kept_rows() {
        let excluded = with_species(product("R1", "X"), &["NAO SE APLICA"]);
        let kept = with_species(product("R1", "X"), &["CAO"]);
        let built = build_rows(vec![excluded, kept]);
        assert_eq!(
            built.report["split_registrations"],
            json!({
                "registrations": 1,
                "items": [{"regulatory_identifier": "R1", "excluded_rows": 1, "rows_in_groups": 1}],
            })
        );
        let brand = &built.groups[0]["brands"][0];
        assert_eq!(brand["veterinary"]["species"], json!(["CAO"]));
        assert_eq!(built.groups[0]["audit"]["brands"][0]["source_rows"], 1);
        // Without a split the report says none.
        let none = build_rows(vec![product("R2", "Y")]);
        assert_eq!(none.report["split_registrations"]["registrations"], 0);
    }

    #[test]
    fn every_split_registration_is_counted_with_its_own_rows() {
        let out = |id: &str, name: &str| with_species(product(id, name), &["NAO SE APLICA"]);
        let kept = |id: &str, name: &str| with_species(product(id, name), &["CAO"]);
        let built = build_rows(vec![
            out("R3", "C"),
            out("R3", "C2"),
            kept("R3", "C3"),
            out("R1", "A"),
            kept("R1", "A"),
            kept("R1", "A2"),
            out("R2", "B"),
            kept("R4", "D"),
        ]);
        assert_eq!(
            built.report["split_registrations"],
            json!({
                "registrations": 2,
                "items": [
                    {"regulatory_identifier": "R1", "excluded_rows": 1, "rows_in_groups": 2},
                    {"regulatory_identifier": "R3", "excluded_rows": 2, "rows_in_groups": 1},
                ],
            })
        );
    }

    #[test]
    fn a_column_the_rule_reads_that_is_empty_in_every_row_refuses_the_catalog() {
        let mut no_classes = product("R1", "A");
        no_classes["therapeutic_classes"] = json!([]);
        let error = error_of(vec![no_classes], NO_LIMITS);
        assert_eq!(
            error,
            "Medicamentos veterinários recusados: coluna \"Classe Farmacêutica\" vazia em todas as linhas; nenhum lote foi gravado"
        );
        let error = error_of(vec![with_species(product("R1", "A"), &[])], NO_LIMITS);
        assert!(error.contains("coluna \"Espécie Animal\" vazia"), "{error}");
        // The characteristic only annotates: without it nothing is refused.
        let mut no_characteristic = product("R1", "A");
        no_characteristic["veterinary_details"]["additional_characteristic"] = Value::Null;
        build_rows(vec![no_characteristic]);
        // A row without a registration does not count as a row that has the column.
        let mut dash = product("-", "A");
        dash["therapeutic_classes"] = json!(["X"]);
        let mut empty = product("R1", "B");
        empty["therapeutic_classes"] = json!([]);
        assert!(error_of(vec![dash, empty], NO_LIMITS).contains("Classe Farmacêutica"));
    }

    #[test]
    fn rows_of_a_registration_in_a_group_become_one_brand_with_the_species_united() {
        let mut a = product("R1", "PODOCUR");
        a["veterinary_details"]["species"] = json!(["BOVINO", "CAO"]);
        a["veterinary_details"]["importer"] = json!("IMPORTADORA A");
        a["presentations"] = json!([{"description": "FRASCO 1 L"}, {"description": "FRASCO 5 L"}]);
        let mut b = product("R1", "PODOCUR");
        b["veterinary_details"]["species"] = json!(["CAO", "OVINO"]);
        b["veterinary_details"]["importer"] = json!("IMPORTADORA B");
        b["presentations"] = json!([{"description": "FRASCO 5 L"}, {"description": "BALDE 20 L"}]);
        let built = build_rows(vec![b, a]);
        assert_eq!(built.groups.len(), 1);
        let brands = built.groups[0]["brands"].as_array().unwrap();
        assert_eq!(brands.len(), 1);
        assert_eq!(
            brands[0]["veterinary"]["species"],
            json!(["BOVINO", "CAO", "OVINO"])
        );
        assert_eq!(
            brands[0]["veterinary"]["presentations"],
            json!(["FRASCO 1 L", "FRASCO 5 L", "BALDE 20 L"])
        );
        assert_eq!(built.groups[0]["audit"]["brands"][0]["source_rows"], 2);
        assert_eq!(
            built.report["merged_rows"],
            json!({
                "brands": 1,
                "items": [{
                    "regulatory_identifier": "R1",
                    "rows": 2,
                    "fields": [
                        "presentations",
                        "veterinary_details.importer",
                        "veterinary_details.species",
                    ],
                }],
            })
        );
        assert_eq!(built.report["groups"]["brands"], 1);
    }

    #[test]
    fn the_control_of_fused_rows_follows_the_rule_of_the_old_catalog() {
        for (values, expected) in [
            (vec![json!(false), json!(true)], json!(true)),
            (vec![json!(null), json!(false)], json!(false)),
            (vec![json!(null), json!(null)], json!(null)),
        ] {
            let rows = values
                .into_iter()
                .enumerate()
                .map(|(index, value)| {
                    let mut row = product("R1", "X");
                    row["veterinary_details"]["is_controlled"] = value;
                    row["veterinary_details"]["species"] = json!([format!("S{index}")]);
                    row
                })
                .collect();
            let built = build_rows(rows);
            assert_eq!(
                built.groups[0]["brands"][0]["veterinary"]["is_controlled"],
                expected
            );
        }
    }

    #[test]
    fn the_same_registration_in_two_groups_is_a_brand_of_each() {
        let mut a = product("R1", "X");
        a["active_ingredients"] = json!(["IVERMECTINA"]);
        let mut b = product("R1", "X");
        b["active_ingredients"] = json!(["ABAMECTINA"]);
        let built = build_rows(vec![a, b]);
        assert_eq!(built.groups.len(), 2);
        assert_eq!(built.report["groups"]["registrations_in_several_groups"], 1);
        assert_eq!(built.report["merged_rows"]["brands"], 0);
        assert_eq!(built.report["split_registrations"]["registrations"], 0);
    }

    #[test]
    fn the_prescription_comes_from_the_control_of_the_mapa_and_nothing_else() {
        let mut yes = product("R1", "A");
        yes["active_ingredients"] = json!(["CETAMINA"]);
        yes["veterinary_details"]["is_controlled"] = json!(true);
        // `B` stays `B`: the program does not turn it into `B1`.
        yes["veterinary_details"]["control_groups"] = json!(["B", "C1"]);
        let no = product("R2", "B");
        let mut unknown = product("R3", "C");
        unknown["active_ingredients"] = json!(["ABAMECTINA"]);
        unknown["veterinary_details"]["is_controlled"] = Value::Null;
        let built = build_rows(vec![yes, no, unknown]);
        let ketamine = group_of(&built, "veterinario:ifa:CETAMINA|SOLUCAO");
        let expected = json!({"type": "veterinary_prescription_notification", "basis": "portaria_mapa_837_2025"});
        assert_eq!(ketamine["summary"]["prescription"], expected);
        assert_eq!(
            ketamine["brands"][0]["veterinary"]["prescription"],
            expected
        );
        assert_eq!(ketamine["summary"]["controlled"], true);
        assert_eq!(ketamine["summary"]["control_groups"], json!(["B", "C1"]));
        let free = group_of(&built, "veterinario:ifa:IVERMECTINA|SOLUCAO");
        assert_eq!(
            free["summary"]["prescription"],
            json!({"type": null, "basis": "not_controlled_without_rule"})
        );
        assert_eq!(free["summary"]["controlled"], false);
        let unknown = group_of(&built, "veterinario:ifa:ABAMECTINA|SOLUCAO");
        assert_eq!(
            unknown["summary"]["prescription"],
            json!({"type": null, "basis": "control_unknown"})
        );
        assert_eq!(unknown["summary"]["controlled"], Value::Null);
        assert_eq!(
            built.report["groups"]["controlled"],
            json!({"true": 1, "false": 1, "null": 1})
        );
    }

    #[test]
    fn the_control_of_a_group_follows_its_brands_and_the_divergence_is_marked() {
        let mut a = product("R1", "A");
        a["veterinary_details"]["is_controlled"] = json!(false);
        let mut b = product("R2", "B");
        b["veterinary_details"]["is_controlled"] = Value::Null;
        let mut c = product("R3", "C");
        c["veterinary_details"]["is_controlled"] = json!(true);
        c["veterinary_details"]["control_groups"] = json!(["C1"]);
        // false and null: unknown, not "free".
        let built = build_rows(vec![a.clone(), b.clone()]);
        assert_eq!(built.groups[0]["summary"]["controlled"], Value::Null);
        assert_eq!(
            built.groups[0]["audit"]["divergences"],
            json!({"controlled": true, "control_groups": false})
        );
        // true wins over the others, and the lists differ.
        let built = build_rows(vec![a.clone(), b, c]);
        assert_eq!(built.groups[0]["summary"]["controlled"], true);
        assert_eq!(
            built.groups[0]["audit"]["divergences"],
            json!({"controlled": true, "control_groups": true})
        );
        // Brands that agree have no divergence.
        let mut d = product("R4", "D");
        d["veterinary_details"]["is_controlled"] = json!(false);
        let built = build_rows(vec![a, d]);
        assert_eq!(built.groups[0]["summary"]["controlled"], false);
        assert_eq!(
            built.groups[0]["audit"]["divergences"],
            json!({"controlled": false, "control_groups": false})
        );
    }

    fn keys_of(value: &Value) -> Vec<&str> {
        value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn the_group_has_exactly_the_published_keys_and_nothing_of_the_human_regulation() {
        let built = build_rows(vec![product("R1", "A")]);
        let group = &built.groups[0];
        assert_eq!(
            keys_of(group),
            [
                "audit",
                "brands",
                "catalog",
                "doses",
                "form",
                "form_label",
                "free_entry",
                "grouping",
                "id",
                "key",
                "name",
                "source_forms",
                "substances",
                "summary",
            ]
        );
        assert_eq!(
            keys_of(&group["summary"]),
            [
                "control_groups",
                "controlled",
                "doses",
                "manufacturers",
                "prescription",
                "species"
            ]
        );
        assert_eq!(
            keys_of(&group["brands"][0]),
            [
                "doses",
                "free_entry",
                "manufacturer",
                "manufacturer_cnpj",
                "name",
                "regulatory_identifier",
                "regulatory_status",
                "source_identifier",
                "therapeutic_classes",
                "veterinary",
            ]
        );
        assert_eq!(
            keys_of(&group["brands"][0]["veterinary"]),
            [
                "active_ingredients",
                "administration_route",
                "control_groups",
                "directions",
                "indications",
                "is_controlled",
                "manufacturer_name",
                "origin",
                "prescription",
                "presentations",
                "product_type",
                "species",
                "warnings",
            ]
        );
        assert_eq!(keys_of(&group["audit"]), ["brands", "divergences"]);
        assert_eq!(
            keys_of(&group["audit"]["brands"][0]),
            [
                "additional_characteristic",
                "controlled_ingredient_flags",
                "source_identifier",
                "source_rows"
            ]
        );
        // What the export does not have is empty, never invented.
        assert_eq!(group["free_entry"], true);
        assert_eq!(group["doses"], json!([]));
        assert_eq!(group["summary"]["doses"], json!([]));
        assert_eq!(group["brands"][0]["doses"], json!([]));
        assert_eq!(group["brands"][0]["free_entry"], true);
        assert!(!group.to_string().contains("sncr"));
        assert!(!group.to_string().contains("portaria_344"));
    }

    #[test]
    fn a_control_character_passes_as_it_came_and_is_counted() {
        let mut a = product("R1", "A");
        a["manufacturer"] = json!("RHOBIFARMA \u{96} EPP");
        a["directions"] = json!("linha 1\r\nlinha 2\tfim");
        a["indications"] = json!("texto\u{1}");
        let built = build_rows(vec![a]);
        assert_eq!(
            built.groups[0]["brands"][0]["manufacturer"],
            "RHOBIFARMA \u{96} EPP"
        );
        // The line breaks and the tab of a free text are not control characters.
        assert_eq!(
            built.report["control_characters"],
            json!({"brands": 1, "fields": {"manufacturer": 1, "veterinary.indications": 1}})
        );
        assert_eq!(
            built.report["control_characters"]["fields"].get("veterinary.directions"),
            None
        );
        assert_eq!(
            built.groups[0]["summary"]["manufacturers"],
            json!(["RHOBIFARMA \u{96} EPP"])
        );
    }

    /// A product whose holder has this document, with a name and a factory.
    fn with_holder_document(id: &str, name: &str, document: Value) -> Value {
        let mut row = product(id, name);
        row["manufacturer"] = json!("JOSE DA SILVA");
        row["manufacturer_cnpj"] = document;
        row["veterinary_details"]["manufacturer_name"] = json!("FABRICA DO JOSE");
        row
    }

    #[test]
    fn a_holder_without_a_valid_cnpj_is_published_without_name_and_number() {
        // Anything that is not 14 digits may be a person: a CPF as it is
        // written, with its mask, with the zeros a number lost, or missing.
        let documents = [
            ("plain CPF", json!("12345678901")),
            ("CPF with its mask", json!("123.456.789-01")),
            ("CPF with spaces", json!(" 123 456 789 01 ")),
            ("CPF without its leading zero", json!("2345678901")),
            ("13 digits", json!("1234567890123")),
            ("15 digits", json!("123456789012345")),
            ("letters", json!("12345678XYZ")),
            ("missing", Value::Null),
        ];
        for (label, document) in documents {
            let built = build_rows(vec![with_holder_document("R1", "A", document)]);
            let brand = &built.groups[0]["brands"][0];
            assert_eq!(brand["manufacturer"], Value::Null, "{label}");
            assert_eq!(brand["manufacturer_cnpj"], Value::Null, "{label}");
            assert_eq!(
                brand["veterinary"]["manufacturer_name"],
                Value::Null,
                "{label}"
            );
            assert_eq!(
                built.groups[0]["summary"]["manufacturers"],
                json!([]),
                "{label}"
            );
            let report = built.report.to_string();
            assert!(!report.contains("JOSE"), "{label}");
            assert!(!report.contains("FABRICA"), "{label}");
            assert!(!report.contains("2345678901"), "{label}");
        }
    }

    #[test]
    fn the_report_counts_each_kind_of_holder_without_a_cnpj() {
        let built = build_rows(vec![
            with_holder_document("R1", "A", json!("12345678901")),
            with_holder_document("R2", "B", json!("123.456.789-01")),
            with_holder_document("R3", "C", json!("123")),
            with_holder_document("R4", "D", json!("1234567890123")),
            with_holder_document("R5", "E", Value::Null),
            product("R6", "F"),
        ]);
        // 11 digits, whatever the mask; another size; no document at all.
        assert_eq!(built.report["individual_holder"], 2);
        assert_eq!(built.report["invalid_holder_document"], 2);
        assert_eq!(built.report["missing_holder_document"], 1);
        let holders = built
            .groups
            .iter()
            .flat_map(|group| group["brands"].as_array().unwrap())
            .filter(|brand| brand["manufacturer"] == "LAB A")
            .count();
        assert_eq!(holders, 1);
    }

    #[test]
    fn a_document_in_a_number_cell_leaves_the_holder_out_like_a_missing_one() {
        // The export reader keeps only the text of a cell, and the old catalog
        // must not change, so a number cell reaches the grouping as no document.
        use crate::minimal_xlsx::{Cell, workbook};
        let header: Vec<Cell> = synthetic::COLUMNS
            .iter()
            .map(|name| Cell::Text(name))
            .collect();
        let row: Vec<Cell> = synthetic::COLUMNS
            .iter()
            .map(|name| match *name {
                "Nome do Produto" => Cell::Text("PRODUTO DO JOSE"),
                "Registro do Produto" => Cell::Text("SP0000020-1"),
                "Situação do registro" => Cell::Text("Ativo"),
                "IFA´s" => Cell::Text("PRAZIQUANTEL"),
                "Forma Farmacêutica" => Cell::Text("COMPRIMIDO"),
                "Classe Farmacêutica" => Cell::Text("ANTIPARASITARIO"),
                "Espécie Animal" => Cell::Text("CAO"),
                "Nome  do Estabelecimento" => Cell::Text("JOSE DA SILVA"),
                "Nome Fabricante" => Cell::Text("FABRICA DO JOSE"),
                "CPF/CNPJ" => Cell::Number(12345678901.0),
                "CS_GRUPO_CONTROLE" => Cell::Text("-"),
                "ST_INSUMO_CONTROLADO_PRODUTO" => Cell::Text("N"),
                _ => Cell::Empty,
            })
            .collect();
        let bytes = workbook(&[("Planilha1", &[&header, &row])]);
        let built = build_rows(products_from_xlsx(&bytes).unwrap());
        let brand = &built.groups[0]["brands"][0];
        assert_eq!(brand["manufacturer"], Value::Null);
        assert_eq!(brand["manufacturer_cnpj"], Value::Null);
        assert_eq!(brand["veterinary"]["manufacturer_name"], Value::Null);
        assert_eq!(built.report["missing_holder_document"], 1);
        assert!(!built.report.to_string().contains("JOSE"));
    }

    #[test]
    fn a_cnpj_with_its_mask_is_published_as_its_14_digits() {
        let built = build_rows(vec![with_holder_document(
            "R1",
            "A",
            json!("12.345.678/0001-90"),
        )]);
        let brand = &built.groups[0]["brands"][0];
        assert_eq!(brand["manufacturer"], "JOSE DA SILVA");
        assert_eq!(brand["manufacturer_cnpj"], "12345678000190");
        assert_eq!(brand["veterinary"]["manufacturer_name"], "FABRICA DO JOSE");
        assert_eq!(built.report["individual_holder"], 0);
        assert_eq!(built.report["invalid_holder_document"], 0);
        assert_eq!(built.report["missing_holder_document"], 0);
    }

    #[test]
    fn an_empty_scope_and_the_floor_refuse_the_catalog() {
        let mut cancelled = product("R1", "A");
        cancelled["regulatory_status"] = json!("Cancelado");
        let error = error_of(vec![cancelled], NO_LIMITS);
        assert_eq!(error, "Nenhum medicamento veterinário ativo para agrupar");
        assert!(build_with(&project(&[]), NO_LIMITS).is_err());
        // The floor counts the rows after the exclusion: many rows left out, 999 kept.
        let mut rows = (0..999)
            .map(|index| product(&format!("R{index:04}"), &format!("P{index}")))
            .collect::<Vec<_>>();
        for index in 0..500 {
            rows.push(with_species(
                product(&format!("X{index:04}"), "FORA"),
                &["NAO SE APLICA"],
            ));
        }
        let error = error_of(rows.clone(), LIMITS);
        assert!(
            error.contains("999 linhas nos grupos, abaixo do piso de 1000")
                && error.ends_with("nenhum lote foi gravado"),
            "{error}"
        );
        rows.push(product("R9999", "OUTRO"));
        let built = build_with(&project(&rows), LIMITS).unwrap();
        assert_eq!(built.report["rows"]["in_groups"], 1000);
    }

    #[test]
    fn the_cap_of_the_output_refuses_the_catalog_before_anything_is_written() {
        let rows = vec![product("R1", "A")];
        let size = written_size(&build_rows(rows.clone()).groups[0]);
        let at_cap = Limits {
            max_output: size,
            ..NO_LIMITS
        };
        assert!(build_with(&project(&rows), at_cap).is_ok());
        let below = Limits {
            max_output: size - 1,
            ..NO_LIMITS
        };
        let error = error_of(rows, below);
        assert!(
            error.starts_with("Medicamentos veterinários recusados: a saída passa do teto")
                && error.contains("ADR 0012")
                && error.ends_with("nenhum lote foi gravado"),
            "{error}"
        );
    }

    #[test]
    fn a_row_without_ingredient_and_without_name_goes_to_the_report() {
        let mut empty = product("R1", "...");
        empty["active_ingredients"] = json!([]);
        // Ingredients of punctuation only fall back to the name.
        let mut punctuation = product("R2", "COM NOME");
        punctuation["active_ingredients"] = json!(["---", "/"]);
        let built = build_rows(vec![empty, punctuation, product("R3", "OUTRO")]);
        assert_eq!(
            keys(&built),
            [
                "veterinario:ifa:IVERMECTINA|SOLUCAO",
                "veterinario:produto:COM NOME|SOLUCAO"
            ]
        );
        assert_eq!(built.report["rows"]["without_grouping_text"], 1);
        assert_eq!(
            built.report["without_grouping_text"]["items"],
            json!([{"regulatory_identifier": "R1", "name": "..."}])
        );
        // No key has an empty text.
        for key in keys(&built) {
            assert!(!key.contains(":|"), "{key}");
        }
    }

    #[test]
    fn every_active_row_has_one_destination() {
        let mut rows = Vec::new();
        for index in 0..6 {
            rows.push(product(&format!("R{index}"), &format!("P{index}")));
        }
        rows.push(product("-", "SEM REGISTRO"));
        rows.push(with_species(product("R7", "FORA"), &["NAO SE APLICA"]));
        let mut nameless = product("R8", "");
        nameless["name"] = json!("...");
        nameless["active_ingredients"] = json!([]);
        rows.push(nameless);
        let mut cancelled = product("R9", "X");
        cancelled["regulatory_status"] = json!("Cancelado");
        rows.push(cancelled);
        let built = build_rows(rows);
        let rows = &built.report["rows"];
        assert_eq!(rows["active"], 9);
        assert_eq!(
            rows["in_groups"].as_u64().unwrap()
                + rows["without_registration"].as_u64().unwrap()
                + rows["excluded"].as_u64().unwrap()
                + rows["without_grouping_text"].as_u64().unwrap(),
            rows["active"].as_u64().unwrap()
        );
        assert_eq!(rows["read"], 10);
    }

    #[test]
    fn the_same_rows_in_any_order_give_the_same_bytes() {
        let mut rows = Vec::new();
        for index in 0..12 {
            let mut row = product(&format!("R{:02}", index % 7), &format!("P{}", index % 5));
            row["active_ingredients"] = json!([format!("ING{}", index % 3)]);
            row["veterinary_details"]["species"] = json!([format!("S{index}")]);
            row["veterinary_details"]["importer"] = json!(format!("I{index}"));
            rows.push(row);
        }
        let reference = build_rows(rows.clone());
        let bytes = |built: &Built| {
            (
                serde_json::to_vec_pretty(&built.groups).unwrap(),
                serde_json::to_vec_pretty(&built.report).unwrap(),
            )
        };
        let expected = bytes(&reference);
        for shift in 1..rows.len() {
            let mut shuffled = rows.clone();
            shuffled.rotate_left(shift);
            if shift % 2 == 0 {
                shuffled.reverse();
            }
            assert!(bytes(&build_rows(shuffled)) == expected, "shift {shift}");
        }
    }

    #[test]
    fn the_synthetic_export_gives_the_expected_groups_end_to_end() {
        let rows = products_from_xlsx(&synthetic::bytes()).unwrap();
        let built = build_rows(rows);
        assert_eq!(
            keys(&built),
            [
                "veterinario:ifa:CLORIDRATO DE CETAMINA+CLORIDRATO DE XILAZINA|INJETAVEL",
                "veterinario:ifa:FORMALDEIDO|SOLUCAO",
                "veterinario:ifa:IVERMECTINA|SOLUCAO",
                "veterinario:ifa:PRAZIQUANTEL|COMPRIMIDO",
                "veterinario:produto:SHAMPOO PET|SHAMPOO",
            ]
        );
        let report = &built.report;
        assert_eq!(
            report["rows"],
            json!({
                "read": 11,
                "active": 10,
                "in_groups": 7,
                "without_registration": 1,
                "excluded": 2,
                "without_grouping_text": 0,
            })
        );
        assert_eq!(report["by_status"], json!({"Cancelado": 1}));
        assert_eq!(report["groups"]["brands"], 6);
        assert_eq!(report["groups"]["by_active_ingredients"], 4);
        assert_eq!(report["groups"]["by_product_name"], 1);
        assert_eq!(
            report["groups"]["largest"],
            json!({"key": "veterinario:ifa:IVERMECTINA|SOLUCAO", "brands": 2})
        );
        assert_eq!(
            report["excluded"]["by_reason"],
            json!({"disinfectant_without_species": 1, "no_target_species": 1})
        );
        assert_eq!(report["individual_holder"], 1);
        assert_eq!(report["merged_rows"]["brands"], 1);

        let anesthetic = &built.groups[0];
        assert_eq!(anesthetic["id"], "cv-47febf32ca0229efd93a088984027a34");
        assert_eq!(
            anesthetic["name"],
            "CLORIDRATO DE CETAMINA + CLORIDRATO DE XILAZINA"
        );
        assert_eq!(anesthetic["summary"]["controlled"], true);
        assert_eq!(anesthetic["summary"]["control_groups"], json!(["B", "C1"]));
        assert_eq!(anesthetic["form"], "INJETAVEL");
        assert_eq!(anesthetic["form_label"], "INJETÁVEL");

        let ivermectin = &built.groups[2];
        assert_eq!(ivermectin["id"], "cv-9c5bc6cc9dcaf95de6f60e121d4649c8");
        assert_eq!(
            ivermectin["summary"]["species"],
            json!(["BOVINO", "CAO", "OVINO"])
        );
        assert_eq!(
            ivermectin["summary"]["manufacturers"],
            json!(["LABORATÓRIO ÁGUIA LTDA", "VETERINÁRIA DO SUL SA"])
        );
        assert_eq!(ivermectin["brands"][0]["name"], "IVERMAX 1%");
        assert_eq!(
            ivermectin["brands"][0]["veterinary"]["presentations"],
            json!(["FRASCO(S) COM 50 ML", "FRASCO(S) COM 500 ML"])
        );
        assert_eq!(ivermectin["brands"][1]["name"], "IVERSOL");
        let person = &built.groups[3]["brands"][0];
        assert_eq!(person["manufacturer"], Value::Null);
        assert_eq!(person["manufacturer_cnpj"], Value::Null);
    }

    /// The real export of a preserved run, through the real code. Run with
    /// `MAPA_XLSX=<run>/sources/<export>.xlsx cargo test --locked --release
    /// clinical_veterinary::tests::the_preserved_export -- --ignored
    /// --nocapture`; `VET_OUT_DIR=<dir>` also writes the batches and the report
    /// there, as the run does.
    #[test]
    #[ignore = "needs a preserved export: MAPA_XLSX"]
    fn the_preserved_export_gives_the_numbers_of_the_plan() {
        let xlsx = std::env::var("MAPA_XLSX").expect("MAPA_XLSX");
        let rows = products_from_xlsx(&std::fs::read(xlsx).unwrap()).unwrap();
        let started = std::time::Instant::now();
        let built = build(&project(&rows)).unwrap();
        eprintln!("build: {:.3}s", started.elapsed().as_secs_f64());
        eprintln!("{}", built.log_line());
        let report = &built.report;
        assert_eq!(
            report["rows"],
            json!({
                "read": 2795,
                "active": 2502,
                "in_groups": 2276,
                "without_registration": 129,
                "excluded": 97,
                "without_grouping_text": 0,
            })
        );
        assert_eq!(
            report["by_status"],
            json!({"Cancelado": 220, "Suspenso": 73})
        );
        assert_eq!(report["groups"]["total"], 1504);
        assert_eq!(report["groups"]["by_active_ingredients"], 1172);
        assert_eq!(report["groups"]["by_product_name"], 332);
        assert_eq!(report["groups"]["brands"], 2268);
        assert_eq!(report["groups"]["registrations_in_several_groups"], 2);
        assert_eq!(
            report["groups"]["largest"],
            json!({"key": "veterinario:ifa:IVERMECTINA|SOLUCAO", "brands": 24})
        );
        assert_eq!(report["groups"]["output_bytes"], REAL_OUTPUT_BYTES);
        assert_eq!(
            report["excluded"]["by_reason"],
            json!({"disinfectant_without_species": 14, "no_target_species": 83})
        );
        assert_eq!(
            report["excluded"]["by_category"],
            json!({"antiseptic": 0, "disinfectant": 66, "pesticide": 13})
        );
        assert_eq!(
            report["excluded"]["kept_with_category"],
            json!({
                "rows": 234,
                "by_category": {
                    "antiseptic": {"with_species": 61, "without_species": 6},
                    "disinfectant": {"with_species": 20, "without_species": 0},
                    "pesticide": {"with_species": 138, "without_species": 12},
                },
            })
        );
        assert_eq!(report["merged_rows"]["brands"], 8);
        assert_eq!(report["split_registrations"]["registrations"], 0);
        assert_eq!(report["control_characters"]["brands"], 12);
        assert_eq!(report["individual_holder"], 0);
        assert_eq!(report["invalid_holder_document"], 0);
        // The active products with a registration and no document in the export
        // (HALQUINOL and RINGER COM LACTATO), counted from the preserved batches.
        assert_eq!(report["missing_holder_document"], 2);
        // No spelling the rule does not know: a new one would show up here.
        let values = &report["excluded"]["source_values"];
        for (field, known) in [
            (
                "therapeutic_classes",
                ["DESINFETANTE", "ANTISSEPTICO", "PESTICIDA"],
            ),
            ("additional_characteristic", ["PESTICIDAS", "", ""]),
            ("species", ["NAO SE APLICA", "INSTALACAO AVIARIOS", ""]),
        ] {
            let stem = known[0].chars().take(6).collect::<String>();
            for value in values[field].as_object().unwrap().keys() {
                let like = value.starts_with(&stem)
                    || value.starts_with("INSTALACAO")
                    || value.contains("PESTICID")
                    || value.contains("ANTISSEPTIC");
                assert!(!like || known.contains(&value.as_str()), "{field}: {value}");
            }
        }
        eprintln!("{}", serde_json::to_string(&report["rows"]).unwrap());
        eprintln!("{}", serde_json::to_string(&report["by_status"]).unwrap());
        eprintln!("{}", serde_json::to_string(&report["groups"]).unwrap());
        let excluded = &report["excluded"];
        eprintln!("by_reason {}", excluded["by_reason"]);
        eprintln!("by_category {}", excluded["by_category"]);
        eprintln!("kept {}", excluded["kept_with_category"]);
        eprintln!("source_values {}", excluded["source_values"]);
        eprintln!("merged {}", report["merged_rows"]["brands"]);
        eprintln!("split {}", report["split_registrations"]["registrations"]);
        eprintln!("control {}", report["control_characters"]);
        eprintln!(
            "holders {} {}",
            report["individual_holder"], report["invalid_holder_document"]
        );
        if let Some(dir) = std::env::var_os("VET_OUT_DIR") {
            let dir = std::path::PathBuf::from(dir);
            crate::output::write_batches(&dir, "clinical-veterinary-medicines", built.groups, 1000)
                .unwrap();
            std::fs::write(
                dir.join(REPORT_FILE),
                serde_json::to_vec_pretty(&built.report).unwrap(),
            )
            .unwrap();
        }
    }
}
