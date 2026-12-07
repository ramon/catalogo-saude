//! Clinical notified medicines: the groups of the notified medicines that have
//! no active ingredient, by the text of the notified product and the dosage form
//! (ADR 0008). The groups have the format of `clinical_medicines` (ADR 0007), made
//! by the same code in `src/clinical.rs`; what is here is the scope, the key and
//! the title of the group, and the checks of the rows of this catalog.

use crate::{
    clinical::{
        ClinicalRules, GroupKey, Identity, MAX_NAME_BYTES, Registration, Summary, assemble,
        check_control_characters, check_name_sizes, check_text_field_sizes, check_value_counts,
        check_value_sizes, form_labels, group_registrations, project_fields, sort_registrations,
        split_ingredients,
    },
    portaria::{PortariaClassifier, normalize_text},
};
use serde_json::Value;
use std::error::Error;

/// Largest output of the catalog, in the bytes `write_batches` writes. It is
/// counted group by group while the groups are generated, as in
/// `clinical_medicines` (ADR 0007, decision 12), but with a value of its own: the
/// real output is an eighth of the other catalog's. It is 4.1 times of room over
/// the real one (see `REAL_OUTPUT_BYTES`).
const MAX_OUTPUT_BYTES: usize = 40_000_000;

/// The real output of the catalog in 2026-11-11, in the bytes the cap counts
/// (ADR 0008): 1,761 groups of 6,861 items, 9.7 MB in 2 batches.
const REAL_OUTPUT_BYTES: usize = 9_723_224;

const _: () = assert!(MAX_OUTPUT_BYTES >= 4 * REAL_OUTPUT_BYTES);

/// Largest text of the notified product (`notified_product`) a registration can
/// have, in UTF-8 bytes. It is the `name` and part of the `key` of every group of
/// the registration (one per form), so it has a cap of its own: the largest real
/// one is 352 bytes (2026-11-11), 5.8 times of room, and twice the cap of a brand
/// name (ADR 0008, decision 9).
const MAX_PRODUCT_BYTES: usize = 2048;

// Between 4 and 8 times of room over the largest real text, as the other caps.
const _: () = assert!(MAX_PRODUCT_BYTES >= 4 * 352 && MAX_PRODUCT_BYTES <= 8 * 352);

/// The `clinical_notified_medicines` catalog.
pub(crate) const NOTIFIED: Identity = Identity {
    catalog: "clinical_notified_medicines",
    id_prefix: "cn-",
    // The text of the key is written by the notifier, so a collision chosen on
    // purpose would refuse the catalog; 128 bits make it unreachable.
    id_digits: 32,
    refusal: "Medicamentos notificados recusados",
    adr: "ADR 0008",
    text_fields: &[
        ("name", MAX_NAME_BYTES),
        ("manufacturer", MAX_NAME_BYTES),
        ("notified_product", MAX_PRODUCT_BYTES),
    ],
    text_fields_label: "marca (name), fabricante (manufacturer) ou produto notificado (notified_product)",
    max_output: MAX_OUTPUT_BYTES,
};

/// The rows of the catalog, and what was left out of it for lack of a text.
#[derive(Debug, Default)]
pub(crate) struct Projection {
    pub(crate) rows: Vec<Value>,
    /// Active notifications (`notification:`) without a text of the product.
    pub(crate) without_text: usize,
}

fn is_active_notified_without_substance(row: &Value) -> bool {
    row["regulatory_status"] == "Ativo"
        && row["authorization_type"] == "NOTIFICADO"
        && split_ingredients(row["active_ingredients"].as_str().unwrap_or_default()).is_empty()
}

