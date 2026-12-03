//! Matches the active-ingredient names of the medicine registrations to the
//! Brazilian Common Denominations (DCB).
//!
//! Matching goes through three layers, each applied to both sides, and stops at
//! the first layer that finds a candidate:
//!
//! 1. `exact`: the normalized text is equal.
//! 2. `spelling`: hydration prefixes, gender agreement and "de sódio" versus
//!    "sódico" are unified.
//! 3. `qualifier`: layer 2 without the qualifier tokens (e.g. "anidro").
//!
//! No layer reduces a salt or a hydrate to its base: a salt is a denomination
//! of its own in the DCB.

use crate::portaria::normalize_text;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Spelling and qualifier tables, loaded from `references/clinical_medicines.json`.
#[derive(Debug, Default)]
pub(crate) struct MatchRules {
    hydrate_prefixes: Vec<String>,
    spelling: BTreeMap<String, String>,
    salt_forms: BTreeMap<String, String>,
    qualifiers: BTreeSet<String>,
}

impl MatchRules {
    pub(crate) fn new(
        hydrate_prefixes: Vec<String>,
        spelling: Vec<(String, String)>,
        salt_forms: Vec<(String, String)>,
        qualifiers: Vec<String>,
    ) -> Self {
        Self {
            hydrate_prefixes,
            spelling: spelling.into_iter().collect(),
            salt_forms: salt_forms.into_iter().collect(),
            qualifiers: qualifiers.into_iter().collect(),
        }
    }

    /// Layer 2: the normalized text with the spelling variants unified.
    pub(crate) fn spelling_key(&self, text: &str) -> String {
        let normalized = normalize_text(text);
        let tokens = normalized.split_whitespace().collect::<Vec<_>>();
        let mut out: Vec<String> = Vec::with_capacity(tokens.len());
        let mut index = 0;
        while index < tokens.len() {
            let token = tokens[index];
            if let Some(prefix) = self.hydrate_prefix_of(token) {
                // "DIHIDRATADO", "DIIDRATADO", "DIHIDRATADA" in a single token.
                out.push(format!("{prefix}IDRATADO"));
            } else if self.hydrate_prefixes.iter().any(|prefix| prefix == token)
                && tokens.get(index + 1).is_some_and(|next| is_hydrate(next))
            {
                // "DI HIDRATADO" (the hyphen became a space) in two tokens.
                out.push(format!("{token}IDRATADO"));
                index += 1;
            } else if let Some(replacement) = self.spelling.get(token) {
                out.push(replacement.clone());
            } else {
                out.push(token.to_string());
            }
            index += 1;
        }
        if let [.., preposition, noun] = out.as_slice()
            && preposition == "DE"
            && let Some(adjective) = self.salt_forms.get(noun)
        {
            let adjective = adjective.clone();
            out.truncate(out.len() - 2);
            out.push(adjective);
        }
        out.join(" ")
    }

