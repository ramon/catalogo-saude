use crate::downloads::{DownloadControl, Manifest, save_source_bytes};
use crate::log_text::{log_excerpt, log_text};
use crate::source_limits::{
    DISCOVERY_LIMIT, SheetBudget, WORKBOOK, WORKBOOK_LIMITS, WorkbookLimits, bounded_bytes,
    bounded_text, download_limit, open_xlsx, open_zip, read_sheet,
};
use calamine::{Data, Reader};
use chrono::{Duration as ChronoDuration, NaiveDate};
use rand::{Rng, distr::Alphanumeric};
use reqwest::cookie::CookieStore;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    net::{TcpStream, ToSocketAddrs},
    path::Path,
    time::{Duration, Instant},
};
use tungstenite::{
    Message, client::IntoClientRequest, handshake::client::Request, stream::MaybeTlsStream,
};

/// Name of the MAPA source in the limits, the control and the manifest.
const SOURCE: &str = "mapa_veterinary_pharmaceutical_products";

/// Start of an HTTP error body, safe to put in an error message.
fn error_preview(response: reqwest::blocking::Response) -> String {
    let body = bounded_text(response, DISCOVERY_LIMIT, "mapa (corpo de erro)").unwrap_or_default();
    log_excerpt(&body, 240)
}

pub const PAGE: &str = "https://mapa-indicadores.agricultura.gov.br/publico/extensions/Produtos_Farmaceuticos/Produtos_Farmaceuticos.html";
const APP_ID: &str = "ab6f1c23-f41e-4977-8457-8d2a1d87054a";
const WS_URL: &str =
    "wss://mapa-indicadores.agricultura.gov.br/publico/app/ab6f1c23-f41e-4977-8457-8d2a1d87054a";
const TIMEOUT: Duration = Duration::from_secs(60);

pub fn collect(
    client: &reqwest::blocking::Client,
    jar: &reqwest::cookie::Jar,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let started = Instant::now();
    let page_url = reqwest::Url::parse(PAGE)?;
    let response = client.get(page_url.clone()).send()?;
    if !response.status().is_success() {
        let status = response.status();
        let preview = error_preview(response);
        return Err(format!("Página MAPA respondeu HTTP {status}: {preview}").into());
    }
    let header_csrf = response
        .headers()
        .get("qlik-csrf-token")
        .or_else(|| response.headers().get("x-qlik-csrf-token"))
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let html = bounded_text(response, DISCOVERY_LIMIT, "mapa (página)")?;
    if html.trim().is_empty() {
        return Err("Página pública do MAPA retornou HTML vazio".into());
    }

    let cookie_csrf = jar
        .cookies(&page_url)
        .and_then(|value| value.to_str().ok().map(str::to_owned))
        .as_deref()
        .and_then(csrf_cookie)
        .map(str::to_owned);
    let csrf = match header_csrf.or(cookie_csrf) {
        Some(token) => token,
        None => request_csrf_token(client, &page_url)?,
    };
    let cookie_header = jar
        .cookies(&page_url)
        .and_then(|value| value.to_str().ok().map(str::to_owned));
    let mut ws_url = reqwest::Url::parse(WS_URL)?;
    ws_url
        .query_pairs_mut()
        .append_pair("qlik-csrf-token", &csrf);
    let mut request: Request = ws_url.as_str().into_client_request()?;
    request.headers_mut().insert(
        "origin",
        "https://mapa-indicadores.agricultura.gov.br".parse()?,
    );
    if let Some(cookies) = cookie_header {
        request.headers_mut().insert("cookie", cookies.parse()?);
    }
    let (mut socket, _) = connect_websocket(request)?;
    let mut rpc = QlikRpc::new();
    let app = rpc.call(
        &mut socket,
        -1,
        "OpenDoc",
        json!([APP_ID, "", "", "", false]),
    )?;
    let app_handle = returned_handle(&app)?;
    rpc.call(&mut socket, app_handle, "ClearAll", json!([]))?;
    let field = rpc.call(
        &mut socket,
        app_handle,
        "GetField",
        json!(["Produto_tabela1", null]),
    )?;
    let field_handle = returned_handle(&field)?;
    rpc.call(&mut socket, field_handle, "SelectAll", json!([false]))?;
    let table = rpc.call(&mut socket, app_handle, "GetObject", json!(["pNLmp"]))?;
    let table_handle = returned_handle(&table)?;
    let properties = rpc.call(&mut socket, table_handle, "GetProperties", json!([]))?;
    let mut definition = properties["qProp"]["qHyperCubeDef"].clone();
    let measures = definition["qMeasures"]
        .as_array_mut()
        .ok_or("Tabela MAPA sem qMeasures no qHyperCubeDef")?;
    // Aggregate per existing product row so multiple groups do not duplicate products.
    for name in ["CS_GRUPO_CONTROLE", "ST_INSUMO_CONTROLADO_PRODUTO"] {
        measures.push(json!({
            "qDef": {
                "qDef": format!("Concat(DISTINCT [{name}], ',')"),
                "qLabel": name,
            },
        }));
    }
    let export_table = rpc.call(
        &mut socket,
        app_handle,
        "CreateSessionObject",
        json!([{
            "qInfo": {"qType": "table"},
            "qHyperCubeDef": definition,
        }]),
    )?;
    let export_handle = returned_handle(&export_table)?;
    let export = rpc.call(
        &mut socket,
        export_handle,
        "ExportData",
        json!(["OOXML", "/qHyperCubeDef", "", "P"]),
    )?;
    let q_url = find_string(&export, "qUrl").ok_or("ExportData do Qlik não retornou qUrl")?;
    let download_url = export_url(q_url)?;
    let download_started = Instant::now();
    let response = client.get(download_url.clone()).timeout(TIMEOUT).send()?;
    if !response.status().is_success() {
        let status = response.status();
        let preview = error_preview(response);
        return Err(format!("Download do MAPA respondeu HTTP {status}: {preview}").into());
    }
    let bytes = bounded_bytes(response, download_limit(SOURCE), SOURCE)?;
    let download_elapsed_ms = download_started.elapsed().as_millis();
    validate_xlsx(&bytes)?;
    save_source_bytes(
        SOURCE,
        "xlsx",
        PAGE,
        &bytes,
        download_elapsed_ms,
        output,
        manifest,
        download_control,
    )?;
    let rows = products_from_xlsx(&bytes)?;
    eprintln!(
        "MAPA: {} registros em {:.3}s",
        rows.len(),
        started.elapsed().as_secs_f64()
    );
    Ok(rows)
}

