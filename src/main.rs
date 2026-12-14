mod anvisa;
mod biomarkers;
mod cid10;
mod clinical;
mod clinical_notified;
mod clinical_veterinary;
mod cmed;
mod cosmetics;
mod dcb;
mod downloads;
mod ftp;
mod log_text;
mod mapa;
mod output;
mod package;
mod portaria;
mod prescription;
mod reference;
mod retention;
mod sigtap;
mod source_limits;
mod substance_match;
mod tuss;

/// XLSX fixtures shared by the unit tests of the readers.
#[cfg(test)]
#[path = "../tests/support/minimal_xlsx.rs"]
mod minimal_xlsx;

use anvisa::{normalize_cannabis, normalize_medicines, normalize_portaria};
use chrono::Utc;
use clap::{Parser, ValueEnum};
use cmed::PmcList;
use cosmetics::normalize_cosmetics;
use downloads::{
    ANS, CANNABIS, CID10_DATASUS_2008, CID10_SIM, CMED_PRICE_LISTS_PAGE, COSMETICS,
    DownloadControl, MED_CONSULT, Manifest, PORTARIA, SIGTAP, fetch, fetch_file,
    has_preserved_source, latest_cmed_pmc_url, latest_sigtap_url, record_phase,
};
use log_text::log_escape;
use output::{remove_stale_batches, write_atomic, write_batches, write_batches_by_status};
use portaria::PortariaClassifier;
use serde_json::Value;
use sigtap::{TussInputs, normalize_sigtap_and_inputs};
use std::{
    collections::BTreeMap,
    error::Error,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Parser)]
#[command(about = "Baixa fontes de catálogos e grava lotes JSON normalizados")]
struct Args {
    #[arg(long, default_value = "./runs/current")]
    output: PathBuf,
    #[arg(long, default_value_t = 1000)]
    batch_size: usize,
    #[arg(
        long,
        help = "Reutiliza fontes brutas listadas em download-control.json quando disponíveis"
    )]
    reuse_sources: bool,
    #[arg(
        long,
        value_enum,
        help = "Gera somente os arquivos do catálogo selecionado"
    )]
    catalog: Option<Catalog>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Catalog {
    Medicines,
    Cosmetics,
    Cannabis,
    #[value(name = "portaria_344")]
    Portaria344,
    Sigtap,
    #[value(name = "mapa_veterinary")]
    MapaVeterinary,
    Biomarkers,
    Dcb,
    #[value(name = "clinical_medicines")]
    ClinicalMedicines,
    #[value(name = "clinical_notified_medicines")]
    ClinicalNotifiedMedicines,
    #[value(name = "cid10")]
    Cid10,
    #[value(name = "tuss")]
    Tuss,
    #[value(name = "clinical_veterinary_medicines")]
    ClinicalVeterinaryMedicines,
}

impl Catalog {
    fn name(self) -> &'static str {
        match self {
            Self::Medicines => "medicines",
            Self::Cosmetics => "cosmetics",
            Self::Cannabis => "cannabis",
            Self::Portaria344 => "portaria_344",
            Self::Sigtap => "sigtap",
            Self::MapaVeterinary => "mapa_veterinary",
            Self::Biomarkers => "biomarkers",
            Self::Dcb => "dcb",
            Self::ClinicalMedicines => "clinical_medicines",
            Self::ClinicalNotifiedMedicines => "clinical_notified_medicines",
            Self::Cid10 => "cid10",
            Self::Tuss => "tuss",
            Self::ClinicalVeterinaryMedicines => "clinical_veterinary_medicines",
        }
    }
}

fn reference_root() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let executable = std::env::current_exe()?;
    let candidates = [
        executable.parent().map(PathBuf::from),
        Some(std::env::current_dir()?),
        Some(PathBuf::from(env!("CARGO_MANIFEST_DIR"))),
    ];
    for root in candidates.into_iter().flatten() {
        if [
            "references/presentation_abbreviations.json",
            "references/anvisa/formas_fisicas.json",
            "references/anvisa/restricao.json",
            "references/anvisa/tarja.json",
            "references/anvisa/classe_terapeutica.json",
            "references/biomarkers.json",
        ]
        .iter()
        .all(|file| root.join(file).is_file())
        {
            return Ok(root);
        }
    }
    Err("Referências não encontradas: mantenha references/ junto ao executável ou execute na pasta do projeto".into())
}

fn run_catalog(
    catalog: Catalog,
    selected_catalog: Option<Catalog>,
    manifest: &mut Manifest,
    job: impl FnOnce(&mut Manifest) -> Result<(), Box<dyn std::error::Error>>,
) {
    if selected_catalog.is_some_and(|selected| selected != catalog) {
        return;
    }
    let name = catalog.name();
    let previous_counts = manifest.counts.clone();
    let started = Instant::now();
    if let Err(error) = job(manifest) {
        manifest.counts = previous_counts;
        // Library errors may quote text of a source (an XML name, a CSV field).
        let message = log_escape(&error.to_string());
        eprintln!("Falha no catálogo {name}: {message}. Continuando com os demais catálogos");
        manifest.catalog_errors.insert(name.into(), message);
        record_phase(manifest, &format!("failed.{name}"), started);
    }
}

/// State of the data a producer stage shares with later stages (ADR 0001).
enum StageData<T> {
    /// The producer did not run: an isolated `--catalog` execution.
    NotRun,
    /// The producer finished successfully and published its data.
    Ready(T),
    /// The producer failed; consumers fail too and never retry.
    Failed(String),
}

/// Gives a consumer stage the data of `producer`.
///
/// `Ready` data is reused without loading. A failed producer makes the consumer
/// fail without a new attempt. When the producer did not run, `load` runs once
/// and its result is kept for the next consumer.
fn require_or_load<T>(
    state: &mut StageData<T>,
    producer: Catalog,
    load: impl FnOnce() -> Result<T, Box<dyn Error>>,
) -> Result<&T, Box<dyn Error>> {
    if matches!(state, StageData::NotRun) {
        match load() {
            Ok(data) => *state = StageData::Ready(data),
            Err(error) => {
                *state = StageData::Failed(error.to_string());
                return Err(error);
            }
        }
    }
    match state {
        StageData::Ready(data) => Ok(data),
        StageData::Failed(message) => {
            Err(format!("etapa {} falhou: {message}", producer.name()).into())
        }
        StageData::NotRun => unreachable!("loaded above"),
    }
}

