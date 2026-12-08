use crate::log_text::log_text;
use crate::output::write_atomic;
use crate::source_limits::{
    CMED_PAGE_LIMIT, DISCOVERY_LIMIT, HTML_PAGE_LIMIT, HTML_PARSE_LIMIT, LimitExceeded,
    bounded_text, download_limit, parse_html,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{BufReader, Cursor, Read, Write},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

pub const MED_CONSULT: &str =
    "https://dados.anvisa.gov.br/dados/CONSULTAS/PRODUTOS/TA_CONSULTA_MEDICAMENTOS.CSV";
pub const COSMETICS: &str =
    "https://dados.anvisa.gov.br/dados/CONSULTAS/PRODUTOS/TA_CONSULTA_COSMETICOS.CSV";
pub const CANNABIS: &str =
    "https://dados.anvisa.gov.br/dados/CONSULTAS/PRODUTOS/TA_CONSULTA_PRODUTOS_CANNABIS.CSV";
pub const PORTARIA: &str = "https://anvisalegis.datalegis.net/action/ActionDatalegis.php?acao=abrirTextoAto&cod_menu=8542&cod_modulo=310&link=S&numeroAto=00000344&orgao=SVS%2FMS&seqAto=000&tipo=POR&valorAno=1998";
pub const SIGTAP: &str = "https://api.github.com/repos/RenatoKR/SIGTAP/contents/tabelas?ref=main";
pub const DCB_COLLECTION: &str =
    "https://bibliotecadigital.anvisa.gov.br/jspui/handle/anvisa/11933";
pub const ANS: &str = "https://www.gov.br/ans/pt-br/arquivos/assuntos/prestadores/padrao-para-troca-de-informacao-de-saude-suplementar-tiss/padrao-tiss-tabelas-relacionadas/padraotiss_mapeamento_tuss_sigtap.zip";

/// The deaths tables of the SIM (DATASUS), with the CID-10 CNV tables of 2019
/// in `tabdo/`. FTP only (ADR 0010).
pub const CID10_SIM: &str =
    "ftp://ftp.datasus.gov.br/dissemin/publicos/SIM/CID10/TAB/OBITOS_CID10_TAB.zip";
/// The CID-10 tables of 2008 in CSV (DATASUS). It answers on HTTP only: HTTPS
/// refuses the connection (ADR 0010).
pub const CID10_DATASUS_2008: &str =
    "http://www2.datasus.gov.br/cid10/V2008/downloads/CID10CSV.zip";

/// The OCL service of the ANS, where the TUSS tables are published (ADR 0011).
pub const ANS_OCL: &str = "https://consulta-ocl.apps.sa-1a.mendixcloud.com/rest/oclservice/ANS";
/// The TUSS 22 (procedures) in the OCL of the ANS: what the preserved source
/// records as its origin (the pages are `?page=N` of it).
pub const ANS_OCL_SOURCE: &str =
    "https://consulta-ocl.apps.sa-1a.mendixcloud.com/rest/oclservice/ANS/concepts/tuss-22";
/// The only host the OCL requests may have.
pub const ANS_OCL_HOST: &str = "consulta-ocl.apps.sa-1a.mendixcloud.com";

/// The page of the CMED where the lists of prices are published; the PMC list
/// is found there (ADR 0006).
pub const CMED_PRICE_LISTS_PAGE: &str =
    "https://www.gov.br/anvisa/pt-br/assuntos/medicamentos/cmed/precos";
/// The only host the page of the CMED and the PMC list may have.
pub const GOV_BR_HOST: &str = "www.gov.br";

/// The only host the DCB collection, its items and its spreadsheet may have.
pub const DCB_HOST: &str = "bibliotecadigital.anvisa.gov.br";
/// The only host of the SIGTAP ZIP: `download_url` of the GitHub contents API
/// is `raw.githubusercontent.com` for the files of the repository.
pub const SIGTAP_DOWNLOAD_HOST: &str = "raw.githubusercontent.com";

#[derive(Serialize)]
pub struct SourceInfo {
    pub url: String,
    pub sha256: String,
    pub bytes: usize,
    pub download_elapsed_ms: u128,
    pub reused_from_disk: bool,
}
#[derive(Serialize)]
pub struct Manifest {
    pub schema_version: u8,
    pub generated_at: String,
    pub sources: std::collections::BTreeMap<String, SourceInfo>,
    pub counts: std::collections::BTreeMap<String, usize>,
    pub timings_ms: std::collections::BTreeMap<String, u128>,
    pub total_elapsed_ms: u128,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub catalog_errors: std::collections::BTreeMap<String, String>,
}
#[derive(Serialize, Deserialize)]
pub struct DownloadControl {
    pub schema_version: u8,
    pub files: Vec<DownloadedFile>,
}
#[derive(Serialize, Deserialize)]
pub struct DownloadedFile {
    pub name: String,
    pub filename: String,
    pub downloaded_at: String,
    /// Still written because older binaries require it; the SHA-256 is what
    /// the reuse validates when it exists.
    pub sha1: String,
    /// Absent in entries written before ADR 0005.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// Where the file came from. Absent in entries written before ADR 0005.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Deserialize)]
struct GitHubDirectoryEntry {
    name: String,
    download_url: Option<String>,
}

pub fn latest_sigtap_url(
    client: &reqwest::blocking::Client,
) -> Result<String, Box<dyn std::error::Error>> {
    let response = client.get(SIGTAP).send()?.error_for_status()?;
    let body = bounded_text(response, DISCOVERY_LIMIT, "sigtap (listagem do GitHub)")?;
    let entries: Vec<GitHubDirectoryEntry> = serde_json::from_str(&body)?;
    let latest = entries
        .into_iter()
        .filter(|entry| entry.name.starts_with("TabelaUnificada_") && entry.name.ends_with(".zip"))
        .max_by(|left, right| left.name.cmp(&right.name))
        .ok_or("Nenhum ZIP TabelaUnificada encontrado no diretório SIGTAP")?;
    let url = latest
        .download_url
        .ok_or_else(|| format!("GitHub não informou URL para {}", log_text(&latest.name)))?;
    let url = sigtap_download_url(&url)?;
    eprintln!("ZIP SIGTAP mais recente: {}", log_text(&latest.name));
    Ok(url)
}

/// The `download_url` of the GitHub API as the URL that is requested, recorded
/// and printed: parsed (which drops tabs and line feeds and percent-encodes
/// control and bidirectional characters) and held to the allowed host.
fn sigtap_download_url(raw: &str) -> Result<String, Box<dyn std::error::Error>> {
    let url = reqwest::Url::parse(raw).map_err(|error| {
        format!(
            "download_url do SIGTAP inválida ({error}): {}",
            log_text(raw)
        )
    })?;
    check_source_url(&url, SIGTAP_DOWNLOAD_HOST, "download_url do SIGTAP")?;
    Ok(url.into())
}

/// The link of the DCB spreadsheet among the `(text, href)` links of an item
/// page: the first whose text or address names an `.xlsx`. An `.xls` is not
/// taken (it is saved as `.xlsx` and only XLSX is read).
fn spreadsheet_link(links: impl IntoIterator<Item = (String, String)>) -> Option<String> {
    links.into_iter().find_map(|(text, href)| {
        let label = format!("{text} {href}").to_lowercase();
        label.contains(".xlsx").then_some(href)
    })
}

/// Whether a redirect from the request for `original` to `next` may be
/// followed, `hops` redirects having been followed already.
fn redirect_allowed(original: &reqwest::Url, next: &reqwest::Url, hops: usize) -> bool {
    hops < 10
        && next.scheme() == "https"
        && next.host_str() == original.host_str()
        && next.port_or_known_default() == original.port_or_known_default()
        && next.username().is_empty()
        && next.password().is_none()
}

/// Redirects are followed only to `https`, to the host and port of the
/// address that was asked for, and at most ten times.
pub fn redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        // `previous` starts with the address that was asked for.
        let followed = attempt.previous().len().saturating_sub(1);
        let allowed = attempt
            .previous()
            .first()
            .is_some_and(|original| redirect_allowed(original, attempt.url(), followed));
        if allowed {
            attempt.follow()
        } else {
            // An error, not `stop`: the body of the redirect is not a source.
            let message = format!(
                "redirecionamento de {} para {} recusado (só https, no mesmo host e porta, até 10 saltos)",
                log_text(attempt.previous().first().map_or("", |url| url.as_str())),
                log_text(attempt.url().as_str())
            );
            attempt.error(message)
        }
    })
}

