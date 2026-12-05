//! Clinical medicines: groups of registrations by DCB substance and dosage form.

use crate::{
    package::PackageRules,
    portaria::{PortariaClassifier, normalize_text},
    prescription::{
        DoseEvidence, Status, Suggestion, Types, check_against_portaria, portaria_rule,
        resolve_by_registrations, restriction_text_types, types_json,
    },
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
fn split_ingredients(text: &str) -> Vec<&str> {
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
        "portaria_344_lists",
        "sncr_prescription_types",
        "physical_forms",
        "active_ingredients",
        "presentations",
    ] {
        out.insert(field.into(), row[field].clone());
    }
    out.insert(
        "explicit_prescription_types".into(),
        text.explicit.iter().copied().collect::<Vec<_>>().into(),
    );
    out.insert("prescription_retention".into(), text.retention.into());
    Some(Value::Object(out))
}

const UNKNOWN_FORM: &str = "NAO INFORMADA";
const NO_CONCENTRATION: &str = "SEM CONCENTRACAO";

/// A substance of a registration, after the DCB matching.
#[derive(Clone, Debug)]
struct Substance {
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
struct Registration<'a> {
    row: &'a Value,
    id: &'a str,
    explicit: Types,
    retention: bool,
    substances: Vec<Substance>,
    /// Canonical forms declared by the registration.
    declared_forms: BTreeSet<String>,
    /// Presentation indexes by the canonical form of the group they go to.
    assigned: BTreeMap<String, Vec<usize>>,
    unassigned: Vec<usize>,
}

impl Registration<'_> {
    fn name(&self) -> &str {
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
fn concentration_key(concentration: Option<&str>) -> String {
    match concentration.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => text.to_uppercase().split_whitespace().collect::<String>(),
        None => NO_CONCENTRATION.to_string(),
    }
}

/// Dose per unit in mg of a plain concentration ("50MG", "0,5G", "1.000MG").
/// Ratios ("50MG/ML"), percentages and associations ("37,5MG+325MG") have none.
fn dose_mg(key: &str) -> Option<f64> {
    static PATTERN: OnceLock<Regex> = OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        Regex::new(r"^(\d+(?:\.\d{3})*(?:,\d+)?)(MG|G|MCG)$").expect("valid dose pattern")
    });
    let captures = pattern.captures(key)?;
    let number = captures[1]
        .replace('.', "")
        .replace(',', ".")
        .parse::<f64>()
        .ok()?;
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

