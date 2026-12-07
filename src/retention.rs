//! The list of substances of the IN 360/2025 (ADR 0009): antimicrobials (art. 1)
//! and GLP-1 agonists (art. 2) that need a prescription with retention (`RET`).
//!
//! The list is data (`references/in_360_2025.json`), embedded in the executable and
//! validated when it is read. This module matches ingredients against it and says
//! whether the norm applies to a registration (`Signals`, `Verdict`). It knows
//! neither the catalogs nor the SNCR types: `prescription.rs` and the catalogs
//! decide what to do with the verdict.

use crate::portaria::{match_key, normalize_text};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::OnceLock;

const FILE: &str = "references/in_360_2025.json";
const EMBEDDED: &str = include_str!("../references/in_360_2025.json");

/// The id of the Portuguese and of the official English source of the norm: every
/// entry quotes both.
const PORTUGUESE_SOURCE: &str = "normasbrasil-in360";
const ENGLISH_SOURCE: &str = "anvisa-in360-en";

/// Name of the norm in `medicines[].retention_list.norm`.
pub(crate) const NORM: &str = "in_360_2025";

// The contract with the consumers (ADR 0009, decision 10): the bases, the labels of
// `rules` and the values of `exclusions` are stable. A test pins the texts, and the
// README publishes the same table.

/// `RET` given by the norm: a registration of use under prescription with a listed
/// substance.
pub(crate) const BASIS: &str = "in_360_2025";
/// No `RET`: the listed antimicrobial is of exclusive hospital use (art. 1, § 1).
pub(crate) const BASIS_EXCLUDED: &str = "in_360_2025_excluded";
/// No `RET`: every registration of the scope is sold without prescription.
pub(crate) const BASIS_PRESCRIPTION_EXEMPT: &str = "in_360_2025_prescription_exempt";

pub(crate) const RULE_ARTICLE_1: &str = "IN 360/2025 art. 1º";
pub(crate) const RULE_ARTICLE_2: &str = "IN 360/2025 art. 2º";
pub(crate) const RULE_HOSPITAL_EXCLUSION: &str = "IN 360/2025 art. 1º § 1º";
pub(crate) const RULE_PRESCRIPTION_USE_ARTICLE_1: &str =
    "IN 360/2025 art. 1º, caput (uso sob prescrição)";
pub(crate) const RULE_PRESCRIPTION_USE_ARTICLE_2: &str =
    "IN 360/2025 art. 2º, caput (uso sob prescrição)";

pub(crate) const EXCLUSION_HOSPITAL_ONLY: &str = "hospital_only";
pub(crate) const EXCLUSION_PRESCRIPTION_EXEMPT: &str = "prescription_exempt";

/// What the norm lists in each article: 131 antimicrobials (numbered 1 to 132, the
/// 42 does not exist) and 5 GLP-1 agonists.
const EXPECTED_COUNTS: [(u8, usize); 2] = [(1, 131), (2, 5)];

/// The destinations of the restriction table (type `D`) other than `Hospitalar`
/// that make a registration not of exclusive hospital use.
const OTHER_DESTINATIONS: [&str; 3] = [
    "COMERCIAL",
    "INSTITUCIONAL",
    "PROFISSIONAL EMPRESA ESPECIALIZADA",
];

/// The only text of sale that says the product is sold without prescription
/// (`normalize_text` of `Venda sem Prescrição Médica`, id 535).
const EXEMPT_SALE_TEXT: &str = "VENDA SEM PRESCRICAO MEDICA";

#[derive(Debug, Deserialize)]
struct File {
    schema_version: u32,
    norm: NormBlock,
    sources: Vec<Source>,
    derivatives: Derivatives,
    articles: Vec<ArticleBlock>,
    substances: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
struct NormBlock {
    id: String,
    source: String,
    #[serde(default)]
    rectifications: Vec<Rectification>,
}

#[derive(Debug, Deserialize)]
struct Rectification {
    source: String,
}

#[derive(Debug, Deserialize)]
struct Source {
    id: String,
    kind: String,
}

#[derive(Debug, Deserialize)]
struct Derivatives {
    quote: String,
    source: String,
}

#[derive(Debug, Deserialize)]
struct ArticleBlock {
    article: u8,
    quote: String,
    source: String,
    #[serde(default)]
    missing_items: Vec<u32>,
    prescription_use: Option<PrescriptionUse>,
    hospital_exclusion: Option<HospitalExclusion>,
}

#[derive(Debug, Deserialize)]
struct PrescriptionUse {
    quotes: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
struct HospitalExclusion {
    quote: String,
    source: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    article: u8,
    item: u32,
    transcriptions: BTreeMap<String, String>,
    name: String,
    dcb_number: Option<String>,
    #[serde(default)]
    match_names: Vec<String>,
    reason: Option<String>,
}

/// One substance of the list.
#[derive(Debug)]
pub(crate) struct Substance {
    pub(crate) article: u8,
    pub(crate) item: u32,
    pub(crate) name: String,
    pub(crate) dcb_number: Option<String>,
    /// The match keys of the name and of its spellings, as ` KEY ` (a word
    /// sequence is found by `contains`), in the `normalize_text` and `match_key`
    /// forms (the `di-hidro` spelling joined).
    needles: Vec<String>,
}

#[derive(Debug)]
pub(crate) struct RetentionList {
    substances: Vec<Substance>,
}

impl RetentionList {
    /// The list embedded in the executable, read and validated once. An invalid
    /// file is an error of every catalog that needs it: `RET` is never silently
    /// left out.
    pub(crate) fn embedded() -> Result<&'static RetentionList, String> {
        static LIST: OnceLock<Result<RetentionList, String>> = OnceLock::new();
        LIST.get_or_init(|| {
            RetentionList::parse(EMBEDDED).map_err(|error| format!("{FILE} inválido: {error}"))
        })
        .as_ref()
        .map_err(Clone::clone)
    }

