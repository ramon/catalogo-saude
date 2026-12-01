//! Clinical medicines: groups of registrations by DCB substance and dosage form.

use crate::{portaria::normalize_text, substance_match::MatchRules};
use serde_json::Value;
use std::{collections::BTreeMap, error::Error, fs, path::Path};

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
}

impl ClinicalRules {
    pub(crate) fn forms(&self) -> &FormRules {
        &self.forms
    }

    pub(crate) fn matching(&self) -> &MatchRules {
        &self.matching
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
    if json["schema_version"] != 1 {
        return Err(format!(
            "{}: schema_version {} não suportado (esperado 1)",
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
    Ok(ClinicalRules { forms, matching })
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
        fs::write(&file, r#"{"schema_version": 2}"#).unwrap();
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
}