/// The products of the export in the format of `mapa_veterinary`: the one place
/// that reads the XLSX, so that every consumer of the export sees the same rows.
/// The bytes are already saved when this runs.
pub(crate) fn products_from_xlsx(bytes: &[u8]) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let raw_rows = read_xlsx(bytes)?;
    if raw_rows.is_empty() {
        return Err(
            "O XLSX de produtos farmacêuticos veterinários do MAPA não contém registros".into(),
        );
    }
    normalize_products(raw_rows)
}

fn normalize_products(rows: Vec<Value>) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    rows.into_iter()
        .map(|row| {
            let registration = field(&row, "Registro do Produto");
            let product_name = field(&row, "Nome do Produto");
            if registration.is_empty() || product_name.is_empty() {
                return Err(format!(
                    "Produto MAPA sem nome ou registro: nome=\"{}\", registro=\"{}\"",
                    log_text(product_name),
                    log_text(registration)
                )
                .into());
            }

            let presentation_text = field(&row, "Apresentação do Produto");
            let pharmaceutical_form = null_if_placeholder(field(&row, "Forma Farmacêutica"));
            let active_ingredients = split_values(field(&row, "IFA´s"));
            let control_groups = split_values(field(&row, "CS_GRUPO_CONTROLE"))
                .into_iter()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            let controlled_ingredient_flags =
                split_values(field(&row, "ST_INSUMO_CONTROLADO_PRODUTO"));
            let additional_characteristic = field(&row, "Característica Adicional");
            let is_controlled = if !control_groups.is_empty()
                || controlled_ingredient_flags.iter().any(|flag| flag == "S")
                || additional_characteristic == "CONTROLADO"
            {
                Some(true)
            } else if controlled_ingredient_flags.iter().any(|flag| flag == "N")
                || additional_characteristic == "NÃO CONTROLADO"
            {
                Some(false)
            } else {
                None
            };
            let presentations = split_presentations(&presentation_text)
                .into_iter()
                .map(|description| {
                    json!({
                        "concentration": null,
                        "physical_form": pharmaceutical_form,
                        "ggrem": null,
                        "ean": null,
                        "registration_number": registration,
                        "description": description,
                        "expanded_description": description,
                        "active_ingredient": active_ingredients.join(", "),
                        "hospital_restricted": null,
                        "maximum_price": null,
                    })
                })
                .collect::<Vec<_>>();

            let therapeutic_classes = split_values(field(&row, "Classe Farmacêutica"));
            let physical_forms = pharmaceutical_form
                .map(|value| vec![value.to_owned()])
                .unwrap_or_default();
            let manufacturer_cnpj = null_if_placeholder(field(&row, "CPF/CNPJ"));
            let manufacturer = null_if_placeholder(field(&row, "Nome  do Estabelecimento"));
            let status = null_if_placeholder(field(&row, "Situação do registro"));
            let indications = null_if_placeholder(field(&row, "Indicação"));
            let product_type = null_if_placeholder(field(&row, "Classificação do estabelecimento"));

            let veterinary_details = json!({
                "is_controlled": is_controlled,
                "control_groups": control_groups,
                "controlled_ingredient_flags": controlled_ingredient_flags,
                "species": split_values(field(&row, "Espécie Animal")),
                "administration_route": null_if_placeholder(field(&row, "Via Administração")),
                "warnings": null_if_placeholder(field(&row, "Advertência")),
                "manufacturer_name": null_if_placeholder(field(&row, "Nome Fabricante")),
                "registration_holder": manufacturer,
                "establishment_registration": null_if_placeholder(field(&row, "Registro do Estabelecimento")),
                "previous_registration": null_if_placeholder(field(&row, "Registro Anterior")),
                "additional_characteristic": null_if_placeholder(field(&row, "Característica Adicional")),
                "raw_regulatory_category": null_if_placeholder(field(&row, "Classificação do estabelecimento")),
                "registration_granted_date": excel_date(field(&row, "DT Concessão Registro")),
                "previous_registration_granted_date": excel_date(field(&row, "DT Concessão do Registro Anterior")),
                "registration_expiry_date": excel_date(field(&row, "DT Vencimento Registro")),
                "product_validity_months": null_if_placeholder(field(&row, "Validade do Produto")),
                "origin": null_if_placeholder(field(&row, "Origem")),
                "country_of_production": null_if_placeholder(field(&row, "País de Produção")),
                "importer": null_if_placeholder(field(&row, "Importador")),
                "importer_address": null_if_placeholder(field(&row, "Endereço do Importador")),
                "establishment_activities": split_values(field(&row, "Grupo Atividade")),
                "raw_material_groups": split_values(field(&row, "Grupo Matéria Prima")),
                "homeopathic_inputs": null_if_placeholder(field(&row, "Insumos Homeopáticos")),
            });

            Ok(json!({
                "source_identifier": format!("mapa_veterinary:{registration}"),
                "regulatory_identifier": registration,
                "name": product_name,
                "manufacturer": manufacturer,
                "manufacturer_cnpj": manufacturer_cnpj,
                "regulatory_status": status,
                "therapeutic_classes": therapeutic_classes,
                "regulatory_category": null,
                "reference": null,
                "synonyms": [],
                "indications": indications,
                "directions": null_if_placeholder(field(&row, "Modo de Uso")),
                "physical_forms": physical_forms,
                "regulatory_restrictions": [],
                "regulatory_restriction_types": [],
                "portaria_344_lists": [],
                "mapa_controlled_substance_lists": [],
                "sncr_prescription_types": [],
                "tarja": [],
                "fractional_dispensing": [],
                "active_ingredients": active_ingredients,
                "product_type": product_type,
                "presentations": presentations,
                "veterinary_details": veterinary_details,
            }))
        })
        .collect()
}