pub fn latest_dcb_url(
    client: &reqwest::blocking::Client,
) -> Result<String, Box<dyn std::error::Error>> {
    let collection_url = reqwest::Url::parse(DCB_COLLECTION)?;
    let collection_html = bounded_text(
        client
            .get(collection_url.clone())
            .send()?
            .error_for_status()?,
        HTML_PAGE_LIMIT,
        "dcb (página da coleção)",
    )?;
    let document = parse_html(
        &collection_html,
        "dcb (página da coleção)",
        HTML_PARSE_LIMIT,
    )?;
    let item_selector = scraper::Selector::parse("a[href*='/handle/anvisa/']")?;
    let item_url = document
        .select(&item_selector)
        .find_map(|link| {
            let title = link.text().collect::<String>().to_uppercase();
            if !title.contains("VIGENTE") {
                return None;
            }
            link.value()
                .attr("href")
                .and_then(|href| collection_url.join(href).ok())
        })
        .ok_or("A coleção DCB não apresentou item marcado como vigente")?;
    check_source_url(&item_url, DCB_HOST, "item vigente da coleção DCB")?;
    let item_html = bounded_text(
        client.get(item_url.clone()).send()?.error_for_status()?,
        HTML_PAGE_LIMIT,
        "dcb (página do item)",
    )?;
    let document = parse_html(&item_html, "dcb (página do item)", HTML_PARSE_LIMIT)?;
    let file_selector = scraper::Selector::parse("a[href*='/bitstream/anvisa/']")?;
    let href = spreadsheet_link(document.select(&file_selector).filter_map(|link| {
        let href = link.value().attr("href")?.to_owned();
        Some((link.text().collect::<String>(), href))
    }))
    .ok_or("O item vigente da coleção DCB não apresentou planilha XLSX")?;
    let file_url = item_url.join(&href)?;
    check_source_url(&file_url, DCB_HOST, "planilha DCB")?;
    eprintln!("Planilha DCB vigente: {file_url}");
    Ok(file_url.into())
}

/// The folder of the page of the CMED where the lists of prices are kept: a
/// link to a list has to be in it.
const CMED_PRICE_LISTS_FOLDER: &str = "/anvisa/pt-br/assuntos/medicamentos/cmed/precos/";

/// What [`pmc_link`] found.
#[derive(Debug)]
struct PmcLinks {
    /// The newest list, if any link is acceptable.
    latest: Option<reqwest::Url>,
    /// How many links named like a list were left out (host, folder or date).
    ignored: usize,
}

/// The link of the newest PMC list among the `href`s of the page of the CMED,
/// resolved against `page`: the one whose path ends in
/// `lista_pmc_<8 digits>_<digits>.xlsx`, followed or not by `/@@download/file`
/// (capitals do not matter), with the latest date and then the latest stamp.
/// The PMVG list and any other file do not match. A link named like a list is
/// left out, and counted, unless it is `https` on [`GOV_BR_HOST`] (no
/// credentials, no port), in [`CMED_PRICE_LISTS_FOLDER`] once the dot segments
/// are resolved, and its 8 digits are a calendar date that is not after `today`:
/// a link that is not acceptable never hides an older one that is.
fn pmc_link(
    page: &reqwest::Url,
    hrefs: impl IntoIterator<Item = String>,
    today: chrono::NaiveDate,
) -> Result<PmcLinks, Box<dyn std::error::Error>> {
    let pattern = regex::Regex::new(r"(?i)/lista_pmc_(\d{8})_(\d+)\.xlsx(?:/@@download/file)?$")?;
    let mut links = PmcLinks {
        latest: None,
        ignored: 0,
    };
    let mut best: Option<(u32, u128)> = None;
    for href in hrefs {
        let Ok(url) = page.join(&href) else { continue };
        let Some(found) = pattern.captures(url.path()) else {
            continue;
        };
        let date = found[1].parse::<u32>().ok().filter(|date| {
            chrono::NaiveDate::from_ymd_opt((date / 10_000) as i32, date / 100 % 100, date % 100)
                .is_some_and(|day| day <= today)
        });
        let (Some(date), Ok(stamp)) = (date, found[2].parse::<u128>()) else {
            links.ignored += 1;
            continue;
        };
        if check_source_url(&url, GOV_BR_HOST, "lista PMC da CMED").is_err()
            || !url.path().starts_with(CMED_PRICE_LISTS_FOLDER)
        {
            links.ignored += 1;
            continue;
        }
        if best.is_none_or(|best| (date, stamp) > best) {
            best = Some((date, stamp));
            links.latest = Some(url);
        }
    }
    Ok(links)
}

/// The URL of the newest PMC list on the HTML of the page of the CMED.
fn cmed_pmc_url_in(
    html: &str,
    today: chrono::NaiveDate,
) -> Result<String, Box<dyn std::error::Error>> {
    let page = reqwest::Url::parse(CMED_PRICE_LISTS_PAGE)?;
    let document = parse_html(html, "medicines_pmc (página da CMED)", HTML_PARSE_LIMIT)?;
    let selector = scraper::Selector::parse("a[href]")?;
    let hrefs = document
        .select(&selector)
        .filter_map(|link| link.value().attr("href").map(str::to_owned))
        .collect::<Vec<_>>();
    let links = pmc_link(&page, hrefs, today)?;
    if links.ignored > 0 {
        eprintln!(
            "Página da CMED: {} links de lista PMC ignorados (outro endereço, outra pasta ou data inválida ou futura)",
            links.ignored
        );
    }
    let url = links
        .latest
        .ok_or("A página da CMED não apresentou a lista PMC (lista_pmc_*.xlsx)")?;
    Ok(url.into())
}

/// Finds the link of the newest PMC list on the page of the CMED.
pub fn latest_cmed_pmc_url(
    client: &reqwest::blocking::Client,
) -> Result<String, Box<dyn std::error::Error>> {
    let response = client
        .get(CMED_PRICE_LISTS_PAGE)
        .send()?
        .error_for_status()?;
    let html = bounded_text(response, CMED_PAGE_LIMIT, "medicines_pmc (página da CMED)")?;
    let url = cmed_pmc_url_in(&html, Utc::now().date_naive())?;
    eprintln!("Lista PMC vigente: {}", log_text(&url));
    Ok(url)
}

pub fn fetch(
    client: &reqwest::blocking::Client,
    name: &str,
    url: &str,
    reuse_sources: bool,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let path = fetch_file(
        client,
        name,
        url,
        reuse_sources,
        output,
        manifest,
        download_control,
    )?;
    Ok(fs::read(path)?)
}

/// Fails unless `url` is `https` on exactly `host`, with no credentials and no
/// other port. Checked before a link found in a page is requested.
pub fn check_source_url(
    url: &reqwest::Url,
    host: &str,
    what: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let allowed = url.scheme() == "https"
        && url.host_str() == Some(host)
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none();
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "{what}: endereço fora do permitido (esperado https://{host}): {}",
            log_text(url.as_str())
        )
        .into())
    }
}

/// The latest control entry of `name` and the path of its file. The file name
/// must be exactly `sources/<file>`: an absolute path, `..`, another folder or
/// a sub-folder is an error, never "absent", so a doctored control cannot make
/// the reuse hash or read a file outside the preserved sources. The check is
/// lexical (symbolic links inside `sources/` are followed): the output folder is
/// trusted (ADR 0005). The file may not exist.
fn resolve_preserved<'a>(
    download_control: &'a DownloadControl,
    output: &Path,
    name: &str,
) -> Result<Option<(&'a DownloadedFile, PathBuf)>, Box<dyn std::error::Error>> {
    let Some(saved) = download_control
        .files
        .iter()
        .rev()
        .find(|entry| entry.name == name)
    else {
        return Ok(None);
    };
    let invalid = || {
        format!(
            "download-control.json: caminho inválido para {}: {} (esperado sources/<arquivo>)",
            log_text(name),
            log_text(&saved.filename)
        )
    };
    let mut components = Path::new(&saved.filename).components();
    let file = match (components.next(), components.next(), components.next()) {
        (Some(Component::Normal(folder)), Some(Component::Normal(file)), None)
            if folder == "sources" =>
        {
            file.to_str().ok_or_else(invalid)?
        }
        _ => return Err(invalid().into()),
    };
    // Rejects spellings that components() flattens, such as `sources/./a`.
    if saved.filename != format!("sources/{file}") {
        return Err(invalid().into());
    }
    Ok(Some((saved, output.join("sources").join(file))))
}

