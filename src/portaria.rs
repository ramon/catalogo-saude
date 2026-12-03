use regex::Regex;
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::LazyLock;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

pub(crate) fn normalize_text(text: &str) -> String {
    text.nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_uppercase)
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Comparison key for names: `normalize_text` after joining the `di-hidro`
/// spelling to the `diidro` the Portaria uses (a hyphen and `h` between
/// letters are dropped). Digits before the hyphen (`2-hidroxi`) and other
/// letters after it (`n-oxicodeína`) are not touched.
pub(crate) fn match_key(text: &str) -> String {
    static HYPHEN_H: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(\p{L})-h(\p{L})").unwrap());
    normalize_text(&HYPHEN_H.replace_all(text, "$1$2"))
}

pub(crate) fn addendum_rule_type(text: &str) -> &'static str {
    let text = normalize_text(text);
    if text.contains("ISOMEROS NAO LISTADOS NOMINALMENTE")
        && text.contains("MEDICAMENTOS REGISTRADOS")
    {
        "EXCLUDE_REGISTERED_MEDICINE_ISOMERS"
    } else if text.contains("ISOMEROS RELACIONADOS NOMINALMENTE EM OUTRA LISTA") {
        "EXCLUDE_NAMED_ISOMERS"
    } else if text.contains("SAIS")
        && (text.contains("SUBSTANCIAS ENUMERADAS ACIMA")
            || text.contains("SUBSTANCIAS DESTA LISTA"))
    {
        "INCLUDE_SALTS_AND_ISOMERS"
    } else {
        "TEXT_ONLY"
    }
}

fn contains_term(text: &str, term: &str) -> bool {
    !term.is_empty() && format!(" {text} ").contains(&format!(" {term} "))
}

fn prescription_kind(text: &str) -> Option<String> {
    let text = normalize_text(text);
    let words = text.split_whitespace().collect::<Vec<_>>();
    for pair in words.windows(2) {
        if pair[0] == "RECEITA" && matches!(pair[1], "A" | "B" | "B2") {
            return Some(pair[1].to_string());
        }
    }
    if text.contains("RECEITA DE CONTROLE ESPECIAL") {
        Some("CONTROL_SPECIAL".into())
    } else if text.contains("NOTIFICACAO DE RECEITA ESPECIAL") {
        Some("NOTICE_SPECIAL".into())
    } else {
        None
    }
}

struct ControlledList {
    code: String,
    prescription: Option<String>,
    names: BTreeSet<String>,
    derivative_rules: Vec<String>,
    exclusions: Vec<String>,
    exclude_registered_isomers: bool,
}

pub(crate) struct PortariaClassifier {
    lists: Vec<ControlledList>,
    /// Every name listed in any active list, used to give a nominal listing
    /// precedence over a derivative match. Computed once because the DCB
    /// catalog classifies thousands of denominations.
    exact_names: BTreeSet<String>,
}

/// Adds a listed name under both comparison forms: `normalize_text`, the
/// literal form, and `match_key`, which also joins the `di-hidro` spelling.
fn add_name(names: &mut BTreeSet<String>, raw: &str) {
    names.insert(normalize_text(raw));
    names.insert(match_key(raw));
}

/// The base of an N-oxide name: `N OXICODEINA` gives `CODEINA`.
fn n_oxide_base(name: &str) -> Option<&str> {
    let base = name.strip_prefix("N OXI")?;
    (!base.is_empty() && !base.contains(' ')).then_some(base)
}

