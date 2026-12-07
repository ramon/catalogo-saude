use crate::portaria::{match_key, normalize_text};
use crate::retention::{self, Signals, Substance, Verdict};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Whether `substance` (a Portaria spelling, such as `DIIDROCODEINA`) is a
/// word sequence of an ingredient, also when the ingredient writes `di-hidro`.
fn has_substance(ingredients: &BTreeSet<String>, substance: &str) -> bool {
    ingredients.iter().any(|ingredient| {
        let needle = format!(" {substance} ");
        format!(" {} ", normalize_text(ingredient)).contains(&needle)
            || format!(" {} ", match_key(ingredient)).contains(&needle)
    })
}

/// B1 substances that need the special control prescription (`RCE`) instead of
/// the B notification (`NRB`).
const B1_RCE_SUBSTANCES: [&str; 5] = [
    "FENOBARBITAL",
    "METILFENOBARBITAL",
    "BARBITAL",
    "BARBEXACLONA",
    "PERAMPANEL",
];

fn is_b1_rce(ingredients: &BTreeSet<String>) -> bool {
    B1_RCE_SUBSTANCES
        .iter()
        .any(|name| has_substance(ingredients, name))
}

// Evidence is limited to dosage forms/routes, never indication or product names.
fn routes(forms: &BTreeSet<String>, presentations: &[Value]) -> (bool, bool) {
    let mut topical = false;
    let mut systemic = false;
    for form in forms.iter().map(String::as_str).chain(
        presentations
            .iter()
            .filter_map(|p| p["physical_form"].as_str()),
    ) {
        let form = normalize_text(form);
        topical |= form
            .split_whitespace()
            .any(|word| matches!(word, "CREME" | "GEL" | "POMADA"))
            || ["DERMATOLOG", "CUTAN", "TOPIC"]
                .iter()
                .any(|term| form.contains(term));
        systemic |= [
            "CAPSULA",
            "COMPRIMIDO",
            "INJETAVEL",
            "ORAL",
            "INTRAMUSCULAR",
            "INTRAVENOSA",
        ]
        .iter()
        .any(|term| form.contains(term));
    }
    (topical, systemic)
}

/// What the restriction texts of a registration say about the prescription.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct RestrictionText {
    /// Types named by the text ("Notificação de Receita A/B/B2", "Receita de
    /// Controle Especial").
    pub(crate) explicit: BTreeSet<&'static str>,
    /// The text only says "retenção de receita", which is not an SNCR type.
    pub(crate) retention: bool,
}

/// The single reading of the restriction texts, shared by the `medicines`
/// classification and by the clinical medicines catalog.
pub(crate) fn restriction_text_types(restrictions: &BTreeSet<String>) -> RestrictionText {
    let mut explicit = BTreeSet::new();
    let mut retention = false;
    for restriction in restrictions {
        let text = normalize_text(restriction);
        let words = text.split_whitespace().collect::<Vec<_>>();
        for pair in words.windows(2) {
            if pair[0] == "RECEITA" {
                match pair[1] {
                    "A" => {
                        explicit.insert("NRA");
                    }
                    "B" => {
                        explicit.insert("NRB");
                    }
                    "B2" => {
                        explicit.insert("NRB2");
                    }
                    _ => {}
                }
            }
        }
        if text.contains("RECEITA DE CONTROLE ESPECIAL") {
            explicit.insert("RCE");
        }
        retention |= text.contains("RETENCAO DE RECEITA");
    }
    RestrictionText {
        explicit,
        retention,
    }
}

/// The SNCR types of a registration (`sncr_prescription_types`).
///
/// Precedence (ADR 0009, decision 4): the type of the Portaria 344 lists and the
/// type the restriction text names (`NRA`, `NRB`, `NRB2`, `RCE`) win, as before;
/// when there is none and the IN 360/2025 applies to the registration, the type
/// is `RET`, unless the Portaria left it empty because it is not resolved (a
/// `C3` recipe of its own, an addendum of `A1`/`A2` that needs the dose, `C2` and
/// `C5` without proof of a topical route).
pub(crate) fn classify_prescriptions(
    restrictions: &BTreeSet<String>,
    lists: &BTreeSet<String>,
    ingredients: &BTreeSet<String>,
    forms: &BTreeSet<String>,
    presentations: &[Value],
    retention: &Verdict,
) -> BTreeSet<&'static str> {
    let types = portaria_and_text_types(restrictions, lists, ingredients, forms, presentations);
    if types.is_empty()
        && retention.applies()
        && !portaria_left_it_unresolved(lists, forms, presentations)
    {
        return BTreeSet::from(["RET"]);
    }
    types
}

/// Whether an empty result of the Portaria means "not resolved or a recipe of its
/// own" and not "no special recipe": the IN 360/2025 does not turn it into `RET`.
fn portaria_left_it_unresolved(
    lists: &BTreeSet<String>,
    forms: &BTreeSet<String>,
    presentations: &[Value],
) -> bool {
    let has_list = |code| lists.iter().any(|list| list == code);
    if has_list("C3") || has_list("A1") || has_list("A2") {
        return true;
    }
    if has_list("C2") || has_list("C5") {
        let (topical, systemic) = routes(forms, presentations);
        return !(topical && !systemic);
    }
    false
}

/// What the lists of the Portaria 344 and the restriction text say, without the
/// IN 360/2025.
fn portaria_and_text_types(
    restrictions: &BTreeSet<String>,
    lists: &BTreeSet<String>,
    ingredients: &BTreeSet<String>,
    forms: &BTreeSet<String>,
    presentations: &[Value],
) -> BTreeSet<&'static str> {
    if restrictions.is_empty() {
        return BTreeSet::new();
    }
    let RestrictionText {
        explicit,
        retention,
    } = restriction_text_types(restrictions);
    let has_list = |code| lists.iter().any(|list| list == code);
    let (topical, systemic) = routes(forms, presentations);
    // These medicines have a specific prescription outside the SNCR categories.
    if has_list("C3")
        && (has_substance(ingredients, "LENALIDOMIDA")
            || has_substance(ingredients, "POMALIDOMIDA"))
    {
        return BTreeSet::new();
    }
    if has_list("C3") && has_substance(ingredients, "TALIDOMIDA") {
        return BTreeSet::from(["NRT"]);
    }
    if has_list("C3") {
        return BTreeSet::new();
    }
    if has_list("B1") && is_b1_rce(ingredients) && lists.len() == 1 {
        return BTreeSet::from(["RCE"]);
    }
    if has_list("C2") {
        return if systemic && !topical {
            BTreeSet::from(["NRR"])
        } else {
            BTreeSet::new()
        };
    }
    if has_list("C5") {
        if topical {
            return BTreeSet::new();
        }
        if systemic || explicit.contains("RCE") {
            return BTreeSet::from(["RCE"]);
        }
        return BTreeSet::new();
    }
    if !explicit.is_empty() {
        return explicit;
    }
    if lists.is_empty() {
        return if retention {
            BTreeSet::from(["RET"])
        } else {
            BTreeSet::new()
        };
    }
    let mut result = BTreeSet::new();
    for list in lists {
        match list.as_str() {
            // Dose/form-dependent addenda cannot be resolved from a substance name.
            "A1" if !has_substance(ingredients, "OXICODONA")
                && !has_substance(ingredients, "BUPRENORFINA")
                && !has_substance(ingredients, "DIFENOXILATO")
                && !has_substance(ingredients, "OPIO") =>
            {
                result.insert("NRA");
            }
            "A2" => {} // Preparations in the addenda can use RCE.
            "A3" => {
                result.insert("NRA");
            }
            "B1" => {
                result.insert(if is_b1_rce(ingredients) { "RCE" } else { "NRB" });
            }
            "B2" => {
                result.insert("NRB2");
            }
            "C1" => {
                result.insert("RCE");
            }
            "C5" if systemic && !topical => {
                result.insert("RCE");
            }
            _ => {} // C4, precursors and prohibited lists do not imply an SNCR recipe.
        }
    }
    result
}