    pub(crate) fn parse(text: &str) -> Result<RetentionList, String> {
        let file: File = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if file.schema_version != 1 {
            return Err(format!(
                "schema_version {} não suportada",
                file.schema_version
            ));
        }
        if file.norm.id != NORM {
            return Err(format!("norma {} em vez de {NORM}", file.norm.id));
        }
        let mut sources = HashSet::new();
        for source in &file.sources {
            if !matches!(source.kind.as_str(), "primary" | "secondary") {
                return Err(format!(
                    "fonte {} com tipo desconhecido: {}",
                    source.id, source.kind
                ));
            }
            if !sources.insert(source.id.as_str()) {
                return Err(format!("fonte {} repetida", source.id));
            }
        }
        let known = |id: &str, what: &str| -> Result<(), String> {
            if sources.contains(id) {
                Ok(())
            } else {
                Err(format!("{what} aponta para fonte inexistente: {id}"))
            }
        };
        for id in [PORTUGUESE_SOURCE, ENGLISH_SOURCE] {
            known(id, "a norma")?;
        }
        known(&file.norm.source, "norm")?;
        for rectification in &file.norm.rectifications {
            known(&rectification.source, "retificação")?;
        }
        known(&file.derivatives.source, "derivatives")?;
        if file.derivatives.quote.trim().is_empty() {
            return Err("derivatives sem trecho citado".into());
        }
        let mut missing: BTreeMap<u8, &[u32]> = BTreeMap::new();
        for article in &file.articles {
            let number = article.article;
            if !matches!(number, 1 | 2) {
                return Err(format!("artigo {number} desconhecido"));
            }
            if missing.insert(number, &article.missing_items).is_some() {
                return Err(format!("artigo {number} repetido"));
            }
            known(&article.source, &format!("artigo {number}"))?;
            if article.quote.trim().is_empty() {
                return Err(format!("artigo {number} sem trecho citado"));
            }
            let Some(prescription_use) = &article.prescription_use else {
                return Err(format!("artigo {number} sem prescription_use"));
            };
            for source in [PORTUGUESE_SOURCE, ENGLISH_SOURCE] {
                let quote = prescription_use.quotes.get(source);
                if quote.is_none_or(|quote| quote.trim().is_empty()) {
                    return Err(format!(
                        "artigo {number}: prescription_use sem trecho da fonte {source}"
                    ));
                }
            }
            for source in prescription_use.quotes.keys() {
                known(source, &format!("artigo {number}: prescription_use"))?;
            }
            // The code applies the hospital exclusion to article 1 and never to
            // article 2 (the GLP-1 list), so the file has to say the same: a file
            // without it would give RET to the exclusive hospital use.
            if (number == 1) != article.hospital_exclusion.is_some() {
                return Err(if number == 1 {
                    "artigo 1: sem hospital_exclusion".to_string()
                } else {
                    format!("artigo {number}: hospital_exclusion não é aplicado pelo código")
                });
            }
            if let Some(exclusion) = &article.hospital_exclusion {
                known(
                    &exclusion.source,
                    &format!("artigo {number}: hospital_exclusion"),
                )?;
                if exclusion.quote.trim().is_empty() {
                    return Err(format!("artigo {number}: hospital_exclusion sem trecho"));
                }
            }
        }
        for (number, _) in EXPECTED_COUNTS {
            if !missing.contains_key(&number) {
                return Err(format!("artigo {number} ausente"));
            }
        }

        let mut numbers: BTreeMap<u8, BTreeSet<u32>> = BTreeMap::new();
        let mut owner_of_key: BTreeMap<String, (u8, u32)> = BTreeMap::new();
        let mut substances = Vec::with_capacity(file.substances.len());
        for entry in &file.substances {
            let at = format!("artigo {} item {}", entry.article, entry.item);
            if !missing.contains_key(&entry.article) {
                return Err(format!("{at}: artigo desconhecido"));
            }
            if !numbers.entry(entry.article).or_default().insert(entry.item) {
                return Err(format!("{at} repetido"));
            }
            for source in [PORTUGUESE_SOURCE, ENGLISH_SOURCE] {
                let transcription = entry.transcriptions.get(source);
                if transcription.is_none_or(|text| text.trim().is_empty()) {
                    return Err(format!("{at}: sem transcrição da fonte {source}"));
                }
            }
            for source in entry.transcriptions.keys() {
                known(source, &at)?;
            }
            let name_changed = normalize_text(&entry.name)
                != normalize_text(&entry.transcriptions[PORTUGUESE_SOURCE]);
            let has_reason = entry
                .reason
                .as_ref()
                .is_some_and(|reason| !reason.trim().is_empty());
            if entry.dcb_number.is_none() && !has_reason {
                return Err(format!("{at}: dcb_number nulo sem reason"));
            }
            if !entry.match_names.is_empty() && !has_reason {
                return Err(format!("{at}: match_names sem reason"));
            }
            if name_changed && !has_reason {
                return Err(format!(
                    "{at}: nome diferente da transcrição em português sem reason"
                ));
            }
            let mut keys = BTreeSet::new();
            for name in std::iter::once(&entry.name).chain(&entry.match_names) {
                for key in [normalize_text(name), match_key(name)] {
                    if key.is_empty() {
                        return Err(format!("{at}: nome de casamento vazio: {name:?}"));
                    }
                    keys.insert(key);
                }
            }
            for key in &keys {
                if let Some((article, item)) =
                    owner_of_key.insert(key.clone(), (entry.article, entry.item))
                {
                    return Err(format!(
                        "{at}: chave de casamento {key} repetida (artigo {article} item {item})"
                    ));
                }
            }
            substances.push(Substance {
                article: entry.article,
                item: entry.item,
                name: entry.name.clone(),
                dcb_number: entry.dcb_number.clone(),
                needles: keys.into_iter().map(|key| format!(" {key} ")).collect(),
            });
        }
        for (number, expected) in EXPECTED_COUNTS {
            let found = numbers.get(&number).cloned().unwrap_or_default();
            if found.len() != expected {
                return Err(format!(
                    "artigo {number} com {} itens em vez de {expected}",
                    found.len()
                ));
            }
            let last = found.last().copied().unwrap_or(0);
            let gaps = (1..=last)
                .filter(|item| !found.contains(item))
                .collect::<Vec<_>>();
            if gaps != missing[&number] {
                return Err(format!(
                    "artigo {number}: números ausentes {gaps:?}, mas missing_items diz {:?}",
                    missing[&number]
                ));
            }
        }
        Ok(RetentionList { substances })
    }