impl PortariaClassifier {
    pub(crate) fn new(lists: &[Value]) -> Self {
        let parenthetical = Regex::new(r"^([^()]+)\(([[:alpha:] -]{3,})\)$").unwrap();
        let lists = lists
            .iter()
            .filter(|list| {
                list["is_group"] != true && list["is_active"] != false && list["active"] != false
            })
            .map(|list| {
                let mut names = BTreeSet::new();
                for entry in list["entries"].as_array().into_iter().flatten() {
                    let name = entry["name"].as_str().unwrap_or_default();
                    if normalize_text(name).contains("EXCLUIDO") {
                        continue;
                    }
                    add_name(&mut names, name);
                    // Only a trailing, textual parenthesis is a name alias.
                    // Parentheses inside chemical formulas contain stereochemical
                    // markers such as (E), (S) and (2S), not substance names.
                    if let Some(alias) = parenthetical.captures(name) {
                        if !alias[1].contains(" ou ") {
                            add_name(&mut names, &alias[1]);
                            add_name(&mut names, &alias[2]);
                        }
                    }
                    for alias in entry["aliases"].as_array().into_iter().flatten() {
                        if let Some(alias) = alias.as_str() {
                            add_name(&mut names, alias);
                        }
                    }
                    for alias in name.split(" ou ") {
                        add_name(&mut names, alias);
                    }
                }
                names.remove("");
                let mut derivative_rules = Vec::new();
                let mut exclusions = Vec::new();
                let mut exclude_registered_isomers = false;
                for rule in list["addenda"].as_array().into_iter().flatten() {
                    let raw = rule["text"].as_str().unwrap_or_default();
                    let text = normalize_text(raw);
                    let kind = addendum_rule_type(raw);
                    if kind == "INCLUDE_SALTS_AND_ISOMERS" {
                        derivative_rules.push(text.clone());
                    }
                    if kind == "EXCLUDE_REGISTERED_MEDICINE_ISOMERS"
                        || rule["rule_type"] == "EXCLUDE_REGISTERED_MEDICINE_ISOMERS"
                    {
                        exclude_registered_isomers = true;
                    }
                    if text.contains("EXCETO")
                        || text.contains("EXCETUA")
                        || text.contains("EXCLUI")
                    {
                        exclusions.push(text);
                    }
                }
                ControlledList {
                    code: list["code"].as_str().unwrap_or_default().into(),
                    prescription: prescription_kind(
                        list["prescription_notice"].as_str().unwrap_or_default(),
                    ),
                    names,
                    derivative_rules,
                    exclusions,
                    exclude_registered_isomers,
                }
            })
            .collect::<Vec<ControlledList>>();
        let mut lists = lists;
        // The Portaria lists an N-oxide as `N-oxi<base>` (`N-oxicodeína`), while
        // the DCB and the registrations write `óxido de <base>`. When the base
        // is itself a listed name, the same list names the oxide that way too.
        let listed = lists
            .iter()
            .flat_map(|list| list.names.iter().cloned())
            .collect::<BTreeSet<_>>();
        for list in &mut lists {
            let oxides = list
                .names
                .iter()
                .filter_map(|name| n_oxide_base(name))
                .filter(|base| listed.contains(*base))
                .map(|base| format!("OXIDO DE {base}"))
                .collect::<Vec<_>>();
            list.names.extend(oxides);
        }
        let exact_names = lists
            .iter()
            .flat_map(|list| list.names.iter().cloned())
            .collect();
        Self { lists, exact_names }
    }

    pub(crate) fn classify(
        &self,
        prescriptions: &BTreeSet<String>,
        ingredients: &BTreeSet<String>,
    ) -> BTreeSet<String> {
        if prescriptions.is_empty() {
            return BTreeSet::new();
        }
        let kinds = prescriptions
            .iter()
            .filter_map(|text| prescription_kind(text))
            .collect::<BTreeSet<_>>();
        let candidates = self
            .lists
            .iter()
            .filter(|list| {
                list.prescription
                    .as_ref()
                    .is_some_and(|kind| kinds.contains(kind))
            })
            .collect::<Vec<_>>();
        if candidates.len() == 1 {
            return BTreeSet::from([candidates[0].code.clone()]);
        }
        self.classify_substances(ingredients)
    }