/// Sorted set of SNCR prescription types, e.g. `{"NRA"}` or `{"NRB", "RCE"}`.
pub(crate) type Types = BTreeSet<String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Status {
    Resolved,
    Indeterminate,
    /// The type depends on the presentation (dose-dependent addendum).
    ByPresentation,
    /// No Portaria 344 list applies.
    None,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Resolved => "resolved",
            Self::Indeterminate => "indeterminate",
            Self::ByPresentation => "by_presentation",
            Self::None => "none",
        }
    }
}

/// One option of the vote: a whole set of types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Vote {
    pub(crate) types: Types,
    /// `declared + portaria_fallback`.
    pub(crate) count: usize,
    /// Registrations that declare exactly this set of types.
    pub(crate) declared: usize,
    /// Registrations without a declared type that vote with the Portaria rule.
    pub(crate) portaria_fallback: usize,
    pub(crate) matches_portaria: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Counts {
    pub(crate) registrations: usize,
    pub(crate) with_type: usize,
    pub(crate) without_type: usize,
    pub(crate) portaria_fallback: usize,
}

/// Warning that compares a suggestion with the Portaria rule of its scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Check {
    /// `agrees`, `differs`, `compatible`, `not_applicable` or `not_comparable`.
    pub(crate) result: &'static str,
    pub(crate) expected: Types,
    pub(crate) candidate_types: Types,
    pub(crate) rules: Vec<String>,
}

/// Suggested prescription type of a scope (group, presentation or registration).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Suggestion {
    pub(crate) status: Status,
    pub(crate) types: Types,
    pub(crate) candidate_types: Types,
    pub(crate) basis: &'static str,
    pub(crate) rules: Vec<String>,
    /// Set by [`portaria_rule`] when a dose or formulation addendum applies to the
    /// substance and leaves the rule undetermined for the evidence it was given.
    /// It marks the group as one with a dose rule, whether or not the dose of a
    /// presentation can settle it (addenda that never resolve, as for propiram,
    /// are included). Internal: it is not published.
    pub(crate) dose_dependent: bool,
    pub(crate) votes: Option<Vec<Vote>>,
    pub(crate) counts: Option<Counts>,
    pub(crate) portaria_check: Option<Check>,
}

pub(crate) fn types_json(types: &Types) -> Value {
    Value::from(types.iter().cloned().collect::<Vec<_>>())
}

impl Suggestion {
    pub(crate) fn new(
        status: Status,
        types: Types,
        candidate_types: Types,
        basis: &'static str,
        rules: Vec<String>,
    ) -> Self {
        Self {
            status,
            types,
            candidate_types,
            basis,
            rules,
            dose_dependent: false,
            votes: None,
            counts: None,
            portaria_check: None,
        }
    }

    fn resolved(types: Types, basis: &'static str, rules: Vec<String>) -> Self {
        Self::new(Status::Resolved, types.clone(), types, basis, rules)
    }

    fn indeterminate(candidates: Types, basis: &'static str, rules: Vec<String>) -> Self {
        Self::new(
            Status::Indeterminate,
            Types::new(),
            candidates,
            basis,
            rules,
        )
    }

    /// The whole suggestion: its decision and its evidence.
    pub(crate) fn to_json(&self) -> Value {
        let mut json = self.decision_json();
        if let (Some(whole), Value::Object(evidence)) = (json.as_object_mut(), self.evidence_json())
        {
            whole.extend(evidence);
        }
        json
    }

    /// What a screen reads: the status, the types, the candidates, the basis and,
    /// when there is one, the check against the Portaria (the warning to show).
    pub(crate) fn decision_json(&self) -> Value {
        let mut json = serde_json::json!({
            "status": self.status.as_str(),
            "types": types_json(&self.types),
            "candidate_types": types_json(&self.candidate_types),
            "basis": self.basis,
        });
        if let Some(check) = &self.portaria_check {
            json["portaria_check"] = serde_json::json!({
                "result": check.result,
                "expected": types_json(&check.expected),
                "candidate_types": types_json(&check.candidate_types),
                "rules": check.rules,
            });
        }
        json
    }

    /// What explains the decision: the rules, and the votes and counts when the
    /// suggestion came from a vote.
    pub(crate) fn evidence_json(&self) -> Value {
        let mut json = serde_json::json!({"rules": self.rules});
        if let Some(votes) = &self.votes {
            json["votes"] = votes
                .iter()
                .map(|vote| {
                    serde_json::json!({
                        "types": types_json(&vote.types),
                        "count": vote.count,
                        "declared": vote.declared,
                        "portaria_fallback": vote.portaria_fallback,
                        "matches_portaria": vote.matches_portaria,
                    })
                })
                .collect();
        }
        if let Some(counts) = &self.counts {
            json["counts"] = serde_json::json!({
                "registrations": counts.registrations,
                "with_type": counts.with_type,
                "without_type": counts.without_type,
                "portaria_fallback": counts.portaria_fallback,
            });
        }
        json
    }
}

/// What the dose-dependent addenda need to know about a presentation.
pub(crate) struct DoseEvidence<'a> {
    /// Number of distinct substances of the group, hydrates of one salt counted
    /// once (an association is never resolved). Not for sodium and potassium
    /// salts: see `MatchRules::hydration_free_key`.
    pub(crate) substances: usize,
    /// Canonical dosage form of the group.
    pub(crate) form: &'a str,
    /// Dose per unit in mg, when the concentration is a plain dose.
    pub(crate) dose_mg: Option<f64>,
}

enum DoseKind {
    /// RCE up to `limit_mg` per unit of a unit form, NRA above.
    Unit { limit_mg: f64 },
    /// The addendum needs an association or a concentration that is not modeled.
    Never,
    /// A1 addendum 5: the rule speaks of controlled-release tablets, but any
    /// form of the group with both "LIBERACAO" and "CONTROLADA" uses the 40 mg
    /// threshold (RCE up to it, NRA above), without checking for a unit form.
    ControlledRelease,
    /// A1 addendum 8: the transdermal patch matrix cannot be proven.
    Patch,
}

struct DoseRow {
    list: &'static str,
    substances: &'static [&'static str],
    addendum: &'static str,
    kind: DoseKind,
}

/// Addenda of the Portaria 344 whose type depends on dose or formulation, as
/// read in `docs/research/sncr-prescription-types.md` ("A2 e concentrações").
const DOSE_ROWS: &[DoseRow] = &[
    DoseRow {
        list: "A2",
        substances: &["TRAMADOL"],
        addendum: "A2 adendo 3",
        kind: DoseKind::Unit { limit_mg: 100.0 },
    },
    DoseRow {
        list: "A2",
        substances: &[
            "ACETILDIIDROCODEINA",
            "CODEINA",
            "DIIDROCODEINA",
            "ETILMORFINA",
            "FOLCODINA",
            "NICODICODINA",
            "NORCODEINA",
        ],
        addendum: "A2 adendo 2",
        kind: DoseKind::Unit { limit_mg: 100.0 },
    },
    DoseRow {
        list: "A2",
        substances: &["DEXTROPROPOXIFENO"],
        addendum: "A2 adendo 4",
        kind: DoseKind::Unit { limit_mg: 100.0 },
    },
    DoseRow {
        list: "A2",
        substances: &["NALBUFINA"],
        addendum: "A2 adendo 5",
        kind: DoseKind::Unit { limit_mg: 10.0 },
    },
    DoseRow {
        list: "A2",
        substances: &["PROPIRAM"],
        addendum: "A2 adendo 6",
        kind: DoseKind::Never,
    },
    DoseRow {
        list: "A1",
        substances: &["DIFENOXILATO"],
        addendum: "A1 adendo 2",
        kind: DoseKind::Never,
    },
    DoseRow {
        list: "A1",
        substances: &["OPIO"],
        addendum: "A1 adendo 3",
        kind: DoseKind::Never,
    },
    DoseRow {
        list: "A1",
        substances: &["OXICODONA"],
        addendum: "A1 adendo 5",
        kind: DoseKind::ControlledRelease,
    },
    DoseRow {
        list: "A1",
        substances: &["BUPRENORFINA"],
        addendum: "A1 adendo 8",
        kind: DoseKind::Patch,
    },
];

const UNIT_FORMS: [&str; 7] = [
    "COMPRIMIDO",
    "CAPSULA",
    "DRAGEA",
    "SUPOSITORIO",
    "OVULO",
    "PASTILHA",
    "GOMA",
];