    /// The substances of the list named by the ingredients (a word sequence of the
    /// ingredient, as the Portaria 344 matching does: a salt, ether or ester that
    /// writes the base name matches) or by a DCB number of the scope.
    pub(crate) fn matches<'a, 'b>(
        &'a self,
        ingredients: impl IntoIterator<Item = &'b str>,
        dcb_numbers: impl IntoIterator<Item = &'b str>,
    ) -> Vec<&'a Substance> {
        let forms = ingredients
            .into_iter()
            .map(|ingredient| {
                (
                    format!(" {} ", normalize_text(ingredient)),
                    format!(" {} ", match_key(ingredient)),
                )
            })
            .collect::<Vec<_>>();
        let numbers = dcb_numbers.into_iter().collect::<BTreeSet<_>>();
        self.substances
            .iter()
            .filter(|substance| {
                substance.needles.iter().any(|needle| {
                    forms
                        .iter()
                        .any(|(plain, key)| plain.contains(needle) || key.contains(needle))
                }) || substance
                    .dcb_number
                    .as_deref()
                    .is_some_and(|number| numbers.contains(number))
            })
            .collect()
    }

    /// The verdict of the norm for one registration, from what `medicines` has.
    pub(crate) fn verdict<'a>(
        &'a self,
        ingredients: &BTreeSet<String>,
        restrictions: &BTreeSet<String>,
        presentations: &[Value],
    ) -> Verdict<'a> {
        Verdict {
            items: self.matches(ingredients.iter().map(String::as_str), []),
            signals: Signals::of(restrictions.iter().map(String::as_str), presentations),
        }
    }

    pub(crate) fn substances(&self) -> &[Substance] {
        &self.substances
    }
}

