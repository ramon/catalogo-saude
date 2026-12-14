#[path = "support/minimal_xlsx.rs"]
mod minimal_xlsx;

use minimal_xlsx::{Cell, workbook};
use serde_json::{Value, json};
use sha1::{Digest, Sha1};
use sha2::Sha256;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{SystemTime, UNIX_EPOCH},
};

const DCB_COLLECTION: &str = "https://bibliotecadigital.anvisa.gov.br/jspui/handle/anvisa/11933";

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The header line of each CSV source, as the Anvisa publishes it: the program
/// refuses a header whose SHA-256 is not the one recorded in
/// `src/source_limits.rs`, so the end-to-end fixtures need the real one. Taken
/// from the files of 2026-11-11 (the same in 2026-09-30).
const MEDICINES_CONSULTATION_HEADER: &str =
    include_str!("fixtures/csv_headers/medicines_consultation.txt");
const CANNABIS_HEADER: &str = include_str!("fixtures/csv_headers/cannabis.txt");

/// A CSV source (Windows-1252, like the public ones) with `header` and one
/// record per entry of `rows`, each cell placed by its column name; the columns
/// a row does not name are empty.
fn csv_source(header: &str, rows: &[&[(&str, &str)]]) -> Vec<u8> {
    let columns = header.split(';').collect::<Vec<_>>();
    let mut csv = format!("{header}\n");
    for row in rows {
        let cells = columns
            .iter()
            .map(|column| {
                row.iter()
                    .find(|(name, _)| name == column)
                    .map_or("", |(_, value)| value)
            })
            .collect::<Vec<_>>();
        csv.push_str(&cells.join(";"));
        csv.push('\n');
    }
    encoding_rs::WINDOWS_1252.encode(&csv).0.into_owned()
}

/// The header row of the PMC list of the CMED (tab separated, ending in a
/// no-break space), which the program refuses to read in any other form.
const MEDICINES_PMC_HEADER: &str = include_str!("fixtures/sheet_headers/medicines_pmc.txt");

/// The fewest presentations the program accepts in a PMC list (`CMED_PMC_MIN_ROWS`).
const PMC_MIN_ROWS: usize = 10_000;

/// A PMC list with one presentation of the registration `123456789`, followed by
/// the other presentations that bring it to the floor of the program: each of a
/// registration of its own that no product of the fixtures has.
fn pmc_source() -> Vec<u8> {
    let header: Vec<&str> = MEDICINES_PMC_HEADER
        .trim_end_matches(['\r', '\n'])
        .split('\t')
        .collect();
    let values = [
        ("SUBSTÂNCIA", "morfina"),
        ("CÓDIGO GGREM", "538912020009303"),
        ("REGISTRO", "1234567890001"),
        ("EAN 1", "7891106000956"),
        ("APRESENTAÇÃO", "10 MG COM CT BL X 10"),
        ("PMC 18 %", "12,34"),
        ("RESTRIÇÃO HOSPITALAR", "Não"),
        ("ICMS 0%", "Não"),
    ];
    let head: Vec<Cell> = header.iter().map(|name| Cell::Text(name)).collect();
    let row: Vec<Cell> = header
        .iter()
        .map(|name| {
            values
                .iter()
                .find(|(column, _)| column == name)
                .map_or(Cell::Empty, |(_, value)| Cell::Text(value))
        })
        .collect();
    let registration = header.iter().position(|name| *name == "REGISTRO").unwrap();
    let registrations: Vec<String> = (1..PMC_MIN_ROWS)
        .map(|index| format!("{:09}0001", 500_000_000 + index))
        .collect();
    let filler: Vec<Vec<Cell>> = registrations
        .iter()
        .map(|number| {
            (0..=registration)
                .map(|column| {
                    if column == registration {
                        Cell::Text(number)
                    } else {
                        Cell::Empty
                    }
                })
                .collect()
        })
        .collect();
    let mut rows: Vec<&[Cell]> = vec![&head, &row];
    rows.extend(filler.iter().map(Vec::as_slice));
    workbook(&[
        ("Cabeçalho", &[&[Cell::Text("Secretaria Executiva - CMED")]]),
        ("Lista PMC", &rows),
    ])
}