fn field<'a>(row: &'a Value, name: &str) -> &'a str {
    row.get(name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
}

fn null_if_placeholder(value: &str) -> Option<&str> {
    (!value.is_empty() && value != "-").then_some(value)
}

fn split_values(value: &str) -> Vec<String> {
    value
        .split([',', ';'])
        .map(str::trim)
        .filter(|part| !part.is_empty() && *part != "-")
        .map(str::to_owned)
        .collect()
}

fn split_presentations(value: &str) -> Vec<String> {
    const STARTS: &[&str] = &[
        "AMPOLA",
        "AMPOLA(S)",
        "BAGS",
        "BALDE",
        "BARRICA",
        "BIG",
        "BISNAGA",
        "BISNAGA(S)",
        "BOLSA",
        "BOLSA(S)",
        "BOMBONA",
        "BOTIJÃO",
        "CAIXA",
        "CAIXA(S)",
        "CAPSULA(S)",
        "CARTUCHO(S)",
        "COMPRIMIDO(S)",
        "DISPLAY",
        "DISPOSITIVO(S)",
        "ENVELOPE",
        "FIBROLATA",
        "FLACONETE",
        "FRASCO",
        "FRASCO-AMPOLA",
        "FRASCO(S)",
        "FRASCO(S)-AMPOLA",
        "GALÃO",
        "GALAO",
        "GARRAFA",
        "GARRAFÃO",
        "LATA",
        "OUTROS",
        "PIPETA",
        "POTE",
        "SABONETE(S)",
        "SACO",
        "SACO(S)",
        "SACHE",
        "SACHÊ(S)",
        "SERINGA",
        "SERINGA(S)",
        "SPRAY",
        "STRIP",
        "TAMBOR",
        "TABLETE",
        "TUBO",
    ];
    if value.trim().is_empty() || value.trim() == "-" {
        return Vec::new();
    }
    let mut parts = Vec::new();
    let mut start = 0;
    for (index, character) in value.char_indices() {
        if character != ',' {
            continue;
        }
        let next = value[index + character.len_utf8()..].trim_start();
        if STARTS.iter().any(|prefix| next.starts_with(prefix)) {
            let part = value[start..index].trim();
            if !part.is_empty() {
                parts.push(part.to_owned());
            }
            start = index + character.len_utf8();
        }
    }
    let tail = value[start..].trim();
    if !tail.is_empty() {
        parts.push(tail.to_owned());
    }
    parts
}

fn excel_date(value: &str) -> Option<String> {
    let serial = value.parse::<f64>().ok()?;
    if !serial.is_finite() || serial < 0.0 {
        return None;
    }
    let whole_days = serial.floor() as i64;
    NaiveDate::from_ymd_opt(1899, 12, 30)?
        .checked_add_signed(ChronoDuration::days(whole_days))
        .map(|date| date.format("%Y-%m-%d").to_string())
}

fn connect_websocket(
    request: Request,
) -> Result<
    (
        tungstenite::WebSocket<MaybeTlsStream<TcpStream>>,
        tungstenite::handshake::client::Response,
    ),
    Box<dyn std::error::Error>,
> {
    let host = request
        .uri()
        .host()
        .ok_or("URL do WebSocket sem hostname")?;
    let port = request.uri().port_u16().unwrap_or(443);
    let addresses = (host, port).to_socket_addrs()?;
    let mut last_error = None;
    let mut stream = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, Duration::from_secs(30)) {
            Ok(connected) => {
                stream = Some(connected);
                break;
            }
            Err(error) => last_error = Some(error),
        }
    }
    let stream = stream.ok_or_else(|| {
        last_error.unwrap_or_else(|| std::io::Error::other("hostname não resolveu endereços"))
    })?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    tungstenite::client_tls_with_config(request, stream, None, None).map_err(|error| {
        format!(
            "Handshake WebSocket do MAPA falhou: {}",
            log_excerpt(&format!("{error:?}"), 240)
        )
        .into()
    })
}

fn csrf_cookie(header: &str) -> Option<&str> {
    header.split(';').find_map(|cookie| {
        let (name, value) = cookie.trim().split_once('=')?;
        matches!(
            name.to_ascii_lowercase().as_str(),
            "qlik-csrf-token" | "csrf-token"
        )
        .then_some(value)
    })
}

fn request_csrf_token(
    client: &reqwest::blocking::Client,
    page_url: &reqwest::Url,
) -> Result<String, Box<dyn std::error::Error>> {
    let xrfkey = rand::rng()
        .sample_iter(&Alphanumeric)
        .take(16)
        .map(char::from)
        .collect::<String>();
    let mut token_url = page_url.clone();
    token_url.set_path("/publico/qps/csrftoken");
    token_url.query_pairs_mut().append_pair("Xrfkey", &xrfkey);
    let response = client
        .get(token_url)
        .header("X-Qlik-Xrfkey", &xrfkey)
        .send()?;
    if !response.status().is_success() {
        let status = response.status();
        let preview = error_preview(response);
        return Err(format!("Endpoint CSRF do MAPA respondeu HTTP {status}: {preview}").into());
    }
    response
        .headers()
        .get("qlik-csrf-token")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .ok_or_else(|| "Endpoint CSRF do MAPA não retornou qlik-csrf-token".into())
}

