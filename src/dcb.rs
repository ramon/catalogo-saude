use crate::downloads::{DownloadControl, Manifest, fetch, latest_dcb_url};
use calamine::{Data, Reader, open_workbook_auto_from_rs};
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::{io::Cursor, path::Path};

pub fn collect(
    client: &Client,
    reuse_sources: bool,
    output: &Path,
    manifest: &mut Manifest,
    download_control: &mut DownloadControl,
) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
    let url = latest_dcb_url(client)?;
    let bytes = fetch(
        client,
        "dcb",
        &url,
        reuse_sources,
        output,
        manifest,
        download_control,
    )?;
    let mut workbook = open_workbook_auto_from_rs(Cursor::new(bytes))?;
    let sheet_name = workbook
        .sheet_names()
        .into_iter()
        .find(|name| name.to_lowercase().contains("lista"))
        .ok_or("Planilha DCB sem aba da lista consolidada")?;
    let range = workbook.worksheet_range(&sheet_name)?;
    let (header_row, columns) = range
        .rows()
        .enumerate()
        .find_map(|(index, row)| {
            let headers = row.iter().map(cell_text).collect::<Vec<_>>();
            let name = find_column(
                &headers,
                &[
                    "DENOMINAÇÃO COMUM BRASILEIRA",
                    "DENOMINACAO COMUM BRASILEIRA",
                ],
            )?;
            let cas = find_column(&headers, &["Nº CAS", "N CAS", "CAS"])?;
            let class = find_column(&headers, &["CLASSIFICAÇÃO", "CLASSIFICACAO"])?;
            let number = find_column(&headers, &["Nº DCB", "N DCB", "DCB"])?;
            Some((index, (number, name, cas, class)))
        })
        .ok_or("Não foi possível localizar as colunas DCB, denominação, CAS e classificação")?;

    let (number_column, name_column, cas_column, class_column) = columns;
    let mut rows = Vec::new();
    for row in range.rows().skip(header_row + 1) {
        let name = cell_at(row, name_column);
        if name.is_empty() {
            continue;
        }
        rows.push(json!({
            "dcb_number": cell_at(row, number_column),
            "name": name,
            "cas": cell_at(row, cas_column),
            "classification": cell_at(row, class_column),
        }));
    }
    if rows.is_empty() {
        return Err("A planilha DCB vigente não contém registros".into());
    }
    rows.sort_by_key(|row| {
        row["dcb_number"]
            .as_str()
            .and_then(|number| number.parse::<u32>().ok())
            .unwrap_or(u32::MAX)
    });
    eprintln!("DCB: {} denominações normalizadas", rows.len());
    Ok(rows)
}

fn find_column(headers: &[String], candidates: &[&str]) -> Option<usize> {
    headers.iter().position(|header| {
        let normalized = header.trim().to_uppercase();
        candidates.iter().any(|candidate| normalized == *candidate)
    })
}

fn cell_at(row: &[Data], column: usize) -> String {
    row.get(column).map(cell_text).unwrap_or_default()
}

fn cell_text(cell: &Data) -> String {
    match cell {
        Data::DateTime(value) => {
            let (year, month, day, _, _, _, _) = value.to_ymd_hms_milli();
            format!("{year}-{month:02}-{day:02}")
        }
        Data::DateTimeIso(value) | Data::String(value) => value.trim().to_string(),
        Data::Empty => String::new(),
        _ => cell.to_string().trim().to_string(),
    }
}