/// Builds the offline sources. `corrupt` names the source whose SHA-1 in
/// `download-control.json` is invalid, which makes `--reuse-sources` fail it.
fn fixture(corrupt: Option<&str>) -> Fixture {
    let root = std::env::temp_dir().join(format!(
        "catalogo-isolation-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(root.join("sources")).unwrap();
    // The text inputs use Windows-1252, like the public ANVISA CSV sources.
    let text = |contents: &str| encoding_rs::WINDOWS_1252.encode(contents).0.into_owned();
    let header = [
        Cell::Text("Nº DCB "),
        Cell::Text("DENOMINAÇÃO COMUM BRASILEIRA"),
        Cell::Text("Nº CAS"),
        Cell::Text("CLASSIFICAÇÃO"),
        Cell::Text("HISTÓRICO"),
    ];
    let dcb = workbook(&[
        (
            "Planilha1",
            &[
                &[Cell::Text("LISTA DCB - CONSOLIDADA")],
                &header,
                &[
                    Cell::Number(1.0),
                    Cell::Text("morfina"),
                    Cell::Text("57-27-2"),
                    Cell::Text("IFA"),
                    Cell::Text("Consolidada pela IN 342"),
                ],
                &[
                    Cell::Number(2.0),
                    Cell::Text("óxido nítrico"),
                    Cell::Text("10102-43-9"),
                    Cell::Text("Outro"),
                    Cell::Empty,
                ],
            ],
        ),
        ("Planilha2", &[]),
    ]);
    let sources: Vec<(&str, Vec<u8>)> = vec![
        (
            "medicines_consultation",
            csv_source(
                MEDICINES_CONSULTATION_HEADER,
                &[
                    &[
                        ("NU_PROCESSO", "1"),
                        ("NU_REGISTRO_PRODUTO", "123456789"),
                        ("TIPO_AUTORIZACAO", "REGISTRADO"),
                        ("NO_PRODUTO", "Example"),
                        ("VALIDADE_SITUACAO", "Ativo"),
                        ("SUBSTANCIAS_MEDICAMENTOS", "morfina"),
                    ],
                    // A notified product: no ingredient, the text of the product and synonyms.
                    &[
                        ("NU_PROCESSO", "4"),
                        ("TIPO_AUTORIZACAO", "NOTIFICADO"),
                        ("CO_SEQ_NOTIFICACAO", "55"),
                        ("NO_PRODUTO", "N?O DECLARADO"),
                        ("DS_PRODUTO_NOTIFICADO", "CINA 1C"),
                        ("SINONIMOS", "Cina, China"),
                        ("VALIDADE_SITUACAO", "Ativo"),
                    ],
                    &[
                        ("NU_PROCESSO", "3"),
                        ("NU_REGISTRO_PRODUTO", "987654321"),
                        ("TIPO_AUTORIZACAO", "REGISTRADO"),
                        ("NO_PRODUTO", "Cancelled"),
                        ("VALIDADE_SITUACAO", "Inativo"),
                    ],
                ],
            ),
        ),
        ("medicines_pmc", pmc_source()),
        ("cosmetics", text("INVALID_HEADER\nfixture\n")),
        (
            "cannabis",
            csv_source(
                CANNABIS_HEADER,
                &[&[
                    ("NU_PROCESSO", "2"),
                    ("NO_PRODUTO", "Example cannabis"),
                    ("NU_REGISTRO_PRODUTO", "123"),
                    ("SITUACAO_VALIDADE", "Válido"),
                ]],
            ),
        ),
        (
            "portaria_344",
            text(
                "<p>LISTA - A1</p><p>LISTA DAS SUBSTANCIAS ENTORPECENTES</p><p>(Sujeitas a Notificacao de Receita A)</p><p>1. Morfina</p>",
            ),
        ),
        ("sigtap", text("INVALID ZIP")),
        ("ans_tuss_sigtap", text("INVALID ZIP")),
        // The CID-10 sources are preserved and invalid, so the stage fails
        // without the network (its pins refuse any real source anyway).
        // The TUSS 22 table is preserved too, and is not a JSON document.
        ("ans_tuss22", text("INVALID JSON")),
        ("cid10_sim", text("INVALID ZIP")),
        ("cid10_datasus_2008", text("INVALID ZIP")),
        ("dcb", dcb),
    ];
    let mut files = Vec::new();
    for (name, bytes) in sources {
        let filename = format!("sources/{name}.raw");
        fs::write(root.join(&filename), &bytes).unwrap();
        let hash = if corrupt == Some(name) {
            "invalid".into()
        } else {
            Sha1::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        files.push(json!({"name":name,"filename":filename,"downloaded_at":"2026-10-02T00:00:00Z","sha1":hash}));
    }
    fs::write(
        root.join("download-control.json"),
        serde_json::to_vec(&json!({"schema_version":1,"files":files})).unwrap(),
    )
    .unwrap();
    Fixture(root)
}

fn run(fixture: &Fixture, extra_args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_catalogo-saude"))
        .arg("--output")
        .arg(&fixture.0)
        .arg("--reuse-sources")
        .args(extra_args)
        .output()
        .unwrap()
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn manifest_of(fixture: &Fixture, logs: &str) -> Value {
    let path = fixture.0.join("manifest.json");
    assert!(
        path.exists(),
        "A failed catalog must not abort the run before the manifest: {logs}"
    );
    read_json(&path)
}

/// The names of the fields of an object.
fn object_keys(value: &Value) -> Vec<&str> {
    value
        .as_object()
        .unwrap_or_else(|| panic!("not an object: {value}"))
        .keys()
        .map(String::as_str)
        .collect()
}

fn position(logs: &str, text: &str) -> usize {
    logs.find(text)
        .unwrap_or_else(|| panic!("`{text}` not logged: {logs}"))
}

/// The name of the MAPA source in the control, the manifest and `sources/`.
const MAPA_SOURCE: &str = "mapa_veterinary_pharmaceutical_products";

/// How many exports of the MAPA the run saved in `sources/`.
fn mapa_exports(fixture: &Fixture) -> usize {
    fs::read_dir(fixture.0.join("sources"))
        .unwrap()
        .filter(|entry| {
            entry
                .as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(&format!("{MAPA_SOURCE}-"))
        })
        .count()
}

/// How many lines the MAPA collection logged.
fn mapa_log_lines(logs: &str) -> usize {
    logs.lines()
        .filter(|line| line.starts_with("MAPA:"))
        .count()
}

/// The MAPA is the one source these tests cannot serve offline, so nothing here
/// depends on it answering: each case checks both branches. The success path of
/// the veterinary stage is also tested without the network, and always, by the
/// unit tests of `run_clinical_veterinary_stage` in `src/main.rs`. At most one
/// export is made, whoever asks for it.
fn assert_one_mapa_export(fixture: &Fixture, logs: &str) {
    assert!(mapa_log_lines(logs) <= 1, "{logs}");
    assert!(mapa_exports(fixture) <= 1, "{logs}");
    let control = read_json(&fixture.0.join("download-control.json"));
    let entries = control["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["name"] == MAPA_SOURCE)
        .count();
    assert!(entries <= 1, "{logs}");
}

/// The veterinary catalog after a full collection: one export of the MAPA feeds
/// both catalogs, and a failed MAPA fails the new stage without a new attempt.
fn assert_veterinary_of_a_full_run(fixture: &Fixture, manifest: &Value, logs: &str) {
    assert_one_mapa_export(fixture, logs);
    let new_catalog = fixture.0.join("clinical-veterinary-medicines");
    if manifest["catalog_errors"].get("mapa_veterinary").is_some() {
        let error = manifest["catalog_errors"]["clinical_veterinary_medicines"]
            .as_str()
            .unwrap_or_default();
        assert!(
            error.contains("etapa mapa_veterinary falhou"),
            "{error} {logs}"
        );
        assert!(
            manifest["counts"]
                .get("clinical_veterinary_medicines")
                .is_none()
        );
        assert!(!new_catalog.exists());
        assert!(
            !fixture
                .0
                .join("clinical-veterinary-medicines-report.json")
                .exists()
        );
        assert!(!fixture.0.join("mapa-veterinary").exists());
    } else {
        assert!(
            manifest["counts"]["mapa_veterinary_products"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert!(
            fixture
                .0
                .join("mapa-veterinary/products/batch-000001.json")
                .is_file()
        );
        assert!(
            manifest["catalog_errors"]
                .get("clinical_veterinary_medicines")
                .is_none(),
            "{logs}"
        );
        assert!(
            manifest["counts"]["clinical_veterinary_medicines"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert!(new_catalog.join("batch-000001.json").is_file());
        let report = read_json(&fixture.0.join("clinical-veterinary-medicines-report.json"));
        assert_eq!(report["catalog"], "clinical_veterinary_medicines");
        assert_eq!(
            logs.lines()
                .filter(|line| line.starts_with("MAPA:"))
                .count(),
            1
        );
        assert_eq!(mapa_exports(fixture), 1);
    }
}

fn assert_isolation(corrupt: Option<&str>) {
    let fixture = fixture(corrupt);
    let output = run(&fixture, &[]);
    assert!(!output.status.success());
    let logs = String::from_utf8_lossy(&output.stderr);
    let manifest = manifest_of(&fixture, &logs);
    assert!(manifest["catalog_errors"]["cosmetics"].is_string());
    assert!(manifest["catalog_errors"]["sigtap"].is_string());
    assert!(manifest["catalog_errors"]["cid10"].is_string(), "{logs}");
    assert!(manifest["counts"].get("cid10").is_none());
    assert!(!fixture.0.join("cid10").exists());
    // The SIGTAP failed, so the TUSS 22 stage fails without a new attempt and
    // before it reads its own source.
    let error = manifest["catalog_errors"]["tuss"]
        .as_str()
        .unwrap_or_default();
    assert!(error.contains("etapa sigtap falhou"), "{error} {logs}");
    assert!(manifest["counts"].get("tuss_procedures").is_none());
    assert!(!fixture.0.join("tuss").exists());
    assert!(!logs.contains("Reutilizando ans_tuss22"), "{logs}");
    assert_eq!(manifest["counts"]["cannabis"], 1, "{logs}");
    assert_eq!(manifest["counts"]["portaria_344_lists"], 1);
    assert!(manifest["counts"].get("cosmetics").is_none());
    if corrupt == Some("medicines_pmc") {
        assert!(manifest["catalog_errors"]["medicines"].is_string());
        assert!(manifest["counts"].get("medicines").is_none());
        // The clinical medicines see the failed stage; the DCB does not depend on it.
        let error = manifest["catalog_errors"]["clinical_medicines"]
            .as_str()
            .unwrap_or_default();
        assert!(error.contains("etapa medicines falhou"), "{error}");
        assert!(manifest["counts"].get("clinical_medicines").is_none());
        assert!(!fixture.0.join("clinical-medicines").exists());
        let error = manifest["catalog_errors"]["clinical_notified_medicines"]
            .as_str()
            .unwrap_or_default();
        assert!(error.contains("etapa medicines falhou"), "{error}");
        assert!(
            manifest["counts"]
                .get("clinical_notified_medicines")
                .is_none()
        );
        assert!(!fixture.0.join("clinical-notified-medicines").exists());
    } else {
        assert_eq!(manifest["counts"]["medicines"], 2);
        assert_eq!(manifest["counts"]["medicines_inactive"], 1);
        // The medicines read the consultation and the PMC list, and nothing else.
        for source in manifest["sources"].as_object().unwrap().keys() {
            if source.starts_with("medicines_") {
                assert!(
                    ["medicines_consultation", "medicines_pmc"].contains(&source.as_str()),
                    "{source}"
                );
            }
        }
        let medicines = read_json(&fixture.0.join("medicines/ativo/batch-000001.json"));
        let item_of = |id: &str| {
            medicines
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["source_identifier"] == id)
                .unwrap_or_else(|| panic!("{id} not in {medicines}"))
        };
        let registered = item_of("registration:123456789");
        assert_eq!(registered["presentations"][0]["pmc"]["icms_18"], 1234);
        assert!(registered["notified_product"].is_null());
        assert_eq!(item_of("notification:55")["notified_product"], "CINA 1C");
        // The inactive product is only an index entry.
        assert_eq!(
            read_json(&fixture.0.join("medicines/inactive.json")),
            json!(["registration:987654321"])
        );
        assert!(!fixture.0.join("medicines/inativos").exists());
        assert!(
            manifest["catalog_errors"]
                .get("clinical_medicines")
                .is_none(),
            "{logs}"
        );
        assert_eq!(manifest["counts"]["clinical_medicines"], 1);
        let groups = read_json(&fixture.0.join("clinical-medicines/batch-000001.json"));
        let group = &groups[0];
        assert_eq!(groups.as_array().unwrap().len(), 1);
        // The group says which catalog it comes from, and has an offer to pick from.
        assert_eq!(group["catalog"], "clinical_medicines");
        assert!(group["id"].as_str().unwrap().starts_with("cm-"));
        assert_eq!(group["free_entry"], false);
        assert_eq!(group["brands"][0]["free_entry"], false);
        assert_eq!(group["brands"][0]["synonyms"], json!([]));
        // The presentation of the PMC list reaches the clinical group with its prices.
        let item = &group["doses"][0]["packages"][0]["offers"][0];
        assert_eq!(item["registration"], "registration:123456789");
        assert_eq!(item["pmc"]["icms_18"], 1234);
        assert_eq!(item["hospital_restricted"], false);
        // The medicine of the fixture names morfina, which the fixture DCB lists.
        assert_eq!(group["substances"][0]["dcb_number"], "1");
        assert_eq!(group["substances"][0]["match"], "exact");
        assert_eq!(group["portaria_344_lists"], json!(["A1"]));
        let suggestion = &group["summary"]["sncr_suggestion"];
        assert_eq!(suggestion["status"], "resolved");
        assert_eq!(suggestion["types"], json!(["NRA"]));
        assert_eq!(suggestion["basis"], "portaria_344_list");
        // No restriction: the registration declares no type and only votes the reserve;
        // the counts are the evidence, and the audit keeps them.
        let evidence = &group["audit"]["sncr_suggestion"];
        assert_eq!(evidence["counts"]["without_type"], 1);
        assert_eq!(evidence["counts"]["portaria_fallback"], 1);
        // The notified catalog has the notified product, by its text, as a free entry.
        assert!(
            manifest["catalog_errors"]
                .get("clinical_notified_medicines")
                .is_none(),
            "{logs}"
        );
        assert_eq!(manifest["counts"]["clinical_notified_medicines"], 1);
        let notified = read_json(
            &fixture
                .0
                .join("clinical-notified-medicines/batch-000001.json"),
        );
        assert_eq!(notified.as_array().unwrap().len(), 1);
        let group = &notified[0];
        assert_eq!(group["catalog"], "clinical_notified_medicines");
        assert!(group["id"].as_str().unwrap().starts_with("cn-"));
        assert_eq!(group["key"], "notificado:CINA 1C|NAO INFORMADA");
        assert_eq!(group["name"], "CINA 1C");
        assert_eq!(group["free_entry"], true);
        assert_eq!(group["doses"], json!([]));
        assert_eq!(group["substances"], json!([]));
        assert_eq!(group["dcb_complete"], false);
        assert_eq!(group["summary"]["sncr_suggestion"]["basis"], "no_substance");
        assert_eq!(group["brands"][0]["source_identifier"], "notification:55");
        // The source writes `N?O DECLARADO`; `medicines` repairs the accent.
        assert_eq!(group["brands"][0]["name"], "NÃO DECLARADO");
        assert_eq!(group["brands"][0]["synonyms"], json!(["China", "Cina"]));
        assert_eq!(group["brands"][0]["free_entry"], true);
        // Both catalogs publish the same fields (one table in the application).
        let clinical = &groups[0];
        assert_eq!(object_keys(clinical), object_keys(group));
        assert_eq!(
            object_keys(&clinical["brands"][0]),
            object_keys(&group["brands"][0])
        );
        assert_eq!(
            object_keys(&clinical["summary"]),
            object_keys(&group["summary"])
        );
        assert_eq!(
            object_keys(&clinical["audit"]),
            object_keys(&group["audit"])
        );
    }
    assert!(manifest["catalog_errors"].get("dcb").is_none(), "{logs}");
    assert_eq!(manifest["counts"]["dcb"], 2);
    // The legend codes (7) plus the unknown `Outro`.
    assert_eq!(manifest["counts"]["dcb_classifications"], 8);
    // Offline reuse: the manifest records the collection, not a file URL.
    assert_eq!(manifest["sources"]["dcb"]["url"], DCB_COLLECTION);
    let dcb = read_json(&fixture.0.join("dcb/batch-000001.json"));
    assert_eq!(dcb[0]["name"], "morfina");
    assert_eq!(dcb[0]["dcb_number"], "1");
    assert_eq!(dcb[0]["history"], "Consolidada pela IN 342");
    assert_eq!(dcb[0]["portaria_344_lists"], json!(["A1"]));
    assert_eq!(
        dcb[0]["classification_description"],
        "insumos farmacêuticos ativos"
    );
    assert_eq!(dcb[1]["classification"], "Outro");
    assert_eq!(dcb[1]["classification_description"], Value::Null);
    assert_eq!(dcb[1]["classification_source"], Value::Null);
    assert_eq!(dcb[1]["portaria_344_lists"], json!([]));
    let classifications = read_json(&fixture.0.join("dcb/classifications/batch-000001.json"));
    assert_eq!(classifications.as_array().unwrap().len(), 8);
    assert!(fixture.0.join("cannabis/ativo/batch-000001.json").is_file());
    assert!(
        fixture
            .0
            .join("portaria-344/lists/batch-000001.json")
            .is_file()
    );
    // The failures above must not stop the run: the last stage header ("[n/n]")
    // has to be reached, whatever the number of catalogs is.
    let stages: Vec<(u32, u32)> = logs
        .lines()
        .filter_map(|line| {
            let (current, total) = line.strip_prefix('[')?.split_once(']')?.0.split_once('/')?;
            Some((current.parse().ok()?, total.parse().ok()?))
        })
        .collect();
    assert_eq!(
        stages,
        (1..=13).map(|stage| (stage, 13)).collect::<Vec<_>>(),
        "Stages must run in order of their dependencies"
    );
    assert!(
        position(&logs, "[1/13] Portaria 344") < position(&logs, "[2/13] Medicamentos")
            && position(&logs, "[2/13] Medicamentos") < position(&logs, "[3/13] Denominações")
            && position(&logs, "[3/13] Denominações")
                < position(&logs, "[4/13] Medicamentos clínicos")
            && position(&logs, "[4/13] Medicamentos clínicos")
                < position(&logs, "[5/13] Medicamentos notificados")
            && position(&logs, "[5/13] Medicamentos notificados")
                < position(&logs, "[6/13] Cosméticos")
    );
    let cosmetics_stage = position(&logs, "Cosméticos");
    let sigtap_stage = position(&logs, "SIGTAP, TUSS e CID-10");
    assert!(
        cosmetics_stage < sigtap_stage,
        "Later stages must run after the cosmetics failure"
    );
    // The veterinary medicines follow the MAPA stage they are grouped from.
    assert!(
        position(&logs, "[9/13] Produtos farmacêuticos veterinários") > sigtap_stage
            && position(&logs, "[10/13] Medicamentos veterinários")
                > position(&logs, "[9/13] Produtos farmacêuticos veterinários")
    );
    assert!(
        position(&logs, "[11/13] Biomarcadores") > sigtap_stage,
        "The last stages must run after the failed ones"
    );
    assert!(
        position(&logs, "[11/13] Biomarcadores")
            > position(&logs, "[10/13] Medicamentos veterinários")
    );
    assert!(position(&logs, "[12/13] CID-10") > position(&logs, "[11/13] Biomarcadores"));
    assert!(position(&logs, "[13/13] TUSS 22") > position(&logs, "[12/13] CID-10"));
    assert_veterinary_of_a_full_run(&fixture, &manifest, &logs);
    // Each source is obtained once and shared in memory by its consumers.
    let mut shared = vec!["portaria_344", "dcb"];
    if corrupt != Some("medicines_pmc") {
        shared.push("medicines_pmc");
    }
    for source in shared {
        assert_eq!(
            logs.lines()
                .filter(|line| line.starts_with(&format!("Reutilizando {source}")))
                .count(),
            1,
            "{source}: {logs}"
        );
    }
    assert!(!logs.contains("Portaria 344: obtenção das listas para"));
    assert!(logs.contains("Coleta concluída com falhas"));
    assert_eq!(
        fs::read_dir(fixture.0.join("sources"))
            .unwrap()
            .filter(|entry| entry
                .as_ref()
                .unwrap()
                .path()
                .extension()
                .is_some_and(|extension| extension == "raw"))
            .count(),
        11
    );
}

#[test]
fn failed_cosmetics_does_not_stop_later_catalogs() {
    assert_isolation(None);
}

#[test]
fn medicine_source_failure_does_not_prevent_independent_portaria_processing() {
    assert_isolation(Some("medicines_pmc"));
}

#[test]
fn portaria_failure_fails_dependents_without_retry() {
    let fixture = fixture(Some("portaria_344"));
    let output = run(&fixture, &[]);
    assert!(!output.status.success());
    let logs = String::from_utf8_lossy(&output.stderr);
    let manifest = manifest_of(&fixture, &logs);
    let errors = &manifest["catalog_errors"];
    assert!(errors["portaria_344"].is_string(), "{logs}");
    for dependent in [
        "medicines",
        "dcb",
        "clinical_medicines",
        "clinical_notified_medicines",
    ] {
        let error = errors[dependent].as_str().unwrap_or_default();
        assert!(error.contains("Portaria 344"), "{dependent}: {error}");
        // Proves the dependents saw the failed stage instead of loading again.
        assert!(
            error.contains("etapa portaria_344 falhou"),
            "{dependent}: {error}"
        );
        assert!(manifest["counts"].get(dependent).is_none());
    }
    assert!(manifest["counts"].get("portaria_344_lists").is_none());
    assert!(!fixture.0.join("dcb/batch-000001.json").exists());
    assert!(!fixture.0.join("clinical-medicines").exists());
    assert!(!fixture.0.join("clinical-notified-medicines").exists());
    assert!(
        !fixture
            .0
            .join("portaria-344/lists/batch-000001.json")
            .exists()
    );
    // Medicines checks the dependency before downloading its own sources.
    assert!(manifest["sources"].get("medicines_pmc").is_none());
    assert_eq!(manifest["counts"]["cannabis"], 1);
}

/// Rewrites the entry of `name` in `download-control.json`.
fn edit_control_entry(fixture: &Fixture, name: &str, edit: impl FnOnce(&mut Value)) {
    let path = fixture.0.join("download-control.json");
    let mut control = read_json(&path);
    let entry = control["files"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|entry| entry["name"] == name)
        .unwrap();
    edit(entry);
    fs::write(path, serde_json::to_vec(&control).unwrap()).unwrap();
}

#[test]
fn reuse_records_the_origin_saved_in_the_control_and_validates_sha256() {
    let fixture = fixture(None);
    let bitstream =
        "https://bibliotecadigital.anvisa.gov.br/jspui/bitstream/anvisa/22551/1/dcb.xlsx";
    let bytes = fs::read(fixture.0.join("sources/dcb.raw")).unwrap();
    let sha256 = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    edit_control_entry(&fixture, "dcb", |entry| {
        entry["sha256"] = json!(sha256);
        entry["url"] = json!(bitstream);
        // The legacy hash is not consulted when the SHA-256 is recorded.
        entry["sha1"] = json!("ignored");
    });
    let entries_before = read_json(&fixture.0.join("download-control.json"))["files"]
        .as_array()
        .unwrap()
        .len();
    let output = run(&fixture, &["--catalog", "dcb"]);
    let logs = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{logs}");
    assert!(logs.contains("SHA-256 validado"), "{logs}");
    let manifest = manifest_of(&fixture, &logs);
    assert_eq!(manifest["sources"]["dcb"]["url"], bitstream);
    assert_eq!(manifest["sources"]["dcb"]["sha256"], sha256);
    // The control is not rewritten by a reuse.
    let control = read_json(&fixture.0.join("download-control.json"));
    assert_eq!(control["files"].as_array().unwrap().len(), entries_before);
}

#[test]
fn control_filename_outside_sources_fails_only_that_catalog() {
    for filename in ["/etc/passwd", "../outside.raw", "sources/../outside.raw"] {
        let fixture = fixture(None);
        fs::write(fixture.0.join("outside.raw"), b"x").unwrap();
        edit_control_entry(&fixture, "dcb", |entry| entry["filename"] = json!(filename));
        let output = run(&fixture, &["--catalog", "dcb"]);
        let logs = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{filename}: {logs}");
        let manifest = manifest_of(&fixture, &logs);
        let error = manifest["catalog_errors"]["dcb"].as_str().unwrap();
        assert!(error.contains("caminho inválido"), "{filename}: {error}");
        assert!(manifest["sources"].get("dcb").is_none());
    }
}

#[test]
fn isolated_consumers_load_portaria_without_writing_lists() {
    for (catalog, counted) in [
        ("medicines", &["medicines", "medicines_inactive"][..]),
        ("dcb", &["dcb", "dcb_classifications"][..]),
        ("clinical_medicines", &["clinical_medicines"][..]),
        (
            "clinical_notified_medicines",
            &["clinical_notified_medicines"][..],
        ),
    ] {
        let fixture = fixture(None);
        let output = run(&fixture, &["--catalog", catalog]);
        let logs = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{catalog}: {logs}");
        let manifest = manifest_of(&fixture, &logs);
        let mut keys = manifest["counts"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        keys.sort_unstable();
        assert_eq!(keys, counted, "{catalog}");
        assert!(manifest["sources"].get("portaria_344").is_some());
        assert!(
            manifest["timings_ms"]
                .get("normalize.portaria_344")
                .is_some()
        );
        assert!(!fixture.0.join("portaria-344").exists(), "{catalog}");
        assert!(logs.contains("Portaria 344: obtenção das listas para"));
        if catalog == "clinical_medicines" {
            // Its producers load their sources once, without writing their batches.
            for source in ["medicines_pmc", "medicines_consultation", "dcb"] {
                assert!(manifest["sources"].get(source).is_some(), "{source}");
            }
            assert!(
                manifest["timings_ms"]
                    .get("load.clinical_medicines_inputs")
                    .is_some()
            );
            assert!(!fixture.0.join("medicines").exists());
            assert!(!fixture.0.join("dcb").exists());
            for source in ["portaria_344", "dcb", "medicines_pmc"] {
                assert_eq!(
                    logs.lines()
                        .filter(|line| line.starts_with(&format!("Reutilizando {source}")))
                        .count(),
                    1,
                    "{source}: {logs}"
                );
            }
            assert_eq!(
                read_json(&fixture.0.join("clinical-medicines/batch-000001.json"))
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
        } else if catalog == "clinical_notified_medicines" {
            // The medicines are loaded once and the DCB, which it does not use, never.
            for source in ["medicines_pmc", "medicines_consultation"] {
                assert!(manifest["sources"].get(source).is_some(), "{source}");
            }
            assert!(manifest["sources"].get("dcb").is_none());
            assert!(
                manifest["timings_ms"]
                    .get("load.clinical_notified_medicines_inputs")
                    .is_some()
            );
            assert!(!fixture.0.join("medicines").exists());
            assert!(!fixture.0.join("dcb").exists());
            assert!(!fixture.0.join("clinical-medicines").exists());
            for source in ["portaria_344", "medicines_pmc"] {
                assert_eq!(
                    logs.lines()
                        .filter(|line| line.starts_with(&format!("Reutilizando {source}")))
                        .count(),
                    1,
                    "{source}: {logs}"
                );
            }
            assert_eq!(
                read_json(
                    &fixture
                        .0
                        .join("clinical-notified-medicines/batch-000001.json")
                )
                .as_array()
                .unwrap()
                .len(),
                1
            );
        }
    }
    // Without the Portaria 344 source, the isolated consumer fails as a whole.
    for (catalog, directory, own_sources, message) in [
        (
            "medicines",
            "medicines",
            &["medicines_consultation", "medicines_pmc"][..],
            "Listas da Portaria 344 indisponíveis para os medicamentos",
        ),
        (
            "dcb",
            "dcb",
            &["dcb"][..],
            "Listas da Portaria 344 indisponíveis para o DCB",
        ),
        (
            "clinical_medicines",
            "clinical-medicines",
            &["medicines_consultation", "medicines_pmc", "dcb"][..],
            "Listas da Portaria 344 indisponíveis para os medicamentos clínicos",
        ),
        (
            "clinical_notified_medicines",
            "clinical-notified-medicines",
            &["medicines_consultation", "medicines_pmc"][..],
            "Listas da Portaria 344 indisponíveis para os medicamentos notificados",
        ),
    ] {
        let fixture = fixture(Some("portaria_344"));
        let output = run(&fixture, &["--catalog", catalog]);
        assert!(!output.status.success(), "{catalog}");
        let logs = String::from_utf8_lossy(&output.stderr);
        let manifest = manifest_of(&fixture, &logs);
        let errors = manifest["catalog_errors"].as_object().unwrap();
        assert_eq!(errors.keys().collect::<Vec<_>>(), [catalog], "{logs}");
        assert!(errors[catalog].as_str().unwrap().contains(message));
        // The dependency is checked before the consumer's own download.
        for source in own_sources {
            assert!(manifest["sources"].get(source).is_none(), "{source}");
        }
        assert!(manifest["counts"].get(catalog).is_none(), "{catalog}");
        assert!(!fixture.0.join(directory).exists(), "{catalog}");
        assert!(!fixture.0.join("portaria-344").exists(), "{catalog}");
    }
}

#[test]
fn clinical_medicines_of_a_full_run_equal_the_isolated_run() {
    let full = fixture(None);
    run(&full, &[]);
    let isolated = fixture(None);
    let output = run(&isolated, &["--catalog", "clinical_medicines"]);
    assert!(output.status.success());
    let path = "clinical-medicines/batch-000001.json";
    assert_eq!(
        fs::read(full.0.join(path)).unwrap(),
        fs::read(isolated.0.join(path)).unwrap()
    );
}

#[test]
fn clinical_notified_medicines_of_a_full_run_equal_the_isolated_run() {
    let full = fixture(None);
    run(&full, &[]);
    let isolated = fixture(None);
    let output = run(&isolated, &["--catalog", "clinical_notified_medicines"]);
    assert!(output.status.success());
    let path = "clinical-notified-medicines/batch-000001.json";
    assert_eq!(
        fs::read(full.0.join(path)).unwrap(),
        fs::read(isolated.0.join(path)).unwrap()
    );
}

#[test]
fn a_failed_dcb_stops_the_clinical_medicines_and_not_the_notified_ones() {
    let fixture = fixture(Some("dcb"));
    let output = run(&fixture, &[]);
    assert!(!output.status.success());
    let logs = String::from_utf8_lossy(&output.stderr);
    let manifest = manifest_of(&fixture, &logs);
    let errors = &manifest["catalog_errors"];
    assert!(errors["dcb"].is_string(), "{logs}");
    let error = errors["clinical_medicines"].as_str().unwrap_or_default();
    assert!(error.contains("etapa dcb falhou"), "{error}");
    assert!(!fixture.0.join("clinical-medicines").exists());
    assert!(
        errors.get("clinical_notified_medicines").is_none(),
        "{logs}"
    );
    assert_eq!(manifest["counts"]["clinical_notified_medicines"], 1);
    assert!(
        fixture
            .0
            .join("clinical-notified-medicines/batch-000001.json")
            .is_file()
    );
}

/// Copies the repository `references/` without the clinical rules next to a copy
/// of the executable, which is the first place the program looks for them.
struct PackageWithoutClinicalRules(PathBuf);
impl Drop for PackageWithoutClinicalRules {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy_references(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_references(&entry.path(), &target);
        } else if entry.file_name() != "clinical_medicines.json" {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

#[test]
fn a_missing_clinical_rules_file_fails_only_the_clinical_medicines() {
    let package = PackageWithoutClinicalRules(std::env::temp_dir().join(format!(
        "catalogo-package-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    )));
    copy_references(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("references"),
        &package.0.join("references"),
    );
    let executable = package.0.join("catalogo-saude");
    fs::copy(env!("CARGO_BIN_EXE_catalogo-saude"), &executable).unwrap();

    let fixture = fixture(None);
    let output = Command::new(&executable)
        .arg("--output")
        .arg(&fixture.0)
        .arg("--reuse-sources")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let logs = String::from_utf8_lossy(&output.stderr);
    let manifest = manifest_of(&fixture, &logs);
    let error = manifest["catalog_errors"]["clinical_medicines"]
        .as_str()
        .unwrap_or_default();
    assert!(
        error.contains("references/clinical_medicines.json"),
        "{error}"
    );
    // The catalogs the clinical medicines depend on are not affected.
    for catalog in ["medicines", "dcb", "portaria_344"] {
        assert!(
            manifest["catalog_errors"].get(catalog).is_none(),
            "{catalog}: {logs}"
        );
    }
    // The rules are shared: the notified catalog fails with the same file.
    let error = manifest["catalog_errors"]["clinical_notified_medicines"]
        .as_str()
        .unwrap_or_default();
    assert!(
        error.contains("references/clinical_medicines.json"),
        "{error}"
    );
    assert_eq!(manifest["counts"]["medicines"], 2);
    assert_eq!(manifest["counts"]["dcb"], 2);
    assert_eq!(manifest["counts"]["portaria_344_lists"], 1);
    assert!(manifest["counts"].get("clinical_medicines").is_none());
    assert!(
        manifest["counts"]
            .get("clinical_notified_medicines")
            .is_none()
    );
    assert!(!fixture.0.join("clinical-medicines").exists());
    assert!(!fixture.0.join("clinical-notified-medicines").exists());
    assert!(fixture.0.join("dcb/batch-000001.json").exists());
}

#[test]
fn old_inactive_batches_are_removed_and_the_index_replaces_them() {
    let fixture = fixture(None);
    let old = fixture.0.join("medicines/inativos");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("batch-000001.json"), b"[]").unwrap();
    // And the batches of the layout before `ativo/` and `inativos/`.
    fs::write(fixture.0.join("medicines/batch-000009.json"), b"[]").unwrap();
    let output = run(&fixture, &["--catalog", "medicines"]);
    let logs = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{logs}");
    assert!(!old.exists(), "{logs}");
    assert!(!fixture.0.join("medicines/batch-000009.json").exists());
    assert!(fixture.0.join("medicines/inactive.json").is_file());
    // The isolated clinical medicines do not write the index.
    let isolated = self::fixture(None);
    let output = run(&isolated, &["--catalog", "clinical_medicines"]);
    assert!(output.status.success());
    assert!(!isolated.0.join("medicines").exists());
}

/// A ZIP with the entries given.
fn zip_of(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    use std::io::Write;
    let mut archive = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, contents) in entries {
        archive
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(contents).unwrap();
    }
    archive.finish().unwrap().into_inner()
}

/// A SIGTAP package that has two procedures (one of the group 02, one of the
/// group 03) and the hierarchy tables that name them.
fn sigtap_package() -> Vec<u8> {
    let header = "Coluna,Tamanho,Inicio,Fim,Tipo\n";
    let tables: [(&str, &str, &str); 4] = [
        (
            "tb_grupo",
            "CO_GRUPO,2,1,2,CHAR\nNO_GRUPO,58,3,60,CHAR\n",
            "02Procedimentos com finalidade diagnostica\n03Procedimentos clinicos\n",
        ),
        (
            "tb_sub_grupo",
            "CO_GRUPO,2,1,2,CHAR\nCO_SUB_GRUPO,2,3,4,CHAR\nNO_SUB_GRUPO,36,5,40,CHAR\n",
            "0202Diagnostico em laboratorio clinico\n0301Consultas\n",
        ),
        (
            "tb_forma_organizacao",
            "CO_GRUPO,2,1,2,CHAR\nCO_SUB_GRUPO,2,3,4,CHAR\nCO_FORMA_ORGANIZACAO,2,5,6,CHAR\nNO_FORMA_ORGANIZACAO,34,7,40,CHAR\n",
            "020206Hormonios\n030101Consulta medica\n",
        ),
        (
            "tb_procedimento",
            "CO_PROCEDIMENTO,10,1,10,CHAR\nNO_PROCEDIMENTO,30,11,40,CHAR\n",
            "0202060217Dosagem de paratormonio\n0301010072Consulta medica\n",
        ),
    ];
    let mut entries = vec![
        ("versao", b"x".to_vec()),
        ("config.inf", b"x".to_vec()),
        ("tb_cid_layout.txt", header.as_bytes().to_vec()),
        ("tb_cid.txt", Vec::new()),
        ("rl_procedimento_cid_layout.txt", header.as_bytes().to_vec()),
        ("rl_procedimento_cid.txt", Vec::new()),
    ];
    let layouts: Vec<(String, Vec<u8>)> = tables
        .iter()
        .flat_map(|(table, columns, data)| {
            [
                (
                    format!("{table}_layout.txt"),
                    format!("{header}{columns}").into_bytes(),
                ),
                (format!("{table}.txt"), data.as_bytes().to_vec()),
            ]
        })
        .collect();
    for (name, contents) in &layouts {
        entries.push((name.as_str(), contents.clone()));
    }
    zip_of(&entries)
}

/// The ANS spreadsheet: a validated mapping, a doubtful one, a pair that
/// repeats, a SIGTAP code the package does not have and a row that is not mapped.
fn ans_package() -> Vec<u8> {
    let head = [
        Cell::Text("Código TUSS"),
        Cell::Text("Termo TUSS"),
        Cell::Text("Código Sigtap Final"),
        Cell::Text("Procedimento Sigtap Final"),
        Cell::Text("Status Final"),
        Cell::Text("Grau de equivalencia "),
        Cell::Text("Situação do Mapeamento"),
    ];
    let row = |tuss: f64,
               sigtap: f64,
               status: &'static str,
               grade: Cell<'static>,
               situation: Cell<'static>| {
        [
            Cell::Number(tuss),
            Cell::Text("Termo"),
            Cell::Number(sigtap),
            Cell::Text("Procedimento"),
            Cell::Text(status),
            grade,
            situation,
        ]
    };
    let rows = [
        row(
            40316424.0,
            202060217.0,
            "Mapeado",
            Cell::Text("dúvida"),
            Cell::Text("Validado pelo MS"),
        ),
        row(
            40316424.0,
            202060217.0,
            "Mapeado",
            Cell::Number(1.0),
            Cell::Empty,
        ),
        row(
            10101012.0,
            301010072.0,
            "Mapeado",
            Cell::Number(1.0),
            Cell::Empty,
        ),
        row(
            30205034.0,
            999999999.0,
            "Mapeado",
            Cell::Number(2.0),
            Cell::Empty,
        ),
        row(
            20102038.0,
            202060217.0,
            "Não existe na Sigtap",
            Cell::Number(5.0),
            Cell::Empty,
        ),
    ];
    let mut all: Vec<&[Cell]> = vec![&head];
    all.extend(rows.iter().map(|row| row.as_slice()));
    zip_of(&[("mapeamento.xlsx", workbook(&[("Mapeamento ativos", &all)]))])
}

/// The TUSS 22 table as the program preserves it: 6.000 concepts of the
/// subgroups 4.03.01 to 4.03.06 (the fewest it accepts is 5.500) and the cases.
fn ocl_document() -> Vec<u8> {
    let concept = |id: &str, name: &str| {
        json!({
            "id": id,
            "source": "tuss-22",
            "display_name": name,
            "extras": {
                "inicio_vigencia": "2009-02-13",
                "fim_vigencia": "-",
                "fim_implantacao": "2010-10-15"
            }
        })
    };
    let mut concepts: Vec<Value> = (1..=6)
        .flat_map(|subgroup| (0..1000).map(move |n| format!("4030{subgroup}{n:03}")))
        .map(|id| concept(&id, &format!("Exame {id} ")))
        .collect();
    for (id, name) in [
        ("10101012", "Consulta em consultório"),
        (
            "20102038",
            "Monitorização ambulatorial da pressão arterial - MAPA (24 horas)",
        ),
        ("30205034", "Adeno-amigdalectomia"),
        ("40316424", "PTH - pesquisa e/ou dosagem"),
        ("81000421", "Radiografia periapical "),
    ] {
        concepts.push(concept(id, name));
    }
    serde_json::to_vec(&json!({"total_sources": concepts.len(), "concepts": concepts})).unwrap()
}

/// A fixture with only the three sources of the TUSS 22 catalog, preserved.
fn tuss_fixture() -> Fixture {
    let root = std::env::temp_dir().join(format!(
        "catalogo-tuss-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(root.join("sources")).unwrap();
    let mut files = Vec::new();
    for (name, bytes) in [
        ("sigtap", sigtap_package()),
        ("ans_tuss_sigtap", ans_package()),
        ("ans_tuss22", ocl_document()),
    ] {
        let filename = format!("sources/{name}.raw");
        fs::write(root.join(&filename), &bytes).unwrap();
        let sha1 = Sha1::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        files.push(json!({"name":name,"filename":filename,"downloaded_at":"2026-12-08T00:00:00Z","sha1":sha1}));
    }
    fs::write(
        root.join("download-control.json"),
        serde_json::to_vec(&json!({"schema_version":1,"files":files})).unwrap(),
    )
    .unwrap();
    Fixture(root)
}

fn tuss_documents(fixture: &Fixture) -> Vec<Value> {
    let mut documents = Vec::new();
    let mut batches: Vec<PathBuf> = fs::read_dir(fixture.0.join("tuss/procedures"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    batches.sort();
    for batch in batches {
        documents.extend(read_json(&batch).as_array().unwrap().iter().cloned());
    }
    documents
}

#[test]
fn the_tuss_catalog_crosses_the_preserved_table_with_the_sigtap_without_the_network() {
    let fixture = tuss_fixture();
    let output = run(&fixture, &["--catalog", "tuss"]);
    let logs = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{logs}");
    // Nothing was requested: every source was read from the control.
    assert!(!logs.contains("Baixando"), "{logs}");
    assert!(logs.contains("Reutilizando ans_tuss22"), "{logs}");
    let manifest = manifest_of(&fixture, &logs);
    assert_eq!(manifest["counts"]["tuss_procedures"], 6005);
    assert_eq!(manifest["counts"].as_object().unwrap().len(), 1);
    assert_eq!(manifest["sources"]["ans_tuss22"]["reused_from_disk"], true);
    assert_eq!(
        manifest["sources"]["ans_tuss22"]["url"],
        "https://consulta-ocl.apps.sa-1a.mendixcloud.com/rest/oclservice/ANS/concepts/tuss-22"
    );
    // Only the catalog that was asked for is written.
    assert!(!fixture.0.join("sigtap").exists());
    let documents = tuss_documents(&fixture);
    assert_eq!(documents.len(), 6005);
    let item = |code: &str| {
        documents
            .iter()
            .find(|document| document["code"] == code)
            .unwrap_or_else(|| panic!("{code}"))
    };
    let pth = item("40316424");
    assert_eq!(pth["exam"], true);
    assert_eq!(pth["category"]["display"], "Medicina laboratorial");
    // The pair that repeats keeps the first row: a doubt, validated by the Ministry.
    assert_eq!(
        pth["sigtap"],
        json!([{
            "code": "0202060217",
            "display": "Dosagem de paratormonio",
            "group": {"code": "02", "display": "Procedimentos com finalidade diagnostica"},
            "subgroup": {"code": "0202", "display": "Diagnostico em laboratorio clinico"},
            "form": {"code": "020206", "display": "Hormonios"},
            "equivalence_grade": "dúvida",
            "ms_validated": true
        }])
    );
    // A group the `sigtap` catalog never linked.
    assert_eq!(item("10101012")["sigtap"][0]["group"]["code"], "03");
    assert_eq!(item("10101012")["exam"], false);
    assert_eq!(item("30205034")["sigtap"], json!([]));
    assert_eq!(item("30205034")["exam"], false);
    assert_eq!(item("20102038")["exam"], true);
    assert_eq!(item("20102038")["sigtap"], json!([]));
    assert_eq!(item("81000421")["area"]["code"], "dental");
    assert_eq!(item("81000421")["exam"], true);
    assert_eq!(item("40301000")["display"], "Exame 40301000");
    let report = read_json(&fixture.0.join("tuss-report.json"));
    assert_eq!(report["counts"]["procedures"], 6005);
    assert_eq!(report["counts"]["exam"], 6003);
    assert_eq!(report["counts"]["with_sigtap"], 2);
    assert_eq!(
        report["mapping"]["repeated_pairs"],
        json!([{"tuss": "40316424", "sigtap": "0202060217", "rows_left_out": 1, "differs": true}])
    );
    assert_eq!(
        report["mapping"]["sigtap_outside_package"],
        json!(["0999999999"])
    );
}

#[test]
fn a_failed_tuss_stage_leaves_the_other_catalogs_alone() {
    let fixture = tuss_fixture();
    // The table preserved is not the one the control hashes.
    fs::write(fixture.0.join("sources/ans_tuss22.raw"), b"{}").unwrap();
    let output = run(&fixture, &["--catalog", "tuss"]);
    let logs = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{logs}");
    let manifest = manifest_of(&fixture, &logs);
    let error = manifest["catalog_errors"]["tuss"].as_str().unwrap();
    assert!(error.contains("SHA-1 diverge"), "{error}");
    assert!(manifest["counts"].get("tuss_procedures").is_none());
    assert!(!fixture.0.join("tuss").exists());
}

#[test]
fn a_missing_categories_file_fails_only_the_tuss_catalog() {
    let fixture = tuss_fixture();
    let package = PackageWithoutClinicalRules(
        std::env::temp_dir().join(format!("catalogo-tuss-package-{}", std::process::id())),
    );
    copy_references(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("references"),
        &package.0.join("references"),
    );
    fs::remove_file(package.0.join("references/tuss_categories.json")).unwrap();
    // The program looks for `references/` in the folder it runs in, after the
    // folder of the executable (which has none).
    let output = Command::new(env!("CARGO_BIN_EXE_catalogo-saude"))
        .current_dir(&package.0)
        .arg("--output")
        .arg(&fixture.0)
        .arg("--reuse-sources")
        .args(["--catalog", "tuss"])
        .output()
        .unwrap();
    let logs = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{logs}");
    let manifest = manifest_of(&fixture, &logs);
    let error = manifest["catalog_errors"]["tuss"].as_str().unwrap();
    assert!(error.contains("Categorias da TUSS 22"), "{error}");
    assert!(!fixture.0.join("tuss").exists());
}

#[test]
fn the_isolated_veterinary_catalog_loads_the_mapa_once_without_writing_the_old_one() {
    let fixture = fixture(None);
    let output = run(&fixture, &["--catalog", "clinical_veterinary_medicines"]);
    let logs = String::from_utf8_lossy(&output.stderr);
    let manifest = manifest_of(&fixture, &logs);
    assert_one_mapa_export(&fixture, &logs);
    // The old catalog is not written, and no other catalog is touched.
    assert!(!fixture.0.join("mapa-veterinary").exists(), "{logs}");
    assert!(!fixture.0.join("medicines").exists());
    assert!(logs.contains("[10/13] Medicamentos veterinários"), "{logs}");
    if output.status.success() {
        assert!(
            manifest["counts"]["clinical_veterinary_medicines"]
                .as_u64()
                .unwrap()
                > 0
        );
        assert!(
            fixture
                .0
                .join("clinical-veterinary-medicines/batch-000001.json")
                .is_file()
        );
        assert!(
            fixture
                .0
                .join("clinical-veterinary-medicines-report.json")
                .is_file()
        );
        assert!(manifest["counts"].get("mapa_veterinary_products").is_none());
        assert_eq!(mapa_exports(&fixture), 1);
        assert_eq!(mapa_log_lines(&logs), 1);
    } else {
        // The MAPA did not answer: the error is its own, and nothing was written.
        let error = manifest["catalog_errors"]["clinical_veterinary_medicines"]
            .as_str()
            .unwrap_or_default();
        assert!(!error.is_empty(), "{logs}");
        assert!(!fixture.0.join("clinical-veterinary-medicines").exists());
        assert!(
            !fixture
                .0
                .join("clinical-veterinary-medicines-report.json")
                .exists()
        );
        assert!(
            manifest["counts"]
                .get("clinical_veterinary_medicines")
                .is_none()
        );
    }
}

#[test]
fn the_isolated_old_mapa_catalog_does_not_write_the_veterinary_one() {
    let fixture = fixture(None);
    let output = run(&fixture, &["--catalog", "mapa_veterinary"]);
    let logs = String::from_utf8_lossy(&output.stderr);
    let manifest = manifest_of(&fixture, &logs);
    assert_one_mapa_export(&fixture, &logs);
    assert!(
        !fixture.0.join("clinical-veterinary-medicines").exists(),
        "{logs}"
    );
    assert!(
        !fixture
            .0
            .join("clinical-veterinary-medicines-report.json")
            .exists()
    );
    assert!(
        manifest["counts"]
            .get("clinical_veterinary_medicines")
            .is_none()
    );
    if output.status.success() {
        assert!(
            fixture
                .0
                .join("mapa-veterinary/products/batch-000001.json")
                .is_file()
        );
    } else {
        assert!(manifest["catalog_errors"]["mapa_veterinary"].is_string());
    }
}