/// True when `--reuse-sources` would reuse the file for `name`: the latest
/// control entry with that name exists and its file is still on disk. The
/// hash is validated later, by `fetch_file`. An invalid file name in the
/// control is an error.
pub fn has_preserved_source(
    download_control: &DownloadControl,
    output: &Path,
    name: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
    Ok(resolve_preserved(download_control, output, name)?.is_some_and(|(_, path)| path.exists()))
}

pub fn fetch_file(
    client: &reqwest::blocking::Client,
    name: &str,
    url: &str,
    reuse_sources: bool,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    fetch_file_limited(
        client,
        name,
        url,
        download_limit(name),
        reuse_sources,
        output,
        manifest,
        download_control,
    )
}

/// `fetch_file` with an explicit limit of bytes, for the download and for the
/// reuse. Tests use small limits.
#[allow(clippy::too_many_arguments)]
fn fetch_file_limited(
    client: &reqwest::blocking::Client,
    name: &str,
    url: &str,
    limit: u64,
    reuse_sources: bool,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if reuse_sources {
        if let Some((saved, path)) = resolve_preserved(download_control, output, name)? {
            if path.exists() {
                // `metadata` follows symbolic links, like `File::open`.
                let size = fs::metadata(&path)?.len();
                if size > limit {
                    return Err(LimitExceeded::download(
                        name,
                        "bytes da fonte preservada",
                        size,
                        limit,
                    )
                    .into());
                }
                let digest = hash_source(BufReader::new(File::open(&path)?), None, name, limit)?;
                let validated = match &saved.sha256 {
                    Some(expected) => {
                        if !digest.sha256.eq_ignore_ascii_case(expected) {
                            return Err(format!(
                                "SHA-256 diverge para a fonte preservada {name}: {}",
                                log_text(&saved.filename)
                            )
                            .into());
                        }
                        "SHA-256"
                    }
                    None => {
                        if digest.sha1 != saved.sha1 {
                            return Err(format!(
                                "SHA-1 diverge para a fonte preservada {name}: {}",
                                log_text(&saved.filename)
                            )
                            .into());
                        }
                        "SHA-1"
                    }
                };
                eprintln!(
                    "Reutilizando {name}: {} ({} bytes, {validated} validado)",
                    log_text(&saved.filename),
                    digest.bytes
                );
                manifest.sources.insert(
                    name.into(),
                    SourceInfo {
                        // The origin the file was downloaded from, when the
                        // control recorded it; entries from before ADR 0005
                        // keep the requested URL.
                        url: saved.url.clone().unwrap_or_else(|| url.into()),
                        sha256: digest.sha256,
                        bytes: digest.bytes,
                        download_elapsed_ms: 0,
                        reused_from_disk: true,
                    },
                );
                return Ok(path);
            }
            eprintln!("Fonte preservada ausente ({name}); baixando novamente");
        }
    }
    let started = Instant::now();
    eprintln!("Baixando {name}: {url}");
    let downloaded_at = Utc::now();
    let extension = match name {
        "portaria_344" => "html",
        "sigtap" | "ans_tuss_sigtap" | "cid10_sim" | "cid10_datasus_2008" => "zip",
        "dcb" | "medicines_pmc" => "xlsx",
        _ => "csv",
    };
    let filename = format!(
        "sources/{}-{}.{}",
        name,
        downloaded_at.format("%Y%m%dT%H%M%S%.3fZ"),
        extension
    );
    let path = output.join(&filename);
    let mut temporary_name = path.as_os_str().to_os_string();
    temporary_name.push(".tmp");
    let temporary_path = PathBuf::from(temporary_name);
    let mut attempt = 0;
    let (digest, final_url) = loop {
        attempt += 1;
        let result = (|| {
            if url.starts_with("ftp://") {
                let bytes = crate::ftp::download(name, url, limit)?;
                let mut file = File::create(&temporary_path)?;
                let digest = hash_source(Cursor::new(bytes), Some(&mut file), name, limit)?;
                file.sync_all()?;
                drop(file);
                fs::rename(&temporary_path, &path)?;
                return Ok::<_, Box<dyn std::error::Error>>((digest, url.to_string()));
            }
            let response = client.get(url).send()?.error_for_status()?;
            // Where the bytes came from after the redirects.
            let final_url = response.url().to_string();
            if let Some(declared) = response.content_length().filter(|length| *length > limit) {
                return Err(LimitExceeded::download(
                    name,
                    "bytes declarados (Content-Length)",
                    declared,
                    limit,
                )
                .into());
            }
            let mut file = File::create(&temporary_path)?;
            let digest = hash_source(response, Some(&mut file), name, limit)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary_path, &path)?;
            Ok::<_, Box<dyn std::error::Error>>((digest, final_url))
        })();
        match result {
            Ok(downloaded) => break downloaded,
            Err(error) => {
                let _ = fs::remove_file(&temporary_path);
                // A limit is a property of the source: trying again cannot help.
                if error.is::<LimitExceeded>() {
                    return Err(error);
                }
                // So is a redirect the policy refused; the reason is the
                // source of the error.
                if let Some(refused) = error
                    .downcast_ref::<reqwest::Error>()
                    .filter(|error| error.is_redirect())
                {
                    let reason = std::error::Error::source(refused)
                        .map(|source| source.to_string())
                        .unwrap_or_default();
                    return Err(format!("Falha ao baixar {name}: {reason}").into());
                }
                if attempt >= 4 || !retryable_download_error(error.as_ref()) {
                    return Err(format!(
                        "Falha ao baixar {name} ({url}) após {attempt} tentativa(s): {error:?}"
                    )
                    .into());
                }
                let delay = Duration::from_secs(1 << (attempt - 1));
                eprintln!(
                    "Download de {name} interrompido na tentativa {attempt}/4: {error:?}. Nova tentativa em {}s",
                    delay.as_secs()
                );
                std::thread::sleep(delay);
            }
        }
    };
    let elapsed = started.elapsed().as_millis();
    download_control.files.push(DownloadedFile {
        name: name.into(),
        filename,
        downloaded_at: downloaded_at.to_rfc3339(),
        sha1: digest.sha1,
        sha256: Some(digest.sha256.clone()),
        url: Some(final_url.clone()),
    });
    write_atomic(
        &output.join("download-control.json"),
        &serde_json::to_vec_pretty(download_control)?,
    )?;
    eprintln!(
        "Recebido e preservado {name}: {} bytes em {:.3}s, sha256 {}",
        digest.bytes,
        elapsed as f64 / 1000.0,
        digest.sha256
    );
    manifest.sources.insert(
        name.into(),
        SourceInfo {
            url: final_url,
            sha256: digest.sha256,
            bytes: digest.bytes,
            download_elapsed_ms: elapsed,
            reused_from_disk: false,
        },
    );
    Ok(path)
}

/// Preserves a dynamically generated source file and records it in the same
/// controls used by ordinary downloads. The supplied URL should identify the
/// stable source page because temporary export URLs expire after each run.
pub fn save_source_bytes(
    name: &str,
    extension: &str,
    source_url: &str,
    bytes: &[u8],
    download_elapsed_ms: u128,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let limit = download_limit(name);
    if bytes.len() as u64 > limit {
        return Err(
            LimitExceeded::download(name, "bytes da fonte", bytes.len() as u64, limit).into(),
        );
    }
    let downloaded_at = Utc::now();
    let filename = format!(
        "sources/{}-{}.{}",
        name,
        downloaded_at.format("%Y%m%dT%H%M%S%.3fZ"),
        extension
    );
    let path = output.join(&filename);
    write_atomic(&path, bytes)?;
    let digest = hash_source(std::io::Cursor::new(bytes), None, name, limit)?;
    download_control.files.push(DownloadedFile {
        name: name.into(),
        filename,
        downloaded_at: downloaded_at.to_rfc3339(),
        sha1: digest.sha1,
        sha256: Some(digest.sha256.clone()),
        url: Some(source_url.into()),
    });
    write_atomic(
        &output.join("download-control.json"),
        &serde_json::to_vec_pretty(download_control)?,
    )?;
    manifest.sources.insert(
        name.into(),
        SourceInfo {
            url: source_url.into(),
            sha256: digest.sha256.clone(),
            bytes: digest.bytes,
            download_elapsed_ms,
            reused_from_disk: false,
        },
    );
    eprintln!(
        "Recebido e preservado {name}: {} bytes, sha256 {}",
        digest.bytes, digest.sha256
    );
    Ok(path)
}

