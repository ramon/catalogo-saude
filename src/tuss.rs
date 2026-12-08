//! TUSS 22 catalog (ADR 0011).
//!
//! One item per procedure of the TUSS 22 table that the ANS publishes in its
//! OCL service, crossed with the SIGTAP through the ANS spreadsheet of 2017.
//! This part fetches the table: the concepts come page by page, are held to
//! the shape the program knows, and are preserved as one JSON document in
//! `sources/` so that `--reuse-sources` needs no network.

use crate::dcb::LegendSource;
use crate::downloads::{
    ANS_OCL, ANS_OCL_HOST, ANS_OCL_SOURCE, DownloadControl, Manifest, check_source_url, fetch_file,
    has_preserved_source, retryable_download_error, save_source_bytes,
};
use crate::log_text::log_text;
use crate::source_limits::{
    BoxError, DISCOVERY_LIMIT, LimitExceeded, OCL_MAX_PAGES, OCL_PAGE_LIMIT, bounded_bytes,
    download_limit,
};
use chrono::NaiveDate;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    time::{Duration, Instant},
};

/// Name of the source in the download control and in the manifest.
const SOURCE: &str = "ans_tuss22";
/// The code of the table in the OCL.
const TABLE: &str = "tuss-22";
/// Concepts per page of the OCL.
const PAGE_SIZE: u64 = 25;
/// The fewest concepts the program accepts: the table has 5.969 (2026-12-08).
const MIN_CONCEPTS: usize = 5_500;

/// How long the collection may take, and how it waits between attempts.
struct Pacing {
    /// The whole sequence of requests.
    total: Duration,
    /// One request, as the client has it.
    request: Duration,
    /// The wait after the first failed attempt; it doubles each time.
    backoff: Duration,
}

/// 239 pages take about one minute when the service answers. The total is the
/// same as the FTP download of the CID-10 (`ftp::TOTAL_TIMEOUT`).
const PACING: Pacing = Pacing {
    total: Duration::from_secs(600),
    request: Duration::from_secs(180),
    backoff: Duration::from_secs(1),
};

/// The limits of bytes and pages of the collection.
struct Caps {
    page: u64,
    total: u64,
    pages: u64,
}

fn caps() -> Caps {
    Caps {
        page: OCL_PAGE_LIMIT,
        total: download_limit(SOURCE),
        pages: OCL_MAX_PAGES,
    }
}

/// Fails unless the address is one the OCL requests may have.
type HostCheck = Box<dyn Fn(&reqwest::Url) -> Result<(), BoxError>>;

/// Where the OCL is and how it is asked.
struct Ocl<'a> {
    client: &'a Client,
    /// The service, without the final slash: `<base>/source` and
    /// `<base>/concepts/tuss-22?page=N`.
    base: String,
    check: HostCheck,
    pacing: Pacing,
    caps: Caps,
    minimum: usize,
}

impl<'a> Ocl<'a> {
    fn production(client: &'a Client) -> Self {
        Self {
            client,
            base: ANS_OCL.to_string(),
            check: Box::new(|url| check_source_url(url, ANS_OCL_HOST, "OCL da ANS")),
            pacing: PACING,
            caps: caps(),
            minimum: MIN_CONCEPTS,
        }
    }
}

/// A procedure of the TUSS 22.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Concept {
    pub code: String,
    /// The name of the OCL without the spaces at the ends.
    pub display: String,
    pub valid_from: String,
    /// `None` when the OCL says `-`: no end.
    pub valid_until: Option<String>,
    pub implementation_until: String,
}