struct QlikRpc {
    next_id: u64,
}

impl QlikRpc {
    fn new() -> Self {
        Self { next_id: 1 }
    }

    fn call(
        &mut self,
        socket: &mut tungstenite::WebSocket<MaybeTlsStream<std::net::TcpStream>>,
        handle: i64,
        method: &str,
        params: Value,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let id = self.next_id;
        self.next_id += 1;
        let request = json!({
            "jsonrpc": "2.0",
            "id": id,
            "handle": handle,
            "method": method,
            "params": params,
        });
        socket.send(Message::Text(request.to_string().into()))?;
        loop {
            let message = socket.read()?;
            match message {
                Message::Text(text) => {
                    let response: Value = serde_json::from_str(&text)?;
                    if response.get("id").and_then(Value::as_u64) != Some(id) {
                        continue;
                    }
                    if response.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                        return Err(format!("Resposta JSON-RPC inválida para {method}").into());
                    }
                    if let Some(error) = response.get("error") {
                        return Err(format!(
                            "Erro JSON-RPC em {method}: {}",
                            log_excerpt(&error.to_string(), 240)
                        )
                        .into());
                    }
                    let result = response
                        .get("result")
                        .ok_or_else(|| format!("Resposta sem result para {method}"))?;
                    check_warnings(result, method)?;
                    return Ok(result.clone());
                }
                Message::Ping(data) => socket.send(Message::Pong(data))?,
                Message::Close(frame) => {
                    return Err(format!(
                        "WebSocket do Qlik fechou durante {method}: {}",
                        log_excerpt(&format!("{frame:?}"), 240)
                    )
                    .into());
                }
                Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => {}
            }
        }
    }
}

fn check_warnings(value: &Value, method: &str) -> Result<(), Box<dyn std::error::Error>> {
    match value {
        Value::Object(object) => {
            if let Some(warnings) = object.get("qWarnings") {
                let has_warning = warnings.as_array().is_some_and(|items| !items.is_empty())
                    || (!warnings.is_null() && !warnings.as_array().is_some());
                if has_warning {
                    return Err(format!(
                        "Qlik retornou qWarnings em {method}: {}",
                        log_excerpt(&warnings.to_string(), 240)
                    )
                    .into());
                }
            }
            for child in object.values() {
                check_warnings(child, method)?;
            }
        }
        Value::Array(items) => {
            for child in items {
                check_warnings(child, method)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn returned_handle(value: &Value) -> Result<i64, Box<dyn std::error::Error>> {
    find_integer(value, "qHandle").ok_or_else(|| "Resposta Qlik sem qHandle".into())
}

fn find_integer(value: &Value, key: &str) -> Option<i64> {
    match value {
        Value::Object(object) => object
            .get(key)
            .and_then(Value::as_i64)
            .or_else(|| object.values().find_map(|child| find_integer(child, key))),
        Value::Array(items) => items.iter().find_map(|child| find_integer(child, key)),
        _ => None,
    }
}

fn find_string<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    match value {
        Value::Object(object) => object
            .get(key)
            .and_then(Value::as_str)
            .or_else(|| object.values().find_map(|child| find_string(child, key))),
        Value::Array(items) => items.iter().find_map(|child| find_string(child, key)),
        _ => None,
    }
}

fn export_url(q_url: &str) -> Result<reqwest::Url, Box<dyn std::error::Error>> {
    let origin = reqwest::Url::parse("https://mapa-indicadores.agricultura.gov.br/")?;
    let (path, query) = q_url.split_once('?').unwrap_or((q_url, ""));
    let mut path_url = if q_url.starts_with("https://") {
        reqwest::Url::parse(q_url)?
    } else {
        let path = path.trim_start_matches('/');
        let path = if path.starts_with("publico/") {
            format!("/{path}")
        } else {
            format!("/publico/{path}")
        };
        let mut url = origin.clone();
        url.set_path(&path);
        if !query.is_empty() {
            url.set_query(Some(query));
        }
        url
    };
    if path_url.host_str() != origin.host_str() || path_url.scheme() != "https" {
        return Err("qUrl do Qlik aponta para uma origem não confiável".into());
    }
    if !path_url.path().starts_with("/publico/") {
        let rewritten = format!("/publico{}", path_url.path());
        path_url.set_path(&rewritten);
    }
    Ok(path_url)
}

fn validate_xlsx(bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    if !matches!(
        bytes.get(..4),
        Some(b"PK\x03\x04" | b"PK\x05\x06" | b"PK\x07\x08")
    ) {
        let preview = log_excerpt(
            &String::from_utf8_lossy(&bytes[..bytes.len().min(160)]),
            160,
        );
        return Err(format!("ExportData não retornou XLSX válido (início: {preview:?})").into());
    }
    let mut archive = open_zip(bytes, &WORKBOOK, SOURCE)?;
    if archive.by_name("xl/workbook.xml").is_err() {
        return Err("Arquivo ZIP recebido não contém xl/workbook.xml".into());
    }
    Ok(())
}

/// Rows of the first sheet of the export, read within the limits of ADR 0005.
fn read_xlsx(bytes: &[u8]) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    read_xlsx_with(bytes, &WORKBOOK_LIMITS)
}

/// `read_xlsx` with explicit limits, for the tests.
fn read_xlsx_with(
    bytes: &[u8],
    limits: &WorkbookLimits,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let mut workbook = open_xlsx(bytes, SOURCE, limits)?;
    let sheet_name = workbook
        .sheet_names()
        .first()
        .cloned()
        .ok_or("XLSX do MAPA não contém planilhas")?;
    let mut budget = SheetBudget::new(SOURCE, &limits.sheets);
    let range = read_sheet(&mut workbook, &sheet_name, &mut budget)?;
    let mut rows = range.rows();
    let header_row = rows.next().ok_or("Planilha do MAPA está vazia")?;
    let mut used = BTreeSet::new();
    let headers = header_row
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let header = value.to_string().trim().to_owned();
            let base = if header.is_empty() {
                format!("column_{}", index + 1)
            } else {
                header
            };
            let mut unique = base.clone();
            let mut suffix = 2;
            while !used.insert(unique.clone()) {
                unique = format!("{base}_{suffix}");
                suffix += 1;
            }
            unique
        })
        .collect::<Vec<_>>();
    for required in ["CS_GRUPO_CONTROLE", "ST_INSUMO_CONTROLADO_PRODUTO"] {
        if !headers.iter().any(|header| header == required) {
            return Err(format!("XLSX do MAPA sem a coluna de controle {required}").into());
        }
    }
    // The keys of an object are `String`s, so every row of the output holds a
    // copy of every header: the copies are charged before they are made.
    let keys: u64 = headers.iter().map(|header| header.len() as u64).sum();
    budget.charge_text(
        (range.height() as u64)
            .saturating_sub(1)
            .saturating_mul(keys),
        "chaves das linhas do MAPA",
    )?;
    let output = rows
        .filter(|row| row.iter().any(|cell| !matches!(cell, Data::Empty)))
        .map(|row| {
            let mut object = serde_json::Map::new();
            for (index, header) in headers.iter().enumerate() {
                object.insert(
                    header.clone(),
                    row.get(index).map(data_value).unwrap_or(Value::Null),
                );
            }
            Value::Object(object)
        })
        .collect();
    Ok(output)
}