    /// Layer 3: layer 2 without the qualifier tokens.
    pub(crate) fn qualifier_key(&self, text: &str) -> String {
        self.spelling_key(text)
            .split_whitespace()
            .filter(|token| !self.qualifiers.contains(*token))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Layer 2 without the trailing hydration qualifiers (`HEMIIDRATADO`,
    /// `HIDRATADO`, `ANIDRO`), so a hydrate and the same salt written without
    /// a qualifier share a key. It never reduces a salt to its base, and it is
    /// not used to group or identify anything: the dose rule counts substances
    /// with it (an association is not one substance, a hydrate of a salt is).
    ///
    /// Limit: a salt written `de sódio` or `de potássio` is not joined to its
    /// hydrate, because `spelling_key` only turns that ending into `sódico` or
    /// `potássico` at the end of the text and the qualifier moves it. Such a
    /// group stays an association (`indeterminate`), as before this key.
    pub(crate) fn hydration_free_key(&self, text: &str) -> String {
        let key = self.spelling_key(text);
        let mut tokens = key.split_whitespace().collect::<Vec<_>>();
        while tokens.len() > 1 && tokens.last().is_some_and(|token| self.is_hydration(token)) {
            tokens.pop();
        }
        tokens.join(" ")
    }

    /// A layer 2 token that only says how hydrated the substance is.
    fn is_hydration(&self, token: &str) -> bool {
        token == "ANIDRO"
            || is_hydrate(token)
            || self
                .hydrate_prefixes
                .iter()
                .any(|prefix| token.strip_prefix(prefix.as_str()) == Some("IDRATADO"))
    }

    fn hydrate_prefix_of(&self, token: &str) -> Option<&str> {
        self.hydrate_prefixes.iter().find_map(|prefix| {
            let rest = token.strip_prefix(prefix.as_str())?;
            is_hydrate(rest).then_some(prefix.as_str())
        })
    }
}

/// "HIDRATADO", "IDRATADO" and their feminine forms.
fn is_hydrate(token: &str) -> bool {
    matches!(token, "HIDRATADO" | "HIDRATADA" | "IDRATADO" | "IDRATADA")
}

/// A DCB denomination as published in `dcb/`.
#[derive(Debug)]
pub(crate) struct DcbEntry {
    pub(crate) number: String,
    pub(crate) name: String,
    pub(crate) cas: Value,
    pub(crate) classification: Value,
    pub(crate) lists: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MatchLayer {
    Exact,
    Spelling,
    Qualifier,
    Ambiguous,
    Unmatched,
}

impl MatchLayer {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Spelling => "spelling",
            Self::Qualifier => "qualifier",
            Self::Ambiguous => "ambiguous",
            Self::Unmatched => "unmatched",
        }
    }
}

#[derive(Debug)]
pub(crate) struct SubstanceMatch<'a> {
    pub(crate) layer: MatchLayer,
    pub(crate) entry: Option<&'a DcbEntry>,
    /// `dcb_number` of every candidate when the match is ambiguous.
    pub(crate) candidates: Vec<String>,
    /// Layer 3 key of the source name, used as the group key when no entry matched.
    pub(crate) key: String,
}

pub(crate) struct SubstanceIndex<'r> {
    rules: &'r MatchRules,
    entries: BTreeMap<String, DcbEntry>,
    exact: HashMap<String, BTreeSet<String>>,
    spelling: HashMap<String, BTreeSet<String>>,
    qualifier: HashMap<String, BTreeSet<String>>,
    conflicts: BTreeSet<String>,
}

/// A DCB number is digits only: it becomes part of the group key
/// (`dcb:<number>`), whose separators must not appear inside it.
fn is_dcb_number(number: &str) -> bool {
    !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
}

impl<'r> SubstanceIndex<'r> {
    /// Rows without a valid number (digits only) or without a name are ignored;
    /// rows with the same number and the same name count once (the DCB keeps
    /// duplicates and only warns about them). A number repeated with different
    /// names is a conflict: it is not indexed, so its names stay unmatched
    /// instead of merging two substances into one group.
    pub(crate) fn new(rules: &'r MatchRules, dcb_rows: &[Value]) -> Self {
        let mut index = Self {
            rules,
            entries: BTreeMap::new(),
            exact: HashMap::new(),
            spelling: HashMap::new(),
            qualifier: HashMap::new(),
            conflicts: BTreeSet::new(),
        };
        let mut names: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
        let mut usable = Vec::new();
        for row in dcb_rows {
            let number = row["dcb_number"].as_str().unwrap_or_default().trim();
            let name = row["name"].as_str().unwrap_or_default();
            let normalized = normalize_text(name);
            if !is_dcb_number(number) || normalized.is_empty() {
                continue;
            }
            names.entry(number).or_default().insert(normalized);
            usable.push((number, name, row));
        }
        index.conflicts = names
            .iter()
            .filter(|(_, names)| names.len() > 1)
            .map(|(number, _)| number.to_string())
            .collect();
        for (number, name, row) in usable {
            if index.conflicts.contains(number) {
                continue;
            }
            index
                .entries
                .entry(number.to_string())
                .or_insert_with(|| DcbEntry {
                    number: number.to_string(),
                    name: name.to_string(),
                    cas: row["cas"].clone(),
                    classification: row["classification"].clone(),
                    lists: row["portaria_344_lists"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|code| code.as_str().map(str::to_string))
                        .collect(),
                });
            let keys = [
                (&mut index.exact, normalize_text(name)),
                (&mut index.spelling, rules.spelling_key(name)),
                (&mut index.qualifier, rules.qualifier_key(name)),
            ];
            for (map, key) in keys {
                map.entry(key).or_default().insert(number.to_string());
            }
        }
        index
    }