/// The document that is preserved: the total the OCL declares and the
/// concepts exactly as the pages carried them.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    total_sources: u64,
    concepts: Vec<Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConcept {
    id: String,
    source: String,
    display_name: String,
    extras: RawExtras,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawExtras {
    inicio_vigencia: String,
    fim_vigencia: String,
    fim_implantacao: String,
}

/// The TUSS 22 table: read from the preserved source when `--reuse-sources`
/// finds one (no request), otherwise fetched from the OCL and preserved.
pub fn fetch_concepts(
    client: &Client,
    reuse_sources: bool,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
) -> Result<Vec<Concept>, BoxError> {
    fetch_concepts_from(
        &Ocl::production(client),
        reuse_sources,
        output,
        manifest,
        download_control,
    )
}

fn fetch_concepts_from(
    ocl: &Ocl,
    reuse_sources: bool,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
) -> Result<Vec<Concept>, BoxError> {
    if reuse_sources && has_preserved_source(download_control, output, SOURCE)? {
        let path = fetch_file(
            ocl.client,
            SOURCE,
            ANS_OCL_SOURCE,
            true,
            output,
            manifest,
            download_control,
        )?;
        let document: Document = serde_json::from_slice(&fs::read(path)?)
            .map_err(|error| format!("Fonte preservada {SOURCE} inválida: {error}"))?;
        return parse_concepts(document.total_sources, document.concepts, ocl.minimum);
    }
    let started = Instant::now();
    let (total_sources, concepts) = collect(ocl)?;
    // Checked before it is kept: a refused table must not be what the next
    // `--reuse-sources` finds first.
    let parsed = parse_concepts(total_sources, concepts.clone(), ocl.minimum)?;
    let bytes = serde_json::to_vec(&Document {
        total_sources,
        concepts,
    })?;
    save_source_bytes(
        SOURCE,
        "json",
        ANS_OCL_SOURCE,
        &bytes,
        started.elapsed().as_millis(),
        output,
        manifest,
        download_control,
    )?;
    Ok(parsed)
}

/// Every concept of the TUSS 22, in the order of the pages, and the total the
/// OCL declares for it.
fn collect(ocl: &Ocl) -> Result<(u64, Vec<Value>), BoxError> {
    let requests = Requests {
        ocl,
        started: Instant::now(),
    };
    let listing = requests.get(&format!("{}/source", ocl.base), DISCOVERY_LIMIT)?;
    let total = declared_total(&listing)?;
    let pages = total.div_ceil(PAGE_SIZE);
    if pages > ocl.caps.pages {
        return Err(LimitExceeded::download(SOURCE, "páginas", pages, ocl.caps.pages).into());
    }
    eprintln!("OCL da ANS: {total} conceitos em {pages} páginas");
    let mut concepts: Vec<Value> = Vec::new();
    let mut bytes = 0u64;
    for page in 1..=pages {
        let body = requests.get(
            &format!("{}/concepts/{TABLE}?page={page}", ocl.base),
            ocl.caps.page,
        )?;
        bytes += body.len() as u64;
        if bytes > ocl.caps.total {
            return Err(LimitExceeded::download(
                SOURCE,
                "bytes recebidos (ao menos)",
                bytes,
                ocl.caps.total,
            )
            .into());
        }
        let items: Vec<Value> = serde_json::from_slice(&body)
            .map_err(|error| format!("{SOURCE}: página {page} não é uma lista JSON: {error}"))?;
        if items.is_empty() {
            return Err(format!(
                "{SOURCE}: a página {page} de {pages} veio vazia; a OCL declara {total} conceitos e só {} chegaram",
                concepts.len()
            )
            .into());
        }
        concepts.extend(items);
        if page % 40 == 0 {
            eprintln!("OCL da ANS: página {page} de {pages}");
        }
    }
    Ok((total, concepts))
}

/// The `Total_sources` of the TUSS 22 in the listing of the tables.
fn declared_total(listing: &[u8]) -> Result<u64, BoxError> {
    let tables: Vec<Value> = serde_json::from_slice(listing).map_err(|error| {
        format!("{SOURCE}: a lista de tabelas da OCL não é uma lista JSON: {error}")
    })?;
    let table = tables
        .iter()
        .find(|table| table["Codigo"] == TABLE)
        .ok_or_else(|| format!("{SOURCE}: a OCL não lista a tabela {TABLE}"))?;
    table["Total_sources"]
        .as_u64()
        .filter(|total| *total > 0)
        .ok_or_else(|| {
            format!("{SOURCE}: Total_sources da tabela {TABLE} ausente ou fora do esperado").into()
        })
}

/// The requests of one collection, which share its clock.
struct Requests<'a, 'b> {
    ocl: &'a Ocl<'b>,
    started: Instant,
}

impl Requests<'_, '_> {
    /// Time left of the whole sequence, or the error that ends it. Running out
    /// of time is not retried.
    fn remaining(&self) -> Result<Duration, BoxError> {
        self.ocl
            .pacing
            .total
            .checked_sub(self.started.elapsed())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| {
                format!(
                    "{SOURCE}: a coleta da OCL passou de {} s (prazo total); a fonte está lenta ou parada",
                    self.ocl.pacing.total.as_secs()
                )
                .into()
            })
    }

    /// The body of `url`, at most `limit` bytes, with up to four attempts for
    /// the failures that are worth another one (ADR 0005).
    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, BoxError> {
        (self.ocl.check)(&reqwest::Url::parse(url)?)?;
        let mut attempt = 0;
        loop {
            attempt += 1;
            let remaining = self.remaining()?;
            let result = (|| -> Result<Vec<u8>, BoxError> {
                let response = self
                    .ocl
                    .client
                    .get(url)
                    .timeout(self.ocl.pacing.request.min(remaining))
                    .send()?
                    .error_for_status()?;
                // Where the bytes came from after the redirects.
                (self.ocl.check)(response.url())?;
                bounded_bytes(response, limit, SOURCE)
            })();
            let error = match result {
                Ok(body) => return Ok(body),
                Err(error) => error,
            };
            // A limit is a property of the source: trying again cannot help.
            if error.is::<LimitExceeded>() {
                return Err(error);
            }
            // So is a redirect the policy refused; the reason is the source of
            // the error.
            if let Some(refused) = error
                .downcast_ref::<reqwest::Error>()
                .filter(|error| error.is_redirect())
            {
                let reason = std::error::Error::source(refused)
                    .map(|source| source.to_string())
                    .unwrap_or_default();
                return Err(format!("Falha ao baixar {SOURCE}: {reason}").into());
            }
            if attempt >= 4 || !retryable_download_error(error.as_ref()) {
                return Err(format!(
                    "Falha ao baixar {SOURCE} ({}) após {attempt} tentativa(s): {error:?}",
                    log_text(url)
                )
                .into());
            }
            let delay = self.ocl.pacing.backoff * (1 << (attempt - 1));
            eprintln!(
                "Download de {SOURCE} interrompido na tentativa {attempt}/4: {error:?}. Nova tentativa em {:.1}s",
                delay.as_secs_f64()
            );
            std::thread::sleep(delay.min(self.remaining()?));
        }
    }
}

/// `date` is `YYYY-MM-DD` and a real day.
fn is_iso_date(date: &str) -> bool {
    date.len() == 10 && NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
}

/// The concepts as the OCL carried them, held to the shape the program knows:
/// only the keys it reads, the table `tuss-22`, ids of eight digits that do
/// not repeat, dates in ISO form (`-` in the end of validity means no end),
/// and as many concepts as the OCL declares, at least `minimum`.
fn parse_concepts(
    total_sources: u64,
    raw: Vec<Value>,
    minimum: usize,
) -> Result<Vec<Concept>, BoxError> {
    let mut concepts = Vec::with_capacity(raw.len());
    let mut seen = BTreeSet::new();
    for (position, value) in raw.into_iter().enumerate() {
        let position = position + 1;
        let concept: RawConcept = serde_json::from_value(value).map_err(|error| {
            format!(
                "{SOURCE}: o conceito {position} fora da forma esperada: {}",
                log_text(&error.to_string())
            )
        })?;
        let refuse = |what: &str| -> BoxError {
            format!(
                "{SOURCE}: o conceito {position} ({}) {what}",
                log_text(&concept.id)
            )
            .into()
        };
        if concept.source != TABLE {
            return Err(refuse(&format!(
                "é da tabela {}, não da {TABLE}",
                log_text(&concept.source)
            )));
        }
        if concept.id.len() != 8 || !concept.id.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(refuse("não tem código de 8 dígitos"));
        }
        if !seen.insert(concept.id.clone()) {
            return Err(refuse("repete um código"));
        }
        let extras = &concept.extras;
        if !is_iso_date(&extras.inicio_vigencia) {
            return Err(refuse("tem início de vigência fora do formato AAAA-MM-DD"));
        }
        if extras.fim_vigencia != "-" && !is_iso_date(&extras.fim_vigencia) {
            return Err(refuse("tem fim de vigência fora do formato AAAA-MM-DD"));
        }
        if !is_iso_date(&extras.fim_implantacao) {
            return Err(refuse("tem fim de implantação fora do formato AAAA-MM-DD"));
        }
        let display = concept.display_name.trim();
        if display.is_empty() {
            return Err(refuse("não tem nome"));
        }
        concepts.push(Concept {
            code: concept.id.clone(),
            display: display.to_string(),
            valid_from: extras.inicio_vigencia.clone(),
            valid_until: (extras.fim_vigencia != "-").then(|| extras.fim_vigencia.clone()),
            implementation_until: extras.fim_implantacao.clone(),
        });
    }
    if concepts.len() as u64 != total_sources {
        return Err(format!(
            "{SOURCE}: a OCL declara {total_sources} conceitos e vieram {}",
            concepts.len()
        )
        .into());
    }
    if concepts.len() < minimum {
        return Err(format!(
            "{SOURCE}: vieram {} conceitos, menos que os {minimum} que o programa aceita",
            concepts.len()
        )
        .into());
    }
    Ok(concepts)
}

/// The reference of the categories, in `references/` (ADR 0002 and 0011).
const REFERENCE_FILE: &str = "references/tuss_categories.json";

/// The first digits of the codes that belong to a subgroup of the medical
/// structure (chapters 1 to 4). The other codes are told apart by prefix.
const SUBGROUP_CHAPTERS: &str = "1234";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReferenceFile {
    schema_version: u32,
    sources: Vec<LegendSource>,
    areas: Vec<Area>,
    categories: Vec<Category>,
    subgroups: Vec<Subgroup>,
    exam_prefixes_other: ExamPrefixesOther,
}