fn data_value(value: &Data) -> Value {
    match value {
        Data::Empty => Value::Null,
        Data::String(value) | Data::DateTimeIso(value) | Data::DurationIso(value) => {
            Value::String(value.clone())
        }
        Data::Int(value) => json!(value),
        Data::Float(value) => serde_json::Number::from_f64(*value)
            .map(Value::Number)
            .unwrap_or(Value::Null),
        Data::Bool(value) => json!(value),
        Data::DateTime(value) => Value::String(value.to_string()),
        Data::Error(value) => Value::String(format!("{value:?}")),
    }
}

/// A synthetic export of the MAPA panel with every column of the real one, for
/// the tests of this module and of the catalog that is grouped from it.
#[cfg(test)]
pub(crate) mod synthetic {
    use crate::minimal_xlsx::{Cell, workbook};

    /// The columns of the real export, in its order.
    pub(crate) const COLUMNS: [&str; 34] = [
        "Nome do Produto",
        "Forma Farmacêutica",
        "Apresentação do Produto",
        "Registro do Produto",
        "Situação do registro",
        "DT Concessão Registro",
        "DT Vencimento Registro",
        "DT Renovação do Registro do Produto",
        "Registro Anterior",
        "DT Concessão do Registro Anterior",
        "DT Validade do Registro Anterior do Produto",
        "IFA´s",
        "Insumos Homeopáticos",
        "Característica Adicional",
        "Classe Farmacêutica",
        "Espécie Animal",
        "Registro do Estabelecimento",
        "Nome  do Estabelecimento",
        "CPF/CNPJ",
        "Classificação do estabelecimento",
        "UF",
        "Grupo Atividade",
        "Validade do Produto",
        "Via Administração",
        "Modo de Uso",
        "Advertência",
        "Grupo Matéria Prima",
        "Origem",
        "Nome Fabricante",
        "País de Produção",
        "Importador",
        "Indicação",
        "CS_GRUPO_CONTROLE",
        "ST_INSUMO_CONTROLADO_PRODUTO",
    ];

    /// One product: the columns it fills, by name. The others stay empty.
    pub(crate) type Product = [(&'static str, &'static str)];

    /// The workbook of the products, with the header of the real export.
    pub(crate) fn export(products: &[&Product]) -> Vec<u8> {
        let header: Vec<Cell> = COLUMNS.iter().map(|name| Cell::Text(name)).collect();
        let rows: Vec<Vec<Cell>> = products
            .iter()
            .map(|product| {
                COLUMNS
                    .iter()
                    .map(|name| {
                        product
                            .iter()
                            .find(|(column, _)| column == name)
                            .map_or(Cell::Empty, |(_, value)| Cell::Text(value))
                    })
                    .collect()
            })
            .collect();
        let mut sheet: Vec<&[Cell]> = vec![&header];
        sheet.extend(rows.iter().map(Vec::as_slice));
        workbook(&[("Planilha1", &sheet)])
    }

    const IVERMAX: &Product = &[
        ("Nome do Produto", "IVERMAX 1%"),
        ("Forma Farmacêutica", "SOLUÇAO"),
        (
            "Apresentação do Produto",
            "FRASCO(S) COM 50 ML, FRASCO(S) COM 500 ML",
        ),
        ("Registro do Produto", "SP0000001-1"),
        ("Situação do registro", "Ativo"),
        ("DT Concessão Registro", "44000"),
        ("DT Vencimento Registro", "47000"),
        ("Registro Anterior", "SP-OLD-1"),
        ("IFA´s", "IVERMECTINA"),
        ("Característica Adicional", "NÃO CONTROLADO"),
        ("Classe Farmacêutica", "ANTIPARASITARIO"),
        ("Espécie Animal", "BOVINO, CAO"),
        ("Registro do Estabelecimento", "SP-0001"),
        ("Nome  do Estabelecimento", "LABORATÓRIO ÁGUIA LTDA"),
        ("CPF/CNPJ", "12345678000190"),
        ("Classificação do estabelecimento", "FABRICANTE"),
        ("Grupo Atividade", "FABRICAR, IMPORTAR"),
        ("Validade do Produto", "24"),
        ("Via Administração", "SUBCUTANEA"),
        ("Modo de Uso", "Aplicar 1 mL a cada 50 kg"),
        ("Advertência", "Nao usar em animais em lactacao"),
        ("Origem", "NACIONAL"),
        ("Nome Fabricante", "ÁGUIA"),
        ("Indicação", "Endoparasitas e ectoparasitas"),
        ("CS_GRUPO_CONTROLE", "-"),
        ("ST_INSUMO_CONTROLADO_PRODUTO", "N"),
    ];