/// Body of the `[10/13]` stage: the MAPA rows (from the `[9/13]` stage, or loaded
/// once by `load` when it did not run), the groups, the batches and the report.
/// `load` and `build` are parameters so that the tests drive the whole stage
/// without the network and with a small export.
fn run_clinical_veterinary_stage(
    inputs: &mut StageData<clinical_veterinary::Projection>,
    load: impl FnOnce(&mut Manifest) -> Result<Vec<Value>, Box<dyn Error>>,
    build: impl FnOnce(
        &clinical_veterinary::Projection,
    ) -> Result<clinical_veterinary::Built, Box<dyn Error>>,
    output: &Path,
    batch_size: usize,
    manifest: &mut Manifest,
) -> Result<(), Box<dyn Error>> {
    eprintln!("[10/13] Medicamentos veterinários: agrupamento por princípio ativo e forma");
    let projection = require_or_load(inputs, Catalog::MapaVeterinary, || {
        load(manifest).map(|rows| clinical_veterinary::project(&rows))
    })
    .map_err(|error| {
        format!("Produtos do MAPA indisponíveis para os medicamentos veterinários: {error}")
    })?;
    let phase_started = Instant::now();
    let built = build(projection)?;
    eprintln!("{}", built.log_line());
    manifest.counts.insert(
        "clinical_veterinary_medicines".into(),
        write_batches(
            output,
            "clinical-veterinary-medicines",
            built.groups,
            batch_size,
        )?,
    );
    // Written only when the catalog was built, so a refusal leaves no report.
    write_atomic(
        &output.join(clinical_veterinary::REPORT_FILE),
        &serde_json::to_vec_pretty(&built.report)?,
    )?;
    record_phase(
        manifest,
        "normalize_and_write.clinical_veterinary_medicines",
        phase_started,
    );
    Ok(())
}

/// The only place that obtains and normalizes the Portaria 344 source.
fn load_portaria_rows(
    client: &reqwest::blocking::Client,
    reuse_sources: bool,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
) -> Result<Vec<Value>, Box<dyn Error>> {
    let portaria = fetch(
        client,
        "portaria_344",
        PORTARIA,
        reuse_sources,
        output,
        manifest,
        download_control,
    )?;
    let phase_started = Instant::now();
    let rows = normalize_portaria(&portaria)?;
    record_phase(manifest, "normalize.portaria_344", phase_started);
    Ok(rows)
}

/// The consultation (raw bytes) and the PMC list (read) of the medicines.
type MedicineSources = (Vec<u8>, PmcList);

/// The only place that obtains the two sources of the medicines: the
/// consultation of the Anvisa and the PMC list of the CMED (ADR 0006).
fn fetch_medicine_sources(
    client: &reqwest::blocking::Client,
    reuse_sources: bool,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
) -> Result<MedicineSources, Box<dyn Error>> {
    let consult = fetch(
        client,
        "medicines_consultation",
        MED_CONSULT,
        reuse_sources,
        output,
        manifest,
        download_control,
    )?;
    // A preserved list needs no network: the page of the CMED is only read to
    // find the newest list, and the manifest then records the page URL.
    let url = if reuse_sources && has_preserved_source(download_control, output, "medicines_pmc")? {
        CMED_PRICE_LISTS_PAGE.to_string()
    } else {
        latest_cmed_pmc_url(client)?
    };
    let kept = download_control.files.len();
    let pmc = fetch(
        client,
        "medicines_pmc",
        &url,
        reuse_sources,
        output,
        manifest,
        download_control,
    )?;
    let pmc = read_pmc_or_forget(&pmc, kept, output, manifest, download_control)?;
    Ok((consult, pmc))
}

/// Reads the PMC list. A list that was downloaded in this run (the control has
/// more than the `kept` entries it had before) and is refused is taken out of
/// the control and of the manifest: otherwise `--reuse-sources` would find it
/// first, as the newest, in every later run and would hide an older list that
/// was accepted. The file stays in `sources/` for the operator to inspect, but
/// outside the control. A list that was reused keeps its entry: it is what the
/// operator preserved.
fn read_pmc_or_forget(
    bytes: &[u8],
    kept: usize,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
) -> Result<PmcList, Box<dyn Error>> {
    match cmed::read_pmc(bytes) {
        Ok(list) => Ok(list),
        Err(error) if download_control.files.len() > kept => {
            let refused = download_control.files.split_off(kept);
            manifest.sources.remove("medicines_pmc");
            write_atomic(
                &output.join("download-control.json"),
                &serde_json::to_vec_pretty(download_control)?,
            )?;
            let names = refused
                .iter()
                .map(|file| log_escape(&file.filename))
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!(
                "{error}; a lista baixada ({names}) ficou em sources/, fora do download-control.json, e não será reutilizada por --reuse-sources"
            )
            .into())
        }
        Err(error) => Err(error),
    }
}

/// What the medicines stage keeps for the two clinical stages (ADR 0001, 0008):
/// the rows of the registered medicines with an ingredient (`clinical_medicines`)
/// and those of the notified ones without it (`clinical_notified_medicines`).
struct ClinicalInputs {
    registered: Vec<Value>,
    notified: clinical_notified::Projection,
}

/// The projection of the active items of `medicines` for the clinical stages.
fn project_clinical_inputs(items: &[Value]) -> ClinicalInputs {
    ClinicalInputs {
        registered: items.iter().filter_map(clinical::project).collect(),
        notified: clinical_notified::project_all(items),
    }
}