/// A field of the TUSS: the first digit of the code says which.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Area {
    pub code: String,
    pub display: String,
    digits: Vec<String>,
}

/// A group of the codes, told apart by the start of the code.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Category {
    pub code: String,
    pub display: String,
    prefixes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Subgroup {
    prefix: String,
    exam: bool,
    /// The subgroup is not in the structure that was published: it was
    /// inferred from the codes around it.
    inferred: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExamPrefixesOther {
    prefixes: Vec<String>,
    /// The rule is a first choice that someone is to refine (the dentistry).
    provisional: bool,
}

/// The categories, the subgroups and the exam rule of the TUSS 22.
#[derive(Debug)]
pub struct Categories {
    pub sources: Vec<LegendSource>,
    areas: Vec<Area>,
    categories: Vec<Category>,
    subgroups: BTreeMap<String, Subgroup>,
    exam_prefixes_other: Vec<String>,
    pub exam_other_provisional: bool,
}

/// Where a code falls in the categories.
#[derive(Debug)]
pub struct Classified<'a> {
    pub area: &'a Area,
    pub category: &'a Category,
    pub exam: bool,
    /// The subgroup of the code when it is a medical code whose subgroup the
    /// reference does not know: the code is published as not an exam.
    pub unknown_subgroup: Option<String>,
    /// The subgroup of the code was inferred, not published.
    pub inferred_subgroup: bool,
}

impl Categories {
    /// Every category, in the order of the file.
    pub fn categories(&self) -> &[Category] {
        &self.categories
    }

    /// Every area, in the order of the file.
    pub fn areas(&self) -> &[Area] {
        &self.areas
    }

    /// The area, the category and the exam mark of `code`, or `None` when no
    /// category starts the code: its group is unknown.
    pub fn classify(&self, code: &str) -> Option<Classified<'_>> {
        let category = self.categories.iter().find(|category| {
            category
                .prefixes
                .iter()
                .any(|prefix| code.starts_with(prefix))
        })?;
        let area = self.area_of(code)?;
        let (exam, unknown_subgroup, inferred_subgroup) =
            if code.len() >= 5 && SUBGROUP_CHAPTERS.contains(&code[..1]) {
                match self.subgroups.get(&code[..5]) {
                    Some(subgroup) => (subgroup.exam, None, subgroup.inferred),
                    None => (false, Some(code[..5].to_string()), false),
                }
            } else {
                (
                    self.exam_prefixes_other
                        .iter()
                        .any(|prefix| code.starts_with(prefix)),
                    None,
                    false,
                )
            };
        Some(Classified {
            area,
            category,
            exam,
            unknown_subgroup,
            inferred_subgroup,
        })
    }

    fn area_of(&self, code: &str) -> Option<&Area> {
        let digit = code.get(..1)?;
        self.areas
            .iter()
            .find(|area| area.digits.iter().any(|known| known == digit))
    }
}

/// Reads and validates the reference of the categories of `root`.
pub fn load_categories(root: &Path) -> Result<Categories, BoxError> {
    let path = root.join(REFERENCE_FILE);
    let text = fs::read_to_string(&path).map_err(|error| {
        format!(
            "Categorias da TUSS 22 ilegíveis ({}): {error}",
            path.display()
        )
    })?;
    parse_categories(&text).map_err(|error| {
        format!(
            "Categorias da TUSS 22 inválidas ({}): {error}",
            path.display()
        )
        .into()
    })
}