    /// The same active ingredient and form as `IVERMAX`: the same group.
    const IVERSOL: &Product = &[
        ("Nome do Produto", "IVERSOL"),
        ("Forma Farmacêutica", "SOLUÇAO"),
        ("Apresentação do Produto", "FRASCO(S) COM 100 ML"),
        ("Registro do Produto", "SP0000002-1"),
        ("Situação do registro", "Ativo"),
        ("IFA´s", "IVERMECTINA"),
        ("Característica Adicional", "NÃO CONTROLADO"),
        ("Classe Farmacêutica", "ANTIPARASITARIO"),
        ("Espécie Animal", "OVINO"),
        ("Nome  do Estabelecimento", "VETERINÁRIA DO SUL SA"),
        ("CPF/CNPJ", "98765432000110"),
        ("CS_GRUPO_CONTROLE", "-"),
        ("ST_INSUMO_CONTROLADO_PRODUTO", "N"),
    ];

    const ANESTESIL: &Product = &[
        ("Nome do Produto", "ANESTESIL"),
        ("Forma Farmacêutica", "INJETÁVEL"),
        ("Apresentação do Produto", "FRASCO-AMPOLA COM 10 ML"),
        ("Registro do Produto", "SP0000003-1"),
        ("Situação do registro", "Ativo"),
        ("IFA´s", "CLORIDRATO DE XILAZINA, CLORIDRATO DE CETAMINA"),
        ("Característica Adicional", "CONTROLADO"),
        ("Classe Farmacêutica", "ANESTESICO"),
        ("Espécie Animal", "CAO, GATO"),
        ("Nome  do Estabelecimento", "ANESTÉSICOS VET LTDA"),
        ("CPF/CNPJ", "11222333000144"),
        ("Via Administração", "INTRAMUSCULAR"),
        ("CS_GRUPO_CONTROLE", "C1,B"),
        ("ST_INSUMO_CONTROLADO_PRODUTO", "S,N"),
    ];

    /// Active, but without a registration number (`-`).
    const WITHOUT_REGISTRATION: &Product = &[
        ("Nome do Produto", "PRODUTO ANTIGO"),
        ("Forma Farmacêutica", "PÓ"),
        ("Registro do Produto", "-"),
        ("Situação do registro", "Ativo"),
        ("Registro Anterior", "SP-OLD-9"),
        ("IFA´s", "ALBENDAZOL"),
        ("Espécie Animal", "BOVINO"),
        ("CS_GRUPO_CONTROLE", "-"),
        ("ST_INSUMO_CONTROLADO_PRODUTO", "-"),
    ];

    const CANCELLED: &Product = &[
        ("Nome do Produto", "PRODUTO CANCELADO"),
        ("Forma Farmacêutica", "SOLUÇAO"),
        ("Registro do Produto", "SP0000005-1"),
        ("Situação do registro", "Cancelado"),
        ("IFA´s", "IVERMECTINA"),
        ("Espécie Animal", "BOVINO"),
        ("CS_GRUPO_CONTROLE", "-"),
        ("ST_INSUMO_CONTROLADO_PRODUTO", "N"),
    ];

    /// Without an active ingredient: grouped by the name and the form.
    const SHAMPOO: &Product = &[
        ("Nome do Produto", "SHAMPOO PET"),
        ("Forma Farmacêutica", "SHAMPOO"),
        ("Apresentação do Produto", "FRASCO COM 200 ML"),
        ("Registro do Produto", "SP0000006-1"),
        ("Situação do registro", "Ativo"),
        ("IFA´s", "-"),
        ("Característica Adicional", "PESTICIDAS"),
        ("Classe Farmacêutica", "PESTICIDA"),
        ("Espécie Animal", "CAO"),
        ("Nome  do Estabelecimento", "PET CARE LTDA"),
        ("CPF/CNPJ", "55666777000188"),
        ("CS_GRUPO_CONTROLE", "-"),
        ("ST_INSUMO_CONTROLADO_PRODUTO", "-"),
    ];

    /// A disinfectant with no species: not applied in the animal.
    const DISINFECTANT: &Product = &[
        ("Nome do Produto", "DESINFETANTE DE GALPAO"),
        ("Forma Farmacêutica", "SOLUÇAO"),
        ("Registro do Produto", "SP0000007-1"),
        ("Situação do registro", "Ativo"),
        ("IFA´s", "GLUTARALDEIDO"),
        ("Classe Farmacêutica", "DESINFETANTE"),
        ("Espécie Animal", "-"),
        ("CS_GRUPO_CONTROLE", "-"),
        ("ST_INSUMO_CONTROLADO_PRODUTO", "N"),
    ];

    /// Only "does not apply" as the species.
    const NOT_APPLICABLE: &Product = &[
        ("Nome do Produto", "SANITIZANTE"),
        ("Forma Farmacêutica", "PÓ"),
        ("Registro do Produto", "SP0000008-1"),
        ("Situação do registro", "Ativo"),
        ("IFA´s", "MONOPERSULFATO DE POTASSIO"),
        ("Classe Farmacêutica", "ANTISSEPTICO"),
        ("Espécie Animal", "NAO SE APLICA"),
        ("CS_GRUPO_CONTROLE", "-"),
        ("ST_INSUMO_CONTROLADO_PRODUTO", "N"),
    ];