pub(crate) fn retryable_download_error(error: &(dyn std::error::Error + 'static)) -> bool {
    if let Some(error) = error.downcast_ref::<reqwest::Error>() {
        if let Some(status) = error.status() {
            return matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504);
        }
        return error.is_timeout() || error.is_connect() || error.is_request() || error.is_body();
    }
    if let Some(error) = error.downcast_ref::<std::io::Error>() {
        if matches!(
            error.kind(),
            std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::UnexpectedEof
                | std::io::ErrorKind::TimedOut
                // What the FTP download reports: a read timeout is
                // `WouldBlock` on Unix, and a server that is down refuses.
                | std::io::ErrorKind::WouldBlock
                | std::io::ErrorKind::ConnectionRefused
        ) {
            return true;
        }
        if let Some(inner) = error.get_ref() {
            return retryable_download_error(inner);
        }
    }
    error.source().is_some_and(retryable_download_error)
}

struct SourceDigest {
    bytes: usize,
    sha1: String,
    sha256: String,
}

/// Hashes `reader` while copying it to `copy`, and stops with a
/// `LimitExceeded` as soon as it has read more than `limit` bytes.
fn hash_source(
    mut reader: impl Read,
    mut copy: Option<&mut File>,
    source: &str,
    limit: u64,
) -> Result<SourceDigest, Box<dyn std::error::Error>> {
    let mut sha1 = Sha1::new();
    let mut sha256 = Sha256::new();
    let mut bytes = 0;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        sha1.update(&buffer[..count]);
        sha256.update(&buffer[..count]);
        if let Some(file) = copy.as_mut() {
            file.write_all(&buffer[..count])?;
        }
        bytes += count;
        if bytes as u64 > limit {
            return Err(LimitExceeded::download(
                source,
                "bytes recebidos (ao menos)",
                bytes as u64,
                limit,
            )
            .into());
        }
    }
    Ok(SourceDigest {
        bytes,
        sha1: sha1
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        sha256: sha256
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    })
}