    /// Numbers that appear in the DCB with more than one name; they are not matched.
    pub(crate) fn conflicting_numbers(&self) -> &BTreeSet<String> {
        &self.conflicts
    }

    pub(crate) fn find(&self, name: &str) -> SubstanceMatch<'_> {
        let layers = [
            (MatchLayer::Exact, normalize_text(name), &self.exact),
            (
                MatchLayer::Spelling,
                self.rules.spelling_key(name),
                &self.spelling,
            ),
            (
                MatchLayer::Qualifier,
                self.rules.qualifier_key(name),
                &self.qualifier,
            ),
        ];
        let qualifier_key = layers[2].1.clone();
        for (layer, key, map) in layers {
            let Some(numbers) = map.get(&key).filter(|numbers| !numbers.is_empty()) else {
                continue;
            };
            if numbers.len() == 1 {
                let number = numbers.iter().next().expect("one candidate");
                return SubstanceMatch {
                    layer,
                    entry: self.entries.get(number),
                    candidates: Vec::new(),
                    key: qualifier_key,
                };
            }
            return SubstanceMatch {
                layer: MatchLayer::Ambiguous,
                entry: None,
                candidates: numbers.iter().cloned().collect(),
                key: qualifier_key,
            };
        }
        SubstanceMatch {
            layer: MatchLayer::Unmatched,
            entry: None,
            candidates: Vec::new(),
            key: qualifier_key,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rules() -> MatchRules {
        MatchRules::new(
            [
                "MONO", "DI", "TRI", "TETRA", "PENTA", "HEXA", "HEMI", "SESQUI",
            ]
            .map(String::from)
            .to_vec(),
            vec![("ANIDRA".into(), "ANIDRO".into())],
            vec![
                ("SODIO".into(), "SODICO".into()),
                ("POTASSIO".into(), "POTASSICO".into()),
            ],
            vec!["ANIDRO".into(), "MICRONIZADO".into(), "MICRONIZADA".into()],
        )
    }

    fn row(number: &str, name: &str, lists: &[&str]) -> Value {
        json!({"dcb_number": number, "name": name, "cas": "1-1-1",
               "classification": "IFA", "portaria_344_lists": lists})
    }

    fn matched<'a>(index: &'a SubstanceIndex, name: &str) -> (MatchLayer, Option<&'a str>) {
        let found = index.find(name);
        (found.layer, found.entry.map(|entry| entry.number.as_str()))
    }