    /// Two rows of the same registration, in the same group, with other species.
    const TWO_ROWS_A: &Product = &[
        ("Nome do Produto", "PODOCUR"),
        ("Forma Farmacêutica", "SOLUÇAO"),
        ("Apresentação do Produto", "FRASCO COM 1 L"),
        ("Registro do Produto", "SP0000009-1"),
        ("Situação do registro", "Ativo"),
        ("IFA´s", "FORMALDEIDO"),
        ("Classe Farmacêutica", "ANTISSEPTICO"),
        ("Espécie Animal", "BOVINO"),
        ("Nome  do Estabelecimento", "CASCOS LTDA"),
        ("CPF/CNPJ", "22333444000155"),
        ("Importador", "IMPORTADORA A"),
        ("CS_GRUPO_CONTROLE", "-"),
        ("ST_INSUMO_CONTROLADO_PRODUTO", "N"),
    ];

    const TWO_ROWS_B: &Product = &[
        ("Nome do Produto", "PODOCUR"),
        ("Forma Farmacêutica", "SOLUÇAO"),
        ("Apresentação do Produto", "FRASCO COM 1 L"),
        ("Registro do Produto", "SP0000009-1"),
        ("Situação do registro", "Ativo"),
        ("IFA´s", "FORMALDEIDO"),
        ("Classe Farmacêutica", "ANTISSEPTICO"),
        ("Espécie Animal", "OVINO"),
        ("Nome  do Estabelecimento", "CASCOS LTDA"),
        ("CPF/CNPJ", "22333444000155"),
        ("Importador", "IMPORTADORA B"),
        ("CS_GRUPO_CONTROLE", "-"),
        ("ST_INSUMO_CONTROLADO_PRODUTO", "N"),
    ];

    /// A holder that is a person (a CPF of 11 digits).
    const INDIVIDUAL: &Product = &[
        ("Nome do Produto", "VERMIFUGO CASEIRO"),
        ("Forma Farmacêutica", "COMPRIMIDO"),
        ("Registro do Produto", "SP0000010-1"),
        ("Situação do registro", "Ativo"),
        ("IFA´s", "PRAZIQUANTEL"),
        ("Espécie Animal", "CAO"),
        ("Nome  do Estabelecimento", "JOSE DA SILVA"),
        ("CPF/CNPJ", "12345678901"),
        ("CS_GRUPO_CONTROLE", "-"),
        ("ST_INSUMO_CONTROLADO_PRODUTO", "N"),
    ];