fn types_of(codes: &[&str]) -> Types {
    codes.iter().map(|code| code.to_string()).collect()
}

/// Outcome of one list or addendum: resolved types or pending candidates.
enum Component {
    Resolved(Types),
    Pending(Types),
}

fn dose_component(row: &DoseRow, dose: &DoseEvidence) -> Component {
    let candidates = types_of(&["NRA", "RCE"]);
    let tokens = dose.form.split_whitespace().collect::<Vec<_>>();
    let unit_form = tokens
        .first()
        .is_some_and(|token| UNIT_FORMS.contains(token));
    if dose.substances != 1 {
        return Component::Pending(candidates);
    }
    match &row.kind {
        DoseKind::Never => Component::Pending(candidates),
        DoseKind::Unit { limit_mg } => match dose.dose_mg {
            Some(mg) if unit_form => {
                Component::Resolved(types_of(&[if mg <= *limit_mg { "RCE" } else { "NRA" }]))
            }
            _ => Component::Pending(candidates),
        },
        DoseKind::ControlledRelease => {
            if tokens.contains(&"LIBERACAO") && tokens.contains(&"CONTROLADA") {
                match dose.dose_mg {
                    Some(mg) => {
                        Component::Resolved(types_of(&[if mg <= 40.0 { "RCE" } else { "NRA" }]))
                    }
                    None => Component::Pending(candidates),
                }
            } else if unit_form && !tokens.contains(&"LIBERACAO") {
                Component::Resolved(types_of(&["NRA"]))
            } else {
                // "Liberação prolongada" is not the "liberação controlada" of the addendum.
                Component::Pending(candidates)
            }
        }
        DoseKind::Patch => {
            if tokens.contains(&"ADESIVO") {
                Component::Pending(candidates)
            } else {
                Component::Resolved(types_of(&["NRA"]))
            }
        }
    }
}

/// Basis of the rule of a group that has no substance, so no list to apply: the
/// type of prescription is left to the physician (ADR 0008).
pub(crate) const NO_SUBSTANCE_BASIS: &str = "no_substance";

/// The type the Portaria 344 gives to the group, by list and, when an addendum
/// depends on it, by dose and form. It never reads the restriction text.
pub(crate) fn portaria_rule(
    lists: &BTreeSet<String>,
    ingredients: &BTreeSet<String>,
    forms: &BTreeSet<String>,
    dose: &DoseEvidence,
) -> Suggestion {
    if lists.is_empty() {
        return Suggestion::new(
            Status::None,
            Types::new(),
            Types::new(),
            "no_rule",
            Vec::new(),
        );
    }
    let (topical, systemic) = routes(forms, &[]);
    let mut components = Vec::new();
    let mut rules = lists.iter().cloned().collect::<BTreeSet<_>>();
    let mut by_dose = false;
    for list in lists {
        let rows = DOSE_ROWS
            .iter()
            .filter(|row| {
                row.list == list
                    && row
                        .substances
                        .iter()
                        .any(|name| has_substance(ingredients, name))
            })
            .collect::<Vec<_>>();
        if !rows.is_empty() {
            by_dose = true;
            for row in rows {
                rules.insert(row.addendum.to_string());
                components.push(dose_component(row, dose));
            }
            continue;
        }
        components.push(match list.as_str() {
            "C3" => Component::Resolved(if has_substance(ingredients, "TALIDOMIDA") {
                types_of(&["NRT"])
            } else {
                Types::new()
            }),
            "C2" if topical => Component::Resolved(Types::new()),
            "C2" if systemic => Component::Resolved(types_of(&["NRR"])),
            "C2" => Component::Pending(types_of(&["NRR"])),
            "C5" if topical => Component::Resolved(Types::new()),
            "C5" if systemic => Component::Resolved(types_of(&["RCE"])),
            "C5" => Component::Pending(types_of(&["RCE"])),
            "A1" | "A2" | "A3" => Component::Resolved(types_of(&["NRA"])),
            "B1" => Component::Resolved(types_of(&[if is_b1_rce(ingredients) {
                "RCE"
            } else {
                "NRB"
            }])),
            "B2" => Component::Resolved(types_of(&["NRB2"])),
            "C1" => Component::Resolved(types_of(&["RCE"])),
            // C4, D, E, F and precursors do not imply an SNCR recipe.
            _ => Component::Resolved(Types::new()),
        });
    }
    let basis = if by_dose {
        "portaria_344_dose"
    } else {
        "portaria_344_list"
    };
    let rules = rules.into_iter().collect::<Vec<_>>();
    let mut resolved = Types::new();
    let mut pending = Types::new();
    for component in components {
        match component {
            Component::Resolved(types) => resolved.extend(types),
            Component::Pending(candidates) => pending.extend(candidates),
        }
    }
    if pending.is_empty() {
        Suggestion::resolved(resolved, basis, rules)
    } else {
        pending.extend(resolved);
        let mut rule = Suggestion::indeterminate(pending, basis, rules);
        rule.dose_dependent = by_dose;
        rule
    }
}

/// The regulatory rule of a scope (a group, a dose or one registration): the
/// rule of the Portaria 344, adjusted by the IN 360/2025 (ADR 0009, decision 5).
///
/// `items` are the listed substances of the scope and `scope` the signals of its
/// registrations. Without a listed substance or without registrations the rule
/// is the Portaria's; so it is for the group without a substance.
///
/// - Some registration of the scope has the norm applied: `RET` where the
///   Portaria has no list or resolves without a type (not the `C3` recipe of its
///   own); a rule with a type, or not resolved, is not changed.
/// - None has it, and the Portaria has no list: no type, with the basis that says
///   why (every registration sold without prescription, or exclusive hospital
///   use). With a list the Portaria rule stays, so the bases of exclusion always
///   come with `none` and no type.
pub(crate) fn retention_rule(
    base: Suggestion,
    items: &[&Substance],
    scope: &[Signals],
) -> Suggestion {
    // Nothing to apply the norm to: a scope without registrations would be read
    // as "all exempt" (`all` of nothing), and the group without a substance has
    // no rule to adjust.
    if items.is_empty() || scope.is_empty() || base.basis == NO_SUBSTANCE_BASIS {
        return base;
    }
    let applying = scope
        .iter()
        .flat_map(|signals| retention::applying_articles(items, *signals))
        .collect::<BTreeSet<_>>();
    if !applying.is_empty() {
        let without_type = base.status == Status::Resolved
            && base.types.is_empty()
            && !base.rules.iter().any(|rule| rule == "C3");
        if base.status != Status::None && !without_type {
            return base;
        }
        let mut rules = if base.status == Status::None {
            Vec::new()
        } else {
            base.rules.clone()
        };
        rules.extend(
            applying
                .iter()
                .map(|article| retention::article_rule(*article).to_string()),
        );
        return Suggestion::resolved(Types::from(["RET".to_string()]), retention::BASIS, rules);
    }
    if base.status != Status::None {
        return base;
    }
    if scope.iter().all(|signals| signals.prescription_exempt) {
        let articles = items
            .iter()
            .map(|item| item.article)
            .collect::<BTreeSet<_>>();
        return Suggestion::new(
            Status::None,
            Types::new(),
            Types::new(),
            retention::BASIS_PRESCRIPTION_EXEMPT,
            articles
                .into_iter()
                .map(|article| retention::prescription_use_rule(article).to_string())
                .collect(),
        );
    }
    // Hospital use (art. 1 only: the norm applies to the art. 2 whatever the use).
    let mut rules = vec![retention::RULE_HOSPITAL_EXCLUSION.to_string()];
    if scope.iter().any(|signals| signals.prescription_exempt) {
        rules.push(retention::prescription_use_rule(1).to_string());
    }
    Suggestion::new(
        Status::None,
        Types::new(),
        Types::new(),
        retention::BASIS_EXCLUDED,
        rules,
    )
}