    #[test]
    fn hydration_free_key_drops_trailing_hydration_qualifiers() {
        let rules = rules();
        let codeine = rules.hydration_free_key("fosfato de codeína");
        assert_eq!(codeine, "FOSFATO DE CODEINA");
        for name in [
            "fosfato de codeína hemi-hidratado",
            "fosfato de codeína hemiidratado",
            "fosfato de codeína hemi hidratado",
            "fosfato de codeína hidratado",
            "fosfato de codeína anidro",
            "fosfato de codeína anidra",
        ] {
            assert_eq!(rules.hydration_free_key(name), codeine, "{name}");
        }
        assert_eq!(
            rules.hydration_free_key("cafeína anidra"),
            rules.hydration_free_key("cafeína")
        );
        // A salt and its base stay distinct, and so do different substances.
        assert_ne!(
            rules.hydration_free_key("cloridrato de tramadol"),
            rules.hydration_free_key("tramadol")
        );
        assert_ne!(
            rules.hydration_free_key("paracetamol"),
            rules.hydration_free_key("fosfato de codeína")
        );
        // Only trailing qualifiers go, and never the whole text.
        assert_eq!(
            rules.hydration_free_key("sulfato anidro de exemplo"),
            "SULFATO ANIDRO DE EXEMPLO"
        );
        assert_eq!(rules.hydration_free_key("anidro"), "ANIDRO");
        // Known limit: `spelling_key` turns a trailing `de sódio` into
        // `sódico`, but a hydration qualifier after it hides the pair, so a
        // sodium (or potassium) hydrate is not joined to its plain salt. The
        // error is conservative: the group stays an association. Change this
        // assertion together with the README and ADR 0004 if it is fixed.
        assert_ne!(
            rules.hydration_free_key("diclofenaco de sódio hidratado"),
            rules.hydration_free_key("diclofenaco de sódio")
        );
    }

    #[test]
    fn hydration_spellings_are_unified() {
        let rules = rules();
        let spellings = ["diidratado", "di-hidratado", "di hidratado", "dihidratado"];
        let keys = spellings.map(|text| rules.spelling_key(&format!("sulfato X {text}")));
        assert!(
            keys.iter().all(|key| key == "SULFATO X DIIDRATADO"),
            "{keys:?}"
        );
        assert_eq!(
            rules.spelling_key("X tri-hidratada"),
            rules.spelling_key("X triidratado")
        );
        assert_eq!(rules.spelling_key("X tri-hidratada"), "X TRIIDRATADO");
    }

    #[test]
    fn a_number_repeated_with_different_names_is_a_conflict_and_matches_nothing() {
        let rules = rules();
        let dcb = [
            row("1", "morfina", &["A1"]),
            row("1", "paracetamol", &[]),
            row("2", "amoxicilina", &[]),
        ];
        let index = SubstanceIndex::new(&rules, &dcb);
        assert_eq!(
            index.conflicting_numbers(),
            &BTreeSet::from(["1".to_string()])
        );
        assert_eq!(matched(&index, "morfina"), (MatchLayer::Unmatched, None));
        assert_eq!(
            matched(&index, "paracetamol"),
            (MatchLayer::Unmatched, None)
        );
        assert_eq!(
            matched(&index, "amoxicilina"),
            (MatchLayer::Exact, Some("2"))
        );
    }

    #[test]
    fn a_number_repeated_with_the_same_name_is_not_a_conflict() {
        let rules = rules();
        let dcb = [
            row("1", "Morfina", &["A1"]),
            row("1", "MORFINA", &["A1"]),
            row(" 1 ", "morfína", &["A1"]),
        ];
        let index = SubstanceIndex::new(&rules, &dcb);
        assert!(index.conflicting_numbers().is_empty());
        assert_eq!(matched(&index, "morfina"), (MatchLayer::Exact, Some("1")));
    }

    #[test]
    fn only_digit_numbers_are_indexed() {
        let rules = rules();
        let dcb = [
            row("1+2", "morfina", &[]),
            row("3|4", "codeína", &[]),
            row("5a", "tramadol", &[]),
            row("", "diazepam", &[]),
            row("٣", "lorazepam", &[]),
            row("06", "amoxicilina", &[]),
        ];
        let index = SubstanceIndex::new(&rules, &dcb);
        for name in ["morfina", "codeína", "tramadol", "diazepam", "lorazepam"] {
            assert_eq!(
                matched(&index, name),
                (MatchLayer::Unmatched, None),
                "{name}"
            );
        }
        assert_eq!(
            matched(&index, "amoxicilina"),
            (MatchLayer::Exact, Some("06"))
        );
    }