    /// The products of the synthetic export.
    pub(crate) fn products() -> Vec<&'static Product> {
        vec![
            IVERMAX,
            IVERSOL,
            ANESTESIL,
            WITHOUT_REGISTRATION,
            CANCELLED,
            SHAMPOO,
            DISINFECTANT,
            NOT_APPLICABLE,
            TWO_ROWS_A,
            TWO_ROWS_B,
            INDIVIDUAL,
        ]
    }

    /// The export with every product above.
    pub(crate) fn bytes() -> Vec<u8> {
        export(&products())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minimal_xlsx::{Cell, workbook, workbook_cells};
    use crate::source_limits::SheetLimits;

    const CONTROL_HEADER: [Cell<'static>; 4] = [
        Cell::Text("Registro do Produto"),
        Cell::Text("Nome do Produto"),
        Cell::Text("CS_GRUPO_CONTROLE"),
        Cell::Text("ST_INSUMO_CONTROLADO_PRODUTO"),
    ];

    #[test]
    fn read_xlsx_from_bytes_keeps_rows() {
        let bytes = workbook(&[(
            "Planilha1",
            &[
                &CONTROL_HEADER,
                &[
                    Cell::Text("A-1"),
                    Cell::Text("Produto"),
                    Cell::Text("C1,B"),
                    Cell::Text("S"),
                ],
                // A fully empty row is dropped; a short row gets nulls.
                &[Cell::Empty],
                &[Cell::Number(7.0), Cell::Text("Curto")],
            ],
        )]);
        let rows = read_xlsx(&bytes).unwrap();
        assert_eq!(
            rows,
            [
                json!({
                    "Registro do Produto": "A-1",
                    "Nome do Produto": "Produto",
                    "CS_GRUPO_CONTROLE": "C1,B",
                    "ST_INSUMO_CONTROLADO_PRODUTO": "S",
                }),
                json!({
                    "Registro do Produto": 7.0,
                    "Nome do Produto": "Curto",
                    "CS_GRUPO_CONTROLE": null,
                    "ST_INSUMO_CONTROLADO_PRODUTO": null,
                }),
            ]
        );
    }

    #[test]
    fn read_xlsx_requires_control_columns_and_respects_limits() {
        let bytes = workbook(&[("P", &[&[Cell::Text("Registro do Produto")]])]);
        let error = read_xlsx(&bytes).unwrap_err().to_string();
        assert!(error.contains("CS_GRUPO_CONTROLE"), "{error}");
        let inflated = workbook_cells(&[(
            "P",
            &[
                (0, 0, Cell::Text("a")),
                (1_048_575, 16_383, Cell::Text("b")),
            ],
        )]);
        let error = read_xlsx(&inflated).unwrap_err().to_string();
        assert!(
            error.contains("excede o teto") && error.contains(SOURCE),
            "{error}"
        );
        let error = validate_xlsx(b"<html>\x1b[31m").unwrap_err().to_string();
        assert!(
            error.contains("XLSX válido") && !error.contains('\u{1b}'),
            "{error}"
        );
    }

    #[test]
    fn read_xlsx_charges_the_header_keys_of_every_row() {
        // 64 headers of 1.000 characters and 200 rows: the keys are copied for
        // every row of the output, 12,8 MB of keys from a few KB of file.
        let headers = (0..64)
            .map(|n| match n {
                0 => "CS_GRUPO_CONTROLE".to_string(),
                1 => "ST_INSUMO_CONTROLADO_PRODUTO".to_string(),
                n => format!("{n:0>1000}"),
            })
            .collect::<Vec<_>>();
        let mut cells = headers
            .iter()
            .enumerate()
            .map(|(column, header)| (0, column as u32, Cell::Text(header)))
            .collect::<Vec<_>>();
        for row in 1..=200 {
            cells.push((row, 0, Cell::Text("C1")));
        }
        let bytes = workbook_cells(&[("P", &cells)]);
        let small = WorkbookLimits {
            sheets: SheetLimits {
                max_text_bytes: 1_000_000,
                ..WORKBOOK_LIMITS.sheets
            },
            ..WORKBOOK_LIMITS
        };
        let error = read_xlsx_with(&bytes, &small).unwrap_err().to_string();
        assert!(
            error.contains("chaves das linhas do MAPA") && error.contains("> 1000000"),
            "{error}"
        );
        // With the production budget the same sheet is read.
        assert_eq!(read_xlsx(&bytes).unwrap().len(), 200);
    }

    #[test]
    fn preserves_qlik_groups_without_inferring_regulatory_lists() {
        let rows = normalize_products(vec![json!({
            "Registro do Produto": "test-1",
            "Nome do Produto": "Example",
            "IFA´s": "CLORIDRATO DE CETAMINA",
            "CS_GRUPO_CONTROLE": "C1,B,C1",
            "ST_INSUMO_CONTROLADO_PRODUTO": "N,S",
            "Característica Adicional": "NÃO CONTROLADO",
        })])
        .unwrap();
        assert_eq!(rows[0]["mapa_controlled_substance_lists"], json!([]));
        let details = &rows[0]["veterinary_details"];
        assert_eq!(details["control_groups"], json!(["B", "C1"]));
        assert_eq!(details["controlled_ingredient_flags"], json!(["N", "S"]));
        assert_eq!(details["is_controlled"], true);
    }

    #[test]
    fn product_without_name_reports_neutralized_source_text() {
        let error = normalize_products(vec![json!({
            "Registro do Produto": "R\u{202e}1\u{1b}",
            "Nome do Produto": "",
        })])
        .unwrap_err()
        .to_string();
        assert!(error.contains(r#"registro="R\u{202e}1\u{1b}""#), "{error}");
        assert!(
            !error.contains('\u{202e}') && !error.contains('\u{1b}'),
            "{error}"
        );
    }

    #[test]
    fn distinguishes_explicit_control_status_from_unknown_without_using_ingredients() {
        for (flags, characteristic, expected) in [
            ("S", "OUTROS PRODUTOS", json!(true)),
            ("N,S", "OUTROS PRODUTOS", json!(true)),
            ("N", "OUTROS PRODUTOS", json!(false)),
            ("-", "CONTROLADO", json!(true)),
            ("-", "NÃO CONTROLADO", json!(false)),
            ("-", "OUTROS PRODUTOS", Value::Null),
        ] {
            let rows = normalize_products(vec![json!({
                "Registro do Produto": "test-1",
                "Nome do Produto": "Example",
                "IFA´s": "CETAMINA",
                "CS_GRUPO_CONTROLE": "-",
                "ST_INSUMO_CONTROLADO_PRODUTO": flags,
                "Característica Adicional": characteristic,
            })])
            .unwrap();
            assert_eq!(rows[0]["veterinary_details"]["is_controlled"], expected);
            assert_eq!(rows[0]["veterinary_details"]["control_groups"], json!([]));
            assert_eq!(rows[0]["mapa_controlled_substance_lists"], json!([]));
        }
    }

    /// The golden file of the old catalog: what the export of `synthetic` becomes
    /// in `mapa_veterinary`. It was written with the code before `mapa_veterinary`
    /// had a second consumer and is never rewritten (the catalog stays as it is).
    const GOLDEN: &str = "tests/fixtures/mapa/products.json";

    #[test]
    fn the_old_catalog_keeps_its_bytes() {
        let rows = products_from_xlsx(&synthetic::bytes()).unwrap();
        let produced = serde_json::to_vec_pretty(&rows).unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(GOLDEN);
        let golden = std::fs::read(&path).unwrap();
        assert!(produced == golden, "the bytes of mapa_veterinary changed");
    }

    /// The real export of a preserved run must give the batches of that run, byte
    /// for byte. Run with `MAPA_XLSX=<run>/sources/<export>.xlsx
    /// MAPA_EXPECTED_DIR=<run>/mapa-veterinary/products cargo test --locked
    /// mapa::tests::the_real_export_gives_the_batches_of_the_preserved_run --
    /// --ignored`.
    #[test]
    #[ignore = "needs a preserved run: MAPA_XLSX and MAPA_EXPECTED_DIR"]
    fn the_real_export_gives_the_batches_of_the_preserved_run() {
        let xlsx = std::env::var("MAPA_XLSX").expect("MAPA_XLSX");
        let expected = std::path::PathBuf::from(
            std::env::var("MAPA_EXPECTED_DIR").expect("MAPA_EXPECTED_DIR"),
        );
        let rows = products_from_xlsx(&std::fs::read(&xlsx).unwrap()).unwrap();
        let root = std::env::temp_dir().join(format!("catalogo-mapa-bytes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        crate::output::write_batches(&root, "products", rows, 1000).unwrap();
        let batches = |dir: &std::path::Path| {
            let mut names = std::fs::read_dir(dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .filter(|name| name.starts_with("batch-") && name.ends_with(".json"))
                .collect::<Vec<_>>();
            names.sort();
            names
        };
        let names = batches(&expected);
        assert!(!names.is_empty());
        assert_eq!(batches(&root.join("products")), names);
        for name in &names {
            let produced = std::fs::read(root.join("products").join(name)).unwrap();
            let preserved = std::fs::read(expected.join(name)).unwrap();
            assert!(
                produced == preserved,
                "{name} differs from the preserved run"
            );
        }
        std::fs::remove_dir_all(&root).unwrap();
        eprintln!("{} batches, byte for byte", names.len());
    }
}