fn title_case(form: &str) -> String {
    form.split_whitespace()
        .map(|word| {
            if matches!(
                word,
                "DE" | "DA" | "DO" | "PARA" | "COM" | "E" | "EM" | "SEM"
            ) {
                return word.to_lowercase();
            }
            let mut chars = word.chars();
            chars
                .next()
                .map(|first| first.to_string() + &chars.as_str().to_lowercase())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn group_id(key: &str) -> String {
    let digest = Sha256::digest(key.as_bytes());
    let hex = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("cm-{}", &hex[..16])
}

/// One registration inside a group, with the presentations that go to the group.
struct Member {
    registration: usize,
    presentations: Vec<usize>,
}

struct GroupBuilder {
    form: String,
    substances: BTreeMap<String, Substance>,
    source_forms: BTreeSet<String>,
    members: Vec<Member>,
}

/// One concentration of a group.
struct PresentationAggregate {
    display: Option<String>,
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
        format!(
            "Medicamentos clínicos: {} registros em {} grupos; casamento DCB por menção ({layers}); {} registros com todas as substâncias casadas; {} apresentações sem atribuição; {} grupos com divergência{conflicts}",
            self.registrations,
            self.groups,
            self.fully_matched_registrations,
            self.unassigned_presentations,
            self.groups_with_divergence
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

/// Builds the groups. Every input must come from [`project`].
pub(crate) fn build(
    inputs: &[Value],
    dcb: &[Value],
    classifier: &PortariaClassifier,
    rules: &ClinicalRules,
) -> Result<Built, Box<dyn Error>> {
    let index = SubstanceIndex::new(rules.matching(), dcb);
    let mut summary = Summary {
        dcb_conflicts: index.conflicting_numbers().len(),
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
        registrations.push(Registration {
            row,
            id: row["source_identifier"].as_str().unwrap_or_default(),
            explicit: string_set(&row["explicit_prescription_types"]),
            retention: row["prescription_retention"] == true,
            substances: substances.into_values().collect(),
            declared_forms,
            assigned,
            unassigned,
        });
    }
    registrations.sort_by(|a, b| (a.name(), a.id).cmp(&(b.name(), b.id)));
    summary.registrations = registrations.len();

    let mut builders: BTreeMap<String, GroupBuilder> = BTreeMap::new();
    for (position, registration) in registrations.iter().enumerate() {
        let mut forms = registration.declared_forms.clone();
        forms.extend(registration.assigned.keys().cloned());
        if forms.is_empty() {
            forms.insert(UNKNOWN_FORM.to_string());
        }
        let substance_key = registration
            .substances
            .iter()
            .map(|substance| substance.key.as_str())
            .collect::<Vec<_>>()
            .join("+");
        for form in forms {
            let builder = builders
                .entry(format!("{substance_key}|{form}"))
                .or_insert_with(|| GroupBuilder {
                    form: form.clone(),
                    substances: BTreeMap::new(),
                    source_forms: BTreeSet::new(),
                    members: Vec::new(),
                });
            for substance in &registration.substances {
                match builder.substances.get_mut(&substance.key) {
                    Some(existing) => existing.merge(substance),
                    None => {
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

    let mut groups = Vec::with_capacity(builders.len());
    let mut ids = BTreeSet::new();
    for (key, builder) in &builders {
        let id = group_id(key);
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
            key,
            &id,
            builder,
            &registrations,
        );
        if facts.has_divergence() {
            summary.groups_with_divergence += 1;
        }
        groups.push(render_legacy(&facts));
    }
    summary.groups = groups.len();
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
    let dcb_complete = substances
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
    let base_rule = portaria_rule(&lists, &ingredients, &forms, &evidence(None));
    let has_no_list = base_rule.status == Status::None;
    let dose_group = base_rule.dose_dependent;

    // Concentrations of the group.
    let mut aggregates: BTreeMap<String, PresentationAggregate> = BTreeMap::new();
    for member in &builder.members {
        let registration = &registrations[member.registration];
        for &presentation in &member.presentations {
            let item = &registration.presentations()[presentation];
            let concentration = item["concentration"].as_str();
            let aggregate = aggregates
                .entry(concentration_key(concentration))
                .or_insert_with(|| PresentationAggregate {
                    display: concentration
                        .map(str::trim)
                        .filter(|text| !text.is_empty())
                        .map(str::to_string),
                    registrations: BTreeSet::new(),
                    items: Vec::new(),
                });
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
            portaria_rule(&lists, &ingredients, &forms, &evidence(dose_mg(key)))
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

    let name = substances
        .iter()
        .map(|substance| substance.display_name())
        .collect::<Vec<_>>()
        .join(" + ");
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

/// The group in the layout that `master` published before ADR 0007.
fn render_legacy(facts: &GroupFacts) -> Value {
    let registrations = facts.registrations;
    let builder = facts.builder;
    let registrations_json = facts
        .members
        .iter()
        .zip(&builder.members)
        .map(|(member, source)| {
            let registration = &registrations[member.registration];
            let positions = &source.presentations;
            // The set only answers "seen already" in constant time; the vector keeps the
            // order of the presentations.
            let mut concentrations = Vec::new();
            let mut seen_concentrations = HashSet::new();
            for &presentation in positions {
                if let Some(text) =
                    registration.presentations()[presentation]["concentration"].as_str()
                {
                    let text = text.trim().to_string();
                    if !text.is_empty() && seen_concentrations.insert(text.clone()) {
                        concentrations.push(text);
                    }
                }
            }
            let row = registration.row;
            serde_json::json!({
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
                "portaria_344_lists": row["portaria_344_lists"],
                "sncr_prescription_types": row["sncr_prescription_types"],
                "declared_prescription_types": types_json(&member.declared),
                "sncr_suggestion": member.suggestion.to_json(),
                "concentrations": concentrations,
                "unassigned_presentations": registration
                    .unassigned
                    .iter()
                    .map(|&index| registration.presentations()[index]["description"].clone())
                    .collect::<Vec<_>>(),
            })
        })
        .collect::<Vec<_>>();

    let presentations_json = facts
        .keys
        .iter()
        .map(|key| {
            let aggregate = &facts.aggregates[key];
            let items = aggregate
                .items
                .iter()
                .map(|&(registration, presentation)| {
                    let registration = &registrations[registration];
                    let item = &registration.presentations()[presentation];
                    serde_json::json!({
                        "registration": registration.id,
                        "registration_number": item["registration_number"],
                        "ean": item["ean"],
                        "ggrem": item["ggrem"],
                        "description": item["description"],
                        "expanded_description": item["expanded_description"],
                        "physical_form": item["physical_form"],
                        "hospital_restricted": hospital_restricted(&item["hospital_restricted"]),
                        "pmc": item["pmc"],
                    })
                })
                .collect::<Vec<_>>();
            serde_json::json!({
                "concentration": aggregate.display,
                "concentration_key": key,
                "portaria_rule": facts.presentation_rules[key].to_json(),
                "sncr_suggestion": facts.presentation_suggestions[key].to_json(),
                "registrations": aggregate
                    .registrations
                    .iter()
                    .map(|&registration| registrations[registration].id)
                    .collect::<BTreeSet<_>>(),
                "items": items,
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
    serde_json::json!({
        "id": facts.id,
        "key": facts.key,
        "name": facts.name,
        "form": builder.form,
        "form_label": title_case(&builder.form),
        "source_forms": builder.source_forms,
        "dcb_complete": facts.dcb_complete,
        "substances": facts.substances,
        "portaria_344_lists": lists_json(&facts.lists),
        "portaria_rule": facts.group_rule.to_json(),
        "sncr_suggestion": facts.group_suggestion.to_json(),
        "presentations": presentations_json,
        "registrations": registrations_json,
        "divergences": {
            "has_divergence": facts.has_divergence(),
            "sncr_types": {
                "indicated": indicated_json,
                "registrations_disagree": facts.disagree,
                "differs_from_portaria": facts.differs,
            },
            "portaria_344_lists": {"divergent": facts.divergent_lists},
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

    fn groups_of(rows: &[Value]) -> Vec<Value> {
        build_with(rows).groups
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
        let groups = groups_of(&escitalopram_rows());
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
        let groups = groups_of(&rows);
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
        let groups = groups_of(&escitalopram_rows());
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
        let groups = groups_of(&escitalopram_rows());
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
        let first = groups_of(&rows);
        let second = groups_of(&shuffled);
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
        let groups = groups_of(&rows);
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
        let groups = groups_of(&tramadol_rows());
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
        let groups = groups_of(&tramadol_rows());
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
        let groups = groups_of(&[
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
        let groups = groups_of(&[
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
        let groups = groups_of(&rows);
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
        let groups = groups_of(&rows);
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
        let groups = groups_of(&rows);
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
                "amoxicilina",
                &["COMPRIMIDO"],
                &[RET_TEXT],
                &[],
                &["RET"],
                &[("500 MG", "Comprimido")],
            ),
            medicine(
                "registration:r2",
                "R2",
                "amoxicilina",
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
        let groups = groups_of(&rows);
        let amoxicillin = group(&groups, "dcb:100|COMPRIMIDO");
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
        assert_eq!(tablet["presentations"].as_array().unwrap().len(), 1);
        assert_eq!(solution["presentations"].as_array().unwrap().len(), 1);
        // The presentation without a form cannot choose between the two forms.
        assert_eq!(built.summary.unassigned_presentations, 1);
        assert_eq!(
            registration(tablet, "registration:m")["unassigned_presentations"]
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
        let groups = groups_of(&rows);
        assert_eq!(groups.len(), 1);
        assert_eq!(
            group(&groups, "dcb:100|NAO INFORMADA")["form_label"],
            "Nao Informada"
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
        let groups = groups_of(&rows);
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
    fn dose_reads_plain_strengths_only() {
        assert_eq!(dose_mg("100MG"), Some(100.0));
        assert_eq!(dose_mg("0,5G"), Some(500.0));
        assert_eq!(dose_mg("1.000MG"), Some(1000.0));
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
        assert_eq!(
            built.groups[0]["presentations"].as_array().unwrap().len(),
            4_000
        );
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
        let published = built.groups[0]["registrations"][0]["concentrations"]
            .as_array()
            .unwrap();
        assert_eq!(published.len(), 8_000);
        assert_eq!(published[0], "1 MG");
        assert_eq!(published[7_999], "8000 MG");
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
        assert_eq!(group_id("dcb:1|COMPRIMIDO"), group_id("dcb:1|COMPRIMIDO"));
        assert_ne!(group_id("dcb:1|COMPRIMIDO"), group_id("dcb:1|CAPSULA"));
        // SHA-256 of the key, first 16 hexadecimal digits.
        assert_eq!(group_id("a"), "cm-ca978112ca1bbdca");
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
        let groups = groups_of(&rows);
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
        let groups = groups_of(&[codeine(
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
        let groups = groups_of(&[codeine("registration:a", "fosfato de codeína; paracetamol")]);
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
        let groups = groups_of(&rows);
        assert_eq!(groups.len(), 1);
        let substances = groups[0]["substances"].as_array().unwrap();
        assert_eq!(substances.len(), 1);
        assert_eq!(
            substances[0]["source_names"],
            serde_json::json!(["CLORIDRATO DE BUSPIRONA", "cloridrato de buspirona"])
        );
        assert_eq!(groups[0]["key"], "dcb:812|COMPRIMIDO");
    }
}