/// Compares the types of a registration, group or presentation with the
/// Portaria rule of the same scope. It never changes the suggestion.
pub(crate) fn check_against_portaria(types: &Types, rule: &Suggestion) -> Check {
    let result = match rule.status {
        Status::Resolved if *types == rule.types => "agrees",
        Status::Resolved => "differs",
        Status::Indeterminate | Status::ByPresentation
            if !types.is_empty() && types.is_subset(&rule.candidate_types) =>
        {
            "compatible"
        }
        Status::Indeterminate | Status::ByPresentation => "differs",
        Status::None => "not_applicable",
    };
    Check {
        result,
        expected: rule.types.clone(),
        candidate_types: rule.candidate_types.clone(),
        rules: rule.rules.clone(),
    }
}

/// Votes of the registrations of a scope.
///
/// `votes` has one item per registration with a declared type (its whole set
/// of types is the option). `without_type` registrations vote with the Portaria
/// reserve when `rule` is resolved, including the empty set of types ("no
/// special recipe", e.g. C4), and abstain otherwise.
pub(crate) fn resolve_by_registrations(
    votes: &[Types],
    without_type: usize,
    rule: &Suggestion,
) -> Suggestion {
    let reserve = rule.status == Status::Resolved;
    let fallback = if reserve { without_type } else { 0 };
    let mut options: BTreeMap<Types, (usize, usize)> = BTreeMap::new();
    for vote in votes.iter().filter(|vote| !vote.is_empty()) {
        options.entry(vote.clone()).or_default().0 += 1;
    }
    let declared_total = options
        .values()
        .map(|(declared, _)| declared)
        .sum::<usize>();
    if fallback > 0 {
        options.entry(rule.types.clone()).or_default().1 += fallback;
    }
    let matches = |option: &Types| match rule.status {
        Status::Resolved => *option == rule.types,
        Status::Indeterminate | Status::ByPresentation => option.is_subset(&rule.candidate_types),
        Status::None => false,
    };
    let mut ranked = options
        .iter()
        .map(|(types, (declared, fallback))| Vote {
            types: types.clone(),
            count: declared + fallback,
            declared: *declared,
            portaria_fallback: *fallback,
            matches_portaria: matches(types),
        })
        .collect::<Vec<_>>();
    ranked.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.types.cmp(&b.types)));
    let counts = Counts {
        registrations: votes.len() + without_type,
        with_type: votes.len(),
        without_type,
        portaria_fallback: fallback,
    };
    let finish = |mut suggestion: Suggestion| {
        suggestion.votes = Some(ranked.clone());
        suggestion.counts = Some(counts.clone());
        suggestion
    };
    if declared_total == 0 {
        // Reserve votes alone never become a registration basis.
        return finish(rule.clone());
    }
    let rules = rule.rules.clone();
    let winner = if ranked.len() == 1 {
        Some((ranked[0].types.clone(), "registrations_unanimous"))
    } else {
        let coinciding = ranked
            .iter()
            .filter(|vote| vote.matches_portaria)
            .collect::<Vec<_>>();
        if coinciding.len() == 1 {
            Some((
                coinciding[0].types.clone(),
                "registrations_portaria_tiebreak",
            ))
        } else {
            let pool = if coinciding.is_empty() {
                ranked.iter().collect::<Vec<_>>()
            } else {
                coinciding
            };
            let top = pool.iter().map(|vote| vote.count).max().unwrap_or(0);
            let leaders = pool
                .iter()
                .filter(|vote| vote.count == top)
                .collect::<Vec<_>>();
            if leaders.len() == 1 {
                Some((leaders[0].types.clone(), "registrations_majority"))
            } else {
                // A tie is never broken arbitrarily; the physician chooses.
                let candidates = leaders
                    .iter()
                    .flat_map(|vote| vote.types.iter().cloned())
                    .collect();
                let mut tie =
                    Suggestion::indeterminate(candidates, "registrations_tie", rules.clone());
                tie.portaria_check = Some(Check {
                    result: "not_comparable",
                    expected: rule.types.clone(),
                    candidate_types: rule.candidate_types.clone(),
                    rules,
                });
                return finish(tie);
            }
        }
    };
    let (types, basis) = winner.expect("a winner was chosen above");
    let mut suggestion = Suggestion::resolved(types.clone(), basis, rules);
    suggestion.portaria_check = Some(check_against_portaria(&types, rule));
    finish(suggestion)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retention::RetentionList;
    use serde_json::json;
    fn classify(
        restriction: &str,
        list: &str,
        ingredient: &str,
        form: &str,
    ) -> BTreeSet<&'static str> {
        classify_with(&[restriction], list, ingredient, form, &[])
    }
    /// `classify` with the whole set of restriction texts (the verdict of the IN
    /// 360/2025 reads the destinations too; the Portaria reads the type `P` ones)
    /// and the presentations.
    fn classify_with(
        restrictions: &[&str],
        list: &str,
        ingredient: &str,
        form: &str,
        presentations: &[Value],
    ) -> BTreeSet<&'static str> {
        let all = restrictions
            .iter()
            .map(|text| text.to_string())
            .collect::<BTreeSet<_>>();
        let prescription = all
            .iter()
            .filter(|text| {
                // The texts of type P: everything that is not a destination.
                !matches!(
                    normalize_text(text).as_str(),
                    "COMERCIAL"
                        | "HOSPITALAR"
                        | "INSTITUCIONAL"
                        | "PROFISSIONAL EMPRESA ESPECIALIZADA"
                )
            })
            .cloned()
            .collect::<BTreeSet<_>>();
        let ingredients = BTreeSet::from([ingredient.to_string()]);
        let lists = if list.is_empty() {
            BTreeSet::new()
        } else {
            BTreeSet::from([list.to_string()])
        };
        let verdict = RetentionList::embedded()
            .unwrap()
            .verdict(&ingredients, &all, presentations);
        classify_prescriptions(
            &prescription,
            &lists,
            &ingredients,
            &BTreeSet::from([form.to_string()]),
            presentations,
            &verdict,
        )
    }
    fn text_types(restrictions: &[&str]) -> RestrictionText {
        restriction_text_types(&restrictions.iter().map(|text| text.to_string()).collect())
    }

    #[test]
    fn restriction_text_reads_explicit_types_and_retention() {
        let notice_a =
            text_types(&["Venda Sob Prescrição Médica Sujeita a Notificação de Receita \"A\""]);
        assert_eq!(notice_a.explicit, BTreeSet::from(["NRA"]));
        assert!(!notice_a.retention);
        // "B2" is its own type and must not be read as "B".
        let notice_b2 =
            text_types(&["Venda Sob Prescrição Médica Sujeita a Notificação de Receita \"B2\""]);
        assert_eq!(notice_b2.explicit, BTreeSet::from(["NRB2"]));
        assert_eq!(
            text_types(&["Venda Sob Receita de Controle Especial"]).explicit,
            BTreeSet::from(["RCE"])
        );
        let retention = text_types(&["Venda sob prescrição médica com retenção de receita"]);
        assert!(retention.explicit.is_empty());
        assert!(retention.retention);
        assert_eq!(
            text_types(&[
                "Notificação de Receita \"A\"",
                "Notificação de Receita \"B\""
            ])
            .explicit,
            BTreeSet::from(["NRA", "NRB"])
        );
        assert_eq!(
            text_types(&["Venda sob Prescrição Médica", "Adulto"]),
            RestrictionText::default()
        );
    }

    #[test]
    fn distinguishes_retention_and_controlled_prescriptions() {
        assert_eq!(
            classify(
                "Venda sob prescrição médica com retenção de receita",
                "",
                "semaglutida",
                ""
            ),
            BTreeSet::from(["RET"])
        );
        assert_eq!(
            classify(
                "Venda Sob Receita de Controle Especial",
                "A2",
                "tramadol",
                ""
            ),
            BTreeSet::from(["RCE"])
        );
        assert_eq!(
            classify("Venda sob Prescrição Médica", "A2", "tramadol", ""),
            BTreeSet::new()
        );
        assert_eq!(
            classify("Notificação de Receita B2", "B2", "sibutramina", ""),
            BTreeSet::from(["NRB2"])
        );
        assert_eq!(
            classify("Venda sem Prescrição Médica", "", "", ""),
            BTreeSet::new()
        );
    }
    #[test]
    fn special_lists_require_substance_and_route_evidence() {
        assert_eq!(
            classify("Notificação de Receita A", "C3", "talidomida", ""),
            BTreeSet::from(["NRT"])
        );
        assert_eq!(
            classify(
                "Venda Sob Receita de Controle Especial",
                "C3",
                "lenalidomida",
                ""
            ),
            BTreeSet::new()
        );
        assert_eq!(
            classify(
                "Notificação de Receita A",
                "C2",
                "isotretinoína",
                "CAPSULA GELATINOSA DURA"
            ),
            BTreeSet::from(["NRR"])
        );
        assert_eq!(
            classify(
                "Notificação de Receita A",
                "C2",
                "isotretinoína",
                "Cápsula Mole"
            ),
            BTreeSet::from(["NRR"])
        );
        assert_eq!(
            classify("Notificação de Receita A", "C2", "isotretinoína", ""),
            BTreeSet::new()
        );
        assert_eq!(
            classify("Venda sob Prescrição Médica", "C2", "tretinoína", "Creme"),
            BTreeSet::new()
        );
        assert_eq!(
            classify("Venda sob Prescrição Médica", "C5", "testosterona", "Gel"),
            BTreeSet::new()
        );
        assert_eq!(
            classify(
                "Venda sob Prescrição Médica",
                "C5",
                "testosterona",
                "Solução Injetável"
            ),
            BTreeSet::from(["RCE"])
        );
        assert_eq!(
            classify("Venda sob Prescrição Médica", "B1", "fenobarbital", ""),
            BTreeSet::from(["RCE"])
        );
    }

    fn set(codes: &[&str]) -> Types {
        types_of(codes)
    }

    fn rule_for(
        lists: &[&str],
        ingredients: &[&str],
        form: &str,
        dose_mg: Option<f64>,
    ) -> Suggestion {
        portaria_rule(
            &lists.iter().map(|list| list.to_string()).collect(),
            &ingredients.iter().map(|name| name.to_string()).collect(),
            &BTreeSet::from([form.to_string()]),
            &DoseEvidence {
                substances: ingredients.len(),
                form,
                dose_mg,
            },
        )
    }

    fn resolved_types(rule: &Suggestion) -> Types {
        assert_eq!(rule.status, Status::Resolved, "{rule:?}");
        rule.types.clone()
    }

    #[test]
    fn portaria_rule_follows_the_lists() {
        assert_eq!(
            resolved_types(&rule_for(&["C1"], &["escitalopram"], "COMPRIMIDO", None)),
            set(&["RCE"])
        );
        assert_eq!(
            resolved_types(&rule_for(&["B1"], &["clonazepam"], "COMPRIMIDO", None)),
            set(&["NRB"])
        );
        assert_eq!(
            resolved_types(&rule_for(&["B1"], &["fenobarbital"], "COMPRIMIDO", None)),
            set(&["RCE"])
        );
        let morphine = rule_for(&["A1"], &["sulfato de morfina"], "SOLUCAO INJETAVEL", None);
        assert_eq!(resolved_types(&morphine), set(&["NRA"]));
        assert_eq!(morphine.basis, "portaria_344_list");
        assert_eq!(morphine.rules, ["A1"]);
        assert_eq!(
            resolved_types(&rule_for(&["B2"], &["sibutramina"], "CAPSULA", None)),
            set(&["NRB2"])
        );
        // The types of several lists add up.
        assert_eq!(
            resolved_types(&rule_for(
                &["A2", "C1"],
                &["substancia"],
                "COMPRIMIDO",
                None
            )),
            set(&["NRA", "RCE"])
        );
        // A list without SNCR type is resolved with no type, unlike no list.
        let c4 = rule_for(&["C4"], &["substancia"], "COMPRIMIDO", None);
        assert_eq!(c4.status, Status::Resolved);
        assert!(c4.types.is_empty());
        let none = rule_for(&[], &["amoxicilina"], "COMPRIMIDO", None);
        assert_eq!(none.status, Status::None);
        assert_eq!(none.basis, "no_rule");
    }

    #[test]
    fn portaria_rule_resolves_tramadol_by_dose() {
        let tramadol =
            |form: &str, dose| rule_for(&["A2"], &["cloridrato de tramadol"], form, dose);
        let capsule = tramadol("CAPSULA DURA", Some(50.0));
        assert_eq!(resolved_types(&capsule), set(&["RCE"]));
        assert_eq!(capsule.basis, "portaria_344_dose");
        assert_eq!(
            resolved_types(&tramadol("COMPRIMIDO REVESTIDO", Some(150.0))),
            set(&["NRA"])
        );
        assert_eq!(
            resolved_types(&tramadol("COMPRIMIDO", Some(100.0))),
            set(&["RCE"])
        );
        let solution = tramadol("SOLUCAO ORAL", None);
        assert_eq!(solution.status, Status::Indeterminate);
        assert_eq!(solution.candidate_types, set(&["NRA", "RCE"]));
        assert_eq!(solution.basis, "portaria_344_dose");
        // A dose of a liquid is a ratio, never a dose per unit.
        assert_eq!(
            tramadol("SOLUCAO ORAL", Some(100.0)).status,
            Status::Indeterminate
        );
        // An association is never resolved by position.
        let association = rule_for(
            &["A2"],
            &["cloridrato de tramadol", "paracetamol"],
            "COMPRIMIDO REVESTIDO",
            Some(37.5),
        );
        assert_eq!(association.status, Status::Indeterminate);
        assert_eq!(association.candidate_types, set(&["NRA", "RCE"]));
        assert_eq!(association.basis, "portaria_344_dose");
    }

    #[test]
    fn dihydrocodeine_dose_addendum_reads_the_hyphenated_spelling() {
        // The DCB writes "di-hidro"; the dose table uses the Portaria's "DIIDRO".
        for name in ["di-hidrocodeína", "diidrocodeína", "acetildi-hidrocodeína"] {
            let rule = rule_for(&["A2"], &[name], "COMPRIMIDO", Some(30.0));
            assert_eq!(resolved_types(&rule), set(&["RCE"]), "{name}");
            assert_eq!(rule.basis, "portaria_344_dose", "{name}");
        }
    }

    #[test]
    fn portaria_rule_handles_the_other_dose_and_form_addenda() {
        assert_eq!(
            resolved_types(&rule_for(
                &["A2"],
                &["fosfato de codeína"],
                "COMPRIMIDO",
                Some(30.0)
            )),
            set(&["RCE"])
        );
        assert_eq!(
            resolved_types(&rule_for(&["A2"], &["nalbufina"], "COMPRIMIDO", Some(20.0))),
            set(&["NRA"])
        );
        let prolonged = rule_for(
            &["A1"],
            &["cloridrato de oxicodona"],
            "COMPRIMIDO REVESTIDO LIBERACAO PROLONGADA",
            Some(20.0),
        );
        assert_eq!(prolonged.status, Status::Indeterminate);
        assert_eq!(
            resolved_types(&rule_for(
                &["A1"],
                &["cloridrato de oxicodona"],
                "COMPRIMIDO LIBERACAO CONTROLADA",
                Some(20.0)
            )),
            set(&["RCE"])
        );
        assert_eq!(
            resolved_types(&rule_for(
                &["A1"],
                &["cloridrato de oxicodona"],
                "COMPRIMIDO",
                Some(20.0)
            )),
            set(&["NRA"])
        );
        assert_eq!(
            rule_for(&["A1"], &["buprenorfina"], "ADESIVO TRANSDERMICO", None).status,
            Status::Indeterminate
        );
        assert_eq!(
            resolved_types(&rule_for(
                &["A1"],
                &["buprenorfina"],
                "COMPRIMIDO SUBLINGUAL",
                None
            )),
            set(&["NRA"])
        );
        // A1 substances outside the addenda stay NRA whatever the form.
        assert_eq!(
            resolved_types(&rule_for(
                &["A1"],
                &["fentanil"],
                "ADESIVO TRANSDERMICO",
                None
            )),
            set(&["NRA"])
        );
    }

    #[test]
    fn a_dose_or_formulation_addendum_left_undetermined_marks_the_rule_as_dose_dependent() {
        let flag = |lists: &[&str], ingredient: &str, form: &str, dose: Option<f64>| {
            rule_for(lists, &[ingredient], form, dose).dose_dependent
        };
        // An addendum that never resolves is dose dependent for any dose.
        assert!(flag(&["A2"], "propiram", "COMPRIMIDO", Some(50.0)));
        // Tramadol without the dose of a presentation: the type depends on it.
        assert!(flag(&["A2"], "cloridrato de tramadol", "COMPRIMIDO", None));
        // The same addendum with the dose is resolved, so nothing depends on it.
        assert!(!flag(
            &["A2"],
            "cloridrato de tramadol",
            "COMPRIMIDO",
            Some(50.0)
        ));
        // Plain oxycodone tablets resolve without a dose even though a row applies.
        assert!(!flag(
            &["A1"],
            "cloridrato de oxicodona",
            "COMPRIMIDO",
            None
        ));
        assert!(flag(
            &["A1"],
            "cloridrato de oxicodona",
            "COMPRIMIDO DE LIBERACAO PROLONGADA",
            None
        ));
        // A route-dependent list is undetermined but not dose dependent.
        assert!(!flag(&["C5"], "substancia", "SOLUCAO", None));
        assert!(!flag(&["C1"], "buspirona", "COMPRIMIDO", None));
        assert!(!flag(&[], "amoxicilina", "COMPRIMIDO", None));
    }

    #[test]
    fn portaria_rule_needs_route_evidence_for_special_lists() {
        assert_eq!(
            resolved_types(&rule_for(&["C2"], &["isotretinoína"], "CAPSULA DURA", None)),
            set(&["NRR"])
        );
        assert!(resolved_types(&rule_for(&["C2"], &["tretinoína"], "CREME", None)).is_empty());
        let unknown = rule_for(&["C5"], &["testosterona"], "SOLUCAO", None);
        assert_eq!(unknown.status, Status::Indeterminate);
        assert_eq!(unknown.candidate_types, set(&["RCE"]));
        assert_eq!(
            resolved_types(&rule_for(
                &["C5"],
                &["testosterona"],
                "SOLUCAO INJETAVEL",
                None
            )),
            set(&["RCE"])
        );
        assert_eq!(
            resolved_types(&rule_for(&["C3"], &["talidomida"], "CAPSULA DURA", None)),
            set(&["NRT"])
        );
        assert!(
            resolved_types(&rule_for(&["C3"], &["lenalidomida"], "CAPSULA DURA", None)).is_empty()
        );
    }

    #[test]
    fn check_reports_agreement_difference_and_compatibility() {
        let c1 = rule_for(&["C1"], &["buspirona"], "COMPRIMIDO", None);
        assert_eq!(check_against_portaria(&set(&["RCE"]), &c1).result, "agrees");
        let differs = check_against_portaria(&set(&["NRA"]), &c1);
        assert_eq!(differs.result, "differs");
        assert_eq!(differs.expected, set(&["RCE"]));
        assert_eq!(differs.rules, ["C1"]);
        let c4 = rule_for(&["C4"], &["substancia"], "COMPRIMIDO", None);
        assert_eq!(
            check_against_portaria(&set(&["RCE"]), &c4).result,
            "differs"
        );
        let indeterminate = rule_for(&["A2"], &["cloridrato de tramadol"], "SOLUCAO ORAL", None);
        assert_eq!(
            check_against_portaria(&set(&["NRA"]), &indeterminate).result,
            "compatible"
        );
        assert_eq!(
            check_against_portaria(&set(&["NRB"]), &indeterminate).result,
            "differs"
        );
        let none = rule_for(&[], &["amoxicilina"], "COMPRIMIDO", None);
        assert_eq!(
            check_against_portaria(&set(&["RET"]), &none).result,
            "not_applicable"
        );
    }

    fn vote_of(
        codes: &[&str],
        count: usize,
        declared: usize,
        fallback: usize,
        matches: bool,
    ) -> Vote {
        Vote {
            types: set(codes),
            count,
            declared,
            portaria_fallback: fallback,
            matches_portaria: matches,
        }
    }

    fn counts_of(registrations: usize, with: usize, without: usize, fallback: usize) -> Counts {
        Counts {
            registrations,
            with_type: with,
            without_type: without,
            portaria_fallback: fallback,
        }
    }

    fn c1() -> Suggestion {
        rule_for(&["C1"], &["buspirona"], "COMPRIMIDO", None)
    }

    fn declared(options: &[(&[&str], usize)]) -> Vec<Types> {
        options
            .iter()
            .flat_map(|(codes, count)| std::iter::repeat_n(set(codes), *count))
            .collect()
    }

    #[test]
    fn without_declared_votes_the_portaria_rule_is_the_suggestion() {
        let result = resolve_by_registrations(&[], 3, &c1());
        assert_eq!(result.status, Status::Resolved);
        assert_eq!(result.types, set(&["RCE"]));
        assert_eq!(result.basis, "portaria_344_list");
        assert_eq!(result.counts, Some(counts_of(3, 0, 3, 3)));
        assert_eq!(result.votes, Some(vec![vote_of(&["RCE"], 3, 0, 3, true)]));
        assert!(result.portaria_check.is_none());

        let indeterminate = rule_for(&["A2"], &["cloridrato de tramadol"], "SOLUCAO ORAL", None);
        let result = resolve_by_registrations(&[], 2, &indeterminate);
        assert_eq!(result.status, Status::Indeterminate);
        assert_eq!(result.basis, "portaria_344_dose");
        assert_eq!(result.counts, Some(counts_of(2, 0, 2, 0)));
        assert_eq!(result.votes, Some(Vec::new()));
    }

    #[test]
    fn unanimous_declared_votes_win_even_against_the_portaria() {
        let result = resolve_by_registrations(&declared(&[(&["RCE"], 3)]), 0, &c1());
        assert_eq!(result.types, set(&["RCE"]));
        assert_eq!(result.basis, "registrations_unanimous");
        assert_eq!(result.portaria_check.as_ref().unwrap().result, "agrees");
        let result = resolve_by_registrations(&declared(&[(&["NRA"], 2)]), 0, &c1());
        assert_eq!(result.types, set(&["NRA"]));
        assert_eq!(result.basis, "registrations_unanimous");
        assert_eq!(result.portaria_check.as_ref().unwrap().result, "differs");
        let result = resolve_by_registrations(&declared(&[(&["RCE"], 1)]), 3, &c1());
        assert_eq!(result.basis, "registrations_unanimous");
        assert_eq!(result.votes, Some(vec![vote_of(&["RCE"], 4, 1, 3, true)]));
    }

    #[test]
    fn buspirone_case_the_reserve_outvotes_a_single_declared_type() {
        let result = resolve_by_registrations(&declared(&[(&["NRA"], 1)]), 4, &c1());
        assert_eq!(result.status, Status::Resolved);
        assert_eq!(result.types, set(&["RCE"]));
        assert_eq!(result.basis, "registrations_portaria_tiebreak");
        assert_eq!(
            result.votes,
            Some(vec![
                vote_of(&["RCE"], 4, 0, 4, true),
                vote_of(&["NRA"], 1, 1, 0, false)
            ])
        );
        assert_eq!(result.counts, Some(counts_of(5, 1, 4, 4)));
        assert_eq!(result.portaria_check.as_ref().unwrap().result, "agrees");
    }

    #[test]
    fn the_coinciding_option_wins_over_the_majority() {
        let result = resolve_by_registrations(&declared(&[(&["RCE"], 1), (&["NRA"], 5)]), 0, &c1());
        assert_eq!(result.types, set(&["RCE"]));
        assert_eq!(result.basis, "registrations_portaria_tiebreak");
        // The whole set of types is the option.
        let b1 = rule_for(&["B1"], &["clonazepam"], "COMPRIMIDO", None);
        let result =
            resolve_by_registrations(&declared(&[(&["NRB"], 1), (&["NRB", "RCE"], 1)]), 0, &b1);
        assert_eq!(result.types, set(&["NRB"]));
        assert_eq!(result.basis, "registrations_portaria_tiebreak");
    }

    #[test]
    fn without_a_rule_the_majority_wins_and_a_tie_is_indeterminate() {
        let none = rule_for(&[], &["amoxicilina"], "COMPRIMIDO", None);
        let result = resolve_by_registrations(&declared(&[(&["RET"], 2), (&["RCE"], 1)]), 4, &none);
        assert_eq!(result.types, set(&["RET"]));
        assert_eq!(result.basis, "registrations_majority");
        assert_eq!(
            result.portaria_check.as_ref().unwrap().result,
            "not_applicable"
        );
        assert_eq!(result.counts.as_ref().unwrap().portaria_fallback, 0);

        let tie = resolve_by_registrations(&declared(&[(&["RET"], 1), (&["RCE"], 1)]), 0, &none);
        assert_eq!(tie.status, Status::Indeterminate);
        assert!(tie.types.is_empty());
        assert_eq!(tie.candidate_types, set(&["RCE", "RET"]));
        assert_eq!(tie.basis, "registrations_tie");
        assert_eq!(
            tie.portaria_check.as_ref().unwrap().result,
            "not_comparable"
        );
    }

    #[test]
    fn an_indeterminate_rule_lets_every_contained_option_coincide() {
        let rule = rule_for(
            &["A2"],
            &["cloridrato de tramadol"],
            "SOLUCAO INJETAVEL",
            None,
        );
        let result = resolve_by_registrations(&declared(&[(&["NRA"], 2), (&["RCE"], 1)]), 5, &rule);
        assert_eq!(result.types, set(&["NRA"]));
        assert_eq!(result.basis, "registrations_majority");
        // Registrations without a type abstain under an indeterminate rule.
        assert_eq!(result.counts, Some(counts_of(8, 3, 5, 0)));
        let tie = resolve_by_registrations(&declared(&[(&["NRA"], 1), (&["RCE"], 1)]), 0, &rule);
        assert_eq!(tie.basis, "registrations_tie");
    }

    #[test]
    fn a_rule_resolved_without_types_gives_the_empty_reserve() {
        let c4 = rule_for(&["C4"], &["substancia"], "COMPRIMIDO", None);
        assert_eq!(c4.status, Status::Resolved);
        assert!(c4.types.is_empty());
        // 1 x 1 declared plus 3 untyped: the empty option coincides and wins.
        let result = resolve_by_registrations(&declared(&[(&["RCE"], 1), (&["NRA"], 1)]), 3, &c4);
        assert_eq!(result.status, Status::Resolved);
        assert!(result.types.is_empty());
        assert_eq!(result.basis, "registrations_portaria_tiebreak");
        assert_eq!(result.counts, Some(counts_of(5, 2, 3, 3)));
        assert_eq!(result.portaria_check.as_ref().unwrap().result, "agrees");
        assert_eq!(
            result.votes.unwrap()[0],
            vote_of(&[], 3, 0, 3, true),
            "the reserve option is the empty set"
        );
        // One declared type against one untyped registration is not a tie.
        let one = resolve_by_registrations(&declared(&[(&["NRA"], 1)]), 1, &c4);
        assert!(one.types.is_empty());
        assert_eq!(one.basis, "registrations_portaria_tiebreak");
        // Nobody declares a type: the rule itself, with the reserve votes published.
        let none = resolve_by_registrations(&[], 3, &c4);
        assert_eq!(none.basis, "portaria_344_list");
        assert_eq!(none.counts, Some(counts_of(3, 0, 3, 3)));
        assert_eq!(none.votes.unwrap(), vec![vote_of(&[], 3, 0, 3, true)]);
        // Nobody is untyped: the declared type stands, with a warning.
        let alone = resolve_by_registrations(&declared(&[(&["RCE"], 1)]), 0, &c4);
        assert_eq!(alone.types, set(&["RCE"]));
        assert_eq!(alone.basis, "registrations_unanimous");
        assert_eq!(alone.portaria_check.as_ref().unwrap().result, "differs");
        assert_eq!(alone.counts, Some(counts_of(1, 1, 0, 0)));
    }

    #[test]
    fn with_a_resolved_rule_and_an_untyped_registration_the_suggestion_is_the_rule() {
        for (rule, expected) in [
            (c1(), &["RCE"][..]),
            (
                rule_for(&["B1"], &["clonazepam"], "COMPRIMIDO", None),
                &["NRB"],
            ),
            (
                rule_for(&["A1"], &["morfina"], "SOLUCAO INJETAVEL", None),
                &["NRA"],
            ),
            // Resolved without an SNCR type: the suggestion is "no special recipe".
            (rule_for(&["C4"], &["substancia"], "COMPRIMIDO", None), &[]),
        ] {
            let others = ["RCE", "NRA", "NRB", "NRB2", "RET"];
            for first in others {
                for second in others {
                    for (a, b) in [(1, 0), (1, 1), (2, 1), (1, 3)] {
                        let votes = declared(&[(&[first], a), (&[second], b)]);
                        let result = resolve_by_registrations(&votes, 1, &rule);
                        assert_eq!(
                            result.types,
                            set(expected),
                            "{first}x{a} {second}x{b} against {expected:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn votes_are_ordered_by_count_and_then_by_types() {
        let result = resolve_by_registrations(
            &declared(&[(&["RCE"], 1), (&["NRA"], 1), (&["NRB"], 3)]),
            0,
            &rule_for(&[], &["amoxicilina"], "COMPRIMIDO", None),
        );
        let order = result
            .votes
            .unwrap()
            .iter()
            .map(|vote| vote.types.iter().next().unwrap().clone())
            .collect::<Vec<_>>();
        assert_eq!(order, ["NRB", "NRA", "RCE"]);
    }

    #[test]
    fn suggestion_json_publishes_votes_counts_and_the_check_only_when_present() {
        let result = resolve_by_registrations(&declared(&[(&["NRA"], 1)]), 4, &c1());
        let json = result.to_json();
        assert_eq!(json["status"], "resolved");
        assert_eq!(json["types"], serde_json::json!(["RCE"]));
        assert_eq!(json["votes"][0]["portaria_fallback"], 4);
        assert_eq!(json["counts"]["without_type"], 4);
        assert_eq!(json["portaria_check"]["result"], "agrees");
        let rule = c1().to_json();
        assert!(rule.get("votes").is_none());
        assert!(rule.get("counts").is_none());
        assert!(rule.get("portaria_check").is_none());
    }

    #[test]
    fn decision_and_evidence_together_are_the_whole_suggestion() {
        let with_all = resolve_by_registrations(&declared(&[(&["NRA"], 1)]), 4, &c1());
        let rule_only = c1();
        let mut without_check = with_all.clone();
        without_check.portaria_check = None;
        for suggestion in [with_all, rule_only, without_check] {
            let whole = suggestion.to_json();
            let decision = suggestion.decision_json();
            let evidence = suggestion.evidence_json();
            let mut merged = decision.as_object().unwrap().clone();
            for (key, value) in evidence.as_object().unwrap() {
                assert!(
                    merged.insert(key.clone(), value.clone()).is_none(),
                    "`{key}` is in both parts"
                );
            }
            assert_eq!(Value::Object(merged), whole);
            // The decision is what the screen reads; the evidence only explains it.
            for key in ["status", "types", "candidate_types", "basis"] {
                assert!(decision.get(key).is_some(), "{key}");
                assert!(evidence.get(key).is_none(), "{key}");
            }
            for key in ["rules", "votes", "counts"] {
                assert!(decision.get(key).is_none(), "{key}");
            }
        }
        let full = resolve_by_registrations(&declared(&[(&["NRA"], 1)]), 4, &c1());
        assert!(full.decision_json().get("portaria_check").is_some());
        assert!(full.evidence_json().get("votes").is_some());
        assert!(full.evidence_json().get("counts").is_some());
        assert!(c1().evidence_json().get("votes").is_none());
        assert!(c1().evidence_json().get("rules").is_some());
    }

    // IN 360/2025 in `medicines` (ADR 0009, decision 4).
    const SOLD_UNDER_PRESCRIPTION: &str = "Venda sob Prescrição Médica";
    const SOLD_WITHOUT_PRESCRIPTION: &str = "Venda sem Prescrição Médica";
    const RETENTION_TEXT: &str = "Venda sob prescrição médica com retenção de receita";

    fn ret() -> BTreeSet<&'static str> {
        BTreeSet::from(["RET"])
    }

    fn none() -> BTreeSet<&'static str> {
        BTreeSet::new()
    }

    #[test]
    fn a_listed_antimicrobial_sold_under_prescription_is_ret_without_the_retention_text() {
        assert_eq!(
            classify(SOLD_UNDER_PRESCRIPTION, "", "amoxicilina", "COMPRIMIDO"),
            ret()
        );
        assert_eq!(
            classify(RETENTION_TEXT, "", "amoxicilina", "COMPRIMIDO"),
            ret()
        );
        // The art. 2: a GLP-1 agonist.
        assert_eq!(
            classify(SOLD_UNDER_PRESCRIPTION, "", "semaglutida", ""),
            ret()
        );
        // A salt or ester that writes the base name.
        assert_eq!(
            classify(
                SOLD_UNDER_PRESCRIPTION,
                "",
                "cloridrato de ciprofloxacino",
                ""
            ),
            ret()
        );
        // A product without a listed substance is as before.
        assert_eq!(
            classify(SOLD_UNDER_PRESCRIPTION, "", "paracetamol", ""),
            none()
        );
    }

    #[test]
    fn a_registration_without_a_text_of_sale_is_ret_for_the_listed_substance() {
        // Only the destination text: the rule is by the substance.
        let all = ["Comercial"];
        assert_eq!(classify_with(&all, "", "amoxicilina", "", &[]), ret());
        assert_eq!(classify_with(&all, "", "paracetamol", "", &[]), none());
        assert_eq!(classify_with(&[], "", "amoxicilina", "", &[]), ret());
    }

    #[test]
    fn the_text_that_names_a_type_wins_over_the_norm() {
        // The source says Notification A for an antimicrobial that has no list:
        // an error of the source, but the explicit type wins (ADR 0003, decision 5).
        assert_eq!(
            classify(
                "Venda Sob Prescrição Médica Sujeita a Notificação de Receita \"A\"",
                "",
                "amoxicilina",
                ""
            ),
            BTreeSet::from(["NRA"])
        );
        assert_eq!(
            classify(
                "Venda Sob Receita de Controle Especial",
                "",
                "semaglutida",
                ""
            ),
            BTreeSet::from(["RCE"])
        );
    }

    #[test]
    fn a_product_sold_without_prescription_is_not_ret() {
        let exempt = [SOLD_WITHOUT_PRESCRIPTION, "Comercial"];
        assert_eq!(
            classify_with(&exempt, "", "neomicina", "POMADA", &[]),
            none()
        );
        // Also for the art. 2 (no GLP-1 product is exempt today).
        assert_eq!(classify_with(&exempt, "", "semaglutida", "", &[]), none());
        // Mixed: the same registration is also sold under prescription.
        let mixed = [
            SOLD_WITHOUT_PRESCRIPTION,
            SOLD_UNDER_PRESCRIPTION,
            "Hospitalar",
            "Institucional",
        ];
        assert_eq!(classify_with(&mixed, "", "doxiciclina", "", &[]), ret());
        // Exempt text and the text of retention (CECLOR).
        let with_retention = [SOLD_WITHOUT_PRESCRIPTION, RETENTION_TEXT];
        assert_eq!(
            classify_with(&with_retention, "", "cefaclor", "", &[]),
            ret()
        );
    }

    #[test]
    fn exclusive_hospital_use_excludes_the_antimicrobials_but_not_the_retention_text() {
        let hospital = [SOLD_UNDER_PRESCRIPTION, "Hospitalar"];
        let flagged = [json!({"hospital_restricted": true})];
        assert_eq!(
            classify_with(&hospital, "", "meropenem", "", &flagged),
            none()
        );
        assert_eq!(classify_with(&hospital, "", "meropenem", "", &[]), none());
        // A retail presentation, another destination: not exclusive, so RET.
        assert_eq!(
            classify_with(
                &hospital,
                "",
                "meropenem",
                "",
                &[json!({"hospital_restricted": false})]
            ),
            ret()
        );
        let commercial = [SOLD_UNDER_PRESCRIPTION, "Hospitalar", "Comercial"];
        assert_eq!(
            classify_with(&commercial, "", "meropenem", "", &flagged),
            ret()
        );
        // The text of retention still gives RET in a hospital registration.
        let with_text = [RETENTION_TEXT, "Hospitalar"];
        assert_eq!(
            classify_with(&with_text, "", "meropenem", "", &flagged),
            ret()
        );
        // The hospital exclusion is of the art. 1 only.
        assert_eq!(
            classify_with(&hospital, "", "semaglutida", "", &flagged),
            ret()
        );
    }

    #[test]
    fn the_norm_gives_ret_where_the_portaria_says_no_special_recipe() {
        // Topical C2 (clindamycin with tretinoin gel): no SNCR type, RET by the norm.
        assert_eq!(
            classify(SOLD_UNDER_PRESCRIPTION, "C2", "clindamicina", "GEL"),
            ret()
        );
        // Without proof of a topical route the emptiness is "not resolved": as before.
        assert_eq!(
            classify(SOLD_UNDER_PRESCRIPTION, "C2", "clindamicina", ""),
            none()
        );
        assert_eq!(
            classify(SOLD_UNDER_PRESCRIPTION, "C5", "clindamicina", "COMPRIMIDO"),
            BTreeSet::from(["RCE"])
        );
        // A2 and A1 addenda, and the C3 recipe of its own: as before.
        assert_eq!(
            classify(SOLD_UNDER_PRESCRIPTION, "A2", "amoxicilina", ""),
            none()
        );
        assert_eq!(
            classify(SOLD_UNDER_PRESCRIPTION, "C3", "amoxicilina", ""),
            none()
        );
        // C4 resolves to "no SNCR type": the norm applies.
        assert_eq!(
            classify(SOLD_UNDER_PRESCRIPTION, "C4", "amoxicilina", ""),
            ret()
        );
        // A list with a type keeps it.
        assert_eq!(
            classify(SOLD_UNDER_PRESCRIPTION, "B1", "amoxicilina", ""),
            BTreeSet::from(["NRB"])
        );
    }

    #[test]
    fn associations_with_a_listed_substance_are_ret() {
        let list = RetentionList::embedded().unwrap();
        let restrictions = BTreeSet::from([SOLD_UNDER_PRESCRIPTION.to_string()]);
        for (ingredients, expected) in [
            (&["insulina glargina", "lixisenatida"][..], ret()),
            (&["insulina degludeca", "liraglutida"], ret()),
            (&["lansoprazol", "claritromicina", "amoxicilina"], ret()),
            (&["insulina glargina"], none()),
        ] {
            let ingredients = ingredients
                .iter()
                .map(|name| name.to_string())
                .collect::<BTreeSet<_>>();
            let verdict = list.verdict(&ingredients, &restrictions, &[]);
            let types = classify_prescriptions(
                &restrictions,
                &BTreeSet::new(),
                &ingredients,
                &BTreeSet::new(),
                &[],
                &verdict,
            );
            assert_eq!(types, expected, "{ingredients:?}");
        }
    }

    #[test]
    fn the_norm_leaves_alone_a_rule_with_nothing_to_check() {
        let list = RetentionList::embedded().unwrap();
        let items = list.matches(["amoxicilina"], []);
        assert_eq!(items.len(), 1);
        let applying = [Signals::default()];
        let no_rule = Suggestion::new(
            Status::None,
            Types::new(),
            Types::new(),
            "no_rule",
            Vec::new(),
        );
        // No registration in the scope: an empty scope is not "all exempt".
        assert_eq!(retention_rule(no_rule.clone(), &items, &[]), no_rule);
        // The group without a substance keeps its basis even if names matched.
        let no_substance = Suggestion::new(
            Status::None,
            Types::new(),
            Types::new(),
            NO_SUBSTANCE_BASIS,
            Vec::new(),
        );
        assert_eq!(
            retention_rule(no_substance.clone(), &items, &applying),
            no_substance
        );
        // Control: the same scope with a rule of the Portaria without that basis gets RET.
        let given = retention_rule(no_rule, &items, &applying);
        assert_eq!(given.basis, retention::BASIS);
    }
}