/// What the registration says that the norm excludes (ADR 0009, decision 3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Signals {
    /// Exclusive hospital use: the restrictions have `Hospitalar` and no other
    /// destination, and no presentation of the CMED list is for retail. Only
    /// the art. 1 excludes it.
    pub(crate) hospital_only: bool,
    /// Sold without prescription: the texts of sale are exactly `Venda sem
    /// Prescrição Médica`. A registration with this text and another one of sale
    /// is mixed, not exempt; one with no text of sale is not exempt.
    pub(crate) prescription_exempt: bool,
}

/// A text of sale or dispensation: the eight restriction texts of type `P` (a
/// guard test keeps the predicate equal to the type column of the table).
fn is_sale_text(normalized: &str) -> bool {
    normalized.starts_with("VENDA ") || normalized.starts_with("DISPENSACAO ")
}

impl Signals {
    /// The signals from the whole set of restriction texts of the registration
    /// (not only those of type `P`: the destinations are type `D`) and its
    /// presentations.
    pub(crate) fn of<'a>(
        restrictions: impl IntoIterator<Item = &'a str>,
        presentations: &[Value],
    ) -> Signals {
        let normalized = restrictions
            .into_iter()
            .map(normalize_text)
            .collect::<BTreeSet<_>>();
        let sale = normalized
            .iter()
            .filter(|text| is_sale_text(text))
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        Signals {
            hospital_only: normalized.contains("HOSPITALAR")
                && !OTHER_DESTINATIONS
                    .iter()
                    .any(|destination| normalized.contains(*destination))
                && !presentations
                    .iter()
                    .any(|presentation| presentation["hospital_restricted"] == Value::Bool(false)),
            prescription_exempt: sale == BTreeSet::from([EXEMPT_SALE_TEXT]),
        }
    }

    /// Whether the signals leave the norm applicable for an item of `article`:
    /// the exempt never has it, and the hospital use excludes only the art. 1.
    pub(crate) fn applies_to(self, article: u8) -> bool {
        !self.prescription_exempt && !(article == 1 && self.hospital_only)
    }

    /// `exclusions` of `retention_list`, in alphabetical order.
    pub(crate) fn exclusions(self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.hospital_only {
            out.push(EXCLUSION_HOSPITAL_ONLY);
        }
        if self.prescription_exempt {
            out.push(EXCLUSION_PRESCRIPTION_EXEMPT);
        }
        out
    }
}

/// The articles that give `RET` to the substances matched, under the signals of a
/// registration.
pub(crate) fn applying_articles(items: &[&Substance], signals: Signals) -> BTreeSet<u8> {
    items
        .iter()
        .map(|item| item.article)
        .filter(|article| signals.applies_to(*article))
        .collect()
}

/// Rule label of an article that gave `RET`.
pub(crate) fn article_rule(article: u8) -> &'static str {
    if article == 1 {
        RULE_ARTICLE_1
    } else {
        RULE_ARTICLE_2
    }
}

/// Rule label of an article whose substances are of use under prescription only.
pub(crate) fn prescription_use_rule(article: u8) -> &'static str {
    if article == 1 {
        RULE_PRESCRIPTION_USE_ARTICLE_1
    } else {
        RULE_PRESCRIPTION_USE_ARTICLE_2
    }
}

/// The norm applied to one registration.
#[derive(Debug)]
pub(crate) struct Verdict<'a> {
    pub(crate) items: Vec<&'a Substance>,
    pub(crate) signals: Signals,
}