    /// Lists in which the substances are named, ignoring any prescription.
    ///
    /// A recipe may apply to several lists, or differ because of an addendum
    /// (e.g. tramadol in A2); membership is then established by the substance.
    /// Derivatives (salts, ethers, esters, isomers) match only in lists whose
    /// addendum includes them, as whole words, and never when excluded. When
    /// several listed names occur in one denomination and one contains the
    /// other (`codeína` in `óxido de codeína`), only the longest counts.
    pub(crate) fn classify_substances(&self, ingredients: &BTreeSet<String>) -> BTreeSet<String> {
        // Each ingredient under both forms: literal, and with `di-hidro` joined.
        let ingredients = ingredients
            .iter()
            .map(|name| (normalize_text(name), match_key(name)))
            .collect::<BTreeSet<_>>();
        let derivatives = ingredients
            .iter()
            .map(|(plain, key)| {
                if self.exact_names.contains(plain) || self.exact_names.contains(key) {
                    BTreeSet::new()
                } else {
                    self.derivative_lists(key)
                }
            })
            .collect::<Vec<_>>();
        self.lists
            .iter()
            .enumerate()
            .filter(|(index, list)| {
                ingredients
                    .iter()
                    .zip(&derivatives)
                    .any(|((plain, key), derived)| {
                        if list.names.contains(plain) || list.names.contains(key) {
                            return true;
                        }
                        // A substance named in another list takes precedence over a
                        // derivative match, including named isomer exceptions.
                        if self.exact_names.contains(plain)
                            || self.exact_names.contains(key)
                            || list.derivative_rules.is_empty()
                        {
                            return false;
                        }
                        if list
                            .exclusions
                            .iter()
                            .any(|text| contains_term(text, plain))
                        {
                            return false;
                        }
                        if list.exclude_registered_isomers
                            && (plain.contains("ISOMERO")
                                || plain
                                    .split_whitespace()
                                    .any(|word| matches!(word, "DEXTRO" | "LEVO" | "R" | "S")))
                        {
                            return false;
                        }
                        derived.contains(index)
                    })
            })
            .map(|(_, list)| list.code.clone())
            .collect()
    }