    #[test]
    fn hydration_spellings_match_across_the_dcb_and_the_source() {
        let rules = rules();
        let dcb = [
            row("10", "amoxicilina tri-hidratada", &[]),
            row("11", "diclofenaco sódico", &[]),
            row("12", "ondansetrona di-hidratada", &[]),
        ];
        let index = SubstanceIndex::new(&rules, &dcb);
        assert_eq!(
            matched(&index, "AMOXICILINA TRIIDRATADA"),
            (MatchLayer::Spelling, Some("10"))
        );
        assert_eq!(
            matched(&index, "ondansetrona diidratada"),
            (MatchLayer::Spelling, Some("12"))
        );
        assert_eq!(
            matched(&index, "diclofenaco de sódio"),
            (MatchLayer::Spelling, Some("11"))
        );
        assert_eq!(
            matched(&index, "Diclofenaco Sódico"),
            (MatchLayer::Exact, Some("11"))
        );
    }

    #[test]
    fn qualifier_layer_applies_only_without_a_denomination_of_its_own() {
        let rules = rules();
        let without = [row("20", "cafeína", &[])];
        let index = SubstanceIndex::new(&rules, &without);
        assert_eq!(
            matched(&index, "cafeína anidra"),
            (MatchLayer::Qualifier, Some("20"))
        );
        let with = [row("20", "cafeína", &[]), row("21", "cafeína anidra", &[])];
        let index = SubstanceIndex::new(&rules, &with);
        assert_eq!(
            matched(&index, "cafeína anidra"),
            (MatchLayer::Exact, Some("21"))
        );
        // The spelling layer comes before the qualifier layer.
        let anhydrous = [row("22", "lactose anidro", &[])];
        let index = SubstanceIndex::new(&rules, &anhydrous);
        assert_eq!(
            matched(&index, "lactose anidra"),
            (MatchLayer::Spelling, Some("22"))
        );
    }

    #[test]
    fn salts_are_not_reduced_to_the_base() {
        let rules = rules();
        let dcb = [row("30", "buspirona", &[])];
        let index = SubstanceIndex::new(&rules, &dcb);
        let found = index.find("cloridrato de buspirona");
        assert_eq!(found.layer, MatchLayer::Unmatched);
        assert!(found.entry.is_none());
        assert_eq!(found.key, "CLORIDRATO DE BUSPIRONA");
    }

    #[test]
    fn a_collision_inside_the_layer_is_ambiguous() {
        let rules = rules();
        let dcb = [row("40", "X anidro", &[]), row("41", "X micronizado", &[])];
        let index = SubstanceIndex::new(&rules, &dcb);
        let found = index.find("X");
        assert_eq!(found.layer, MatchLayer::Ambiguous);
        assert!(found.entry.is_none());
        assert_eq!(found.candidates, ["40", "41"]);
    }

    #[test]
    fn rows_without_a_number_are_ignored_and_duplicates_count_once() {
        let rules = rules();
        let dcb = [
            row("", "ignorada", &[]),
            row("50", "diazepam", &["B1"]),
            row("50", "diazepam", &["B1"]),
        ];
        let index = SubstanceIndex::new(&rules, &dcb);
        assert_eq!(matched(&index, "ignorada"), (MatchLayer::Unmatched, None));
        let found = index.find("DIAZEPAM");
        assert_eq!(found.layer, MatchLayer::Exact);
        let entry = found.entry.unwrap();
        assert_eq!(entry.number, "50");
        assert_eq!(entry.lists, BTreeSet::from(["B1".to_string()]));
    }

    #[test]
    fn loads_the_repository_rules_file() {
        let rules =
            crate::clinical::load_rules(std::path::Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        let rules = rules.matching();
        assert_eq!(rules.spelling_key("X di-hidratado"), "X DIIDRATADO");
        assert_eq!(rules.qualifier_key("cafeína anidra"), "CAFEINA");
    }
}