impl Verdict<'_> {
    /// The norm gives `RET` to the registration: it has a listed substance, is not
    /// sold without prescription and, for the art. 1, is not of exclusive hospital use.
    pub(crate) fn applies(&self) -> bool {
        !applying_articles(&self.items, self.signals).is_empty()
    }

    /// `retention_list` of the item of `medicines`: `null` without a listed
    /// substance.
    pub(crate) fn to_json(&self) -> Value {
        if self.items.is_empty() {
            return Value::Null;
        }
        serde_json::json!({
            "norm": NORM,
            "applies": self.applies(),
            "exclusions": self.signals.exclusions(),
            "items": self.items.iter().map(|item| serde_json::json!({
                "article": item.article,
                "item": item.item,
                "name": item.name,
            })).collect::<Vec<_>>(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn list() -> &'static RetentionList {
        RetentionList::embedded().expect("the embedded list is valid")
    }

    fn names(found: &[&Substance]) -> Vec<String> {
        found.iter().map(|item| item.name.clone()).collect()
    }

    fn matched(ingredient: &str) -> Vec<String> {
        names(&list().matches([ingredient], []))
    }

    fn raw() -> Value {
        serde_json::from_str(EMBEDDED).unwrap()
    }

    fn parse_error(value: &Value) -> String {
        RetentionList::parse(&value.to_string()).expect_err("the file is invalid")
    }

    fn restrictions(texts: &[&str]) -> BTreeSet<String> {
        texts.iter().map(|text| text.to_string()).collect()
    }

    fn signals(texts: &[&str], presentations: &[Value]) -> Signals {
        Signals::of(texts.iter().copied(), presentations)
    }

    fn retail() -> Value {
        json!({"hospital_restricted": false})
    }

    fn hospital() -> Value {
        json!({"hospital_restricted": true})
    }

    #[test]
    fn the_embedded_list_is_valid_and_has_the_norm_counts() {
        let list = list();
        let count = |article| {
            list.substances()
                .iter()
                .filter(|item| item.article == article)
                .count()
        };
        assert_eq!((count(1), count(2)), (131, 5));
        let numbers = list
            .substances()
            .iter()
            .filter(|item| item.article == 1)
            .map(|item| item.item)
            .collect::<BTreeSet<_>>();
        assert!(!numbers.contains(&42));
        assert_eq!(numbers.iter().max(), Some(&132));
    }

    #[test]
    fn a_name_matches_the_ingredient_that_writes_it_or_its_salt() {
        assert_eq!(matched("amoxicilina"), ["amoxicilina"]);
        assert_eq!(matched("cloridrato de ciprofloxacino"), ["ciprofloxacino"]);
        assert_eq!(matched("amoxicilina tri-hidratada"), ["amoxicilina"]);
        assert_eq!(matched("HICLATO DE DOXICICLINA"), ["doxiciclina"]);
        assert_eq!(matched("semaglutida"), ["semaglutida"]);
    }

    #[test]
    fn spellings_of_the_norm_and_salts_with_the_acid_as_anion_match() {
        // The DCB writes -floxacino; the norm writes -floxacina.
        assert_eq!(
            matched("cloridrato de ciprofloxacina h2o"),
            ["ciprofloxacino"]
        );
        assert_eq!(matched("clavulanato de potássio"), ["ácido clavulânico"]);
        assert_eq!(matched("fusidato de sódio"), ["ácido fusídico"]);
        assert_eq!(matched("benzoilmetronidazol"), ["metronidazol"]);
        assert_eq!(matched("ceftadizima"), ["ceftazidima"]);
        assert_eq!(matched("benzilpenicilina benzatina"), ["benzilpenicilina"]);
        assert_eq!(matched("penicilina g benzatina"), ["benzilpenicilina"]);
        assert_eq!(matched("mandelamina"), ["mandelato de metenamina"]);
        assert_eq!(matched("miocamicina"), ["acetato de midecamicina"]);
    }

    #[test]
    fn the_di_hidro_spelling_matches_through_the_match_key() {
        assert_eq!(
            matched("sulfato de di-hidroestreptomicina"),
            ["di-hidroestreptomicina"]
        );
        assert_eq!(matched("diidroestreptomicina"), ["di-hidroestreptomicina"]);
    }

    #[test]
    fn near_names_that_are_not_the_listed_substance_do_not_match() {
        assert!(matched("sulfato de colistina").is_empty());
        assert!(matched("polimixina E").is_empty());
        assert_eq!(matched("sulfato de polimixina b"), ["polimixina B"]);
        // Methenamine alone is not the mandelate (mandelamine).
        assert!(matched("metenamina").is_empty());
        // An amide that is not a salt, ether or ester of the listed substance.
        assert!(matched("succinilsulfatiazol").is_empty());
        assert!(matched("paracetamol").is_empty());
        // The name inside a longer word is not a word of the ingredient.
        assert!(matched("flucloxacilina").is_empty());
    }

    #[test]
    fn a_dcb_number_of_the_scope_matches_without_the_name() {
        let found = list().matches(["outro nome"], ["2137"]);
        assert_eq!(names(&found), ["ciprofloxacino"]);
        assert!(list().matches(["outro nome"], ["999999999"]).is_empty());
    }

    #[test]
    fn hospital_use_needs_hospital_alone_and_no_retail_presentation() {
        // The five scenarios of the signal.
        assert!(signals(&["Hospitalar"], &[hospital()]).hospital_only);
        assert!(signals(&["Hospitalar"], &[]).hospital_only);
        assert!(!signals(&["Hospitalar"], &[retail()]).hospital_only);
        assert!(!signals(&["Hospitalar", "Comercial"], &[hospital()]).hospital_only);
        assert!(!signals(&["Hospitalar", "Institucional"], &[hospital()]).hospital_only);
        assert!(
            !signals(&["Hospitalar", "Profissional /Empresa Especializada"], &[]).hospital_only
        );
        // Commercial with every presentation of hospital use is not hospital-only.
        assert!(!signals(&["Comercial"], &[hospital()]).hospital_only);
        // No destination text at all is not a hospital registration.
        assert!(!signals(&[], &[hospital()]).hospital_only);
        // The unknown flag (null) is not a retail presentation, nor a hospital one.
        assert!(signals(&["Hospitalar"], &[json!({"hospital_restricted": null})]).hospital_only);
        // `Embalagem múltipla` is a type `D` text that is not a destination.
        assert!(signals(&["Hospitalar", "Embalagem múltipla"], &[hospital()]).hospital_only);
        // The text is compared without case and accent.
        assert!(signals(&["HOSPITALAR"], &[]).hospital_only);
    }

    #[test]
    fn only_the_text_of_sale_without_prescription_makes_a_registration_exempt() {
        assert!(signals(&["Venda sem Prescrição Médica"], &[]).prescription_exempt);
        // Case and accent do not matter.
        assert!(signals(&["VENDA SEM PRESCRICAO MEDICA", "Comercial"], &[]).prescription_exempt);
        // Mixed: another text of sale on the same registration.
        assert!(
            !signals(
                &["Venda sem Prescrição Médica", "Venda sob Prescrição Médica"],
                &[]
            )
            .prescription_exempt
        );
        assert!(
            !signals(
                &[
                    "Venda sem Prescrição Médica",
                    "Venda sob prescrição médica com retenção de receita"
                ],
                &[]
            )
            .prescription_exempt
        );
        // No text of sale is not an exemption.
        assert!(!signals(&["Comercial"], &[]).prescription_exempt);
        assert!(!signals(&[], &[]).prescription_exempt);
        assert!(!signals(&["Venda sob Prescrição Médica"], &[]).prescription_exempt);
    }

    #[test]
    fn the_exempt_registration_never_gets_the_norm_even_for_the_glp1_article() {
        let exempt = signals(&["Venda sem Prescrição Médica"], &[]);
        assert!(!exempt.applies_to(1));
        assert!(!exempt.applies_to(2));
        let hospital = signals(&["Hospitalar"], &[]);
        assert!(!hospital.applies_to(1));
        // The hospital exclusion is of the art. 1 only.
        assert!(hospital.applies_to(2));
        assert!(signals(&["Comercial"], &[]).applies_to(1));
    }

    #[test]
    fn the_verdict_names_the_items_and_the_exclusions() {
        let list = list();
        let ingredients = BTreeSet::from(["semaglutida".to_string()]);
        let verdict = list.verdict(&ingredients, &restrictions(&["Hospitalar"]), &[]);
        assert!(verdict.applies());
        assert_eq!(
            verdict.to_json(),
            json!({
                "norm": "in_360_2025",
                "applies": true,
                "exclusions": ["hospital_only"],
                "items": [{"article": 2, "item": 1, "name": "semaglutida"}],
            })
        );
        let ingredients = BTreeSet::from([
            "sulfato de neomicina".to_string(),
            "bacitracina zíncica".into(),
        ]);
        let verdict = list.verdict(
            &ingredients,
            &restrictions(&["Comercial", "Venda sem Prescrição Médica", "Hospitalar"]),
            &[],
        );
        assert!(!verdict.applies());
        let json = verdict.to_json();
        assert_eq!(json["applies"], false);
        assert_eq!(json["exclusions"], json!(["prescription_exempt"]));
        assert_eq!(json["items"].as_array().map(Vec::len), Some(2));
        // No listed substance: null.
        let none = list.verdict(
            &BTreeSet::from(["paracetamol".to_string()]),
            &restrictions(&[]),
            &[],
        );
        assert!(!none.applies());
        assert_eq!(none.to_json(), Value::Null);
        // Both signals, in alphabetical order.
        let ingredients = BTreeSet::from(["amoxicilina".to_string()]);
        let both = list.verdict(
            &ingredients,
            &restrictions(&["Hospitalar", "Venda sem Prescrição Médica"]),
            &[],
        );
        assert_eq!(
            both.to_json()["exclusions"],
            json!(["hospital_only", "prescription_exempt"])
        );
    }

    #[test]
    fn the_predicate_of_sale_text_selects_exactly_the_type_p_texts_of_the_table() {
        let table: Vec<Value> =
            serde_json::from_str(include_str!("../references/anvisa/restricao.json")).unwrap();
        let mut sale_of_type_p = BTreeSet::new();
        let mut exempt = Vec::new();
        for text in &table {
            let description = text["descricao"].as_str().unwrap();
            let normalized = normalize_text(description);
            let is_p = text["tipoClassificacao"] == "P";
            assert_eq!(
                is_sale_text(&normalized),
                is_p,
                "the predicate of sale text and the type column disagree on {description:?}"
            );
            if is_p {
                sale_of_type_p.insert(normalized.clone());
            }
            if normalized == EXEMPT_SALE_TEXT {
                exempt.push(text["id"].clone());
            }
        }
        assert_eq!(sale_of_type_p.len(), 8);
        assert_eq!(exempt, [json!(535)]);
        assert!(sale_of_type_p.contains(EXEMPT_SALE_TEXT));
    }

    #[test]
    fn the_contract_with_the_consumers_is_pinned() {
        assert_eq!(BASIS, "in_360_2025");
        assert_eq!(BASIS_EXCLUDED, "in_360_2025_excluded");
        assert_eq!(BASIS_PRESCRIPTION_EXEMPT, "in_360_2025_prescription_exempt");
        assert_eq!(RULE_ARTICLE_1, "IN 360/2025 art. 1º");
        assert_eq!(RULE_ARTICLE_2, "IN 360/2025 art. 2º");
        assert_eq!(RULE_HOSPITAL_EXCLUSION, "IN 360/2025 art. 1º § 1º");
        assert_eq!(
            RULE_PRESCRIPTION_USE_ARTICLE_1,
            "IN 360/2025 art. 1º, caput (uso sob prescrição)"
        );
        assert_eq!(
            RULE_PRESCRIPTION_USE_ARTICLE_2,
            "IN 360/2025 art. 2º, caput (uso sob prescrição)"
        );
        assert_eq!(EXCLUSION_HOSPITAL_ONLY, "hospital_only");
        assert_eq!(EXCLUSION_PRESCRIPTION_EXEMPT, "prescription_exempt");
        assert_eq!(NORM, "in_360_2025");
    }

    #[test]
    fn the_file_is_refused_when_the_schema_or_a_source_is_wrong() {
        let mut value = raw();
        value["schema_version"] = json!(2);
        assert!(parse_error(&value).contains("schema_version 2"));

        let mut value = raw();
        value["sources"][0]["kind"] = json!("official");
        assert!(parse_error(&value).contains("tipo desconhecido"));

        let mut value = raw();
        let duplicated = value["sources"][0].clone();
        value["sources"].as_array_mut().unwrap().push(duplicated);
        assert!(parse_error(&value).contains("repetida"));

        let mut value = raw();
        value["substances"][0]["transcriptions"]["fonte-que-nao-existe"] = json!("x");
        assert!(parse_error(&value).contains("fonte inexistente"));

        let mut value = raw();
        value["norm"]["id"] = json!("in_999");
        assert!(parse_error(&value).contains("in_999"));
    }

    #[test]
    fn the_file_is_refused_when_the_numbers_or_the_counts_are_wrong() {
        // A repeated item.
        let mut value = raw();
        let first = value["substances"][0].clone();
        value["substances"].as_array_mut().unwrap().push(first);
        assert!(parse_error(&value).contains("repetido"));

        // A gap that missing_items does not declare: drop item 41 (the 42 is declared).
        let mut value = raw();
        let at = value["substances"]
            .as_array()
            .unwrap()
            .iter()
            .position(|entry| entry["article"] == 1 && entry["item"] == 41)
            .unwrap();
        value["substances"].as_array_mut().unwrap().remove(at);
        assert!(parse_error(&value).contains("131"));

        // The 42 declared as missing but present with another one removed.
        let mut value = raw();
        value["articles"][0]["missing_items"] = json!([]);
        assert!(parse_error(&value).contains("missing_items"));

        // A different count with the numbers kept contiguous.
        let mut value = raw();
        let last = value["substances"].as_array().unwrap().len() - 1;
        value["substances"].as_array_mut().unwrap().remove(last);
        assert!(parse_error(&value).contains("5"));
    }

    #[test]
    fn the_file_is_refused_when_a_choice_has_no_reason_or_a_transcription() {
        let find = |value: &Value, article: u64, item: u64| {
            value["substances"]
                .as_array()
                .unwrap()
                .iter()
                .position(|entry| entry["article"] == article && entry["item"] == item)
                .unwrap()
        };
        // A null DCB number without reason (item 48, diphenyl sulfone).
        let mut value = raw();
        let at = find(&value, 1, 48);
        value["substances"][at]["reason"] = Value::Null;
        assert!(parse_error(&value).contains("dcb_number nulo sem reason"));

        // Spellings without reason (item 35).
        let mut value = raw();
        let at = find(&value, 1, 35);
        value["substances"][at]["dcb_number"] = json!("2137");
        value["substances"][at]["reason"] = json!("  ");
        assert!(parse_error(&value).contains("match_names sem reason"));

        // A name that differs from the Portuguese transcription without reason.
        let mut value = raw();
        let at = find(&value, 1, 7);
        value["substances"][at]["name"] = json!("amoxicilina sódica");
        assert!(parse_error(&value).contains("sem reason"));

        // An empty transcription.
        let mut value = raw();
        value["substances"][0]["transcriptions"]["anvisa-in360-en"] = json!(" ");
        assert!(parse_error(&value).contains("sem transcrição"));

        let mut value = raw();
        value["substances"][0]["transcriptions"]
            .as_object_mut()
            .unwrap()
            .remove("normasbrasil-in360");
        assert!(parse_error(&value).contains("sem transcrição"));
    }

    #[test]
    fn the_file_is_refused_when_a_match_key_is_repeated_or_empty() {
        let find = |value: &Value, item: u64| {
            value["substances"]
                .as_array()
                .unwrap()
                .iter()
                .position(|entry| entry["article"] == 1 && entry["item"] == item)
                .unwrap()
        };
        // The name of one entry as a spelling of another.
        let mut value = raw();
        let at = find(&value, 7);
        value["substances"][at]["match_names"] = json!(["ampicilina"]);
        value["substances"][at]["reason"] = json!("teste");
        assert!(parse_error(&value).contains("repetida"));

        // A spelling written twice in two forms is the same key of the same entry: fine.
        let mut value = raw();
        let at = find(&value, 7);
        value["substances"][at]["match_names"] = json!(["amoxicilina", "AMOXICILINA"]);
        value["substances"][at]["reason"] = json!("teste");
        assert!(RetentionList::parse(&value.to_string()).is_ok());

        let mut value = raw();
        let at = find(&value, 7);
        value["substances"][at]["match_names"] = json!(["--"]);
        value["substances"][at]["reason"] = json!("teste");
        assert!(parse_error(&value).contains("vazio"));
    }

    #[test]
    fn the_file_is_refused_when_an_article_lacks_the_prescription_use_quote() {
        let mut value = raw();
        value["articles"][0]["prescription_use"] = Value::Null;
        assert!(parse_error(&value).contains("sem prescription_use"));

        let mut value = raw();
        value["articles"][1]["prescription_use"]["quotes"]
            .as_object_mut()
            .unwrap()
            .remove("anvisa-in360-en");
        assert!(parse_error(&value).contains("sem trecho da fonte anvisa-in360-en"));

        let mut value = raw();
        value["articles"][0]["prescription_use"]["quotes"]["normasbrasil-in360"] = json!("");
        assert!(parse_error(&value).contains("sem trecho da fonte normasbrasil-in360"));

        let mut value = raw();
        value["articles"].as_array_mut().unwrap().remove(1);
        assert!(parse_error(&value).contains("artigo 2 ausente"));
    }

    #[test]
    fn the_file_is_refused_when_an_entry_has_an_unknown_key() {
        // A misspelt key (`match_name`) would silently drop a spelling.
        let mut value = raw();
        value["substances"][0]["match_name"] = json!(["amoxicilina"]);
        assert!(parse_error(&value).contains("unknown field"));
    }

    #[test]
    fn the_hospital_exclusion_is_required_in_article_1_and_absent_in_article_2() {
        // Without it, the list would give RET to the exclusive hospital use.
        let mut value = raw();
        value["articles"][0]["hospital_exclusion"] = Value::Null;
        assert!(parse_error(&value).contains("artigo 1: sem hospital_exclusion"));

        let mut value = raw();
        value["articles"][0]
            .as_object_mut()
            .unwrap()
            .remove("hospital_exclusion");
        assert!(parse_error(&value).contains("artigo 1: sem hospital_exclusion"));

        // The code applies the exclusion to article 1 only: article 2 with one is a mismatch.
        let mut value = raw();
        value["articles"][1]["hospital_exclusion"] =
            value["articles"][0]["hospital_exclusion"].clone();
        assert!(parse_error(&value).contains("artigo 2: hospital_exclusion não é aplicado"));
    }

    #[test]
    fn the_adopted_dcb_numbers_exist_in_the_versioned_checks_of_the_file() {
        // A DCB number is text, as the DCB publishes it, or null.
        for item in list().substances() {
            if let Some(number) = &item.dcb_number {
                assert!(number.chars().all(|c| c.is_ascii_digit()), "{number}");
            }
        }
        // The names that the DCB does not have are the ones the plan lists.
        let without = list()
            .substances()
            .iter()
            .filter(|item| item.dcb_number.is_none())
            .map(|item| (item.article, item.item))
            .collect::<Vec<_>>();
        assert_eq!(without, [(1, 13), (1, 48), (1, 117), (1, 121)]);
    }
}