    /// Indexes of the lists that match `ingredient` as a derivative: a listed
    /// name of a list with a salts addendum occurs in it as whole words, and
    /// no longer listed name (of any such list) covers that occurrence.
    fn derivative_lists(&self, ingredient: &str) -> BTreeSet<usize> {
        let tokens = ingredient.split_whitespace().collect::<Vec<_>>();
        let mut spans = Vec::new();
        for (index, list) in self.lists.iter().enumerate() {
            if list.derivative_rules.is_empty() {
                continue;
            }
            for name in &list.names {
                if !contains_term(ingredient, name) {
                    continue;
                }
                let name = name.split_whitespace().collect::<Vec<_>>();
                for start in 0..=tokens.len() - name.len() {
                    if tokens[start..start + name.len()] == name[..] {
                        spans.push((start, start + name.len(), index));
                    }
                }
            }
        }
        spans
            .iter()
            .filter(|(start, end, _)| {
                !spans.iter().any(|(other_start, other_end, _)| {
                    other_start <= start
                        && end <= other_end
                        && (other_start, other_end) != (start, end)
                })
            })
            .map(|(_, _, index)| *index)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    fn set(values: &[&str]) -> BTreeSet<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    fn list(code: &str, notice: &str, name: &str, addendum: &str) -> Value {
        json!({"code":code, "prescription_notice":notice, "entries":[{"name":name}],
            "addenda":[{"text":addendum}]})
    }

    /// The Portaria 344 source collected on 2026-11-11 (Anexo I, Atualização
    /// N. 101), kept byte for byte so the classifications below are
    /// reproducible without the network. See `tests/fixtures/portaria_344/PROVENANCE.md`.
    const REAL_PORTARIA: &[u8] =
        include_bytes!("../tests/fixtures/portaria_344/portaria_344-20261111T135336.000Z.html");
    const REAL_PORTARIA_SHA256: &str =
        "e0387364df1b160539cda23adf3fda8de78c8c2628fb8b5d8b65a0949155eab6";

    /// Builds the classifier the way a collection does: normalize the
    /// downloaded HTML, then classify against the resulting lists.
    fn real_classifier() -> PortariaClassifier {
        let lists = crate::anvisa::normalize_portaria(REAL_PORTARIA).unwrap();
        PortariaClassifier::new(&lists)
    }

    fn lists_of(classifier: &PortariaClassifier, name: &str) -> BTreeSet<String> {
        classifier.classify_substances(&set(&[name]))
    }

    #[test]
    fn real_lists_fixture_matches_its_provenance() {
        let digest = Sha256::digest(REAL_PORTARIA)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        assert_eq!(digest, REAL_PORTARIA_SHA256);
    }

    /// Every denomination is a DCB name (number and CAS in the comment), and
    /// the expected lists are the ones documented in the README and in ADR 0004.
    #[test]
    fn real_lists_classify_the_reviewed_denominations() {
        let classifier = real_classifier();
        let cases: &[(&str, &[&str])] = &[
            // README examples.
            ("morfina", &["A1"]),                           // 6090, 57-27-2
            ("sulfato de morfina", &["A1"]),                // 6114, 64-31-3
            ("cloridrato de tramadol", &["A2"]),            // 8807, 36282-47-0
            ("tramadol", &["A2"]),                          // 8806, 27203-92-5
            ("levometadona", &[]),                          // 5266, 125-58-6
            ("óxido de morfina", &["A1"]),                  // 6112, 639-46-3
            ("sulfato de sódio", &["D2"]),                  // 8173, 7757-82-6
            ("tretinoína", &["C2"]),                        // 8848, 302-79-4
            ("codeína", &["A2"]),                           // 2545, 76-57-3
            ("fosfato de codeína", &["A2"]),                // 2557, 52-28-8
            ("fosfato de codeína hemi-hidratado", &["A2"]), // 10802, 41444-62-6
            // The N-oxides as the Portaria lists them, and a named prodrug.
            ("N-oxicodeína", &["A1"]),     // item 73 of the A1
            ("N-oximorfina", &["A1"]),     // A1
            ("lisdexanfetamina", &["A3"]), // item 11 of the A3
            // Case 1: the Portaria lists the N-oxide as "N-oxicodeína" (A1).
            ("óxido de codeína", &["A1"]), // 2560, 3688-65-1
            // Cases 2 to 6: no Anvisa source says the base name does not apply,
            // so the base name's lists are kept (conservative default).
            ("morfina glicoronida", &["A1"]), // 11182, 20290-10-2
            ("tocoferila de tretinoína", &["C2"]), // 8715, 40516-48-1
            ("gabapentina enacarbila", &["C1"]), // 11174, 478296-72-9
            ("aripiprazol cavoxila", &["C1"]), // 11129, 1259305-26-4
            ("aripiprazol lauroxila", &["C1"]), // 11130, 1259305-29-7
            ("cloridrato de tramadol celecoxibe", &["A2", "C1"]), // 12992, 1221565-82-7
            // Cases 7 and 8: the Polícia Federal controls "sulfato de sódio
            // (anidro)", and the name is listed in a list without a salts addendum.
            ("sulfato de sódio decaidratado", &[]), // 9841, 7727-73-3
            ("sulfato de sódio (35 S)", &[]),       // 9755, 14262-80-7
            // Spelling: the Portaria writes "diidro", the DCB "di-hidro".
            ("di-hidrocodeína", &["A2"]), // 3013, 125-28-0
            ("mesilato de di-hidroergotamina", &["D1"]), // 3021, 6190-39-2
        ];
        for (name, expected) in cases {
            assert_eq!(
                lists_of(&classifier, name),
                set(expected),
                "portaria_344_lists of {name:?}"
            );
        }
    }

    #[test]
    fn prescription_precedes_substance_and_b2_does_not_match_b() {
        let classifier = PortariaClassifier::new(&[
            list("B1", "Notificação de Receita B", "diazepam", ""),
            list("B2", "Notificação de Receita B2", "sibutramina", ""),
        ]);
        assert_eq!(
            classifier.classify(
                &set(&["Venda sob Notificação de Receita \"B2\""]),
                &set(&["diazepam"])
            ),
            set(&["B2"])
        );
        assert_eq!(
            classifier.classify(&set(&["Venda sob Notificação de Receita \"B\""]), &set(&[])),
            set(&["B1"])
        );
    }

    #[test]
    fn ambiguous_prescription_and_generic_p_use_substances() {
        let classifier = PortariaClassifier::new(&[
            list("A1", "Notificação de Receita A", "morfina", ""),
            list(
                "A2",
                "Notificação de Receita A",
                "tramadol",
                "os sais das substâncias enumeradas acima",
            ),
        ]);
        assert_eq!(
            classifier.classify(&set(&["Notificação de Receita A"]), &set(&["tramadol"])),
            set(&["A2"])
        );
        assert_eq!(
            classifier.classify(
                &set(&["Venda sob Receita de Controle Especial"]),
                &set(&["cloridrato de tramadol"])
            ),
            set(&["A2"])
        );
        assert!(
            classifier
                .classify(&set(&["Notificação de Receita A"]), &set(&["desconhecida"]))
                .is_empty()
        );
        assert!(
            classifier
                .classify(&set(&[]), &set(&["tramadol"]))
                .is_empty()
        );
    }

    #[test]
    fn derivatives_require_inclusion_and_whole_names() {
        let classifier = PortariaClassifier::new(&[
            list(
                "C1",
                "",
                "sódio",
                "os sais e isômeros das substâncias enumeradas acima",
            ),
            list("C5", "", "testosterona", ""),
            list(
                "A1",
                "",
                "metadona",
                "os sais das substâncias enumeradas acima",
            ),
        ]);
        let prescription = set(&["Venda sob prescrição médica"]);
        assert_eq!(
            classifier.classify(&prescription, &set(&["Cloridrato de SÓDIO"])),
            set(&["C1"])
        );
        assert!(
            classifier
                .classify(
                    &prescription,
                    &set(&["éster de testosterona", "levometadona"])
                )
                .is_empty()
        );
        assert_eq!(
            classifier.classify(&prescription, &set(&["sódio", "testosterona"])),
            set(&["C1", "C5"])
        );
    }

    #[test]
    fn chemical_formula_fragments_are_not_substance_aliases() {
        let classifier = PortariaClassifier::new(&[
            list(
                "F1",
                "",
                "MITRAGININA ou METIL (E)-2-[(2S)-3-ETIL]",
                "os sais das substâncias enumeradas acima",
            ),
            list(
                "F2",
                "",
                "CATINONA ou (-)-(S)-2-AMINOPROPIOFENONA",
                "os sais das substâncias enumeradas acima",
            ),
            list(
                "A1",
                "",
                "Dimefeptanol (metadol)",
                "os sais das substâncias enumeradas acima",
            ),
        ]);
        let prescription = set(&["Prescrição médica"]);
        assert!(
            classifier
                .classify(
                    &prescription,
                    &set(&["vitamina E", "poliovírus tipo 2", "metil"])
                )
                .is_empty()
        );
        assert_eq!(
            classifier.classify(&prescription, &set(&["metadol"])),
            set(&["A1"])
        );
        assert_eq!(
            classifier.classify(&prescription, &set(&["mitraginina"])),
            set(&["F1"])
        );
    }

    #[test]
    fn analytical_standard_addenda_do_not_authorize_all_derivatives() {
        let classifier = PortariaClassifier::new(&[list(
            "C1",
            "",
            "exemplo",
            "padrões analíticos à base dos sais e isômeros das substâncias citadas",
        )]);
        assert!(
            classifier
                .classify(
                    &set(&["Prescrição médica"]),
                    &set(&["cloridrato de exemplo"])
                )
                .is_empty()
        );
    }

    #[test]
    fn explicit_exclusions_and_named_isomers_take_precedence() {
        let classifier = PortariaClassifier::new(&[
            list(
                "A1",
                "",
                "exemplo",
                "os sais e isômeros (exceto isômero de exemplo) das substâncias enumeradas acima",
            ),
            list("C1", "", "isômero de exemplo", ""),
        ]);
        assert_eq!(
            classifier.classify(&set(&["Prescrição médica"]), &set(&["isômero de exemplo"])),
            set(&["C1"])
        );
        let classifier = PortariaClassifier::new(&[list(
            "A1",
            "",
            "exemplo",
            "os sais e isômeros (exceto isômero de exemplo) das substâncias enumeradas acima",
        )]);
        assert!(
            classifier
                .classify(&set(&["Prescrição médica"]), &set(&["isômero de exemplo"]))
                .is_empty()
        );
    }

    #[test]
    fn classify_substances_matches_without_prescription() {
        let classifier = PortariaClassifier::new(&[
            list(
                "A2",
                "",
                "tramadol",
                "os sais das substâncias enumeradas acima",
            ),
            list(
                "A1",
                "",
                "metadona",
                "os sais das substâncias enumeradas acima",
            ),
            list(
                "B1",
                "",
                "exemplo",
                "os sais e isômeros (exceto isômero de exemplo) das substâncias enumeradas acima",
            ),
            list("C1", "", "isômero de exemplo", ""),
        ]);
        assert_eq!(
            classifier.classify_substances(&set(&["cloridrato de tramadol"])),
            set(&["A2"])
        );
        assert!(
            classifier
                .classify_substances(&set(&["levometadona"]))
                .is_empty()
        );
        assert_eq!(
            classifier.classify_substances(&set(&["cloreto de exemplo"])),
            set(&["B1"])
        );
        // The exclusion blocks the derivative, and the name listed in another
        // list takes precedence.
        assert_eq!(
            classifier.classify_substances(&set(&["isômero de exemplo"])),
            set(&["C1"])
        );
        assert!(classifier.classify_substances(&set(&[])).is_empty());
        // Without the nominal listing, the EXCETO exclusion is what blocks it.
        let classifier = PortariaClassifier::new(&[list(
            "B1",
            "",
            "exemplo",
            "os sais e isômeros (exceto isômero de exemplo) das substâncias enumeradas acima",
        )]);
        assert!(
            classifier
                .classify_substances(&set(&["isômero de exemplo"]))
                .is_empty()
        );
    }

    /// `match_key` changes a listed name only in the F1 and F2 lists (chemical
    /// names such as `BETA-HIDROXI…`); the names that matter for controlled
    /// medicines are spelled `diidro…` in the Portaria and are not affected.
    #[test]
    fn match_key_changes_listed_names_only_in_f1_and_f2() {
        let lists = crate::anvisa::normalize_portaria(REAL_PORTARIA).unwrap();
        let parenthetical = Regex::new(r"^([^()]+)\(([[:alpha:] -]{3,})\)$").unwrap();
        let mut changed = BTreeSet::new();
        for list in &lists {
            for entry in list["entries"].as_array().into_iter().flatten() {
                let name = entry["name"].as_str().unwrap_or_default();
                let mut raws = vec![name.to_string()];
                raws.extend(name.split(" ou ").map(String::from));
                if let Some(alias) = parenthetical.captures(name) {
                    raws.extend([alias[1].to_string(), alias[2].to_string()]);
                }
                for alias in entry["aliases"].as_array().into_iter().flatten() {
                    raws.extend(alias.as_str().map(String::from));
                }
                if raws.iter().any(|raw| normalize_text(raw) != match_key(raw)) {
                    changed.insert(list["code"].as_str().unwrap().to_string());
                }
            }
        }
        assert_eq!(changed, set(&["F1", "F2"]));
    }

    fn entries(code: &str, names: &[&str], addendum: &str) -> Value {
        json!({"code":code, "prescription_notice":"",
            "entries":names.iter().map(|name| json!({"name":name})).collect::<Vec<_>>(),
            "addenda":[{"text":addendum}]})
    }

    const SALTS: &str = "os sais das substâncias enumeradas acima";

    #[test]
    fn n_oxide_names_match_the_oxide_denomination() {
        let classifier = PortariaClassifier::new(&[
            entries("A1", &["N-oxicodeína", "morfina"], SALTS),
            entries("A2", &["codeína"], SALTS),
        ]);
        assert_eq!(lists_of(&classifier, "óxido de codeína"), set(&["A1"]));
        assert_eq!(lists_of(&classifier, "N-oxicodeína"), set(&["A1"]));
        assert_eq!(lists_of(&classifier, "codeína"), set(&["A2"]));
        assert_eq!(lists_of(&classifier, "cloridrato de codeína"), set(&["A2"]));
    }

    #[test]
    fn n_oxide_without_a_listed_base_gets_no_alias() {
        let classifier = PortariaClassifier::new(&[entries("A1", &["N-oxifoo", "morfina"], SALTS)]);
        assert!(lists_of(&classifier, "óxido de foo").is_empty());
        assert_eq!(lists_of(&classifier, "N-oxifoo"), set(&["A1"]));
    }

    #[test]
    fn the_longest_listed_name_wins_inside_a_derivative() {
        let classifier = PortariaClassifier::new(&[
            entries("A1", &["N-oxicodeína"], SALTS),
            entries("A2", &["codeína"], SALTS),
        ]);
        assert_eq!(
            lists_of(&classifier, "cloridrato de óxido de codeína"),
            set(&["A1"])
        );
        // Identical spans of two lists both count.
        let classifier = PortariaClassifier::new(&[
            entries("A1", &["exemplo"], SALTS),
            entries("B1", &["exemplo ou outro"], SALTS),
        ]);
        assert_eq!(
            lists_of(&classifier, "cloridrato de exemplo"),
            set(&["A1", "B1"])
        );
    }

    #[test]
    fn association_of_two_listed_substances_keeps_both_lists() {
        let classifier = PortariaClassifier::new(&[
            entries("A2", &["tramadol", "codeína"], SALTS),
            entries("C1", &["celecoxibe"], SALTS),
        ]);
        assert_eq!(
            lists_of(&classifier, "cloridrato de tramadol celecoxibe"),
            set(&["A2", "C1"])
        );
        // The fallback of the medicines catalog does not split on commas, so
        // one string can name two substances of the same list.
        assert_eq!(lists_of(&classifier, "codeína, tramadol"), set(&["A2"]));
        assert_eq!(
            lists_of(&classifier, "codeína, celecoxibe"),
            set(&["A2", "C1"])
        );
    }

    #[test]
    fn hydrates_do_not_match_lists_without_salt_addenda() {
        let classifier = PortariaClassifier::new(&[
            entries("D2", &["sulfato de sódio"], "controle da Polícia Federal"),
            entries("A2", &["codeína"], SALTS),
        ]);
        assert_eq!(lists_of(&classifier, "sulfato de sódio"), set(&["D2"]));
        assert!(lists_of(&classifier, "sulfato de sódio decaidratado").is_empty());
        assert!(lists_of(&classifier, "sulfato de sódio (35 S)").is_empty());
        // With a salts addendum the hydrate of a salt is already a derivative.
        assert_eq!(
            lists_of(&classifier, "fosfato de codeína hemi-hidratado"),
            set(&["A2"])
        );
    }

    #[test]
    fn match_key_joins_the_di_hidro_spelling() {
        assert_eq!(match_key("di-hidrocodeína"), "DIIDROCODEINA");
        assert_eq!(match_key("Di-Hidroergotamina"), "DIIDROERGOTAMINA");
        assert_eq!(
            match_key("mesilato de di-hidroergotamina"),
            "MESILATO DE DIIDROERGOTAMINA"
        );
        // Not joined: a hyphen followed by another letter, or after a digit.
        assert_eq!(match_key("n-oxicodeína"), "N OXICODEINA");
        assert_eq!(match_key("2-hidroxietil"), "2 HIDROXIETIL");
        assert_eq!(match_key("diidrocodeína"), "DIIDROCODEINA");
    }

    #[test]
    fn di_hidro_spelling_matches_the_portaria_spelling() {
        let classifier = PortariaClassifier::new(&[
            entries("A2", &["Diidrocodeína"], SALTS),
            entries("D1", &["Diidroergotamina"], SALTS),
        ]);
        assert_eq!(lists_of(&classifier, "di-hidrocodeína"), set(&["A2"]));
        assert_eq!(
            lists_of(&classifier, "tartarato de di-hidroergotamina"),
            set(&["D1"])
        );
        // A list written with the hyphen matches the plain spelling too.
        let classifier = PortariaClassifier::new(&[entries("A2", &["di-hidrocodeína"], SALTS)]);
        assert_eq!(lists_of(&classifier, "diidrocodeína"), set(&["A2"]));
        assert_eq!(lists_of(&classifier, "di-hidrocodeína"), set(&["A2"]));
    }
}