/// Where a clinical stage gets the medicines when the medicines stage did not
/// run (an isolated execution): the two sources and their normalization, kept
/// for the other clinical consumer. `purpose` says what it is for in the log and
/// `phase` names the timing; the data is the same for both consumers.
#[allow(clippy::too_many_arguments)]
fn load_clinical_inputs(
    client: &reqwest::blocking::Client,
    reuse_sources: bool,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
    project_root: &Path,
    lists: &[Value],
    purpose: &str,
    phase: &str,
) -> Result<ClinicalInputs, Box<dyn Error>> {
    eprintln!("Medicamentos: obtenção para agrupamento dos {purpose}");
    let phase_started = Instant::now();
    let (consult, pmc) =
        fetch_medicine_sources(client, reuse_sources, output, manifest, download_control)?;
    let medicines = normalize_medicines(&consult, &pmc, project_root, lists)?;
    drop((consult, pmc));
    let inputs = project_clinical_inputs(&medicines.items);
    record_phase(manifest, phase, phase_started);
    Ok(inputs)
}

/// The only place that obtains the two sources of the SIGTAP: the package of
/// the SIGTAP and the ANS spreadsheet that maps it to the TUSS.
///
/// The package is looked up in the listing of GitHub, which needs the network.
/// `offline_when_preserved` skips that lookup when `--reuse-sources` finds a
/// preserved package, as the DCB and the PMC list do: the manifest then records
/// the listing URL.
fn fetch_sigtap_sources(
    client: &reqwest::blocking::Client,
    reuse_sources: bool,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
    offline_when_preserved: bool,
) -> Result<(Vec<u8>, Vec<u8>), Box<dyn Error>> {
    let url = if offline_when_preserved
        && reuse_sources
        && has_preserved_source(download_control, output, "sigtap")?
    {
        SIGTAP.to_string()
    } else {
        latest_sigtap_url(client)?
    };
    let sigtap = fetch(
        client,
        "sigtap",
        &url,
        reuse_sources,
        output,
        manifest,
        download_control,
    )?;
    let ans = fetch(
        client,
        "ans_tuss_sigtap",
        ANS,
        reuse_sources,
        output,
        manifest,
        download_control,
    )?;
    Ok((sigtap, ans))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let run_started = Instant::now();
    let args = Args::parse();
    if args.batch_size == 0 {
        return Err("--batch-size deve ser maior que zero".into());
    }
    eprintln!(
        "Iniciando coleta: saída={}, tamanho dos lotes={}",
        args.output.display(),
        args.batch_size
    );
    fs::create_dir_all(&args.output)?;
    fs::create_dir_all(args.output.join("sources"))?;
    let manifest_path = args.output.join("manifest.json");
    if manifest_path.exists() {
        fs::remove_file(&manifest_path)?;
    }
    let control_path = args.output.join("download-control.json");
    let mut download_control = if control_path.exists() {
        serde_json::from_slice(&fs::read(&control_path)?)?
    } else {
        DownloadControl {
            schema_version: 1,
            files: Vec::new(),
        }
    };
    let cookie_jar = std::sync::Arc::new(reqwest::cookie::Jar::default());
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(180))
        .connect_timeout(Duration::from_secs(30))
        .redirect(downloads::redirect_policy())
        .cookie_provider(cookie_jar.clone())
        .user_agent(concat!("catalogo-saude/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let mut manifest = Manifest {
        schema_version: 1,
        generated_at: Utc::now().to_rfc3339(),
        sources: BTreeMap::new(),
        counts: BTreeMap::new(),
        timings_ms: BTreeMap::new(),
        total_elapsed_ms: 0,
        catalog_errors: BTreeMap::new(),
    };
    let mut portaria: StageData<Vec<Value>> = StageData::NotRun;
    // Kept only by a full collection, until the last clinical stage (ADR 0001, 0008).
    let mut clinical_inputs: StageData<ClinicalInputs> = StageData::NotRun;
    let mut dcb_rows: StageData<Vec<Value>> = StageData::NotRun;
    // Kept only by a full collection, for the TUSS 22 stage (ADR 0001, 0011).
    let mut sigtap_inputs: StageData<TussInputs> = StageData::NotRun;
    // Kept only by a full collection, for the veterinary medicines stage (ADR 0001, 0012).
    let mut veterinary_inputs: StageData<clinical_veterinary::Projection> = StageData::NotRun;
    run_catalog(
        Catalog::Portaria344,
        args.catalog,
        &mut manifest,
        |manifest| {
            eprintln!("[1/13] Portaria 344: obtenção e gravação das listas");
            let rows = load_portaria_rows(
                &client,
                args.reuse_sources,
                &args.output,
                manifest,
                &mut download_control,
            )?;
            let phase_started = Instant::now();
            manifest.counts.insert(
                "portaria_344_lists".into(),
                write_batches(
                    &args.output,
                    "portaria-344/lists",
                    rows.clone(),
                    args.batch_size,
                )?,
            );
            record_phase(manifest, "normalize_and_write.portaria_344", phase_started);
            // Published last: the data is available only if the stage succeeded.
            portaria = StageData::Ready(rows);
            Ok(())
        },
    );
    if let Some(error) = manifest.catalog_errors.get(Catalog::Portaria344.name()) {
        portaria = StageData::Failed(error.clone());
    }
    run_catalog(
        Catalog::Medicines,
        args.catalog,
        &mut manifest,
        |manifest| {
            let project_root = reference_root()?;
            eprintln!(
                "Referências locais: {}",
                project_root.join("references").display()
            );
            eprintln!("[2/13] Medicamentos: obtenção e cruzamento da consulta e da lista PMC");
            // The dependency is checked before any download of its own.
            let lists = require_or_load(&mut portaria, Catalog::Portaria344, || {
                eprintln!("Portaria 344: obtenção das listas para classificação dos medicamentos");
                load_portaria_rows(
                    &client,
                    args.reuse_sources,
                    &args.output,
                    manifest,
                    &mut download_control,
                )
            })
            .map_err(|error| {
                format!("Listas da Portaria 344 indisponíveis para os medicamentos: {error}")
            })?;
            let (med_consult, med_pmc) = fetch_medicine_sources(
                &client,
                args.reuse_sources,
                &args.output,
                manifest,
                &mut download_control,
            )?;
            let phase_started = Instant::now();
            let medicines = normalize_medicines(&med_consult, &med_pmc, &project_root, lists)?;
            drop((med_consult, med_pmc));
            // Only a full collection feeds the clinical medicines stage.
            let retain = args.catalog.is_none();
            let projected = retain.then(|| project_clinical_inputs(&medicines.items));
            manifest.counts.insert(
                "medicines".into(),
                write_batches(
                    &args.output,
                    "medicines/ativo",
                    medicines.items,
                    args.batch_size,
                )?,
            );
            // The index of the inactive products replaces their old batches.
            write_atomic(
                &args.output.join("medicines/inactive.json"),
                &serde_json::to_vec_pretty(&medicines.inactive)?,
            )?;
            manifest
                .counts
                .insert("medicines_inactive".into(), medicines.inactive.len());
            remove_stale_batches(&args.output.join("medicines/inativos"))?;
            // The layout before `ativo/` and `inativos/` had the batches here.
            remove_stale_batches(&args.output.join("medicines"))?;
            record_phase(manifest, "normalize_and_write.medicines", phase_started);
            // Published last: the data is available only if the stage succeeded.
            if let Some(projected) = projected {
                clinical_inputs = StageData::Ready(projected);
            }
            Ok(())
        },
    );
    if let Some(error) = manifest.catalog_errors.get(Catalog::Medicines.name()) {
        clinical_inputs = StageData::Failed(error.clone());
    }
    run_catalog(Catalog::Dcb, args.catalog, &mut manifest, |manifest| {
        eprintln!("[3/13] Denominações Comuns Brasileiras da Farmacopeia");
        let project_root = reference_root()?;
        let legend = dcb::load_classification_legend(&project_root)?;
        let lists = require_or_load(&mut portaria, Catalog::Portaria344, || {
            eprintln!("Portaria 344: obtenção das listas para classificação das denominações DCB");
            load_portaria_rows(
                &client,
                args.reuse_sources,
                &args.output,
                manifest,
                &mut download_control,
            )
        })
        .map_err(|error| format!("Listas da Portaria 344 indisponíveis para o DCB: {error}"))?;
        let classifier = PortariaClassifier::new(lists);
        let phase_started = Instant::now();
        let (rows, classifications) = dcb::collect(
            &client,
            args.reuse_sources,
            &args.output,
            manifest,
            &mut download_control,
            &legend,
            &classifier,
        )?;
        // A full collection keeps the rows for the clinical medicines stage.
        let retained = args.catalog.is_none().then(|| rows.clone());
        manifest.counts.insert(
            "dcb".into(),
            write_batches(&args.output, "dcb", rows, args.batch_size)?,
        );
        manifest.counts.insert(
            "dcb_classifications".into(),
            write_batches(
                &args.output,
                "dcb/classifications",
                classifications,
                args.batch_size,
            )?,
        );
        record_phase(manifest, "normalize_and_write.dcb", phase_started);
        // Published last: the data is available only if the stage succeeded.
        if let Some(rows) = retained {
            dcb_rows = StageData::Ready(rows);
        }
        Ok(())
    });
    if let Some(error) = manifest.catalog_errors.get(Catalog::Dcb.name()) {
        dcb_rows = StageData::Failed(error.clone());
    }
    run_catalog(
        Catalog::ClinicalMedicines,
        args.catalog,
        &mut manifest,
        |manifest| {
            eprintln!("[4/13] Medicamentos clínicos: agrupamento por substância DCB e forma");
            let project_root = reference_root()?;
            // Local rules first: nothing is downloaded when they are unusable.
            let rules = clinical::load_rules(&project_root).map_err(|error| {
                format!("Regras dos medicamentos clínicos indisponíveis: {error}")
            })?;
            let lists = require_or_load(&mut portaria, Catalog::Portaria344, || {
                eprintln!(
                    "Portaria 344: obtenção das listas para agrupamento dos medicamentos clínicos"
                );
                load_portaria_rows(
                    &client,
                    args.reuse_sources,
                    &args.output,
                    manifest,
                    &mut download_control,
                )
            })
            .map_err(|error| {
                format!(
                    "Listas da Portaria 344 indisponíveis para os medicamentos clínicos: {error}"
                )
            })?;
            let inputs = require_or_load(&mut clinical_inputs, Catalog::Medicines, || {
                load_clinical_inputs(
                    &client,
                    args.reuse_sources,
                    &args.output,
                    manifest,
                    &mut download_control,
                    &project_root,
                    lists,
                    "medicamentos clínicos",
                    "load.clinical_medicines_inputs",
                )
            })
            .map_err(|error| {
                format!("Medicamentos indisponíveis para os medicamentos clínicos: {error}")
            })?;
            if inputs.registered.is_empty() {
                return Err("Nenhum medicamento ativo com princípio ativo para agrupar".into());
            }
            let classifier = PortariaClassifier::new(lists);
            let dcb = require_or_load(&mut dcb_rows, Catalog::Dcb, || {
                eprintln!("DCB: obtenção para agrupamento dos medicamentos clínicos");
                let legend = dcb::load_classification_legend(&project_root)?;
                let (rows, _) = dcb::collect(
                    &client,
                    args.reuse_sources,
                    &args.output,
                    manifest,
                    &mut download_control,
                    &legend,
                    &classifier,
                )?;
                Ok(rows)
            })
            .map_err(|error| format!("DCB indisponível para os medicamentos clínicos: {error}"))?;
            let phase_started = Instant::now();
            let built = clinical::build(&inputs.registered, dcb, &classifier, &rules)?;
            eprintln!("{}", built.summary.log_line());
            manifest.counts.insert(
                "clinical_medicines".into(),
                write_batches(
                    &args.output,
                    "clinical-medicines",
                    built.groups,
                    args.batch_size,
                )?,
            );
            record_phase(
                manifest,
                "normalize_and_write.clinical_medicines",
                phase_started,
            );
            Ok(())
        },
    );
    // The clinical medicines are the last consumer of the DCB rows (ADR 0001); the
    // notified ones, who do not use them, follow.
    drop(dcb_rows);
    run_catalog(
        Catalog::ClinicalNotifiedMedicines,
        args.catalog,
        &mut manifest,
        |manifest| {
            eprintln!(
                "[5/13] Medicamentos notificados: agrupamento por produto notificado e forma"
            );
            let project_root = reference_root()?;
            // Local rules first: nothing is downloaded when they are unusable.
            let rules = clinical::load_rules(&project_root).map_err(|error| {
                format!("Regras dos medicamentos clínicos indisponíveis: {error}")
            })?;
            let lists = require_or_load(&mut portaria, Catalog::Portaria344, || {
                eprintln!(
                    "Portaria 344: obtenção das listas para agrupamento dos medicamentos notificados"
                );
                load_portaria_rows(
                    &client,
                    args.reuse_sources,
                    &args.output,
                    manifest,
                    &mut download_control,
                )
            })
            .map_err(|error| {
                format!(
                    "Listas da Portaria 344 indisponíveis para os medicamentos notificados: {error}"
                )
            })?;
            let inputs = require_or_load(&mut clinical_inputs, Catalog::Medicines, || {
                load_clinical_inputs(
                    &client,
                    args.reuse_sources,
                    &args.output,
                    manifest,
                    &mut download_control,
                    &project_root,
                    lists,
                    "medicamentos notificados",
                    "load.clinical_notified_medicines_inputs",
                )
            })
            .map_err(|error| {
                format!("Medicamentos indisponíveis para os medicamentos notificados: {error}")
            })?;
            let classifier = PortariaClassifier::new(lists);
            let phase_started = Instant::now();
            let built = clinical_notified::build(
                &inputs.notified.rows,
                inputs.notified.without_text,
                &inputs.registered,
                &classifier,
                &rules,
            )?;
            eprintln!("{}", built.log_line());
            manifest.counts.insert(
                "clinical_notified_medicines".into(),
                write_batches(
                    &args.output,
                    "clinical-notified-medicines",
                    built.groups,
                    args.batch_size,
                )?,
            );
            record_phase(
                manifest,
                "normalize_and_write.clinical_notified_medicines",
                phase_started,
            );
            Ok(())
        },
    );
    // The notified medicines are the last consumer of the Portaria 344 lists and
    // of the medicines (ADR 0001, 0008), whose data is released here.
    drop(portaria);
    drop(clinical_inputs);
    run_catalog(
        Catalog::Cosmetics,
        args.catalog,
        &mut manifest,
        |manifest| {
            eprintln!("[6/13] Cosméticos");
            let cosmetics = fetch_file(
                &client,
                "cosmetics",
                COSMETICS,
                args.reuse_sources,
                &args.output,
                manifest,
                &mut download_control,
            )?;
            let phase_started = Instant::now();
            let cosmetic_count = normalize_cosmetics(&cosmetics, &args.output, args.batch_size)?;
            manifest.counts.insert("cosmetics".into(), cosmetic_count);
            record_phase(manifest, "normalize_and_write.cosmetics", phase_started);
            Ok(())
        },
    );
    run_catalog(Catalog::Cannabis, args.catalog, &mut manifest, |manifest| {
        eprintln!("[7/13] Produtos de cannabis");
        let cannabis = fetch(
            &client,
            "cannabis",
            CANNABIS,
            args.reuse_sources,
            &args.output,
            manifest,
            &mut download_control,
        )?;
        let phase_started = Instant::now();
        let cannabis_rows = normalize_cannabis(&cannabis)?;
        drop(cannabis);
        manifest.counts.insert(
            "cannabis".into(),
            write_batches_by_status(
                &args.output,
                "cannabis",
                cannabis_rows,
                args.batch_size,
                "Válido",
                "Caduco/Cancelado",
            )?,
        );
        record_phase(manifest, "normalize_and_write.cannabis", phase_started);

        Ok(())
    });
    run_catalog(Catalog::Sigtap, args.catalog, &mut manifest, |manifest| {
        eprintln!("[8/13] SIGTAP, TUSS e CID-10");
        let (sigtap, ans) = fetch_sigtap_sources(
            &client,
            args.reuse_sources,
            &args.output,
            manifest,
            &mut download_control,
            false,
        )?;
        let phase_started = Instant::now();
        let ((procedures, mappings, cids, cid_links, health_procedures), inputs) =
            normalize_sigtap_and_inputs(&sigtap, &ans)?;
        drop((sigtap, ans));
        manifest.counts.insert(
            "health_procedures".into(),
            write_batches(
                &args.output,
                "sigtap/health-procedures",
                health_procedures,
                args.batch_size,
            )?,
        );
        manifest.counts.insert(
            "diagnostic_procedures".into(),
            write_batches(
                &args.output,
                "sigtap/procedures",
                procedures,
                args.batch_size,
            )?,
        );
        manifest.counts.insert(
            "tuss_mappings".into(),
            write_batches(
                &args.output,
                "sigtap/tuss-mappings",
                mappings,
                args.batch_size,
            )?,
        );
        manifest.counts.insert(
            "cid10_codes".into(),
            write_batches(&args.output, "sigtap/cid10", cids, args.batch_size)?,
        );
        manifest.counts.insert(
            "procedure_cid10_links".into(),
            write_batches(
                &args.output,
                "sigtap/cid10-links",
                cid_links,
                args.batch_size,
            )?,
        );
        record_phase(
            manifest,
            "normalize_and_write.sigtap_tuss_cid10",
            phase_started,
        );
        // Published last: the data is available only if the stage succeeded.
        // Only a full collection feeds the TUSS 22 stage.
        if args.catalog.is_none() {
            sigtap_inputs = StageData::Ready(inputs);
        }
        Ok(())
    });
    if let Some(error) = manifest.catalog_errors.get(Catalog::Sigtap.name()) {
        sigtap_inputs = StageData::Failed(error.clone());
    }
    run_catalog(
        Catalog::MapaVeterinary,
        args.catalog,
        &mut manifest,
        |manifest| {
            eprintln!("[9/13] Produtos farmacêuticos veterinários do MAPA");
            let phase_started = Instant::now();
            let rows = mapa::collect(
                &client,
                &cookie_jar,
                &args.output,
                manifest,
                &mut download_control,
            )?;
            // Only a full collection feeds the veterinary medicines stage; the
            // rows are projected before `write_batches` takes them.
            let projected = args
                .catalog
                .is_none()
                .then(|| clinical_veterinary::project(&rows));
            manifest.counts.insert(
                "mapa_veterinary_products".into(),
                write_batches(
                    &args.output,
                    "mapa-veterinary/products",
                    rows,
                    args.batch_size,
                )?,
            );
            record_phase(
                manifest,
                "collect_normalize_and_write.mapa_veterinary",
                phase_started,
            );
            // Published last: the data is available only if the stage succeeded.
            if let Some(projected) = projected {
                veterinary_inputs = StageData::Ready(projected);
            }
            Ok(())
        },
    );
    if let Some(error) = manifest.catalog_errors.get(Catalog::MapaVeterinary.name()) {
        veterinary_inputs = StageData::Failed(error.clone());
    }
    run_catalog(
        Catalog::ClinicalVeterinaryMedicines,
        args.catalog,
        &mut manifest,
        |manifest| {
            run_clinical_veterinary_stage(
                &mut veterinary_inputs,
                |manifest| {
                    eprintln!("Medicamentos veterinários: obtenção do MAPA para o agrupamento");
                    mapa::collect(
                        &client,
                        &cookie_jar,
                        &args.output,
                        manifest,
                        &mut download_control,
                    )
                },
                clinical_veterinary::build,
                &args.output,
                args.batch_size,
                manifest,
            )
        },
    );
    // The veterinary medicines are the last consumer of the MAPA rows (ADR 0001).
    drop(veterinary_inputs);
    run_catalog(
        Catalog::Biomarkers,
        args.catalog,
        &mut manifest,
        |manifest| {
            eprintln!("[11/13] Biomarcadores e faixas de referência");
            let project_root = reference_root()?;
            let phase_started = Instant::now();
            let (definitions, sources) = biomarkers::collect(&project_root)?;
            manifest.counts.insert(
                "biomarkers".into(),
                write_batches(
                    &args.output,
                    "biomarkers/definitions",
                    definitions,
                    args.batch_size,
                )?,
            );
            manifest.counts.insert(
                "biomarker_sources".into(),
                write_batches(&args.output, "biomarkers/sources", sources, args.batch_size)?,
            );
            record_phase(manifest, "normalize_and_write.biomarkers", phase_started);
            Ok(())
        },
    );
    run_catalog(Catalog::Cid10, args.catalog, &mut manifest, |manifest| {
        eprintln!("[12/13] CID-10 (SIM 2019 + DATASUS 2008)");
        let sim = fetch(
            &client,
            "cid10_sim",
            CID10_SIM,
            args.reuse_sources,
            &args.output,
            manifest,
            &mut download_control,
        )?;
        let datasus = fetch(
            &client,
            "cid10_datasus_2008",
            CID10_DATASUS_2008,
            args.reuse_sources,
            &args.output,
            manifest,
            &mut download_control,
        )?;
        let phase_started = Instant::now();
        let normalized = cid10::normalize(&sim, &datasus)?;
        drop((sim, datasus));
        cid10::publish(normalized, &args.output, args.batch_size, manifest)?;
        record_phase(manifest, "normalize_and_write.cid10", phase_started);
        Ok(())
    });
    run_catalog(Catalog::Tuss, args.catalog, &mut manifest, |manifest| {
        eprintln!("[13/13] TUSS 22 e SIGTAP");
        let project_root = reference_root()?;
        // Local rules first: nothing is downloaded when they are unusable.
        let categories = tuss::load_categories(&project_root)
            .map_err(|error| format!("Categorias da TUSS 22 indisponíveis: {error}"))?;
        // The dependency is checked before any download of its own.
        let inputs = require_or_load(&mut sigtap_inputs, Catalog::Sigtap, || {
            eprintln!("SIGTAP e planilha da ANS: obtenção para o cruzamento com a TUSS 22");
            let (sigtap, ans) = fetch_sigtap_sources(
                &client,
                args.reuse_sources,
                &args.output,
                manifest,
                &mut download_control,
                true,
            )?;
            sigtap::tuss_inputs(&sigtap, &ans)
        })
        .map_err(|error| format!("SIGTAP indisponível para a TUSS 22: {error}"))?;
        let concepts = tuss::fetch_concepts(
            &client,
            args.reuse_sources,
            &args.output,
            manifest,
            &mut download_control,
        )?;
        let phase_started = Instant::now();
        let built = tuss::build(&concepts, &categories, inputs)?;
        tuss::publish(built, &args.output, args.batch_size, manifest)?;
        record_phase(manifest, "normalize_and_write.tuss", phase_started);
        Ok(())
    });
    manifest.total_elapsed_ms = run_started.elapsed().as_millis();
    eprintln!(
        "Tempo total da coleta: {:.3}s",
        manifest.total_elapsed_ms as f64 / 1000.0
    );
    write_atomic(
        &args.output.join("manifest.json"),
        &serde_json::to_vec_pretty(&manifest)?,
    )?;
    if !manifest.catalog_errors.is_empty() {
        return Err(format!(
            "Coleta concluída com falhas nos catálogos: {}. Os demais foram processados; consulte {}",
            manifest.catalog_errors.keys().cloned().collect::<Vec<_>>().join(", "),
            args.output.join("manifest.json").display()
        ).into());
    }
    println!(
        "Concluído: {} registros em {}",
        manifest.counts.values().sum::<usize>(),
        args.output.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_catalog_does_not_stop_later_jobs_or_publish_partial_counts() {
        let mut manifest = Manifest {
            schema_version: 1,
            generated_at: String::new(),
            sources: BTreeMap::new(),
            counts: BTreeMap::new(),
            timings_ms: BTreeMap::new(),
            total_elapsed_ms: 0,
            catalog_errors: BTreeMap::new(),
        };
        run_catalog(Catalog::Medicines, None, &mut manifest, |manifest| {
            let project_root = reference_root()?;
            eprintln!(
                "Referências locais: {}",
                project_root.join("references").display()
            );
            manifest.counts.insert("medicines".into(), 10);
            Ok(())
        });
        run_catalog(Catalog::Cosmetics, None, &mut manifest, |manifest| {
            manifest.counts.insert("cosmetics".into(), 3);
            Err("interrupted download".into())
        });
        run_catalog(Catalog::Cannabis, None, &mut manifest, |manifest| {
            manifest.counts.insert("cannabis".into(), 2);
            Ok(())
        });
        assert_eq!(
            manifest.counts,
            BTreeMap::from([("medicines".into(), 10), ("cannabis".into(), 2)])
        );
        assert!(manifest.catalog_errors["cosmetics"].contains("interrupted download"));
        assert!(manifest.timings_ms.contains_key("failed.cosmetics"));
        let json = serde_json::to_value(&manifest).unwrap();
        assert_eq!(
            json["catalog_errors"]["cosmetics"],
            manifest.catalog_errors["cosmetics"]
        );
        manifest.catalog_errors.clear();
        assert!(
            serde_json::to_value(&manifest)
                .unwrap()
                .get("catalog_errors")
                .is_none()
        );
    }

    #[test]
    fn require_or_load_uses_ready_data_without_loading() {
        let mut state = StageData::Ready(vec![1, 2]);
        let data = require_or_load(&mut state, Catalog::Portaria344, || {
            panic!("ready data must not be loaded again")
        })
        .unwrap();
        assert_eq!(data, &[1, 2]);
    }

    #[test]
    fn require_or_load_reports_failed_producer_without_retry() {
        let mut state: StageData<Vec<i32>> = StageData::Failed("download interrompido".into());
        let error = require_or_load(&mut state, Catalog::Portaria344, || {
            panic!("a failed producer must not be retried")
        })
        .unwrap_err()
        .to_string();
        assert!(error.contains("portaria_344"), "{error}");
        assert!(error.contains("download interrompido"), "{error}");
    }

    #[test]
    fn require_or_load_loads_once_when_producer_did_not_run() {
        let mut state: StageData<Vec<i32>> = StageData::NotRun;
        let mut loads = 0;
        let first = require_or_load(&mut state, Catalog::Portaria344, || {
            loads += 1;
            Ok(vec![7])
        })
        .unwrap()
        .clone();
        assert_eq!(first, [7]);
        let second = require_or_load(&mut state, Catalog::Portaria344, || {
            panic!("the data was already loaded")
        })
        .unwrap();
        assert_eq!(second, &[7]);
        assert_eq!(loads, 1);
    }

    #[test]
    fn require_or_load_does_not_retry_after_a_failed_load() {
        let mut state: StageData<Vec<i32>> = StageData::NotRun;
        let error = require_or_load(&mut state, Catalog::Portaria344, || Err("sem rede".into()))
            .unwrap_err()
            .to_string();
        assert_eq!(error, "sem rede");
        let error = require_or_load(&mut state, Catalog::Portaria344, || {
            panic!("a failed load must not be retried")
        })
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("etapa portaria_344 falhou: sem rede"),
            "{error}"
        );
    }

    #[test]
    fn catalog_failure_message_is_neutralized_in_the_log_and_the_manifest() {
        let mut manifest = Manifest {
            schema_version: 1,
            generated_at: String::new(),
            sources: Default::default(),
            counts: Default::default(),
            timings_ms: Default::default(),
            total_elapsed_ms: 0,
            catalog_errors: Default::default(),
        };
        run_catalog(Catalog::Dcb, None, &mut manifest, |_| {
            Err("XML inválido: <a\u{202e}\n b>".into())
        });
        assert_eq!(
            manifest.catalog_errors["dcb"],
            "XML inválido: <a\\u{202e}\\n b>"
        );
    }

    fn pmc_entry(filename: &str) -> downloads::DownloadedFile {
        downloads::DownloadedFile {
            name: "medicines_pmc".into(),
            filename: filename.into(),
            downloaded_at: "2026-12-04T00:00:00+00:00".into(),
            sha1: "0".repeat(40),
            sha256: Some("0".repeat(64)),
            url: None,
        }
    }

    fn empty_manifest_with_pmc() -> Manifest {
        let mut manifest = Manifest {
            schema_version: 1,
            generated_at: String::new(),
            sources: Default::default(),
            counts: Default::default(),
            timings_ms: Default::default(),
            total_elapsed_ms: 0,
            catalog_errors: Default::default(),
        };
        manifest.sources.insert(
            "medicines_pmc".into(),
            downloads::SourceInfo {
                url: "https://www.gov.br/x".into(),
                sha256: "0".repeat(64),
                bytes: 1,
                download_elapsed_ms: 0,
                reused_from_disk: false,
            },
        );
        manifest
    }

    fn scratch(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "catalogo-{label}-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(dir.join("sources")).unwrap();
        dir
    }

    #[test]
    fn a_downloaded_list_that_is_refused_leaves_the_control_as_it_was() {
        let output = scratch("refused-list");
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![
                pmc_entry("sources/medicines_pmc-old.xlsx"),
                pmc_entry("sources/medicines_pmc-new.xlsx"),
            ],
        };
        fs::write(
            output.join("sources/medicines_pmc-new.xlsx"),
            b"not a workbook",
        )
        .unwrap();
        let mut manifest = empty_manifest_with_pmc();
        // One entry was there before the download: the second is the refused one.
        let error = read_pmc_or_forget(b"not a workbook", 1, &output, &mut manifest, &mut control)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("formato não suportado")
                && error.contains("sources/medicines_pmc-new.xlsx")
                && error.contains("fora do download-control.json"),
            "{error}"
        );
        // The refused list is no longer what `--reuse-sources` finds, in memory and on disk.
        let names: Vec<_> = control
            .files
            .iter()
            .map(|file| file.filename.as_str())
            .collect();
        assert_eq!(names, ["sources/medicines_pmc-old.xlsx"]);
        let written: DownloadControl =
            serde_json::from_slice(&fs::read(output.join("download-control.json")).unwrap())
                .unwrap();
        assert_eq!(written.files.len(), 1);
        assert_eq!(written.files[0].filename, "sources/medicines_pmc-old.xlsx");
        assert!(!manifest.sources.contains_key("medicines_pmc"));
        // The file stays for the operator to look at.
        assert!(output.join("sources/medicines_pmc-new.xlsx").exists());
        fs::remove_dir_all(&output).unwrap();
    }

    #[test]
    fn a_reused_list_that_is_refused_keeps_its_entry() {
        let output = scratch("reused-list");
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![pmc_entry("sources/medicines_pmc-old.xlsx")],
        };
        let mut manifest = empty_manifest_with_pmc();
        // Nothing was downloaded after the first entry: the list was reused,
        // and the control says what the operator preserved.
        let error = read_pmc_or_forget(b"not a workbook", 1, &output, &mut manifest, &mut control)
            .unwrap_err()
            .to_string();
        assert!(error.contains("formato não suportado"), "{error}");
        assert!(!error.contains("fora do download-control.json"), "{error}");
        assert_eq!(control.files.len(), 1);
        assert!(!output.join("download-control.json").exists());
        assert!(manifest.sources.contains_key("medicines_pmc"));
        fs::remove_dir_all(&output).unwrap();
    }

    fn empty_manifest() -> Manifest {
        Manifest {
            schema_version: 1,
            generated_at: String::new(),
            sources: BTreeMap::new(),
            counts: BTreeMap::new(),
            timings_ms: BTreeMap::new(),
            total_elapsed_ms: 0,
            catalog_errors: BTreeMap::new(),
        }
    }

    /// The `[10/13]` stage with the synthetic export of the MAPA, without the
    /// floor of rows of the real one.
    fn run_veterinary_stage(
        state: &mut StageData<clinical_veterinary::Projection>,
        load: impl FnOnce(&mut Manifest) -> Result<Vec<Value>, Box<dyn Error>>,
        output: &Path,
        manifest: &mut Manifest,
    ) -> Result<(), Box<dyn Error>> {
        run_clinical_veterinary_stage(
            state,
            load,
            clinical_veterinary::build_without_floor,
            output,
            1000,
            manifest,
        )
    }

    fn synthetic_rows(_: &mut Manifest) -> Result<Vec<Value>, Box<dyn Error>> {
        mapa::products_from_xlsx(&mapa::synthetic::bytes())
    }

    fn assert_veterinary_catalog_written(output: &Path, manifest: &Manifest) {
        assert_eq!(manifest.counts["clinical_veterinary_medicines"], 5);
        let batch: Vec<Value> = serde_json::from_slice(
            &fs::read(output.join("clinical-veterinary-medicines/batch-000001.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(batch.len(), 5);
        assert!(
            batch
                .iter()
                .all(|group| group["catalog"] == "clinical_veterinary_medicines")
        );
        let report: Value = serde_json::from_slice(
            &fs::read(output.join(clinical_veterinary::REPORT_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(report["catalog"], "clinical_veterinary_medicines");
        assert_eq!(report["rows"]["in_groups"], 7);
        assert!(
            manifest
                .timings_ms
                .contains_key("normalize_and_write.clinical_veterinary_medicines")
        );
        // The old catalog is the business of the MAPA stage.
        assert!(!output.join("mapa-veterinary").exists());
    }

    #[test]
    fn the_veterinary_stage_loads_the_export_once_when_the_mapa_stage_did_not_run() {
        let output = scratch("vet-not-run");
        let mut manifest = empty_manifest();
        let mut state = StageData::NotRun;
        let mut loads = 0;
        run_veterinary_stage(
            &mut state,
            |manifest| {
                loads += 1;
                synthetic_rows(manifest)
            },
            &output,
            &mut manifest,
        )
        .unwrap();
        assert_eq!(loads, 1);
        assert_veterinary_catalog_written(&output, &manifest);
        // The rows stay for whoever asks next, and the stage never loads them again.
        assert!(matches!(state, StageData::Ready(_)));
        run_veterinary_stage(
            &mut state,
            |_| panic!("the rows were already loaded"),
            &output,
            &mut manifest,
        )
        .unwrap();
        fs::remove_dir_all(&output).unwrap();
    }

    #[test]
    fn the_veterinary_stage_uses_the_rows_of_the_mapa_stage_without_loading() {
        let output = scratch("vet-ready");
        let mut manifest = empty_manifest();
        let rows = synthetic_rows(&mut manifest).unwrap();
        let mut state = StageData::Ready(clinical_veterinary::project(&rows));
        run_veterinary_stage(
            &mut state,
            |_| panic!("the MAPA stage already published the rows"),
            &output,
            &mut manifest,
        )
        .unwrap();
        assert_veterinary_catalog_written(&output, &manifest);
        fs::remove_dir_all(&output).unwrap();
    }

    #[test]
    fn the_veterinary_stage_fails_with_the_mapa_stage_and_writes_nothing() {
        let output = scratch("vet-failed");
        let mut manifest = empty_manifest();
        let mut state = StageData::Failed("download interrompido".into());
        let error = run_veterinary_stage(
            &mut state,
            |_| panic!("a failed producer must not be retried"),
            &output,
            &mut manifest,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("etapa mapa_veterinary falhou: download interrompido"),
            "{error}"
        );
        assert!(
            error.starts_with("Produtos do MAPA indisponíveis"),
            "{error}"
        );
        assert_nothing_written(&output, &manifest);
        // A load that fails is the same error, once.
        let mut state = StageData::NotRun;
        let error = run_veterinary_stage(
            &mut state,
            |_| Err("sem rede".into()),
            &output,
            &mut manifest,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("sem rede"), "{error}");
        assert!(matches!(state, StageData::Failed(_)));
        assert_nothing_written(&output, &manifest);
        fs::remove_dir_all(&output).unwrap();
    }

    #[test]
    fn a_refused_veterinary_catalog_leaves_no_batch_and_no_report() {
        // The real `build` refuses the small synthetic export (floor of rows).
        let output = scratch("vet-refused");
        let mut manifest = empty_manifest();
        let mut state = StageData::NotRun;
        let error = run_clinical_veterinary_stage(
            &mut state,
            synthetic_rows,
            clinical_veterinary::build,
            &output,
            1000,
            &mut manifest,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("Medicamentos veterinários recusados"),
            "{error}"
        );
        assert_nothing_written(&output, &manifest);
        fs::remove_dir_all(&output).unwrap();
    }

    fn assert_nothing_written(output: &Path, manifest: &Manifest) {
        assert!(!output.join("clinical-veterinary-medicines").exists());
        assert!(!output.join(clinical_veterinary::REPORT_FILE).exists());
        assert!(
            !manifest
                .counts
                .contains_key("clinical_veterinary_medicines")
        );
    }
}