fn is_digits(text: &str, length: Option<usize>) -> bool {
    !text.is_empty()
        && length.is_none_or(|length| text.len() == length)
        && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn parse_categories(text: &str) -> Result<Categories, BoxError> {
    let file: ReferenceFile = serde_json::from_str(text)?;
    if file.schema_version != 1 {
        return Err(format!("schema_version {} não suportada", file.schema_version).into());
    }
    let mut source_ids = BTreeSet::new();
    for source in &file.sources {
        if !matches!(source.kind.as_str(), "primary" | "secondary") {
            return Err(
                format!("fonte {} com tipo desconhecido: {}", source.id, source.kind).into(),
            );
        }
        if !source_ids.insert(source.id.as_str()) {
            return Err(format!("fonte {} repetida", source.id).into());
        }
    }
    let mut area_codes = BTreeSet::new();
    let mut digits = BTreeSet::new();
    for area in &file.areas {
        if area.code.is_empty() || area.display.trim().is_empty() {
            return Err("área sem código ou sem nome".to_string().into());
        }
        if !area_codes.insert(area.code.as_str()) {
            return Err(format!("área {} repetida", area.code).into());
        }
        if area.digits.is_empty() {
            return Err(format!("área {} sem dígitos", area.code).into());
        }
        for digit in &area.digits {
            if !is_digits(digit, Some(1)) {
                return Err(format!("área {}: dígito inválido {}", area.code, digit).into());
            }
            if !digits.insert(digit.as_str()) {
                return Err(format!("dígito {digit} em mais de uma área").into());
            }
        }
    }
    let area_of_digit = |prefix: &str| {
        file.areas.iter().find(|area| {
            area.digits
                .iter()
                .any(|digit| prefix.starts_with(digit.as_str()))
        })
    };
    let mut category_codes = BTreeSet::new();
    let mut prefixes: Vec<(&str, &str)> = Vec::new();
    for category in &file.categories {
        if category.code.is_empty() || category.display.trim().is_empty() {
            return Err("categoria sem código ou sem nome".to_string().into());
        }
        if !category_codes.insert(category.code.as_str()) {
            return Err(format!("categoria {} repetida", category.code).into());
        }
        if category.prefixes.is_empty() {
            return Err(format!("categoria {} sem prefixos", category.code).into());
        }
        let mut area_of_category = None;
        for prefix in &category.prefixes {
            if !is_digits(prefix, None) {
                return Err(
                    format!("categoria {}: prefixo inválido {}", category.code, prefix).into(),
                );
            }
            let Some(area) = area_of_digit(prefix) else {
                return Err(format!(
                    "categoria {} sem área: nenhuma área tem o dígito de {}",
                    category.code, prefix
                )
                .into());
            };
            if *area_of_category.get_or_insert(area.code.as_str()) != area.code {
                return Err(format!(
                    "categoria {} com prefixos de mais de uma área",
                    category.code
                )
                .into());
            }
            prefixes.push((prefix.as_str(), category.code.as_str()));
        }
    }
    for (index, (prefix, category)) in prefixes.iter().enumerate() {
        for (other, other_category) in &prefixes[index + 1..] {
            if prefix.starts_with(other) || other.starts_with(prefix) {
                return Err(format!(
                    "prefixos que se sobrepõem: {prefix} ({category}) e {other} ({other_category})"
                )
                .into());
            }
        }
    }
    let covered = |prefix: &str| prefixes.iter().any(|(known, _)| prefix.starts_with(known));
    let mut subgroups = BTreeMap::new();
    for subgroup in &file.subgroups {
        if !is_digits(&subgroup.prefix, Some(5))
            || !SUBGROUP_CHAPTERS.contains(&subgroup.prefix[..1])
        {
            return Err(format!(
                "subgrupo {} fora do formato de 5 dígitos dos capítulos 1 a 4",
                subgroup.prefix
            )
            .into());
        }
        if !covered(&subgroup.prefix) {
            return Err(format!("subgrupo {} sem categoria", subgroup.prefix).into());
        }
        if subgroups
            .insert(subgroup.prefix.clone(), subgroup.clone())
            .is_some()
        {
            return Err(format!("subgrupo {} repetido", subgroup.prefix).into());
        }
    }
    let mut exam_prefixes_other = BTreeSet::new();
    for prefix in &file.exam_prefixes_other.prefixes {
        if !is_digits(prefix, None) || SUBGROUP_CHAPTERS.contains(&prefix[..1]) {
            return Err(format!(
                "prefixo de exame {prefix} inválido para os capítulos 5 em diante"
            )
            .into());
        }
        if !covered(prefix) {
            return Err(format!("prefixo de exame {prefix} sem categoria").into());
        }
        if !exam_prefixes_other.insert(prefix.clone()) {
            return Err(format!("prefixo de exame {prefix} repetido").into());
        }
    }
    Ok(Categories {
        sources: file.sources,
        areas: file.areas,
        categories: file.categories,
        subgroups,
        exam_prefixes_other: exam_prefixes_other.into_iter().collect(),
        exam_other_provisional: file.exam_prefixes_other.provisional,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    /// What the local server answers to a request.
    struct Reply {
        status: u16,
        body: String,
        /// Waits this long before answering.
        delay: Duration,
    }

    fn ok(body: String) -> Reply {
        Reply {
            status: 200,
            body,
            delay: Duration::ZERO,
        }
    }

    /// A server on the loopback that answers every request by `answer(path
    /// with query, how many times the path was asked before)`, and remembers
    /// the paths it was asked for.
    struct Server {
        base: String,
        asked: Arc<Mutex<Vec<String>>>,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl Server {
        fn asked(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn serve(answer: impl Fn(&str, usize) -> Reply + Send + 'static) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (log, flag) = (asked.clone(), stop.clone());
        let handle = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                let mut socket = match listener.accept() {
                    Ok((socket, _)) => socket,
                    Err(_) => {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(&socket);
                let mut request_line = String::new();
                if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                    continue;
                }
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let path = request_line
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("")
                    .to_string();
                let before = {
                    let mut log = log.lock().unwrap();
                    let before = log.iter().filter(|asked| **asked == path).count();
                    log.push(path.clone());
                    before
                };
                let reply = answer(&path, before);
                std::thread::sleep(reply.delay);
                let head = format!(
                    "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    reply.status,
                    reply.body.len()
                );
                let _ = socket.write_all(head.as_bytes());
                let _ = socket.write_all(reply.body.as_bytes());
                let _ = socket.shutdown(std::net::Shutdown::Both);
            }
        });
        Server {
            base,
            asked,
            stop,
            handle: Some(handle),
        }
    }

    /// A concept of the OCL, as its page carries it.
    fn concept(id: &str) -> Value {
        json!({
            "id": id,
            "source": TABLE,
            "display_name": format!("Procedimento {id} "),
            "extras": {
                "inicio_vigencia": "2009-02-13",
                "fim_vigencia": "-",
                "fim_implantacao": "2010-10-15"
            }
        })
    }

    fn ids(count: usize) -> Vec<String> {
        (0..count)
            .map(|n| format!("{:08}", 40_000_000 + n))
            .collect()
    }

    /// The service answering for `concepts`: the listing says `declared`.
    fn ocl_answers(concepts: Vec<Value>, declared: u64) -> impl Fn(&str, usize) -> Reply {
        move |path, _| {
            if path == "/source" {
                return ok(
                    json!([
                        {"Codigo": "tuss-45", "Descricao": "Outra", "Total_sources": 7},
                        {"Codigo": TABLE, "Descricao": "Procedimentos em saúde", "Total_sources": declared}
                    ])
                    .to_string(),
                );
            }
            let page: usize = path
                .split("page=")
                .nth(1)
                .and_then(|page| page.parse().ok())
                .unwrap_or(0);
            let items = concepts
                .chunks(PAGE_SIZE as usize)
                .nth(page.wrapping_sub(1))
                .unwrap_or(&[]);
            ok(Value::Array(items.to_vec()).to_string())
        }
    }

    fn local(client: &Client, server: &Server) -> Ocl<'static> {
        // The client lives as long as the test.
        let client: &'static Client = Box::leak(Box::new(client.clone()));
        Ocl {
            client,
            base: server.base.clone(),
            check: Box::new(|url| {
                if url.scheme() == "http" && url.host_str() == Some("127.0.0.1") {
                    Ok(())
                } else {
                    Err("endereço fora do teste".into())
                }
            }),
            pacing: Pacing {
                total: Duration::from_secs(20),
                request: Duration::from_secs(5),
                backoff: Duration::from_millis(5),
            },
            caps: Caps {
                page: OCL_PAGE_LIMIT,
                total: 1024 * 1024,
                pages: 10,
            },
            minimum: 1,
        }
    }

    fn client() -> Client {
        Client::builder().no_proxy().build().unwrap()
    }

    fn empty_manifest() -> Manifest {
        Manifest {
            schema_version: 1,
            generated_at: String::new(),
            sources: Default::default(),
            counts: Default::default(),
            timings_ms: Default::default(),
            total_elapsed_ms: 0,
            catalog_errors: Default::default(),
        }
    }

    fn empty_control() -> DownloadControl {
        DownloadControl {
            schema_version: 1,
            files: vec![],
        }
    }

    fn scratch(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "catalogo-tuss-{label}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(dir.join("sources")).unwrap();
        dir
    }

    /// Fetches against `server`, with no preserved source.
    fn fetch_from(server: &Server) -> Result<Vec<Concept>, BoxError> {
        let output = scratch("fetch");
        let result = fetch_concepts_from(
            &local(&client(), server),
            false,
            &output,
            &mut empty_manifest(),
            &mut empty_control(),
        );
        fs::remove_dir_all(output).unwrap();
        result
    }

    fn error_of(result: Result<Vec<Concept>, BoxError>) -> String {
        result.expect_err("expected an error").to_string()
    }

    #[test]
    fn the_pages_are_read_in_series_up_to_the_declared_total() {
        let codes = ids(60);
        let server = serve(ocl_answers(
            codes.iter().map(|id| concept(id)).collect(),
            60,
        ));
        let concepts = fetch_from(&server).unwrap();
        assert_eq!(concepts.len(), 60);
        assert_eq!(concepts[0].code, "40000000");
        assert_eq!(concepts[59].code, "40000059");
        // The name loses the spaces at the ends and nothing else.
        assert_eq!(concepts[0].display, "Procedimento 40000000");
        assert_eq!(concepts[0].valid_from, "2009-02-13");
        assert_eq!(concepts[0].valid_until, None);
        assert_eq!(concepts[0].implementation_until, "2010-10-15");
        assert_eq!(
            server.asked(),
            [
                "/source",
                "/concepts/tuss-22?page=1",
                "/concepts/tuss-22?page=2",
                "/concepts/tuss-22?page=3"
            ]
        );
    }

    #[test]
    fn a_concept_that_ends_has_its_date() {
        let mut concepts: Vec<Value> = ids(2).iter().map(|id| concept(id)).collect();
        concepts[1]["extras"]["fim_vigencia"] = json!("2026-12-31");
        let server = serve(ocl_answers(concepts, 2));
        let concepts = fetch_from(&server).unwrap();
        assert_eq!(concepts[0].valid_until, None);
        assert_eq!(concepts[1].valid_until.as_deref(), Some("2026-12-31"));
    }

    #[test]
    fn an_empty_page_before_the_end_fails() {
        // The total needs three pages, and the second answers `[]`.
        let server = serve(move |path, _| {
            if path == "/source" {
                return ok(json!([{"Codigo": TABLE, "Total_sources": 60}]).to_string());
            }
            if path.ends_with("page=1") {
                return ok(Value::Array(ids(25).iter().map(|id| concept(id)).collect()).to_string());
            }
            ok("[]".to_string())
        });
        let error = error_of(fetch_from(&server));
        assert!(
            error.contains("página 2 de 3 veio vazia") && error.contains("25 chegaram"),
            "{error}"
        );
        assert_eq!(server.asked().len(), 3);
    }

    #[test]
    fn a_total_that_does_not_match_the_concepts_fails() {
        // The last page has nine, not ten: 59 of the 60 declared.
        let codes = ids(59);
        let server = serve(ocl_answers(
            codes.iter().map(|id| concept(id)).collect(),
            60,
        ));
        let error = error_of(fetch_from(&server));
        assert!(
            error.contains("declara 60 conceitos e vieram 59"),
            "{error}"
        );
    }

    #[test]
    fn an_unknown_key_in_a_concept_or_in_its_extras_fails() {
        let mut concepts: Vec<Value> = ids(2).iter().map(|id| concept(id)).collect();
        concepts[1]["grupo"] = json!("x");
        let server = serve(ocl_answers(concepts, 2));
        let error = error_of(fetch_from(&server));
        assert!(
            error.contains("conceito 2 fora da forma esperada") && error.contains("grupo"),
            "{error}"
        );
        let mut concepts: Vec<Value> = ids(2).iter().map(|id| concept(id)).collect();
        concepts[0]["extras"]["situacao"] = json!("x");
        let server = serve(ocl_answers(concepts, 2));
        let error = error_of(fetch_from(&server));
        assert!(
            error.contains("conceito 1 fora da forma esperada") && error.contains("situacao"),
            "{error}"
        );
        // A key that is gone is as much a change as one that is new.
        let mut concepts: Vec<Value> = ids(2).iter().map(|id| concept(id)).collect();
        concepts[0]["extras"]
            .as_object_mut()
            .unwrap()
            .remove("fim_implantacao");
        let server = serve(ocl_answers(concepts, 2));
        let error = error_of(fetch_from(&server));
        assert!(error.contains("fim_implantacao"), "{error}");
    }

    #[test]
    fn a_repeated_code_fails() {
        let mut codes = ids(3);
        codes[2] = codes[0].clone();
        let server = serve(ocl_answers(codes.iter().map(|id| concept(id)).collect(), 3));
        let error = error_of(fetch_from(&server));
        assert!(
            error.contains("conceito 3 (40000000) repete um código"),
            "{error}"
        );
    }

    #[test]
    fn a_concept_out_of_the_shape_fails_with_its_own_reason() {
        let cases = [
            ("id", json!("4031642"), "8 dígitos"),
            ("id", json!("4031642A"), "8 dígitos"),
            ("source", json!("tuss-63"), "não da tuss-22"),
            ("display_name", json!("  "), "não tem nome"),
        ];
        for (key, value, reason) in cases {
            let mut concepts: Vec<Value> = ids(2).iter().map(|id| concept(id)).collect();
            concepts[0][key] = value;
            let server = serve(ocl_answers(concepts, 2));
            let error = error_of(fetch_from(&server));
            assert!(error.contains(reason), "{key}: {error}");
        }
        let dates = [
            ("inicio_vigencia", "13/02/2009"),
            ("inicio_vigencia", "-"),
            ("fim_vigencia", "2026-13-01"),
            ("fim_vigencia", "2026-1-1"),
            ("fim_implantacao", "-"),
        ];
        for (key, value) in dates {
            let mut concepts: Vec<Value> = ids(2).iter().map(|id| concept(id)).collect();
            concepts[0]["extras"][key] = json!(value);
            let server = serve(ocl_answers(concepts, 2));
            let error = error_of(fetch_from(&server));
            assert!(
                error.contains("fora do formato AAAA-MM-DD"),
                "{key} {value}: {error}"
            );
        }
    }

    #[test]
    fn fewer_concepts_than_the_minimum_fail() {
        let concepts: Vec<Value> = ids(3).iter().map(|id| concept(id)).collect();
        let server = serve(ocl_answers(concepts, 3));
        let output = scratch("minimum");
        let mut ocl = local(&client(), &server);
        ocl.minimum = 4;
        let error = error_of(fetch_concepts_from(
            &ocl,
            false,
            &output,
            &mut empty_manifest(),
            &mut empty_control(),
        ));
        assert!(error.contains("menos que os 4"), "{error}");
        // A refused table is not kept for `--reuse-sources` to find.
        assert!(!output.join("download-control.json").exists());
        assert_eq!(fs::read_dir(output.join("sources")).unwrap().count(), 0);
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn a_table_that_is_not_listed_or_has_no_total_fails() {
        for listing in [
            json!([{"Codigo": "tuss-45", "Total_sources": 7}]),
            json!([{"Codigo": TABLE}]),
            json!([{"Codigo": TABLE, "Total_sources": 0}]),
            json!([{"Codigo": TABLE, "Total_sources": "60"}]),
        ] {
            let server = serve(move |_, _| ok(listing.to_string()));
            let error = error_of(fetch_from(&server));
            assert!(error.contains(SOURCE), "{error}");
            assert_eq!(server.asked(), ["/source"]);
        }
    }

    #[test]
    fn more_pages_than_the_limit_fail_before_the_first_page() {
        let server = serve(|_, _| ok(json!([{"Codigo": TABLE, "Total_sources": 251}]).to_string()));
        let error = error_of(fetch_from(&server));
        assert!(
            error.contains("páginas") && error.contains("11 > 10"),
            "{error}"
        );
        assert_eq!(server.asked(), ["/source"]);
    }

    #[test]
    fn a_page_over_the_limit_fails_without_another_attempt() {
        let server = serve(|path, _| {
            if path == "/source" {
                return ok(json!([{"Codigo": TABLE, "Total_sources": 25}]).to_string());
            }
            ok(format!("[\"{}\"]", "x".repeat(OCL_PAGE_LIMIT as usize)))
        });
        let error = error_of(fetch_from(&server));
        assert!(
            error.contains("excede o teto") || error.contains("bytes declarados"),
            "{error}"
        );
        assert_eq!(server.asked().len(), 2);
    }

    #[test]
    fn the_pages_together_over_the_limit_fail() {
        let codes = ids(60);
        let server = serve(ocl_answers(
            codes.iter().map(|id| concept(id)).collect(),
            60,
        ));
        let output = scratch("together");
        let mut ocl = local(&client(), &server);
        // A page of 25 is about 4 KB here: two of them pass 5.000 bytes.
        ocl.caps.total = 5_000;
        let error = error_of(fetch_concepts_from(
            &ocl,
            false,
            &output,
            &mut empty_manifest(),
            &mut empty_control(),
        ));
        assert!(error.contains("bytes recebidos"), "{error}");
        assert_eq!(server.asked().len(), 3, "{:?}", server.asked());
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn another_host_is_refused_before_any_request() {
        let server = serve(|_, _| ok("[]".to_string()));
        let output = scratch("host");
        let mut ocl = Ocl::production(Box::leak(Box::new(client())));
        // The real check, pointed at a service that is not the OCL.
        ocl.base = server.base.clone();
        let error = error_of(fetch_concepts_from(
            &ocl,
            false,
            &output,
            &mut empty_manifest(),
            &mut empty_control(),
        ));
        assert!(
            error.contains("endereço fora do permitido") && error.contains(ANS_OCL_HOST),
            "{error}"
        );
        assert!(server.asked().is_empty());
        // And the real address passes the check it runs.
        let url = reqwest::Url::parse(&format!("{ANS_OCL}/source")).unwrap();
        assert!((ocl.check)(&url).is_ok());
        for other in [
            "http://consulta-ocl.apps.sa-1a.mendixcloud.com/rest",
            "https://consulta-ocl.apps.sa-1a.mendixcloud.com:8443/rest",
            "https://outro.mendixcloud.com/rest",
            "https://user@consulta-ocl.apps.sa-1a.mendixcloud.com/rest",
        ] {
            assert!(
                (ocl.check)(&reqwest::Url::parse(other).unwrap()).is_err(),
                "{other}"
            );
        }
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn a_temporary_failure_is_retried() {
        let codes = ids(2);
        let concepts: Vec<Value> = codes.iter().map(|id| concept(id)).collect();
        let answers = ocl_answers(concepts, 2);
        let server = serve(move |path, before| {
            if path.ends_with("page=1") && before == 0 {
                return Reply {
                    status: 503,
                    body: String::new(),
                    delay: Duration::ZERO,
                };
            }
            answers(path, before)
        });
        assert_eq!(fetch_from(&server).unwrap().len(), 2);
        assert_eq!(
            server
                .asked()
                .iter()
                .filter(|path| path.ends_with("page=1"))
                .count(),
            2
        );
    }

    #[test]
    fn a_failure_that_does_not_pass_is_given_up_after_four_attempts() {
        let server = serve(|path, _| {
            if path == "/source" {
                return ok(json!([{"Codigo": TABLE, "Total_sources": 25}]).to_string());
            }
            Reply {
                status: 503,
                body: String::new(),
                delay: Duration::ZERO,
            }
        });
        let error = error_of(fetch_from(&server));
        assert!(
            error.contains("Falha ao baixar ans_tuss22") && error.contains("4 tentativa(s)"),
            "{error}"
        );
        assert_eq!(server.asked().len(), 5);
        // An error that is not the service's (a 404) is not retried.
        let server = serve(|path, _| {
            if path == "/source" {
                return ok(json!([{"Codigo": TABLE, "Total_sources": 25}]).to_string());
            }
            Reply {
                status: 404,
                body: String::new(),
                delay: Duration::ZERO,
            }
        });
        let error = error_of(fetch_from(&server));
        assert!(error.contains("1 tentativa(s)"), "{error}");
        assert_eq!(server.asked().len(), 2);
    }

    #[test]
    fn the_whole_sequence_has_a_deadline_that_is_not_retried() {
        let codes = ids(60);
        let answers = ocl_answers(codes.iter().map(|id| concept(id)).collect(), 60);
        // Each answer takes 150 ms; the sequence is allowed 300 ms.
        let server = serve(move |path, before| {
            let mut reply = answers(path, before);
            reply.delay = Duration::from_millis(150);
            reply
        });
        let output = scratch("deadline");
        let mut ocl = local(&client(), &server);
        ocl.pacing.total = Duration::from_millis(300);
        let started = Instant::now();
        let error = error_of(fetch_concepts_from(
            &ocl,
            false,
            &output,
            &mut empty_manifest(),
            &mut empty_control(),
        ));
        assert!(
            error.contains("prazo total") && error.contains("lenta ou parada"),
            "{error}"
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(server.asked().len() < 4, "{:?}", server.asked());
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn the_table_is_preserved_and_reused_without_a_request() {
        let codes = ids(30);
        let concepts: Vec<Value> = codes.iter().map(|id| concept(id)).collect();
        let server = serve(ocl_answers(concepts, 30));
        let output = scratch("preserve");
        let mut control = empty_control();
        let mut manifest = empty_manifest();
        let first = fetch_concepts_from(
            &local(&client(), &server),
            true,
            &output,
            &mut manifest,
            &mut control,
        )
        .unwrap();
        // `--reuse-sources` with nothing preserved downloads.
        assert_eq!(server.asked().len(), 3);
        assert_eq!(control.files.len(), 1);
        assert_eq!(control.files[0].name, SOURCE);
        assert!(control.files[0].filename.ends_with(".json"));
        assert_eq!(control.files[0].url.as_deref(), Some(ANS_OCL_SOURCE));
        assert!(!manifest.sources[SOURCE].reused_from_disk);
        let kept: Value =
            serde_json::from_slice(&fs::read(output.join(&control.files[0].filename)).unwrap())
                .unwrap();
        assert_eq!(kept["total_sources"], 30);
        assert_eq!(kept["concepts"].as_array().unwrap().len(), 30);
        // The second run reads the file: no request, same concepts.
        let before = server.asked().len();
        let mut manifest = empty_manifest();
        let second = fetch_concepts_from(
            &local(&client(), &server),
            true,
            &output,
            &mut manifest,
            &mut control,
        )
        .unwrap();
        assert_eq!(server.asked().len(), before);
        assert_eq!(second, first);
        assert!(manifest.sources[SOURCE].reused_from_disk);
        assert_eq!(control.files.len(), 1);
        // Without `--reuse-sources` it downloads again, and the control has two.
        fetch_concepts_from(
            &local(&client(), &server),
            false,
            &output,
            &mut empty_manifest(),
            &mut control,
        )
        .unwrap();
        assert_eq!(server.asked().len(), before + 3);
        assert_eq!(control.files.len(), 2);
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn a_preserved_table_that_was_changed_or_is_misshapen_fails() {
        let codes = ids(3);
        let concepts: Vec<Value> = codes.iter().map(|id| concept(id)).collect();
        let server = serve(ocl_answers(concepts, 3));
        let output = scratch("changed");
        let mut control = empty_control();
        fetch_concepts_from(
            &local(&client(), &server),
            false,
            &output,
            &mut empty_manifest(),
            &mut control,
        )
        .unwrap();
        let path = output.join(&control.files[0].filename);
        let original = fs::read(&path).unwrap();
        // The SHA-256 of the file is what is checked.
        let mut changed = original.clone();
        changed[3] = b'X';
        fs::write(&path, changed).unwrap();
        let error = error_of(fetch_concepts_from(
            &local(&client(), &server),
            true,
            &output,
            &mut empty_manifest(),
            &mut control,
        ));
        assert!(error.contains("SHA-256 diverge"), "{error}");
        // The shape checks run on the preserved document too: a total that
        // does not match the concepts, with the hash of what is on disk.
        let wrong = json!({"total_sources": 9, "concepts": [concept("40000000")]}).to_string();
        let digest = {
            use sha2::{Digest, Sha256};
            Sha256::digest(wrong.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        };
        fs::write(&path, wrong).unwrap();
        control.files[0].sha256 = Some(digest);
        let mut ocl = local(&client(), &server);
        ocl.minimum = 1;
        let error = error_of(fetch_concepts_from(
            &ocl,
            true,
            &output,
            &mut empty_manifest(),
            &mut control,
        ));
        assert!(error.contains("declara 9 conceitos e vieram 1"), "{error}");
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn the_constants_agree_with_each_other() {
        assert_eq!(ANS_OCL_SOURCE, format!("{ANS_OCL}/concepts/{TABLE}"));
        assert!(ANS_OCL.starts_with(&format!("https://{ANS_OCL_HOST}/")));
        assert_eq!(download_limit(SOURCE), 8 * 1024 * 1024);
    }
}

#[cfg(test)]
mod reference_tests {
    use super::*;

    fn real() -> Categories {
        load_categories(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap()
    }

    /// The names the human approved on 2026-12-08, written apart from the file.
    const APPROVED: [(&str, &str); 35] = [
        ("1.01", "Consultas e acompanhamento"),
        ("2.01-2.02", "Procedimentos clínicos"),
        ("3.01", "Cirurgia de pele e tecido subcutâneo"),
        ("3.02", "Cirurgia de cabeça e pescoço"),
        ("3.03", "Cirurgia dos olhos"),
        ("3.04", "Cirurgia da orelha"),
        ("3.05", "Cirurgia do nariz e seios paranasais"),
        ("3.06", "Cirurgia da parede torácica e mama"),
        ("3.07", "Cirurgia musculoesquelética"),
        ("3.08", "Cirurgia do sistema respiratório e mediastino"),
        ("3.09", "Cirurgia cardiovascular"),
        ("3.10", "Cirurgia do aparelho digestivo"),
        ("3.11", "Cirurgia do sistema urinário"),
        ("3.12", "Cirurgia genital masculina"),
        ("3.13", "Cirurgia ginecológica e obstétrica"),
        ("3.14", "Neurocirurgia"),
        ("3.15", "Transplantes"),
        ("3.16", "Acupuntura, bloqueios e anestesia"),
        ("4.01", "Exames por especialidade"),
        ("4.02", "Endoscopia"),
        ("4.03", "Medicina laboratorial"),
        ("4.04", "Transfusão e imuno-hematologia"),
        ("4.05", "Genética"),
        ("4.06", "Anatomia patológica"),
        ("4.07", "Medicina nuclear"),
        ("4.08", "Radiologia"),
        ("4.09", "Ultrassonografia"),
        ("4.10", "Tomografia"),
        ("4.11", "Ressonância magnética"),
        ("4.12", "Radioterapia"),
        ("4.13", "Exames especializados"),
        ("4.14", "Testes funcionais e alérgicos"),
        ("4.15", "Exames diversos"),
        ("5", "Outros profissionais"),
        ("81-87", "Odontologia"),
    ];

    #[test]
    fn the_reference_has_the_categories_the_human_approved() {
        let categories = real();
        let found: Vec<(&str, &str)> = categories
            .categories()
            .iter()
            .map(|category| (category.code.as_str(), category.display.as_str()))
            .collect();
        assert_eq!(found, APPROVED);
        let areas: Vec<(&str, &str)> = categories
            .areas()
            .iter()
            .map(|area| (area.code.as_str(), area.display.as_str()))
            .collect();
        assert_eq!(
            areas,
            [
                ("medical", "Médica"),
                ("other_professionals", "Outros profissionais"),
                ("dental", "Odontológica")
            ]
        );
        assert!(categories.exam_other_provisional);
        assert_eq!(categories.sources.len(), 3);
    }

    /// (code, area, category, exam) of the cases of the brief and of the plan.
    #[test]
    fn the_cases_of_the_brief_are_classified() {
        let categories = real();
        let cases = [
            ("40316424", "medical", "4.03", true),
            ("40301222", "medical", "4.03", true),
            ("40808122", "medical", "4.08", true),
            ("40808130", "medical", "4.08", true),
            ("40808149", "medical", "4.08", true),
            ("30205034", "medical", "3.02", false),
            ("40710041", "medical", "4.07", false),
            ("40814017", "medical", "4.08", false),
            ("20102038", "medical", "2.01-2.02", true),
            ("20201010", "medical", "2.01-2.02", false),
            ("10101012", "medical", "1.01", false),
            ("81000421", "dental", "81-87", true),
            ("87000000", "dental", "81-87", true),
            ("50000462", "other_professionals", "5", false),
        ];
        for (code, area, category, exam) in cases {
            let found = categories
                .classify(code)
                .unwrap_or_else(|| panic!("{code}"));
            assert_eq!(
                (
                    found.area.code.as_str(),
                    found.category.code.as_str(),
                    found.exam
                ),
                (area, category, exam),
                "{code}"
            );
            assert_eq!(found.unknown_subgroup, None, "{code}");
        }
    }

    #[test]
    fn the_subgroups_that_are_not_exams_are_the_ones_of_the_plan() {
        let categories = real();
        assert_eq!(categories.subgroups.len(), 252);
        let not_exam_cap4: Vec<&str> = categories
            .subgroups
            .values()
            .filter(|subgroup| subgroup.prefix.starts_with('4') && !subgroup.exam)
            .map(|subgroup| subgroup.prefix.as_str())
            .collect();
        assert_eq!(
            not_exam_cap4,
            [
                "40202", "40401", "40402", "40403", "40404", "40499", "40710", "40813", "40814",
                "40902", "41002", "41102", "41203", "41204", "41205", "41206"
            ]
        );
        let exams_outside_cap4: Vec<&str> = categories
            .subgroups
            .values()
            .filter(|subgroup| !subgroup.prefix.starts_with('4') && subgroup.exam)
            .map(|subgroup| subgroup.prefix.as_str())
            .collect();
        assert_eq!(exams_outside_cap4, ["20102"]);
        let inferred: Vec<&str> = categories
            .subgroups
            .values()
            .filter(|subgroup| subgroup.inferred)
            .map(|subgroup| subgroup.prefix.as_str())
            .collect();
        assert_eq!(
            inferred,
            [
                "30102", "31603", "40325", "40602", "40903", "41003", "41103"
            ]
        );
    }

    #[test]
    fn a_subgroup_the_reference_does_not_know_is_published_as_not_an_exam() {
        let categories = real();
        // 4.03.99 is not in the structure: the category is the group's.
        let found = categories.classify("40399001").unwrap();
        assert_eq!(found.category.code, "4.03");
        assert!(!found.exam);
        assert_eq!(found.unknown_subgroup.as_deref(), Some("40399"));
        assert!(!found.inferred_subgroup);
        let inferred = categories.classify("40325012").unwrap();
        assert!(inferred.exam && inferred.inferred_subgroup);
    }

    #[test]
    fn a_group_nothing_starts_is_not_classified() {
        let categories = real();
        for code in [
            "88000000", "60000000", "41600000", "31700000", "90000000", "10201010",
        ] {
            assert!(categories.classify(code).is_none(), "{code}");
        }
    }

    /// A reference that is valid, as a document to be broken.
    fn valid() -> Value {
        json!({
            "schema_version": 1,
            "sources": [{"id": "a", "kind": "primary", "title": "t", "url": "u", "accessed_at": "2026-12-08"}],
            "areas": [
                {"code": "medical", "display": "Médica", "digits": ["1", "4"]},
                {"code": "dental", "display": "Odontológica", "digits": ["8"]}
            ],
            "categories": [
                {"code": "1.01", "display": "Consultas", "prefixes": ["101"]},
                {"code": "4.03", "display": "Laboratório", "prefixes": ["403"]},
                {"code": "81-82", "display": "Odontologia", "prefixes": ["81", "82"]}
            ],
            "subgroups": [
                {"prefix": "10101", "exam": false, "inferred": false},
                {"prefix": "40301", "exam": true, "inferred": false}
            ],
            "exam_prefixes_other": {"prefixes": ["81", "82"], "provisional": true}
        })
    }

    fn refused(document: Value) -> String {
        parse_categories(&document.to_string())
            .expect_err("expected an error")
            .to_string()
    }

    #[test]
    fn a_valid_reference_is_read() {
        let categories = parse_categories(&valid().to_string()).unwrap();
        assert_eq!(categories.categories().len(), 3);
        assert!(categories.classify("40301001").unwrap().exam);
        assert!(categories.classify("82000001").unwrap().exam);
    }

    #[test]
    fn the_schema_version_must_be_one() {
        let mut document = valid();
        document["schema_version"] = json!(2);
        assert!(refused(document).contains("schema_version 2"));
    }

    #[test]
    fn an_unknown_key_is_refused() {
        let mut document = valid();
        document["categories"][0]["name"] = json!("x");
        assert!(refused(document).contains("name"));
        let mut document = valid();
        document["extra"] = json!(1);
        assert!(refused(document).contains("extra"));
    }

    #[test]
    fn the_sources_follow_the_rules_of_the_legend() {
        let mut document = valid();
        document["sources"][0]["kind"] = json!("official");
        assert!(refused(document).contains("tipo desconhecido"));
        let mut document = valid();
        let copy = document["sources"][0].clone();
        document["sources"].as_array_mut().unwrap().push(copy);
        assert!(refused(document).contains("fonte a repetida"));
    }

    #[test]
    fn the_prefixes_are_unique_and_do_not_overlap() {
        for (first, second) in [("101", "101"), ("101", "1010"), ("10", "101")] {
            let mut document = valid();
            document["categories"][0]["prefixes"] = json!([first]);
            document["categories"][1]["prefixes"] = json!([second]);
            document["categories"][1]["code"] = json!("1.02");
            document["subgroups"] = json!([]);
            let error = refused(document);
            assert!(error.contains("se sobrepõem"), "{first} {second}: {error}");
        }
        // Inside one category too.
        let mut document = valid();
        document["categories"][2]["prefixes"] = json!(["81", "81"]);
        assert!(refused(document).contains("se sobrepõem"));
    }

    #[test]
    fn a_category_needs_an_area_and_only_one() {
        let mut document = valid();
        document["categories"][0]["prefixes"] = json!(["901"]);
        let error = refused(document);
        assert!(error.contains("categoria 1.01 sem área"), "{error}");
        let mut document = valid();
        document["categories"][2]["prefixes"] = json!(["81", "401"]);
        document["categories"][1]["prefixes"] = json!(["402"]);
        let error = refused(document);
        assert!(error.contains("mais de uma área"), "{error}");
        let mut document = valid();
        document["categories"][0]["prefixes"] = json!([]);
        assert!(refused(document).contains("sem prefixos"));
        let mut document = valid();
        document["categories"][0]["prefixes"] = json!(["1a1"]);
        assert!(refused(document).contains("prefixo inválido"));
    }

    #[test]
    fn the_codes_of_categories_and_areas_do_not_repeat() {
        let mut document = valid();
        document["categories"][1]["code"] = json!("1.01");
        assert!(refused(document).contains("categoria 1.01 repetida"));
        let mut document = valid();
        document["areas"][1]["code"] = json!("medical");
        assert!(refused(document).contains("área medical repetida"));
        let mut document = valid();
        document["areas"][1]["digits"] = json!(["8", "4"]);
        assert!(refused(document).contains("dígito 4 em mais de uma área"));
        let mut document = valid();
        document["categories"][0]["display"] = json!(" ");
        assert!(refused(document).contains("sem nome"));
    }

    #[test]
    fn the_subgroups_are_five_digits_of_the_first_chapters_with_a_category() {
        for (prefix, reason) in [
            ("1010", "fora do formato"),
            ("101011", "fora do formato"),
            ("8100a", "fora do formato"),
            ("81000", "fora do formato"),
            ("10201", "sem categoria"),
            ("10101", "repetido"),
        ] {
            let mut document = valid();
            document["subgroups"]
                .as_array_mut()
                .unwrap()
                .push(json!({"prefix": prefix, "exam": false, "inferred": false}));
            let error = refused(document);
            assert!(error.contains(reason), "{prefix}: {error}");
        }
        let mut document = valid();
        document["subgroups"][0]["exam"] = json!("yes");
        assert!(refused(document).contains("invalid type"));
    }

    #[test]
    fn the_exam_prefixes_of_the_other_chapters_have_a_category() {
        let mut document = valid();
        document["exam_prefixes_other"]["prefixes"] = json!(["83"]);
        assert!(refused(document).contains("sem categoria"));
        let mut document = valid();
        document["exam_prefixes_other"]["prefixes"] = json!(["403"]);
        assert!(refused(document).contains("inválido para os capítulos 5"));
        let mut document = valid();
        document["exam_prefixes_other"]["prefixes"] = json!(["81", "81"]);
        assert!(refused(document).contains("repetido"));
    }

    #[test]
    fn a_missing_file_fails_alone() {
        let error = load_categories(Path::new("/nonexistent-root"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("ilegíveis"), "{error}");
    }
}