fn text_of_product(row: &Value) -> Option<&str> {
    row["notified_product"]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// The text a notified row is grouped by: the text of the product; for a process
/// without one, the trade name (ADR 0008, decision 2).
fn grouping_text(row: &Value) -> &str {
    text_of_product(row).unwrap_or_else(|| row["name"].as_str().unwrap_or_default().trim())
}

/// Where a row of `medicines` stands for this catalog.
enum Scope {
    /// In the catalog, as its compact projection.
    Inside(Value),
    /// An active notification without ingredient and without a text to be grouped
    /// by: left out, and counted in the log.
    WithoutText,
    /// Not a row of this catalog.
    Outside,
}

/// The one rule of the scope: an active notified `medicines` row without an
/// active ingredient, that has a text to be grouped by (the text of the product
/// or, for a `process:`, the trade name), is inside, as a compact copy. An active
/// ingredient and any other row are outside; a `notification:` without the text is
/// left out and counted.
fn classify(row: &Value) -> Scope {
    if !is_active_notified_without_substance(row) {
        return Scope::Outside;
    }
    let identifier = row["source_identifier"].as_str().unwrap_or_default();
    let has_text = text_of_product(row).is_some()
        || (identifier.starts_with("process:") && !grouping_text(row).is_empty());
    if !has_text || normalize_text(grouping_text(row)).is_empty() {
        return if identifier.starts_with("notification:") {
            Scope::WithoutText
        } else {
            Scope::Outside
        };
    }
    let mut out = project_fields(row);
    out.insert("notified_product".into(), row["notified_product"].clone());
    Scope::Inside(Value::Object(out))
}

/// Compact copy of a row of the catalog, or `None` for any other (the tests read
/// one row at a time; the catalog reads them all through [`project_all`]).
#[cfg(test)]
pub(crate) fn project(row: &Value) -> Option<Value> {
    match classify(row) {
        Scope::Inside(projected) => Some(projected),
        Scope::WithoutText | Scope::Outside => None,
    }
}

/// The rows of the catalog among the items of `medicines`.
pub(crate) fn project_all(items: &[Value]) -> Projection {
    let mut projection = Projection::default();
    for row in items {
        match classify(row) {
            Scope::Inside(projected) => projection.rows.push(projected),
            Scope::WithoutText => projection.without_text += 1,
            Scope::Outside => {}
        }
    }
    projection
}

/// The groups and the counters of the log.
pub(crate) struct Built {
    pub(crate) groups: Vec<Value>,
    pub(crate) summary: Summary,
    /// Items grouped by their trade name, for lack of a text of the product.
    pub(crate) by_name: usize,
    pub(crate) without_text: usize,
    max_output: usize,
}

impl Built {
    pub(crate) fn log_line(&self) -> String {
        format!(
            "Medicamentos notificados: {} itens em {} grupos ({} pelo nome do produto); {} notificações sem texto do produto fora; {} grupos com divergência; {} grupos sem form_label; saída de {} bytes (teto de {})",
            self.summary.registrations,
            self.summary.groups,
            self.by_name,
            self.without_text,
            self.summary.groups_with_divergence,
            self.summary.groups_without_form_label,
            self.summary.output_bytes,
            self.max_output
        )
    }
}

/// Builds the groups. The `notified` rows come from [`project_all`] and the
/// `registered` rows from `clinical::project`: their forms give the label of a
/// form the same way `clinical_medicines` gives it (ADR 0008, decision 7).
pub(crate) fn build(
    notified: &[Value],
    without_text: usize,
    registered: &[Value],
    classifier: &PortariaClassifier,
    rules: &ClinicalRules,
) -> Result<Built, Box<dyn Error>> {
    build_with_cap(
        notified,
        without_text,
        registered,
        classifier,
        rules,
        MAX_OUTPUT_BYTES,
    )
}

fn build_with_cap(
    notified: &[Value],
    without_text: usize,
    registered: &[Value],
    classifier: &PortariaClassifier,
    rules: &ClinicalRules,
    max_output: usize,
) -> Result<Built, Box<dyn Error>> {
    if notified.is_empty() {
        return Err("Nenhum medicamento notificado ativo para agrupar".into());
    }
    let identity = Identity {
        max_output,
        ..NOTIFIED
    };
    check_name_sizes(notified, &identity)?;
    check_text_field_sizes(notified, &identity)?;
    check_control_characters(notified, &identity)?;
    check_value_counts(notified, &identity)?;
    check_value_sizes(notified, &identity)?;
    let mut summary = Summary::default();
    let mut registrations = notified
        .iter()
        .map(|row| Registration::new(row, Vec::new(), rules, &mut summary))
        .collect::<Vec<_>>();
    sort_registrations(&mut registrations);
    summary.registrations = registrations.len();
    let by_name = notified
        .iter()
        .filter(|row| text_of_product(row).is_none())
        .count();
    let builders = group_registrations(
        &registrations,
        |registration| {
            let text = grouping_text(registration.row);
            GroupKey {
                prefix: format!("notificado:{}", normalize_text(text)),
                title: Some(text.to_string()),
            }
        },
        rules,
        &identity,
    )?;
    // The label of a form is the one `clinical_medicines` gives it; a form that
    // the registered rows do not have is read from the notified rows.
    let mut labels = form_labels(notified, rules.forms());
    labels.extend(form_labels(registered, rules.forms()));
    let groups = assemble(
        &builders,
        &registrations,
        &labels,
        &identity,
        classifier,
        rules,
        &mut summary,
    )?;
    Ok(Built {
        groups,
        summary,
        by_name,
        without_text,
        max_output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clinical::{self, MIN_GROUP_BYTES, MIN_MEMBER_BYTES, load_rules};
    use serde_json::json;
    use std::path::Path;

    fn rules() -> ClinicalRules {
        load_rules(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    fn classifier() -> PortariaClassifier {
        PortariaClassifier::new(&[])
    }

    /// An active notified row of `medicines` without active ingredient.
    fn notified(id: &str, name: &str, text: Option<&str>, forms: &[&str]) -> Value {
        json!({
            "source_identifier": id,
            "regulatory_identifier": id.split(':').nth(1).unwrap(),
            "process_number": null,
            "authorization_type": "NOTIFICADO",
            "notified_product": text,
            "name": name,
            "manufacturer": "LAB",
            "manufacturer_cnpj": "1",
            "regulatory_status": "Ativo",
            "therapeutic_classes": [],
            "regulatory_category": "DINAMIZADO",
            "reference": "",
            "synonyms": [],
            "physical_forms": forms,
            "regulatory_restrictions": [],
            "portaria_344_lists": [],
            "sncr_prescription_types": [],
            "tarja": [],
            "active_ingredients": "",
            "presentations": [],
        })
    }

    fn projected(rows: &[Value]) -> Vec<Value> {
        project_all(rows).rows
    }

    fn built(rows: &[Value]) -> Built {
        build(&projected(rows), 0, &[], &classifier(), &rules()).unwrap()
    }

    fn error_of(rows: &[Value]) -> Option<String> {
        build(&projected(rows), 0, &[], &classifier(), &rules())
            .err()
            .map(|error| error.to_string())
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

    #[test]
    fn the_scope_is_the_active_notified_without_ingredient_with_a_text_to_group_by() {
        let inside = notified("notification:1", "A", Some("CINA 1C"), &["GLOBULO"]);
        assert!(project(&inside).is_some());
        // The projection carries the text of the product and not the ingredients.
        let projection = project(&inside).unwrap();
        assert_eq!(projection["notified_product"], "CINA 1C");
        assert!(projection.get("active_ingredients").is_none());

        let mut inactive = inside.clone();
        inactive["regulatory_status"] = "Inativo".into();
        assert!(project(&inactive).is_none());

        // A notified with an ingredient is a row of `clinical_medicines`.
        let mut with_ingredient = inside.clone();
        with_ingredient["active_ingredients"] = "gás carbônico".into();
        assert!(project(&with_ingredient).is_none());

        // A registered medicine without ingredient is in neither catalog.
        let mut registered = inside.clone();
        registered["authorization_type"] = "REGISTRADO".into();
        registered["source_identifier"] = "registration:9".into();
        assert!(project(&registered).is_none());

        // A notification without the text is left out and counted: its trade name
        // (`NÃO DECLARADO`) would put different products in one group.
        let blank = notified("notification:2", "NÃO DECLARADO", None, &["GLOBULO"]);
        let spaces = notified("notification:3", "teste", Some("   "), &[]);
        let projection = project_all(&[inside.clone(), blank, spaces]);
        assert_eq!(projection.rows.len(), 1);
        assert_eq!(projection.without_text, 2);

        // A process without the text enters by its trade name; without a name, not.
        let process = notified("process:7", "Fluordopa (18F)", None, &[]);
        assert!(project(&process).is_some());
        let nameless = notified("process:8", " ", None, &[]);
        assert!(project(&nameless).is_none());
        // A process that has the text uses it.
        let with_text = notified("process:9", "Fluordopa (18F)", Some("FDOPA"), &[]);
        assert_eq!(grouping_text(&with_text), "FDOPA");
        // Neither is counted as a notification without a text.
        assert_eq!(project_all(&[nameless]).without_text, 0);
    }

    #[test]
    fn the_same_product_in_the_same_form_is_one_group_titled_as_it_came() {
        let groups = built(&[
            notified("notification:2", "B", Some("cina  1c"), &["Glóbulo"]),
            notified("notification:1", "A", Some("CINA 1C"), &["GLOBULO"]),
            notified("notification:3", "C", Some("CINA 1C"), &["COMPRIMIDO"]),
        ])
        .groups;
        assert_eq!(groups.len(), 2);
        let group = group(&groups, "notificado:CINA 1C|GLOBULO");
        // The expected id is the SHA-256 of the key, computed outside the program:
        // printf '%s' 'notificado:CINA 1C|GLOBULO' | sha256sum
        assert_eq!(group["id"], "cn-8dc2395d33a81a2b7ca724ae92943c1f");
        assert_eq!(group["catalog"], "clinical_notified_medicines");
        // The title is the text of the first registration, in the order of the
        // trade name and then of the identifier: `A` comes before `B`.
        assert_eq!(group["name"], "CINA 1C");
        assert_eq!(group["form"], "GLOBULO");
        assert_eq!(group["dcb_complete"], false);
        assert_eq!(group["substances"], json!([]));
        assert_eq!(group["portaria_344_lists"], json!([]));
        assert_eq!(group["free_entry"], true);
        assert_eq!(group["doses"], json!([]));
        let brands = group["brands"].as_array().unwrap();
        assert_eq!(brands.len(), 2);
        assert_eq!(brands[0]["source_identifier"], "notification:1");
        assert_eq!(brands[1]["source_identifier"], "notification:2");
        assert!(brands.iter().all(|brand| brand["free_entry"] == true));
        assert_eq!(
            group["summary"]["sncr_suggestion"],
            json!({"status": "none", "types": [], "candidate_types": [], "basis": "no_substance"})
        );
        // The same text in another form is another group.
        let other = group_by_form(&groups, "COMPRIMIDO");
        assert_eq!(other["key"], "notificado:CINA 1C|COMPRIMIDO");
        assert_ne!(other["id"], group["id"]);
    }

    /// The IN 360/2025 reads substances, and a notified product has none: a text of
    /// product that names a listed antimicrobial does not give the group a rule.
    #[test]
    fn a_notified_text_that_names_a_listed_antimicrobial_stays_without_substance() {
        let groups = built(&[notified(
            "notification:1",
            "A",
            Some("AMOXICILINA 500 MG"),
            &["COMPRIMIDO"],
        )])
        .groups;
        let group = &groups[0];
        assert_eq!(group["substances"], json!([]));
        for suggestion in [
            &group["summary"]["sncr_suggestion"],
            &group["brands"][0]["sncr_suggestion"],
        ] {
            assert_eq!(
                *suggestion,
                json!({"status": "none", "types": [], "candidate_types": [], "basis": "no_substance"})
            );
        }
    }

    fn group_by_form<'a>(groups: &'a [Value], form: &str) -> &'a Value {
        groups.iter().find(|group| group["form"] == form).unwrap()
    }

    #[test]
    fn the_title_keeps_the_punctuation_and_the_key_does_not() {
        let groups = built(&[notified(
            "notification:1",
            "A",
            Some(" SIMETICONA 75 MG/ML (EMULSÃO ORAL) C "),
            &["EMULSÃO ORAL"],
        )])
        .groups;
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["name"], "SIMETICONA 75 MG/ML (EMULSÃO ORAL) C");
        assert_eq!(
            groups[0]["key"],
            "notificado:SIMETICONA 75 MG ML EMULSAO ORAL C|EMULSAO ORAL"
        );
        assert_eq!(groups[0]["id"], "cn-788ba26475e63f4b49ea36daaca50422");
    }

    #[test]
    fn a_process_by_its_trade_name_joins_the_group_of_the_same_text_and_a_formless_one_is_unknown()
    {
        let built = build(
            &projected(&[
                notified("notification:1", "A", Some("FLUORDOPA 18F"), &[]),
                notified("process:2", "Fluordopa (18F)", None, &[]),
                notified("process:3", "Florbetabeno (18F)", None, &[]),
            ]),
            0,
            &[],
            &classifier(),
            &rules(),
        )
        .unwrap();
        assert_eq!(built.by_name, 2);
        let groups = &built.groups;
        assert_eq!(groups.len(), 2);
        let fluordopa = group(groups, "notificado:FLUORDOPA 18F|NAO INFORMADA");
        assert_eq!(fluordopa["brands"].as_array().unwrap().len(), 2);
        let florbetabeno = group(groups, "notificado:FLORBETABENO 18F|NAO INFORMADA");
        assert_eq!(florbetabeno["name"], "Florbetabeno (18F)");
        assert_eq!(florbetabeno["form"], "NAO INFORMADA");
        assert!(florbetabeno["form_label"].is_null());
    }

    #[test]
    fn the_label_of_a_form_is_the_one_of_the_registered_medicines_and_then_the_own() {
        let notified_rows = projected(&[
            notified("notification:1", "A", Some("CINA 1C"), &["GLOBULO"]),
            notified("notification:2", "B", Some("CINA 2C"), &["GLOBULO"]),
            notified("notification:3", "C", Some("OUTRO"), &["PÓ ORAL"]),
        ]);
        // The registered medicines write the form in mixed case, once.
        let registered = [json!({"physical_forms": ["Glóbulo"], "presentations": []})];
        let groups = build(&notified_rows, 0, &registered, &classifier(), &rules())
            .unwrap()
            .groups;
        // The notified texts are more frequent but never change a label that the
        // registered medicines have.
        assert_eq!(group_by_form(&groups, "GLOBULO")["form_label"], "Glóbulo");
        // A form the registered medicines do not have uses the notified text.
        assert_eq!(group_by_form(&groups, "PO ORAL")["form_label"], "PÓ ORAL");
        let alone = build(&notified_rows, 0, &[], &classifier(), &rules())
            .unwrap()
            .groups;
        assert_eq!(group_by_form(&alone, "GLOBULO")["form_label"], "GLOBULO");
    }

    #[test]
    fn a_text_of_the_product_over_two_kib_refuses_the_catalog() {
        let row = |text: String| {
            let mut row = notified("notification:1", "A", None, &["GLOBULO"]);
            row["notified_product"] = text.into();
            row
        };
        // The text that names the group has a cap of its own, twice the one of the
        // brand and the manufacturer.
        assert_eq!(error_of(&[row("V".repeat(2048))]), None);
        let error = error_of(&[row("V".repeat(2049))]).unwrap();
        assert!(
            error.starts_with("Medicamentos notificados recusados: "),
            "{error}"
        );
        assert!(error.contains("campo notified_product"), "{error}");
        assert!(error.contains("notification:1"), "{error}");
        assert!(error.contains("2049 bytes"), "{error}");
        assert!(error.contains("teto de 2048 bytes"), "{error}");
        assert!(error.contains("ADR 0008"), "{error}");
        assert!(!error.contains("VVVV"), "{error}");
        // The brand and the manufacturer keep 1 KiB.
        for field in ["name", "manufacturer"] {
            let mut long = notified("notification:1", "A", Some("X"), &[]);
            long[field] = "N".repeat(1024).into();
            assert_eq!(error_of(&[long.clone()]), None, "{field}");
            long[field] = "N".repeat(1025).into();
            let error = error_of(&[long]).unwrap();
            assert!(error.contains(&format!("campo {field}")), "{error}");
            assert!(error.contains("1025 bytes"), "{error}");
            assert!(error.contains("teto de 1024 bytes"), "{error}");
        }
    }

    #[test]
    fn a_catalog_without_rows_is_an_error_of_its_own() {
        let error = build(&[], 0, &[], &classifier(), &rules())
            .err()
            .unwrap()
            .to_string();
        assert_eq!(error, "Nenhum medicamento notificado ativo para agrupar");
    }

    #[test]
    fn a_registered_row_over_the_caps_does_not_refuse_the_notified_catalog() {
        // The caps run over the rows of each catalog; the registered rows only
        // give the labels of the forms.
        let registered = [json!({
            "source_identifier": "registration:big",
            "name": "N".repeat(1025),
            "manufacturer": "A\u{1}B",
            "physical_forms": ["Glóbulo"],
            "presentations": [],
        })];
        let rows = projected(&[notified(
            "notification:1",
            "A",
            Some("CINA 1C"),
            &["GLOBULO"],
        )]);
        let groups = build(&rows, 0, &registered, &classifier(), &rules())
            .unwrap()
            .groups;
        assert_eq!(groups[0]["form_label"], "Glóbulo");
    }

    #[test]
    fn a_control_character_in_the_text_or_in_a_synonym_refuses_the_catalog() {
        let error = error_of(&[notified("notification:1", "A", Some("A\u{1}B"), &[])]).unwrap();
        assert!(error.contains("caractere de controle"), "{error}");
        assert!(error.contains("campo notified_product"), "{error}");
        assert!(!error.contains('\u{1}'), "{error:?}");
        let mut row = notified("notification:1", "A", Some("X"), &[]);
        row["synonyms"] = json!(["fine", "bad\tone"]);
        let error = error_of(&[row]).unwrap();
        assert!(error.contains("campo synonyms"), "{error}");
        assert!(
            error.starts_with("Medicamentos notificados recusados: "),
            "{error}"
        );
    }

    #[test]
    fn the_reference_category_cnpj_and_identifiers_have_the_caps_of_the_other_catalog() {
        for (field, cap) in crate::clinical::TEXT_FIELD_CAPS {
            let with = |size: usize| {
                let mut row = notified("notification:1", "A", Some("X"), &[]);
                row[field] = "V".repeat(size).into();
                row
            };
            assert_eq!(error_of(&[with(cap)]), None, "{field}");
            let error = error_of(&[with(cap + 1)]).unwrap();
            assert!(
                error.starts_with("Medicamentos notificados recusados: "),
                "{error}"
            );
            assert!(error.contains(&format!("campo {field}")), "{error}");
            assert!(error.contains(&format!("teto de {cap} bytes")), "{error}");
            assert!(error.contains("ADR 0008"), "{error}");
            let mut row = with(1);
            row[field] = "A\u{1}B".into();
            let error = error_of(&[row]).unwrap();
            assert!(error.contains("caractere de controle"), "{error}");
            assert!(error.contains(&format!("campo {field}")), "{error}");
        }
    }

    #[test]
    fn the_values_of_the_multivalued_fields_have_the_caps_of_the_other_catalog() {
        let with = |field: &str, count: usize| {
            let mut row = notified("notification:1", "A", Some("X"), &[]);
            row[field] = (0..count)
                .map(|number| format!("{field}-{number}"))
                .collect::<Vec<_>>()
                .into();
            row
        };
        for (field, cap) in [
            ("physical_forms", 32),
            ("therapeutic_classes", 16),
            ("regulatory_restrictions", 48),
            ("tarja", 16),
            ("synonyms", 32),
        ] {
            assert_eq!(error_of(&[with(field, cap)]), None, "{field}");
            let error = error_of(&[with(field, cap + 1)]).unwrap();
            assert!(error.contains(&format!("campo {field}")), "{error}");
            assert!(error.contains(&format!("teto de {cap}")), "{error}");
            let mut row = with(field, 1);
            row[field][0] = "V".repeat(1025).into();
            let error = error_of(&[row]).unwrap();
            assert!(error.contains(&format!("campo {field}")), "{error}");
            assert!(error.contains("1025 bytes"), "{error}");
        }
    }

    #[test]
    fn an_output_over_the_cap_of_the_catalog_refuses_it_before_any_batch() {
        let rows = projected(&[
            notified("notification:1", "A", Some("ONE"), &[]),
            notified("notification:2", "B", Some("TWO"), &[]),
        ]);
        let run = |cap: usize| {
            build_with_cap(&rows, 0, &[], &classifier(), &rules(), cap)
                .map(|built| built.summary.output_bytes)
                .map_err(|error| error.to_string())
        };
        let size = run(usize::MAX).unwrap();
        assert_eq!(run(size), Ok(size));
        let error = run(size - 1).unwrap_err();
        assert!(
            error.starts_with("Medicamentos notificados recusados: "),
            "{error}"
        );
        assert!(
            error.contains(&format!("teto de {} bytes", size - 1)),
            "{error}"
        );
        assert!(error.contains("ADR 0008"), "{error}");
        assert!(error.contains("nenhum lote foi gravado"), "{error}");
    }

    /// A row with every text of the brand empty: the smallest a member can be.
    fn bare(id: &str) -> Value {
        let mut row = notified(id, "", Some("X"), &[]);
        for field in [
            "regulatory_identifier",
            "manufacturer",
            "manufacturer_cnpj",
            "regulatory_category",
            "reference",
        ] {
            row[field] = "".into();
        }
        row
    }

    #[test]
    fn a_group_and_a_member_never_take_less_than_the_bounds_the_early_refusal_uses() {
        // The refusal before the groups are generated is exact only if no group and
        // no member can be smaller than these bounds (they are measured with every
        // text empty and the shortest form, one character, in the format both
        // catalogs share: a form is written in the group more than once, so a
        // longer one only makes the group bigger).
        let empty_id = || {
            let mut row = bare("notification:1");
            row["source_identifier"] = "".into();
            row["physical_forms"] = json!(["A"]);
            row
        };
        let one = built(&[empty_id()]).summary.output_bytes;
        let two = built(&[empty_id(), empty_id()]).summary.output_bytes;
        assert!(one >= MIN_GROUP_BYTES, "a group takes {one} bytes");
        assert!(
            two - one >= MIN_MEMBER_BYTES,
            "a member takes {} bytes",
            two - one
        );
        // Not by much: the bounds are the measured sizes rounded down.
        assert!(one < MIN_GROUP_BYTES + MIN_GROUP_BYTES / 10, "{one}");
        assert!(
            two - one < MIN_MEMBER_BYTES + MIN_MEMBER_BYTES / 10,
            "{}",
            two - one
        );
    }

    #[test]
    fn more_members_or_groups_than_the_output_can_hold_are_refused_while_grouping() {
        let run = |rows: Vec<Value>, cap: usize| {
            build_with_cap(&projected(&rows), 0, &[], &classifier(), &rules(), cap)
                .err()
                .map(|error| error.to_string())
        };
        // Members: the cap of the output holds `cap / MIN_MEMBER_BYTES` of them in
        // all, whatever their groups. One group of that many passes this refusal.
        let cap = 100 * MIN_MEMBER_BYTES;
        let members = |count: usize| {
            (0..count)
                .map(|number| bare(&format!("notification:{number}")))
                .collect::<Vec<_>>()
        };
        // 101 members of one group: the group takes more than the cap, but the
        // refusal that fires is the early one, at the 101st member.
        let error = run(members(101), cap).unwrap();
        assert!(
            error.starts_with("Medicamentos notificados recusados: "),
            "{error}"
        );
        assert!(error.contains("marcas"), "{error}");
        assert!(error.contains("passaria de 100 marcas"), "{error}");
        assert!(error.contains("chegou a 101"), "{error}");
        assert!(error.contains("ADR 0008"), "{error}");
        assert!(error.contains("nenhum lote foi gravado"), "{error}");
        // It stops at the first member over, however many more there are.
        let error = run(members(1_000), cap).unwrap();
        assert!(error.contains("chegou a 101"), "{error}");
        // Exactly the limit is not refused by it (the output cap may still be).
        let error = run(members(100), cap).unwrap();
        assert!(!error.contains("marcas"), "{error}");

        // Groups: one member each, in as many forms-free groups as texts.
        let cap = 10 * MIN_GROUP_BYTES;
        let groups = |count: usize| {
            (0..count)
                .map(|number| {
                    let mut row = bare(&format!("notification:{number}"));
                    row["notified_product"] = format!("TEXT {number}").into();
                    row
                })
                .collect::<Vec<_>>()
        };
        let error = run(groups(11), cap).unwrap();
        assert!(error.contains("grupos"), "{error}");
        assert!(error.contains("passaria de 10 grupos"), "{error}");
        assert!(error.contains("chegou a 11"), "{error}");
        let error = run(groups(10), cap).unwrap();
        assert!(!error.contains("grupos"), "{error}");
    }

    /// The names of the fields of an object, sorted.
    fn keys(value: &Value) -> Vec<&str> {
        value
            .as_object()
            .unwrap_or_else(|| panic!("not an object: {value}"))
            .keys()
            .map(String::as_str)
            .collect()
    }

    #[test]
    fn both_catalogs_publish_the_same_fields() {
        let rules = rules();
        let registered = json!({
            "source_identifier": "registration:1",
            "regulatory_identifier": "1",
            "name": "AMOX",
            "manufacturer": "LAB",
            "manufacturer_cnpj": "1",
            "regulatory_status": "Ativo",
            "regulatory_category": "Genérico",
            "reference": "",
            "synonyms": [],
            "tarja": [],
            "therapeutic_classes": [],
            "regulatory_restrictions": [],
            "portaria_344_lists": [],
            "sncr_prescription_types": [],
            "physical_forms": ["COMPRIMIDO"],
            "active_ingredients": "amoxicilina",
            "presentations": [],
        });
        let dcb = [
            json!({"dcb_number": "100", "name": "amoxicilina", "cas": "1-1-1",
            "classification": "IFA", "portaria_344_lists": []}),
        ];
        let clinical_rows = [clinical::project(&registered).unwrap()];
        let clinical_group = clinical::build(&clinical_rows, &dcb, &classifier(), &rules)
            .unwrap()
            .groups;
        let notified_group = built(&[notified(
            "notification:1",
            "A",
            Some("CINA 1C"),
            &["COMPRIMIDO"],
        )])
        .groups;
        let (a, b) = (&clinical_group[0], &notified_group[0]);
        assert_eq!(keys(a), keys(b));
        for path in [
            vec!["summary"],
            vec!["summary", "sncr_suggestion"],
            vec!["audit"],
            vec!["audit", "portaria_rule"],
            vec!["audit", "sncr_suggestion"],
            vec!["audit", "divergences"],
            vec!["audit", "divergences", "sncr_types"],
            vec!["audit", "divergences", "portaria_344_lists"],
        ] {
            let at = |group: &Value| path.iter().fold(group.clone(), |v, key| v[*key].clone());
            assert_eq!(keys(&at(a)), keys(&at(b)), "{path:?}");
        }
        for (a, b) in [
            (&a["brands"][0], &b["brands"][0]),
            (
                &a["brands"][0]["sncr_suggestion"],
                &b["brands"][0]["sncr_suggestion"],
            ),
            (&a["audit"]["brands"][0], &b["audit"]["brands"][0]),
        ] {
            assert_eq!(keys(a), keys(b));
        }
        // The ids of the two catalogs never meet.
        assert!(a["id"].as_str().unwrap().starts_with("cm-"));
        assert!(b["id"].as_str().unwrap().starts_with("cn-"));
        // 16 hexadecimals of the hash for the registered catalog, 32 for this one.
        assert_eq!(a["id"].as_str().unwrap().len(), "cm-".len() + 16);
        assert_eq!(b["id"].as_str().unwrap().len(), "cn-".len() + 32);
        assert_eq!(a["catalog"], "clinical_medicines");
        assert_eq!(b["catalog"], "clinical_notified_medicines");
    }

    #[test]
    fn the_counters_of_the_log_read_the_facts() {
        let built = build(
            &projected(&[
                notified("notification:1", "A", Some("CINA 1C"), &["GLOBULO"]),
                notified("notification:2", "B", Some("CINA 1C"), &["GLOBULO"]),
                notified("process:3", "Fluordopa (18F)", None, &[]),
            ]),
            4,
            &[],
            &classifier(),
            &rules(),
        )
        .unwrap();
        assert_eq!(built.summary.registrations, 3);
        assert_eq!(built.summary.groups, 2);
        assert_eq!(built.by_name, 1);
        let line = built.log_line();
        assert!(line.starts_with("Medicamentos notificados: 3 itens em 2 grupos (1 pelo nome do produto); 4 notificações sem texto do produto fora;"), "{line}");
        assert!(line.contains("1 grupos sem form_label"), "{line}");
        assert!(line.contains("(teto de 40000000)"), "{line}");
    }
}