pub fn record_phase(manifest: &mut Manifest, name: &str, started: Instant) {
    let elapsed = started.elapsed().as_millis();
    manifest.timings_ms.insert(name.to_string(), elapsed);
    eprintln!("Etapa {name}: {:.3}s", elapsed as f64 / 1000.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn download_fixture(
        responses: Vec<Option<&'static str>>,
    ) -> (String, std::thread::JoinHandle<usize>) {
        use std::io::BufRead;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}/source.csv", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let deadline = Instant::now() + std::time::Duration::from_secs(12);
            let mut requests = 0;
            for response in responses {
                let mut socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            std::thread::sleep(std::time::Duration::from_millis(5))
                        }
                        _ => return requests,
                    }
                };
                socket
                    .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(&socket);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                }
                requests += 1;
                if let Some(response) = response {
                    socket.write_all(response.as_bytes()).unwrap();
                }
                socket.shutdown(std::net::Shutdown::Both).unwrap();
            }
            requests
        });
        (url, server)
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

    #[test]
    fn interrupted_request_is_retried_without_duplicate_sources() {
        let (url, server) = download_fixture(vec![
            None,
            Some("HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfixture"),
        ]);
        let output = std::env::temp_dir().join(format!(
            "catalogo-retry-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(output.join("sources")).unwrap();
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![],
        };
        let mut manifest = empty_manifest();
        let result = fetch_file(
            &reqwest::blocking::Client::builder()
                .no_proxy()
                .build()
                .unwrap(),
            "example",
            &url,
            false,
            &output,
            &mut manifest,
            &mut control,
        );
        assert!(
            result.is_ok(),
            "interrupted connection must be retried: {result:?}"
        );
        let path = result.unwrap();
        assert_eq!(fs::read(path).unwrap(), b"fixture");
        assert_eq!(server.join().unwrap(), 2);
        assert_eq!(control.files.len(), 1);
        assert_eq!(manifest.sources.len(), 1);
        assert_eq!(fs::read_dir(output.join("sources")).unwrap().count(), 1);
        fs::remove_dir_all(output).unwrap();
    }

    fn assert_download_case(
        responses: Vec<Option<&'static str>>,
        expected_requests: usize,
        success: bool,
    ) {
        let (url, server) = download_fixture(responses);
        let output = std::env::temp_dir().join(format!(
            "catalogo-download-case-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(output.join("sources")).unwrap();
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![],
        };
        let mut manifest = empty_manifest();
        let result = fetch_file(
            &reqwest::blocking::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap(),
            "example",
            &url,
            false,
            &output,
            &mut manifest,
            &mut control,
        );
        assert_eq!(result.is_ok(), success, "{result:?}");
        assert_eq!(server.join().unwrap(), expected_requests);
        if success {
            assert_eq!(fs::read(result.unwrap()).unwrap(), b"fixture");
            assert_eq!(control.files.len(), 1);
            assert_eq!(manifest.sources.len(), 1);
        } else {
            assert!(control.files.is_empty());
            assert!(manifest.sources.is_empty());
            assert!(!output.join("download-control.json").exists());
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("Falha ao baixar example")
            );
        }
        assert_eq!(
            fs::read_dir(output.join("sources")).unwrap().count(),
            usize::from(success)
        );
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn truncated_body_restarts_download_and_discards_partial_file() {
        assert_download_case(
            vec![
                Some("HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfix"),
                Some("HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfixture"),
            ],
            2,
            true,
        );
    }

    #[test]
    fn temporary_http_failure_is_retried() {
        assert_download_case(
            vec![
                Some(
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                ),
                Some("HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfixture"),
            ],
            2,
            true,
        );
    }

    #[test]
    fn permanent_http_failure_is_not_retried() {
        assert_download_case(
            vec![Some(
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )],
            1,
            false,
        );
        assert!(!retryable_download_error(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
    }

    #[test]
    fn persistent_failure_exhausts_four_attempts_without_registering_a_source() {
        assert_download_case(
            vec![
                Some(
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
                4
            ],
            4,
            false,
        );
    }

    #[test]
    fn streamed_hashes_and_preserved_bytes_match_whole_source_hashes() {
        let path = std::env::temp_dir().join(format!(
            "catalogo-source-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        let bytes = (0..200_000).map(|i| (i % 256) as u8).collect::<Vec<_>>();
        let mut file = File::create(&path).unwrap();
        let streamed =
            hash_source(Cursor::new(&bytes), Some(&mut file), "example", u64::MAX).unwrap();
        drop(file);
        assert_eq!(streamed.bytes, bytes.len());
        assert_eq!(
            streamed.sha1,
            Sha1::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        assert_eq!(
            streamed.sha256,
            Sha256::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn reuse_rejects_corrupted_source_before_normalization() {
        let output = std::env::temp_dir().join(format!(
            "catalogo-corrupt-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(output.join("sources")).unwrap();
        fs::write(output.join("sources/example.csv"), b"changed").unwrap();
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![DownloadedFile {
                name: "example".into(),
                filename: "sources/example.csv".into(),
                downloaded_at: String::new(),
                sha1: "incorrect".into(),
                sha256: None,
                url: None,
            }],
        };
        let mut manifest = Manifest {
            schema_version: 1,
            generated_at: String::new(),
            sources: Default::default(),
            counts: Default::default(),
            timings_ms: Default::default(),
            total_elapsed_ms: 0,
            catalog_errors: Default::default(),
        };
        let error = fetch_file(
            &reqwest::blocking::Client::new(),
            "example",
            "http://unused.invalid",
            true,
            &output,
            &mut manifest,
            &mut control,
        )
        .unwrap_err();
        assert!(error.to_string().contains("SHA-1 diverge"));
        assert!(manifest.sources.is_empty());
        assert_eq!(
            fs::read(output.join("sources/example.csv")).unwrap(),
            b"changed"
        );
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn has_preserved_source_requires_entry_and_file() {
        let directory =
            std::env::temp_dir().join(format!("catalogo-preserved-{}", std::process::id()));
        fs::create_dir_all(directory.join("sources")).unwrap();
        let entry = |name: &str, filename: &str| DownloadedFile {
            name: name.into(),
            filename: filename.into(),
            downloaded_at: String::new(),
            sha1: String::new(),
            sha256: None,
            url: None,
        };
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![entry("dcb", "sources/dcb-old.xlsx")],
        };
        assert!(!has_preserved_source(&control, &directory, "dcb").unwrap());
        fs::write(directory.join("sources/dcb-old.xlsx"), b"x").unwrap();
        assert!(has_preserved_source(&control, &directory, "dcb").unwrap());
        assert!(!has_preserved_source(&control, &directory, "portaria_344").unwrap());
        // Only the latest entry counts, as in `fetch_file`.
        control.files.push(entry("dcb", "sources/dcb-new.xlsx"));
        assert!(!has_preserved_source(&control, &directory, "dcb").unwrap());
        let _ = fs::remove_dir_all(&directory);
    }

    fn temporary_output(label: &str) -> PathBuf {
        let output = std::env::temp_dir().join(format!(
            "catalogo-{label}-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap()
        ));
        fs::create_dir_all(output.join("sources")).unwrap();
        output
    }

    fn hex(bytes: &[u8], sha256: bool) -> String {
        let digest = if sha256 {
            Sha256::digest(bytes).to_vec()
        } else {
            Sha1::digest(bytes).to_vec()
        };
        digest.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn control_entry(
        name: &str,
        filename: &str,
        contents: &[u8],
        with_sha256: bool,
        url: Option<&str>,
    ) -> DownloadControl {
        DownloadControl {
            schema_version: 1,
            files: vec![DownloadedFile {
                name: name.into(),
                filename: filename.into(),
                downloaded_at: String::new(),
                sha1: hex(contents, false),
                sha256: with_sha256.then(|| hex(contents, true)),
                url: url.map(str::to_owned),
            }],
        }
    }

    fn reuse(
        control: &mut DownloadControl,
        output: &Path,
        limit: u64,
    ) -> (Result<PathBuf, Box<dyn std::error::Error>>, Manifest) {
        let mut manifest = empty_manifest();
        let result = fetch_file_limited(
            &reqwest::blocking::Client::new(),
            "example",
            "http://requested.invalid/collection",
            limit,
            true,
            output,
            &mut manifest,
            control,
        );
        (result, manifest)
    }

    #[test]
    fn download_over_limit_fails_once_without_leftovers() {
        // Declared by Content-Length: refused before the body is read.
        // Not declared (the body ends with the connection): cut at the limit.
        for response in [
            "HTTP/1.1 200 OK\r\nContent-Length: 40\r\nConnection: close\r\n\r\n0123456789012345678901234567890123456789",
            "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n0123456789012345678901234567890123456789",
        ] {
            let (url, server) = download_fixture(vec![Some(response)]);
            let output = temporary_output("over-limit");
            let mut control = DownloadControl {
                schema_version: 1,
                files: vec![],
            };
            let mut manifest = empty_manifest();
            let error = fetch_file_limited(
                &reqwest::blocking::Client::builder()
                    .no_proxy()
                    .timeout(Duration::from_secs(2))
                    .build()
                    .unwrap(),
                "example",
                &url,
                10,
                false,
                &output,
                &mut manifest,
                &mut control,
            )
            .unwrap_err();
            let message = error.to_string();
            assert!(
                message.contains("excede o teto") && message.contains("example"),
                "{message}"
            );
            assert!(error.is::<LimitExceeded>());
            // The fixture serves one request and then stops listening: a retry
            // would fail to connect and the error would not be the limit.
            assert_eq!(server.join().unwrap(), 1, "limit errors are not retried");
            assert_eq!(fs::read_dir(output.join("sources")).unwrap().count(), 0);
            assert!(control.files.is_empty() && manifest.sources.is_empty());
            assert!(!output.join("download-control.json").exists());
            fs::remove_dir_all(output).unwrap();
        }
    }

    /// What a medicine-file error has to say: the value found, the limit and
    /// the reference the limit is twice of.
    fn assert_pmc_limit_message(error: &dyn std::error::Error, found: &str) {
        let message = error.to_string();
        for part in [
            "medicines_pmc",
            found,
            "26214400",
            "o teto é 2× o tamanho de referência (12844990 bytes em 2026-12-04)",
        ] {
            assert!(message.contains(part), "{part} not in {message}");
        }
    }

    #[test]
    fn declared_medicine_file_over_limit_states_found_limit_and_reference() {
        let (url, server) = download_fixture(vec![Some(
            "HTTP/1.1 200 OK\r\nContent-Length: 26214401\r\nConnection: close\r\n\r\n",
        )]);
        let output = temporary_output("medicine-declared");
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![],
        };
        let error = fetch_file(
            &reqwest::blocking::Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap(),
            "medicines_pmc",
            &url,
            false,
            &output,
            &mut empty_manifest(),
            &mut control,
        )
        .unwrap_err();
        assert_pmc_limit_message(error.as_ref(), "26214401");
        assert!(error.is::<LimitExceeded>());
        assert_eq!(server.join().unwrap(), 1, "limit errors are not retried");
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn streamed_medicine_file_over_limit_states_found_limit_and_reference() {
        let limit = download_limit("medicines_pmc");
        let body = std::io::repeat(b'0').take(limit + 1);
        let error = match hash_source(body, None, "medicines_pmc", limit) {
            Ok(_) => panic!("expected an error"),
            Err(error) => error,
        };
        assert_pmc_limit_message(error.as_ref(), "ao menos");
        assert!(error.is::<LimitExceeded>());
    }

    #[test]
    fn preserved_medicine_file_over_limit_states_found_limit_and_reference() {
        let output = temporary_output("medicine-preserved");
        let file = File::create(output.join("sources/a.xlsx")).unwrap();
        file.set_len(26_214_401).unwrap();
        drop(file);
        let mut control = control_entry("medicines_pmc", "sources/a.xlsx", b"x", true, None);
        let mut manifest = empty_manifest();
        let error = fetch_file(
            &reqwest::blocking::Client::new(),
            "medicines_pmc",
            "http://requested.invalid/pmc",
            true,
            &output,
            &mut manifest,
            &mut control,
        )
        .unwrap_err();
        assert_pmc_limit_message(error.as_ref(), "26214401 > 26214400");
        assert!(manifest.sources.is_empty());
        fs::remove_dir_all(output).unwrap();
    }

    fn link(text: &str, href: &str) -> (String, String) {
        (text.to_owned(), href.to_owned())
    }

    #[test]
    fn spreadsheet_link_takes_only_xlsx() {
        // The `.xls` listed first must not win, nor be taken when it is alone:
        // the file is saved as `.xlsx` and read as one.
        assert_eq!(
            spreadsheet_link([
                link("Lista DCB.xls", "/bitstream/anvisa/1/lista.xls"),
                link("Lista DCB.xlsx", "/bitstream/anvisa/1/lista.xlsx"),
            ])
            .as_deref(),
            Some("/bitstream/anvisa/1/lista.xlsx")
        );
        assert_eq!(
            spreadsheet_link([link("Lista DCB.xls", "/bitstream/anvisa/1/lista.xls")]),
            None
        );
        assert_eq!(
            spreadsheet_link([link("Capa", "/bitstream/anvisa/1/capa.pdf")]),
            None
        );
        // The extension may be in the text only, in capitals, or before a query.
        assert_eq!(
            spreadsheet_link([link("Lista DCB.XLSX", "/bitstream/anvisa/1/download")]).as_deref(),
            Some("/bitstream/anvisa/1/download")
        );
        assert_eq!(
            spreadsheet_link([link("Lista", "/bitstream/anvisa/1/Lista.xlsx?sequence=1")])
                .as_deref(),
            Some("/bitstream/anvisa/1/Lista.xlsx?sequence=1")
        );
    }

    #[test]
    fn redirect_allowed_only_https_same_host_and_port() {
        let url = |text: &str| reqwest::Url::parse(text).unwrap();
        let original = url("https://dados.anvisa.gov.br/dados/a.csv");
        assert!(redirect_allowed(
            &original,
            &url("https://dados.anvisa.gov.br/outro/a.csv"),
            0
        ));
        assert!(redirect_allowed(
            &original,
            &url("https://dados.anvisa.gov.br:443/x"),
            9
        ));
        // Another host, including one that only looks alike or is a subdomain.
        for other in [
            "https://evil.example/a.csv",
            "https://dados.anvisa.gov.br.evil.example/a.csv",
            "https://www.dados.anvisa.gov.br/a.csv",
            // Not https, or another port.
            "http://dados.anvisa.gov.br/a.csv",
            "https://dados.anvisa.gov.br:8443/a.csv",
        ] {
            assert!(!redirect_allowed(&original, &url(other), 0), "{other}");
        }
        // The eleventh redirect is one too many.
        assert!(!redirect_allowed(
            &original,
            &url("https://dados.anvisa.gov.br/b"),
            10
        ));
        // An original that is not https (tests, local servers) is never left.
        let local = url("http://127.0.0.1:8080/a");
        assert!(!redirect_allowed(
            &local,
            &url("http://127.0.0.1:8080/b"),
            0
        ));
    }

    #[test]
    fn download_rejects_cross_host_redirect() {
        // B is where the redirect points to: it must not receive a request.
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        other.set_nonblocking(true).unwrap();
        let target = format!("http://localhost:{}/x", other.local_addr().unwrap().port());
        let response: &'static str = Box::leak(
            format!("HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .into_boxed_str(),
        );
        let (url, server) = download_fixture(vec![Some(response)]);
        let output = temporary_output("redirect");
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![],
        };
        let mut manifest = empty_manifest();
        let error = fetch_file(
            &reqwest::blocking::Client::builder()
                .no_proxy()
                .redirect(redirect_policy())
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap(),
            "example",
            &url,
            false,
            &output,
            &mut manifest,
            &mut control,
        )
        .unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("redirecionamento") && message.contains("localhost"),
            "{message}"
        );
        assert_eq!(
            server.join().unwrap(),
            1,
            "a refused redirect is not retried"
        );
        assert_eq!(
            other.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock,
            "the target of the redirect was requested"
        );
        assert_eq!(fs::read_dir(output.join("sources")).unwrap().count(), 0);
        assert!(control.files.is_empty() && manifest.sources.is_empty());
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn download_records_the_final_url_of_the_response() {
        // The server sends the client to another path of the same host. (A
        // client with the default policy is used: the policy of the program
        // only follows https, which a local server cannot serve.)
        let (url, server) = download_fixture(vec![
            Some(
                "HTTP/1.1 302 Found\r\nLocation: /final.csv\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            ),
            Some("HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfixture"),
        ]);
        let output = temporary_output("final-url");
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![],
        };
        let mut manifest = empty_manifest();
        fetch_file(
            &reqwest::blocking::Client::builder()
                .no_proxy()
                .build()
                .unwrap(),
            "example",
            &url,
            false,
            &output,
            &mut manifest,
            &mut control,
        )
        .unwrap();
        server.join().unwrap();
        let final_url = url.replace("/source.csv", "/final.csv");
        assert_eq!(control.files[0].url.as_deref(), Some(final_url.as_str()));
        assert_eq!(manifest.sources["example"].url, final_url);
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(output.join("download-control.json")).unwrap())
                .unwrap();
        assert_eq!(written["files"][0]["url"], final_url);
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn download_records_hashes_and_origin_url() {
        let (url, server) = download_fixture(vec![Some(
            "HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\nfixture",
        )]);
        let output = temporary_output("download-origin");
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![],
        };
        let mut manifest = empty_manifest();
        fetch_file(
            &reqwest::blocking::Client::builder()
                .no_proxy()
                .build()
                .unwrap(),
            "example",
            &url,
            false,
            &output,
            &mut manifest,
            &mut control,
        )
        .unwrap();
        server.join().unwrap();
        let entry = &control.files[0];
        assert_eq!(entry.sha1, hex(b"fixture", false));
        assert_eq!(
            entry.sha256.as_deref(),
            Some(hex(b"fixture", true).as_str())
        );
        assert_eq!(entry.url.as_deref(), Some(url.as_str()));
        let written: serde_json::Value =
            serde_json::from_slice(&fs::read(output.join("download-control.json")).unwrap())
                .unwrap();
        assert_eq!(written["files"][0]["sha256"], hex(b"fixture", true));
        assert_eq!(written["files"][0]["url"], url);
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn reuse_rejects_filename_outside_sources() {
        let output = temporary_output("bad-filename");
        fs::write(output.join("sources/a"), b"x").unwrap();
        fs::write(output.join("x.csv"), b"x").unwrap();
        for filename in [
            "/etc/passwd",
            "../x",
            "sources/../x",
            "sources/a/b",
            "x.csv",
            "sources/./a",
            "sources//a",
            "sources/a/",
            "sources",
            "sources/",
            "",
            "other/a",
        ] {
            let mut control = control_entry("example", filename, b"x", true, None);
            let (result, manifest) = reuse(&mut control, &output, 1000);
            let error = result.unwrap_err().to_string();
            assert!(
                error.contains("caminho inválido para example"),
                "{filename}: {error}"
            );
            assert!(manifest.sources.is_empty());
            assert!(
                has_preserved_source(&control, &output, "example").is_err(),
                "{filename}"
            );
        }
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn invalid_filename_message_neutralizes_the_control_text() {
        let output = temporary_output("bad-filename-log");
        let mut control = control_entry("example", "../x\u{1b}[2J\u{202e}", b"x", true, None);
        let (result, _) = reuse(&mut control, &output, 1000);
        let error = result.unwrap_err().to_string();
        assert!(
            !error.contains('\u{1b}') && !error.contains('\u{202e}'),
            "{error}"
        );
        fs::remove_dir_all(output).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn reuse_accepts_symlink_inside_sources() {
        let output = temporary_output("symlink");
        let elsewhere = temporary_output("symlink-target");
        fs::write(elsewhere.join("sources/real.csv"), b"fixture").unwrap();
        std::os::unix::fs::symlink(
            elsewhere.join("sources/real.csv"),
            output.join("sources/link.csv"),
        )
        .unwrap();
        let mut control = control_entry("example", "sources/link.csv", b"fixture", true, None);
        let (result, manifest) = reuse(&mut control, &output, 1000);
        assert_eq!(result.unwrap(), output.join("sources/link.csv"));
        assert!(manifest.sources["example"].reused_from_disk);
        assert!(has_preserved_source(&control, &output, "example").unwrap());
        fs::remove_dir_all(output).unwrap();
        fs::remove_dir_all(elsewhere).unwrap();
    }

    #[test]
    fn reuse_rejects_preserved_file_over_limit() {
        let output = temporary_output("reuse-limit");
        fs::write(output.join("sources/a.csv"), b"0123456789ab").unwrap();
        // The hashes are wrong on purpose: the size is checked first.
        let mut control = control_entry("example", "sources/a.csv", b"other", true, None);
        let (result, manifest) = reuse(&mut control, &output, 10);
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains("excede o teto") && error.contains("12 > 10"),
            "{error}"
        );
        assert!(manifest.sources.is_empty());
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn reuse_validates_sha256_when_recorded() {
        let output = temporary_output("reuse-sha256");
        fs::write(output.join("sources/a.csv"), b"fixture").unwrap();
        // Right SHA-1, wrong SHA-256: the SHA-256 decides.
        let mut control = control_entry("example", "sources/a.csv", b"fixture", true, None);
        control.files[0].sha256 = Some(hex(b"other", true));
        let (result, manifest) = reuse(&mut control, &output, 1000);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("SHA-256 diverge"), "{error}");
        assert!(manifest.sources.is_empty());
        // Wrong SHA-1, right SHA-256: the legacy hash is not consulted.
        control.files[0].sha256 = Some(hex(b"fixture", true).to_uppercase());
        control.files[0].sha1 = "incorrect".into();
        let (result, manifest) = reuse(&mut control, &output, 1000);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(manifest.sources["example"].sha256, hex(b"fixture", true));
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn an_ftp_source_is_downloaded_hashed_and_preserved_like_any_other() {
        let body = b"PK-ftp-fixture".to_vec();
        let (url, server) = crate::ftp::tests::server(body.clone(), Some(body.len()));
        let output = temporary_output("ftp-download");
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![],
        };
        let mut manifest = empty_manifest();
        let path = fetch_file_limited(
            &reqwest::blocking::Client::new(),
            "cid10_sim",
            &url,
            1000,
            false,
            &output,
            &mut manifest,
            &mut control,
        )
        .unwrap();
        server.join().unwrap();
        assert!(path.extension().is_some_and(|extension| extension == "zip"));
        assert_eq!(fs::read(&path).unwrap(), body);
        assert_eq!(manifest.sources["cid10_sim"].sha256, hex(&body, true));
        assert_eq!(manifest.sources["cid10_sim"].url, url);
        assert_eq!(control.files[0].sha256, Some(hex(&body, true)));
        assert!(!path.with_extension("zip.tmp").exists());
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn an_ftp_source_over_the_limit_fails_once_without_leftovers() {
        let (url, server) = crate::ftp::tests::server(vec![1; 500], Some(500));
        let output = temporary_output("ftp-over-limit");
        let mut control = DownloadControl {
            schema_version: 1,
            files: vec![],
        };
        let mut manifest = empty_manifest();
        let error = fetch_file_limited(
            &reqwest::blocking::Client::new(),
            "cid10_sim",
            &url,
            100,
            false,
            &output,
            &mut manifest,
            &mut control,
        )
        .unwrap_err();
        server.join().unwrap();
        assert!(error.is::<LimitExceeded>(), "{error:?}");
        assert!(control.files.is_empty() && manifest.sources.is_empty());
        assert_eq!(fs::read_dir(output.join("sources")).unwrap().count(), 0);
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn a_preserved_cid10_sim_is_reused_without_touching_the_network() {
        let output = temporary_output("reuse-cid10-sim");
        fs::write(output.join("sources/cid10_sim.zip"), b"zip-bytes").unwrap();
        // Nothing listens on this address: any attempt to download would fail.
        let mut control = control_entry(
            "cid10_sim",
            "sources/cid10_sim.zip",
            b"zip-bytes",
            true,
            Some(CID10_SIM),
        );
        let mut manifest = empty_manifest();
        let path = fetch_file_limited(
            &reqwest::blocking::Client::new(),
            "cid10_sim",
            "ftp://127.0.0.1:1/never.zip",
            1000,
            true,
            &output,
            &mut manifest,
            &mut control,
        )
        .unwrap();
        assert!(path.ends_with("sources/cid10_sim.zip"));
        let source = &manifest.sources["cid10_sim"];
        assert!(source.reused_from_disk);
        assert_eq!(source.url, CID10_SIM);
        assert_eq!(source.sha256, hex(b"zip-bytes", true));
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn legacy_sha1_only_entry_is_still_reused() {
        let output = temporary_output("reuse-legacy");
        fs::write(output.join("sources/a.csv"), b"fixture").unwrap();
        let mut control = control_entry("example", "sources/a.csv", b"fixture", false, None);
        let (result, manifest) = reuse(&mut control, &output, 1000);
        assert!(result.is_ok(), "{result:?}");
        // No origin recorded: the manifest keeps the requested URL, as before.
        assert_eq!(
            manifest.sources["example"].url,
            "http://requested.invalid/collection"
        );
        // Nothing is rewritten in the control.
        assert!(control.files[0].sha256.is_none() && control.files[0].url.is_none());
        assert!(!output.join("download-control.json").exists());
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn reuse_records_saved_origin_url() {
        let output = temporary_output("reuse-origin");
        fs::write(output.join("sources/a.csv"), b"fixture").unwrap();
        let origin =
            "https://bibliotecadigital.anvisa.gov.br/jspui/bitstream/anvisa/22551/1/a.xlsx";
        let mut control = control_entry("example", "sources/a.csv", b"fixture", true, Some(origin));
        let (result, manifest) = reuse(&mut control, &output, 1000);
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(manifest.sources["example"].url, origin);
        fs::remove_dir_all(output).unwrap();
    }

    #[test]
    fn control_roundtrip_is_backward_compatible() {
        // A control written before ADR 0005 is read, and written back as it was.
        let old = r#"{"schema_version":1,"files":[{"name":"dcb","filename":"sources/dcb-1.xlsx","downloaded_at":"t","sha1":"abc"}]}"#;
        let control: DownloadControl = serde_json::from_str(old).unwrap();
        assert!(control.files[0].sha256.is_none() && control.files[0].url.is_none());
        assert_eq!(serde_json::to_string(&control).unwrap(), old);
        // A new control has both hashes and the origin, and an older binary
        // (which does not know the new fields) still reads it.
        let new = control_entry("dcb", "sources/dcb-2.xlsx", b"x", true, Some("https://a/b"));
        let text = serde_json::to_string(&new).unwrap();
        assert!(text.contains(r#""sha1":""#) && text.contains(r#""sha256":""#));
        assert!(text.contains(r#""url":"https://a/b""#));
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct OldFile {
            name: String,
            filename: String,
            downloaded_at: String,
            sha1: String,
        }
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct OldControl {
            schema_version: u8,
            files: Vec<OldFile>,
        }
        assert_eq!(
            serde_json::from_str::<OldControl>(&text)
                .unwrap()
                .files
                .len(),
            1
        );
    }

    #[test]
    fn sigtap_download_url_is_requested_in_its_parsed_form() {
        let plain = "https://raw.githubusercontent.com/RenatoKR/SIGTAP/main/tabelas/TabelaUnificada_202611_v2611051737.zip";
        assert_eq!(sigtap_download_url(plain).unwrap(), plain);
        // A line feed and a bidirectional override must not reach the logs,
        // the control or the manifest as they came.
        let hostile =
            "https://raw.githubusercontent.com/RenatoKR/SIGTAP/main/tabelas/a\n\u{202e}.zip";
        let url = sigtap_download_url(hostile).unwrap();
        assert!(!url.contains('\n') && !url.contains('\u{202e}'), "{url:?}");
        assert!(url.is_ascii(), "{url:?}");
        let error = sigtap_download_url("https://evil.example/\u{1b}[2J.zip")
            .unwrap_err()
            .to_string();
        assert!(!error.contains('\u{1b}'), "{error:?}");
        assert!(sigtap_download_url("not a url\n").is_err());
    }

    #[test]
    fn links_outside_the_allowed_host_are_rejected() {
        let check = |url: &str, host: &str| {
            check_source_url(&reqwest::Url::parse(url).unwrap(), host, "link")
        };
        let bitstream =
            "https://bibliotecadigital.anvisa.gov.br/jspui/bitstream/anvisa/22551/1/a.xlsx";
        assert!(check(bitstream, DCB_HOST).is_ok());
        assert!(
            check(
                "https://raw.githubusercontent.com/RenatoKR/SIGTAP/main/tabelas/a.zip",
                SIGTAP_DOWNLOAD_HOST
            )
            .is_ok()
        );
        for url in [
            "http://bibliotecadigital.anvisa.gov.br/a.xlsx",
            "https://evil.example/a.xlsx",
            "https://bibliotecadigital.anvisa.gov.br.evil.example/a.xlsx",
            "https://sub.bibliotecadigital.anvisa.gov.br/a.xlsx",
            "https://bibliotecadigital.anvisa.gov.br@evil.example/a.xlsx",
            "https://user:pass@bibliotecadigital.anvisa.gov.br/a.xlsx",
            "https://bibliotecadigital.anvisa.gov.br:8443/a.xlsx",
            "ftp://bibliotecadigital.anvisa.gov.br/a.xlsx",
        ] {
            let error = check(url, DCB_HOST).unwrap_err().to_string();
            assert!(error.contains("fora do permitido"), "{url}: {error}");
        }
        // The SIGTAP host does not allow the LFS host or another GitHub host.
        for url in [
            "https://media.githubusercontent.com/media/RenatoKR/SIGTAP/main/a.zip",
            "https://github.com/RenatoKR/SIGTAP/raw/main/a.zip",
            "http://raw.githubusercontent.com/RenatoKR/SIGTAP/main/a.zip",
        ] {
            assert!(check(url, SIGTAP_DOWNLOAD_HOST).is_err(), "{url}");
        }
    }

    fn cmed_page() -> reqwest::Url {
        reqwest::Url::parse(CMED_PRICE_LISTS_PAGE).unwrap()
    }

    /// The day the tests say it is.
    fn today() -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()
    }

    fn pmc(hrefs: &[&str]) -> Result<Option<String>, Box<dyn std::error::Error>> {
        pmc_link(
            &cmed_page(),
            hrefs.iter().map(|href| href.to_string()),
            today(),
        )
        .map(|links| links.latest.map(String::from))
    }

    /// Where the lists of prices are published, as the page links them.
    const PREFIX: &str = "/anvisa/pt-br/assuntos/medicamentos/cmed/precos/arquivos";

    const REAL_PMC_HREF: &str = "/anvisa/pt-br/assuntos/medicamentos/cmed/precos/arquivos/lista_pmc_20261109_111901662.xlsx/@@download/file";

    #[test]
    fn pmc_link_resolves_a_relative_href_on_the_gov_br_host() {
        assert_eq!(
            pmc(&[REAL_PMC_HREF]).unwrap().as_deref(),
            Some(
                "https://www.gov.br/anvisa/pt-br/assuntos/medicamentos/cmed/precos/arquivos/lista_pmc_20261109_111901662.xlsx/@@download/file"
            )
        );
        // Without the download suffix, in capitals, and absolute on the right host.
        assert!(
            pmc(&[&format!("{PREFIX}/LISTA_PMC_20261109_1.XLSX")])
                .unwrap()
                .is_some()
        );
        assert!(
            pmc(&[&format!(
                "https://www.gov.br{PREFIX}/lista_pmc_20261109_1.xlsx"
            )])
            .unwrap()
            .is_some()
        );
    }

    #[test]
    fn pmc_link_ignores_the_pmvg_list_and_other_files() {
        let pmvg = REAL_PMC_HREF.replace("lista_pmc_", "lista_pmvg_");
        assert_eq!(pmc(&[&pmvg]).unwrap(), None);
        assert_eq!(
            pmc(&[REAL_PMC_HREF, &pmvg])
                .unwrap()
                .unwrap()
                .matches("lista_pmc_")
                .count(),
            1
        );
        for other in [
            "lista_pmc_20261109_1.xls",
            "lista_pmc_20261109_1.xlsx.pdf",
            "lista_pmc_2026_1.xlsx",
            "lista_pmc_20261109.xlsx",
            "outra_lista_pmc_20261109_1.xlsx/extra",
            "lista_pmc_20261109_1.xlsx?a=1",
        ] {
            // A query makes the path end the same, so it is accepted; the others are not lists.
            let found = pmc(&[&format!("{PREFIX}/{other}")]).unwrap();
            assert_eq!(found.is_some(), other.ends_with("?a=1"), "{other}");
        }
        assert_eq!(pmc(&[]).unwrap(), None);
    }

    #[test]
    fn pmc_link_takes_the_latest_date_and_then_the_latest_stamp() {
        let found = pmc(&[
            &format!("{PREFIX}/lista_pmc_20261009_999999999.xlsx/@@download/file"),
            &format!("{PREFIX}/lista_pmc_20261109_111901662.xlsx/@@download/file"),
            &format!("{PREFIX}/lista_pmc_20260909_999999999.xlsx/@@download/file"),
        ])
        .unwrap()
        .unwrap();
        assert!(found.contains("lista_pmc_20261109_111901662"), "{found}");
        let found = pmc(&[
            &format!("{PREFIX}/lista_pmc_20261109_9.xlsx"),
            &format!("{PREFIX}/lista_pmc_20261109_10.xlsx"),
        ])
        .unwrap()
        .unwrap();
        assert!(
            found.contains("_10.xlsx"),
            "stamps compare as numbers: {found}"
        );
    }

    #[test]
    fn pmc_link_ignores_another_host_scheme_port_or_credentials_instead_of_failing() {
        let good = format!("{PREFIX}/lista_pmc_20261009_1.xlsx");
        for href in [
            "https://evil.example/x/lista_pmc_20261109_1.xlsx",
            "http://www.gov.br/x/lista_pmc_20261109_1.xlsx",
            "https://www.gov.br:8443/x/lista_pmc_20261109_1.xlsx",
            "https://user:pass@www.gov.br/x/lista_pmc_20261109_1.xlsx",
            "https://www.gov.br.evil.example/x/lista_pmc_20261109_1.xlsx",
            "//evil.example/x/lista_pmc_20261109_1.xlsx",
        ] {
            // The same links in the right place of another host.
            let on_prefix = href.replace("/x/", &format!("{PREFIX}/"));
            for href in [href, on_prefix.as_str()] {
                assert_eq!(pmc(&[href]).unwrap(), None, "{href}");
                // An older list of the right host is still the one found.
                let found = pmc(&[href, &good]).unwrap().unwrap();
                assert!(found.contains("lista_pmc_20261009_1"), "{href}: {found}");
            }
        }
    }

    #[test]
    fn pmc_link_takes_only_the_folder_of_the_price_lists() {
        for href in [
            "/x/lista_pmc_20261109_1.xlsx",
            "/anvisa/lista_pmc_20261109_1.xlsx",
            "/anvisa/pt-br/assuntos/medicamentos/cmed/lista_pmc_20261109_1.xlsx",
            // The prefix has to end at a folder.
            "/anvisa/pt-br/assuntos/medicamentos/cmed/precos-antigos/lista_pmc_20261109_1.xlsx",
            "/anvisa/pt-br/assuntos/medicamentos/cmed/precosX/arquivos/lista_pmc_20261109_1.xlsx",
            // Dot segments are resolved before the prefix is looked at.
            "/anvisa/pt-br/assuntos/medicamentos/cmed/precos/../../x/lista_pmc_20261109_1.xlsx",
            "/anvisa/pt-br/assuntos/medicamentos/cmed/precos/%2e%2e/%2e%2e/x/lista_pmc_20261109_1.xlsx",
            "../x/lista_pmc_20261109_1.xlsx",
        ] {
            assert_eq!(pmc(&[href]).unwrap(), None, "{href}");
        }
        // Another file of the same folder with a deeper path is still in it.
        assert!(
            pmc(&[&format!("{PREFIX}/2026/lista_pmc_20261109_1.xlsx")])
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn pmc_link_takes_only_a_calendar_date_that_is_not_in_the_future() {
        let list = |date: &str| format!("{PREFIX}/lista_pmc_{date}_1.xlsx");
        let good = list("20261009");
        for date in [
            "20261340", "20261131", "20260230", "20250229", "00000000", "20260000", "99999999",
            // Tomorrow and the far future.
            "20261205", "20270101",
        ] {
            assert_eq!(pmc(&[&list(date)]).unwrap(), None, "{date}");
            // It does not win over an older, valid list.
            let found = pmc(&[&list(date), &good]).unwrap().unwrap();
            assert!(found.contains("lista_pmc_20261009_1"), "{date}: {found}");
        }
        // Today and a leap day are dates.
        assert!(pmc(&[&list("20261204")]).unwrap().is_some());
        assert!(pmc(&[&list("20240229")]).unwrap().is_some());
    }

    #[test]
    fn pmc_link_reports_how_many_links_it_left_out() {
        let links = pmc_link(
            &cmed_page(),
            [
                REAL_PMC_HREF.to_string(),
                "https://evil.example/x/lista_pmc_20261109_1.xlsx".to_string(),
                format!("{PREFIX}/lista_pmc_20991109_1.xlsx"),
                "/x/lista_pmc_20261109_1.xlsx".to_string(),
                // Not a list at all: not counted.
                format!("{PREFIX}/lista_pmvg_20261109_1.xlsx"),
            ],
            today(),
        )
        .unwrap();
        assert!(links.latest.is_some());
        assert_eq!(links.ignored, 3);
    }

    #[test]
    fn the_cmed_page_without_a_pmc_list_says_so() {
        let error = cmed_pmc_url_in(
            "<html><body><a href=\"/x/outra.pdf\">x</a></body></html>",
            today(),
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("A página da CMED não apresentou a lista PMC (lista_pmc_*.xlsx)"),
            "{error}"
        );
        let url = cmed_pmc_url_in(
            &format!("<a href=\"{REAL_PMC_HREF}\">PMC - xls</a>"),
            today(),
        )
        .unwrap();
        assert!(
            url.ends_with("lista_pmc_20261109_111901662.xlsx/@@download/file"),
            "{url}"
        );
    }

    /// The real page of the CMED, saved: `CATALOGO_CMED_PAGE=<html>`.
    #[test]
    #[ignore = "needs the saved page: CATALOGO_CMED_PAGE=<path to precos.html>"]
    fn the_real_cmed_page_has_the_pmc_list_link() {
        let path = std::env::var("CATALOGO_CMED_PAGE").expect("CATALOGO_CMED_PAGE");
        let html = std::fs::read(path).unwrap();
        let url = cmed_pmc_url_in(&String::from_utf8_lossy(&html), today()).unwrap();
        assert!(url.contains("lista_pmc_20261109_111901662.xlsx"), "{url}");
    }
}
