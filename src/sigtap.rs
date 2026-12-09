use crate::anvisa::get;
use crate::log_text::log_text;
use crate::source_limits::{
    ARCHIVE, ByteBudget, LimitExceeded, SIGTAP_TABLES, SheetBudget, TABLE_CELL_COST,
    TABLE_ROW_COST, TableLimits, WORKBOOK_LIMITS, ZipLimits, check_header, open_xlsx, open_zip,
    read_sheet,
};
use encoding_rs::WINDOWS_1252;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    io::{Cursor, Read},
};
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use zip::ZipArchive;

type Normalized = (Vec<Value>, Vec<Value>, Vec<Value>, Vec<Value>, Vec<Value>);

/// The batches of the `sigtap` catalog and what the TUSS 22 catalog reads of
/// the same sources, read once (ADR 0001).
pub fn normalize_sigtap_and_inputs(
    bytes: &[u8],
    ans_bytes: &[u8],
) -> Result<(Normalized, TussInputs), Box<dyn std::error::Error>> {
    normalize_sigtap_and_inputs_with(bytes, ans_bytes, &ARCHIVE, &SIGTAP_TABLES)
}

/// A SIGTAP code or name pair: the code of a group, subgroup or form of
/// organization and its name (empty when the package has no row for it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Named {
    pub code: String,
    pub name: String,
}

/// A procedure of the SIGTAP and where it sits in the hierarchy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SigtapProcedure {
    pub name: String,
    pub group: Named,
    pub subgroup: Named,
    pub form: Named,
}

/// The procedures of the SIGTAP package by code, of every group.
pub(crate) type ProcedureIndex = BTreeMap<String, SigtapProcedure>;

/// A row of the ANS spreadsheet whose "Status Final" is "Mapeado", as the
/// sheet has it: the codes padded to their width (empty when not a number), the
/// grade and the situation untouched. The reader refuses nothing; whoever
/// uses a value decides what it may be.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MappedRow {
    pub tuss_code: String,
    pub tuss_name: String,
    pub sigtap_code: String,
    pub grade: String,
    pub situation: String,
}

/// What the TUSS 22 catalog reads of the SIGTAP and ANS sources.
pub(crate) struct TussInputs {
    pub procedures: ProcedureIndex,
    pub mapped: Vec<MappedRow>,
}

/// The SIGTAP tables and the ANS spreadsheet as the TUSS 22 catalog needs
/// them, without building any of the batches of the `sigtap` catalog.
pub(crate) fn tuss_inputs(
    bytes: &[u8],
    ans_bytes: &[u8],
) -> Result<TussInputs, Box<dyn std::error::Error>> {
    let tables = read_tables(bytes, &ARCHIVE, &SIGTAP_TABLES)?;
    Ok(TussInputs {
        procedures: procedure_index(&tables)?,
        mapped: read_ans_rows(ans_bytes)?,
    })
}

/// Every procedure of the package by code, of every group, with the group,
/// subgroup and form it sits in. The first row of a code stays. Both paths
/// that feed the TUSS 22 catalog (the isolated run and the full collection)
/// build the index here, so they cannot disagree (ADR 0001, decision 5).
fn procedure_index(tables: &Tables) -> Result<ProcedureIndex, Box<dyn std::error::Error>> {
    let groups = index(tables, "tb_grupo", "CO_GRUPO");
    let subgroups = composite_index(tables, "tb_sub_grupo", &["CO_GRUPO", "CO_SUB_GRUPO"]);
    let organizations = composite_index(
        tables,
        "tb_forma_organizacao",
        &["CO_GRUPO", "CO_SUB_GRUPO", "CO_FORMA_ORGANIZACAO"],
    );
    let mut procedures = ProcedureIndex::new();
    for row in tables.get("tb_procedimento").into_iter().flatten() {
        let code = get(row, "CO_PROCEDIMENTO");
        if code.is_empty() {
            continue;
        }
        let hierarchy = hierarchy(row, &groups, &subgroups, &organizations)?;
        procedures
            .entry(code)
            .or_insert_with(|| hierarchy.procedure(row));
    }
    Ok(procedures)
}

/// The batches of the `sigtap` catalog with explicit limits, for the tests.
#[cfg(test)]
fn normalize_sigtap_with(
    bytes: &[u8],
    ans_bytes: &[u8],
    archive_limits: &ZipLimits,
    table_limits: &TableLimits,
) -> Result<Normalized, Box<dyn std::error::Error>> {
    normalize_sigtap_and_inputs_with(bytes, ans_bytes, archive_limits, table_limits)
        .map(|(normalized, _)| normalized)
}

/// The tables of the SIGTAP package by name, each a list of rows by column.
type Tables = HashMap<String, Vec<HashMap<String, String>>>;

/// Reads the tables that have a layout in the package, within the limits.
fn read_tables(
    bytes: &[u8],
    archive_limits: &ZipLimits,
    table_limits: &TableLimits,
) -> Result<Tables, Box<dyn std::error::Error>> {
    let mut z = open_zip(bytes, archive_limits, "sigtap")?;
    let names = (0..z.len())
        .map(|i| z.by_index(i).map(|f| f.name().to_string()))
        .collect::<Result<BTreeSet<_>, _>>()?;
    for name in [
        "versao",
        "config.inf",
        "tb_procedimento.txt",
        "tb_procedimento_layout.txt",
        "tb_grupo.txt",
        "tb_grupo_layout.txt",
        "tb_sub_grupo.txt",
        "tb_sub_grupo_layout.txt",
        "tb_forma_organizacao.txt",
        "tb_forma_organizacao_layout.txt",
        "tb_cid.txt",
        "tb_cid_layout.txt",
        "rl_procedimento_cid.txt",
        "rl_procedimento_cid_layout.txt",
    ] {
        if !names.contains(name) {
            return Err(format!("ZIP SIGTAP sem {name}").into());
        }
    }
    let mut tables: HashMap<String, Vec<HashMap<String, String>>> = HashMap::new();
    let table_names = names
        .iter()
        .filter(|n| n.ends_with("_layout.txt"))
        .map(|n| n.trim_end_matches("_layout.txt").to_string())
        .collect::<Vec<_>>();
    eprintln!(
        "SIGTAP: {} tabelas com layout para processar",
        table_names.len()
    );
    let table_count = table_names.len();
    let mut table_cells = 0u64;
    let mut budget = ByteBudget::new(
        "sigtap",
        "bytes materializados das tabelas (estimativa)",
        table_limits.max_materialized_bytes,
    );
    for (table_index, t) in table_names.into_iter().enumerate() {
        eprintln!(
            "SIGTAP: lendo tabela {} de {} ({})",
            table_index + 1,
            table_count,
            log_text(&t)
        );
        let layout = read_zip_limited(
            &mut z,
            &format!("{t}_layout.txt"),
            table_limits.max_layout_bytes,
            "bytes do layout de uma tabela",
        )?;
        let layout_text = String::from_utf8_lossy(&layout);
        check_header(
            &format!("sigtap ({t}_layout.txt)"),
            &layout_text,
            table_limits.layout_header_sha256,
            table_limits.max_layout_bytes as usize,
        )?;
        let cols = parse_layout(&t, &layout_text, table_limits)?;
        if cols.is_empty() {
            continue;
        }
        let data = read_zip(&mut z, &format!("{t}.txt"))?;
        let (decoded, _, _) = WINDOWS_1252.decode(&data);
        // Counted before the rows are built: each line becomes a map of columns.
        let lines = decoded.lines().filter(|x| !x.is_empty()).count() as u64;
        table_cells += lines * cols.len() as u64;
        if table_cells > table_limits.max_cells {
            return Err(LimitExceeded::new(
                "sigtap",
                "linhas x colunas das tabelas",
                table_cells,
                table_limits.max_cells,
            )
            .into());
        }
        // The text of the table, and per line the names that every row holds
        // as keys, the columns and the row itself.
        let names = cols
            .iter()
            .map(|(name, _, _)| name.len() as u64)
            .sum::<u64>();
        budget.charge(
            decoded.len() as u64
                + lines * (names + cols.len() as u64 * TABLE_CELL_COST + TABLE_ROW_COST),
        )?;
        let rows = table_rows(&decoded, &cols);
        eprintln!(
            "SIGTAP: tabela {} contém {} linhas",
            log_text(&t),
            rows.len()
        );
        tables.insert(t, rows);
    }
    Ok(tables)
}

/// The batches of the `sigtap` catalog, and what the TUSS 22 catalog reads of
/// the same sources.
fn normalize_sigtap_and_inputs_with(
    bytes: &[u8],
    ans_bytes: &[u8],
    archive_limits: &ZipLimits,
    table_limits: &TableLimits,
) -> Result<(Normalized, TussInputs), Box<dyn std::error::Error>> {
    let tables = read_tables(bytes, archive_limits, table_limits)?;
    let groups = index(&tables, "tb_grupo", "CO_GRUPO");
    let group = groups.get("02").ok_or("Grupo SIGTAP 02 ausente")?;
    if normalize_name(group.get("NO_GRUPO").map(String::as_str).unwrap_or(""))
        != "PROCEDIMENTOS COM FINALIDADE DIAGNOSTICA"
    {
        return Err("Grupo 02 não é diagnóstico".into());
    }
    let subgroups = composite_index(&tables, "tb_sub_grupo", &["CO_GRUPO", "CO_SUB_GRUPO"]);
    let organizations = composite_index(
        &tables,
        "tb_forma_organizacao",
        &["CO_GRUPO", "CO_SUB_GRUPO", "CO_FORMA_ORGANIZACAO"],
    );
    let all = tables.get("tb_procedimento").cloned().unwrap_or_default();
    let mut procs = Vec::new();
    let mut diagnostic_codes = BTreeSet::new();
    let mut health_codes = BTreeSet::new();
    let mut all_codes = BTreeSet::new();
    let mut health_procs = Vec::new();
    let procedures = procedure_index(&tables)?;
    for p in &all {
        let code = get(p, "CO_PROCEDIMENTO");
        if code.is_empty() {
            continue;
        }
        let place = hierarchy(p, &groups, &subgroups, &organizations)?;
        let group_code = place.group_code.as_str();
        let group_row = place.group_row;
        let subgroup = place.subgroup.clone();
        let org = place.organization.clone();
        let subgroup_row = place.subgroup_row;
        let organization_row = place.organization_row;
        all_codes.insert(code.clone());
        if matches!(group_code, "03" | "04") {
            health_codes.insert(code.clone());
            health_procs.push(json!({
                "sigtap_code":code,
                "name":get(p,"NO_PROCEDIMENTO"),
                "group_code":group_code,
                "group_name":get(group_row,"NO_GRUPO"),
                "subgroup_code":subgroup,
                "subgroup_name":subgroup_row.map(|r|get(r,"NO_SUB_GRUPO")).unwrap_or_default(),
                "organization_code":org,
                "organization_name":organization_row.map(|r|get(r,"NO_FORMA_ORGANIZACAO")).unwrap_or_default(),
                "tuss_codes":[],
                "attributes":{"source_fields":p}
            }));
        }
        if !code.starts_with("02") {
            continue;
        }
        diagnostic_codes.insert(code.clone());
        let sg = subgroup_row;
        let og = organization_row;
        procs.push(json!({"sigtap_code":code,"name":get(p,"NO_PROCEDIMENTO"),"group_code":"02","group_name":get(group,"NO_GRUPO"),"subgroup_code":subgroup,"subgroup_name":sg.map(|r|get(r,"NO_SUB_GRUPO")).unwrap_or_default(),"organization_code":org,"organization_name":og.map(|r|get(r,"NO_FORMA_ORGANIZACAO")).unwrap_or_default(),"tuss_codes":[],"areas":[],"occupations":[],"attributes":{"source_fields":p}}));
    }
    if procs.is_empty() {
        return Err("SIGTAP não contém procedimento diagnóstico".into());
    }
    eprintln!("SIGTAP: {} procedimentos diagnósticos", procs.len());
    procs.sort_by_key(|v| v["sigtap_code"].as_str().unwrap_or("").to_string());
    let cidrows = tables.get("tb_cid").cloned().unwrap_or_default();
    let mut cids = Vec::new();
    let mut cidcodes = BTreeSet::new();
    for c in cidrows {
        let code = get(&c, "CO_CID");
        if code.is_empty() {
            continue;
        }
        cidcodes.insert(code.clone());
        cids.push(json!({"code":code,"name":get(&c,"NO_CID"),"aggravation_type":get(&c,"TP_AGRAVO"),"sex":get(&c,"TP_SEXO"),"stage":get(&c,"TP_ESTADIO"),"irradiated_fields":get(&c,"VL_CAMPOS_IRRADIADOS")}));
    }
    eprintln!("CID-10: {} códigos", cids.len());
    let mut links = Vec::new();
    for r in tables
        .get("rl_procedimento_cid")
        .cloned()
        .unwrap_or_default()
    {
        let proc = get(&r, "CO_PROCEDIMENTO");
        let cid = get(&r, "CO_CID");
        if diagnostic_codes.contains(&proc) && cidcodes.contains(&cid) {
            links.push(json!({"sigtap_code":proc,"cid10_code":cid,"is_principal":get(&r,"ST_PRINCIPAL")=="S","competence":get(&r,"DT_COMPETENCIA")}));
        }
    }
    eprintln!("CID-10: {} vínculos SIGTAP/CID", links.len());
    let tuss = index(&tables, "tb_tuss", "CO_TUSS");
    let mut mappings = Vec::new();
    for r in tables
        .get("rl_procedimento_tuss")
        .cloned()
        .unwrap_or_default()
    {
        let proc = get(&r, "CO_PROCEDIMENTO");
        let code = get(&r, "CO_TUSS");
        if all_codes.contains(&proc) {
            if let Some(t) = tuss.get(&code) {
                mappings.push(json!({"sigtap_code":proc,"tuss_code":code,"tuss_name":get(t,"NO_TUSS"),"source":"SIGTAP","source_revision":"","equivalence_grade":"","equivalence_label":"","mapping_status":"Relação publicada no SIGTAP","mapping_situation":""}));
            }
        }
    }
    let mapped = read_ans_rows(ans_bytes)?;
    mappings.extend(crosswalk_rows(&mapped, &all_codes, &tuss));
    let all_mappings = mappings;
    let catalog_codes = diagnostic_codes
        .union(&health_codes)
        .cloned()
        .collect::<BTreeSet<_>>();
    let catalog_mappings = all_mappings
        .iter()
        .filter(|mapping| {
            mapping["sigtap_code"]
                .as_str()
                .is_some_and(|code| catalog_codes.contains(code))
        })
        .cloned()
        .collect::<Vec<_>>();
    let mut tuss_codes_by_procedure: HashMap<String, BTreeSet<String>> = HashMap::new();
    for mapping in &catalog_mappings {
        if let (Some(procedure), Some(tuss_code)) = (
            mapping["sigtap_code"].as_str(),
            mapping["tuss_code"].as_str(),
        ) {
            tuss_codes_by_procedure
                .entry(procedure.to_string())
                .or_default()
                .insert(tuss_code.to_string());
        }
    }
    for procedure in &mut health_procs {
        let code = procedure["sigtap_code"].as_str().unwrap_or_default();
        let codes = tuss_codes_by_procedure
            .get(code)
            .cloned()
            .unwrap_or_default();
        procedure["tuss_codes"] = json!(codes);
    }
    health_procs.sort_by_key(|v| v["sigtap_code"].as_str().unwrap_or("").to_string());
    eprintln!(
        "SIGTAP: {} procedimentos dos grupos 03 e 04",
        health_procs.len()
    );
    eprintln!(
        "TUSS: {} vínculos SIGTAP e ANS para os grupos 02, 03 e 04",
        catalog_mappings.len()
    );
    Ok((
        (procs, catalog_mappings, cids, links, health_procs),
        TussInputs { procedures, mapped },
    ))
}

fn procedure_hierarchy(
    row: &HashMap<String, String>,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let code = get(row, "CO_PROCEDIMENTO");
    if code.len() != 10 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(format!("Código SIGTAP inválido: {}", log_text(&code)).into());
    }
    Ok((code[..4].to_string(), code[..6].to_string()))
}

/// Where a procedure sits in the hierarchy of the SIGTAP, with the rows that
/// name each level.
struct Hierarchy<'a> {
    group_code: String,
    group_row: &'a HashMap<String, String>,
    subgroup: String,
    subgroup_row: Option<&'a HashMap<String, String>>,
    organization: String,
    organization_row: Option<&'a HashMap<String, String>>,
}

impl Hierarchy<'_> {
    fn procedure(&self, row: &HashMap<String, String>) -> SigtapProcedure {
        SigtapProcedure {
            name: get(row, "NO_PROCEDIMENTO"),
            group: Named {
                code: self.group_code.clone(),
                name: get(self.group_row, "NO_GRUPO"),
            },
            subgroup: Named {
                code: self.subgroup.clone(),
                name: self
                    .subgroup_row
                    .map(|r| get(r, "NO_SUB_GRUPO"))
                    .unwrap_or_default(),
            },
            form: Named {
                code: self.organization.clone(),
                name: self
                    .organization_row
                    .map(|r| get(r, "NO_FORMA_ORGANIZACAO"))
                    .unwrap_or_default(),
            },
        }
    }
}

/// The group, subgroup and form of organization of a procedure row. The code
/// must have ten digits and its group must exist.
fn hierarchy<'a>(
    row: &HashMap<String, String>,
    groups: &'a HashMap<String, HashMap<String, String>>,
    subgroups: &'a HashMap<String, HashMap<String, String>>,
    organizations: &'a HashMap<String, HashMap<String, String>>,
) -> Result<Hierarchy<'a>, Box<dyn std::error::Error>> {
    let code = get(row, "CO_PROCEDIMENTO");
    let (subgroup, organization) = procedure_hierarchy(row)?;
    let group_code = code[..2].to_string();
    let group_row = groups.get(&group_code).ok_or_else(|| {
        format!(
            "Grupo SIGTAP {} ausente para {}",
            log_text(&group_code),
            log_text(&code)
        )
    })?;
    Ok(Hierarchy {
        group_code,
        group_row,
        subgroup_row: subgroups.get(&subgroup),
        subgroup,
        organization_row: organizations.get(&organization),
        organization,
    })
}

/// Every row of the sheet "Mapeamento ativos" of the ANS spreadsheet whose
/// "Status Final" is "Mapeado", in the order of the sheet.
fn read_ans_rows(bytes: &[u8]) -> Result<Vec<MappedRow>, Box<dyn std::error::Error>> {
    let mut z = open_zip(bytes, &ARCHIVE, "ans_tuss_sigtap")?;
    let names = (0..z.len())
        .map(|i| z.by_index(i).map(|f| f.name().to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    let xlsx_name = names
        .iter()
        .find(|n| n.to_lowercase().ends_with(".xlsx"))
        .ok_or("ZIP ANS sem XLSX")?
        .clone();
    let workbook = read_zip(&mut z, &xlsx_name)?;
    let mut book = open_xlsx(&workbook, "ans_tuss_sigtap", &WORKBOOK_LIMITS)?;
    let mut budget = SheetBudget::new("ans_tuss_sigtap", &WORKBOOK_LIMITS.sheets);
    let range = read_sheet(&mut book, "Mapeamento ativos", &mut budget)?;
    let mut headers = HashMap::new();
    for (i, v) in range.rows().next().unwrap_or(&[]).iter().enumerate() {
        headers.insert(v.to_string().trim().to_string(), i);
    }
    let required = [
        "Código TUSS",
        "Termo TUSS",
        "Código Sigtap Final",
        "Status Final",
        "Grau de equivalencia",
        "Situação do Mapeamento",
    ];
    for h in required {
        if !headers.contains_key(h) {
            return Err(format!("ANS sem coluna {h}").into());
        }
    }
    let val = |row: &[calamine::Data], field: &str| -> String {
        headers
            .get(field)
            .and_then(|i| row.get(*i))
            .map(|v| v.to_string())
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for row in range.rows().skip(1) {
        if val(row, "Status Final") != "Mapeado" {
            continue;
        }
        out.push(MappedRow {
            tuss_code: digits_padded(&val(row, "Código TUSS"), 8),
            tuss_name: val(row, "Termo TUSS"),
            sigtap_code: digits_padded(&val(row, "Código Sigtap Final"), 10),
            grade: val(row, "Grau de equivalencia"),
            situation: val(row, "Situação do Mapeamento"),
        });
    }
    Ok(out)
}

/// The rows of the crosswalk of the `sigtap` catalog: the mapped rows whose
/// SIGTAP code is in `diagnostic` and whose TUSS code is in `tuss`.
fn crosswalk_rows(
    mapped: &[MappedRow],
    diagnostic: &BTreeSet<String>,
    tuss: &HashMap<String, HashMap<String, String>>,
) -> Vec<Value> {
    let grade_label = [
        ("1", "Equivalência lexical e conceitual"),
        ("2", "Equivalência conceitual com sinonímia"),
        ("3", "TUSS menos específico que SIGTAP"),
        ("4", "TUSS mais específico que SIGTAP"),
        ("5", "Não é possível mapear"),
    ]
    .into_iter()
    .collect::<HashMap<_, _>>();
    let mut out = Vec::new();
    for row in mapped {
        if !diagnostic.contains(&row.sigtap_code) || !tuss.contains_key(&row.tuss_code) {
            continue;
        }
        let grade = row.grade.trim_end_matches(".0");
        out.push(json!({"sigtap_code":row.sigtap_code,"tuss_code":row.tuss_code,"tuss_name":row.tuss_name,"source":"ANS","source_revision":"","equivalence_grade":grade,"equivalence_label":grade_label.get(grade).copied().unwrap_or(""),"mapping_status":"Mapeado","mapping_situation":row.situation}));
    }
    out
}
fn digits_padded(raw: &str, width: usize) -> String {
    let s = raw.trim().trim_end_matches(".0");
    if !s.chars().all(|c| c.is_ascii_digit()) {
        return String::new();
    }
    format!("{s:0>width$}")
}
/// The columns of a table layout: name, first and last character (1-based).
type Columns = Vec<(String, usize, usize)>;

/// Reads the layout of the table `table`. The layout file is already held to
/// a size; this holds its columns to the limits while it reads them, and
/// checks what the rows will be cut by: `1 <= Inicio <= Fim <= max_line_chars`
/// and no two columns sharing a character, so that the text of a row never
/// takes more than the line it comes from.
fn parse_layout(
    table: &str,
    layout: &str,
    limits: &TableLimits,
) -> Result<Columns, Box<dyn std::error::Error>> {
    let mut reader = csv::Reader::from_reader(layout.as_bytes());
    let mut cols = Columns::new();
    for row in reader.deserialize::<HashMap<String, String>>() {
        let r = row?;
        if let (Some(c), Some(a), Some(b)) = (r.get("Coluna"), r.get("Inicio"), r.get("Fim")) {
            cols.push((c.clone(), a.parse::<usize>()?, b.parse::<usize>()?));
            if cols.len() > limits.max_layout_columns {
                return Err(LimitExceeded::new(
                    "sigtap",
                    "colunas no layout de uma tabela",
                    cols.len() as u64,
                    limits.max_layout_columns as u64,
                )
                .into());
            }
        }
    }
    let invalid = |column: &str, reason: String| {
        format!(
            "Fonte sigtap: layout de {}, coluna {}: {reason}",
            log_text(table),
            log_text(column)
        )
    };
    for (column, start, end) in &cols {
        if *start < 1 {
            return Err(invalid(column, format!("Inicio {start} (esperado 1 ou mais)")).into());
        }
        if end < start {
            return Err(invalid(column, format!("Fim {end} antes do Inicio {start}")).into());
        }
        if *end > limits.max_line_chars {
            return Err(invalid(
                column,
                format!(
                    "Fim {end} passa de {} caracteres por linha",
                    limits.max_line_chars
                ),
            )
            .into());
        }
    }
    let mut ordered = cols.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|(_, start, _)| *start);
    for pair in ordered.windows(2) {
        let ((first, _, first_end), (second, second_start, _)) = (pair[0], pair[1]);
        if second_start <= first_end {
            return Err(invalid(
                second,
                format!("sobrepõe a coluna {} (começa em {second_start}, a anterior vai até {first_end})", log_text(first)),
            )
            .into());
        }
    }
    Ok(cols)
}

/// The rows of a fixed-width table: each non-empty line cut by the columns.
/// `cols` must come from `parse_layout`, so a line is read only up to the last
/// character any column reaches.
fn table_rows(decoded: &str, cols: &[(String, usize, usize)]) -> Vec<HashMap<String, String>> {
    let reach = cols.iter().map(|(_, _, end)| *end).max().unwrap_or(0);
    let mut characters: Vec<char> = Vec::new();
    let mut rows = Vec::new();
    for line in decoded.lines().filter(|x| !x.is_empty()) {
        characters.clear();
        characters.extend(line.chars().take(reach));
        let mut row = HashMap::new();
        for (field, start, end) in cols {
            let from = (start - 1).min(characters.len());
            let to = (*end).min(characters.len());
            row.insert(
                field.clone(),
                characters[from..to]
                    .iter()
                    .collect::<String>()
                    .trim()
                    .to_string(),
            );
        }
        rows.push(row)
    }
    rows
}
/// Reads one entry of an archive, at most `limit` bytes of it.
fn read_zip_limited(
    z: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
    limit: u64,
    what: &'static str,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut f = z.by_name(name)?;
    let mut b = Vec::new();
    (&mut f).take(limit + 1).read_to_end(&mut b)?;
    if b.len() as u64 > limit {
        return Err(LimitExceeded::new("sigtap", what, b.len() as u64, limit).into());
    }
    Ok(b)
}
/// Reads one entry of an archive already checked by `open_zip`.
fn read_zip(
    z: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut f = z.by_name(name)?;
    let mut b = Vec::new();
    f.read_to_end(&mut b)?;
    Ok(b)
}
fn index(
    t: &HashMap<String, Vec<HashMap<String, String>>>,
    table: &str,
    key: &str,
) -> HashMap<String, HashMap<String, String>> {
    t.get(table)
        .into_iter()
        .flatten()
        .map(|r| (get(r, key), r.clone()))
        .collect()
}
fn composite_index(
    tables: &HashMap<String, Vec<HashMap<String, String>>>,
    table: &str,
    fields: &[&str],
) -> HashMap<String, HashMap<String, String>> {
    tables
        .get(table)
        .into_iter()
        .flatten()
        .map(|row| {
            let key = fields
                .iter()
                .map(|field| get(row, field))
                .collect::<String>();
            (key, row.clone())
        })
        .collect()
}
fn normalize_name(s: &str) -> String {
    s.nfkd()
        .filter(|character| !is_combining_mark(*character))
        .filter(|c| c.is_ascii_alphanumeric() || c.is_whitespace())
        .collect::<String>()
        .to_uppercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minimal_xlsx::{Cell, workbook};
    use std::io::Write;

    fn zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, contents) in entries {
            archive
                .start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            archive.write_all(contents).unwrap();
        }
        archive.finish().unwrap().into_inner()
    }

    /// A SIGTAP ZIP with every required entry; `tb_procedimento` has two
    /// columns and `lines` lines, the other tables have no layout.
    fn sigtap_zip(lines: usize) -> Vec<u8> {
        let mut entries = vec![];
        for name in ["versao", "config.inf"] {
            entries.push((name.to_string(), b"x".to_vec()));
        }
        for table in [
            "tb_procedimento",
            "tb_grupo",
            "tb_sub_grupo",
            "tb_forma_organizacao",
            "tb_cid",
            "rl_procedimento_cid",
        ] {
            let layout = if table == "tb_procedimento" {
                "Coluna,Tamanho,Inicio,Fim,Tipo\nCO_PROCEDIMENTO,10,1,10,VARCHAR2\nNO_PROCEDIMENTO,5,11,15,VARCHAR2\n"
            } else {
                "Coluna,Tamanho,Inicio,Fim,Tipo\n"
            };
            entries.push((format!("{table}_layout.txt"), layout.as_bytes().to_vec()));
            let data = if table == "tb_procedimento" {
                "0201010010Nome \n".repeat(lines)
            } else {
                String::new()
            };
            entries.push((format!("{table}.txt"), data.into_bytes()));
        }
        let borrowed = entries
            .iter()
            .map(|(name, contents)| (name.as_str(), contents.clone()))
            .collect::<Vec<_>>();
        zip(&borrowed)
    }

    fn error_of(result: Result<Normalized, Box<dyn std::error::Error>>) -> String {
        result.expect_err("expected an error").to_string()
    }

    #[test]
    fn sigtap_table_cells_over_limit_fail() {
        let bytes = sigtap_zip(10);
        let generous = SIGTAP_TABLES;
        // Within the limits the first failure is the content, not a limit.
        let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &generous));
        assert!(!error.contains("excede o teto"), "{error}");
        let tight = TableLimits {
            max_cells: 19,
            ..generous
        };
        let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &tight));
        assert!(
            error.contains("Fonte sigtap")
                && error.contains("linhas x colunas das tabelas")
                && error.contains("20 > 19"),
            "{error}"
        );
        let narrow = TableLimits {
            max_layout_columns: 1,
            ..generous
        };
        let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &narrow));
        assert!(
            error.contains("colunas no layout") && error.contains("2 > 1"),
            "{error}"
        );
    }

    /// `tb_procedimento` with the given layout (header line included) and data.
    fn zip_with_procedure_table(layout: &str, data: &str) -> Vec<u8> {
        zip_with_layouts(layout, data, "Coluna,Tamanho,Inicio,Fim,Tipo\n")
    }

    /// `zip_with_procedure_table`, and `others` as the layout of the other tables.
    fn zip_with_layouts(layout: &str, data: &str, others: &str) -> Vec<u8> {
        let mut entries = vec![];
        for name in ["versao", "config.inf"] {
            entries.push((name.to_string(), b"x".to_vec()));
        }
        for table in [
            "tb_procedimento",
            "tb_grupo",
            "tb_sub_grupo",
            "tb_forma_organizacao",
            "tb_cid",
            "rl_procedimento_cid",
        ] {
            let (layout, data) = if table == "tb_procedimento" {
                (layout, data)
            } else {
                (others, "")
            };
            entries.push((format!("{table}_layout.txt"), layout.as_bytes().to_vec()));
            entries.push((format!("{table}.txt"), data.as_bytes().to_vec()));
        }
        let borrowed = entries
            .iter()
            .map(|(name, contents)| (name.as_str(), contents.clone()))
            .collect::<Vec<_>>();
        zip(&borrowed)
    }

    const LAYOUT_HEADER: &str = "Coluna,Tamanho,Inicio,Fim,Tipo\n";

    #[test]
    fn sigtap_layouts_keep_the_recorded_header() {
        let content = "A,1,1,5,CHAR\n";
        // The header is read as it is, whatever the terminator or a BOM.
        for header in [
            "Coluna,Tamanho,Inicio,Fim,Tipo\n",
            "Coluna,Tamanho,Inicio,Fim,Tipo\r\n",
            "\u{feff}Coluna,Tamanho,Inicio,Fim,Tipo\r\n",
        ] {
            let bytes = zip_with_procedure_table(&format!("{header}{content}"), "Nome \n");
            let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &SIGTAP_TABLES));
            assert!(!error.contains("cabeçalho"), "{header:?}: {error}");
        }
        // A renamed, removed, reordered or extra column, or no header at all.
        for header in [
            "Coluna,Tamanho,Inicio,Fim,Type\n",
            "Coluna,Tamanho,Inicio,Fim\n",
            "Coluna,Tamanho,Fim,Inicio,Tipo\n",
            "Coluna,Tamanho,Inicio,Fim,Tipo,Extra\n",
            "",
        ] {
            let bytes = zip_with_procedure_table(&format!("{header}{content}"), "Nome \n");
            let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &SIGTAP_TABLES));
            assert!(
                error.contains(
                    "Fonte sigtap (tb_procedimento_layout.txt): cabeçalho do CSV diferente"
                ) && error.contains("a fonte foi recusada"),
                "{header:?}: {error}"
            );
        }
        // Every layout is checked, not only the first.
        let bytes = zip_with_layouts(
            "Coluna,Tamanho,Inicio,Fim,Tipo\n",
            "",
            "Coluna,Tamanho,Inicio,Fim,Type\n",
        );
        let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &SIGTAP_TABLES));
        assert!(
            error.contains("_layout.txt): cabeçalho do CSV diferente"),
            "{error}"
        );
    }

    #[test]
    fn sigtap_rejects_layout_bounds() {
        let cases = [
            ("A,1,0,5,CHAR\n", "Inicio"),
            ("A,1,6,5,CHAR\n", "Fim"),
            ("A,1,1,4294967295,CHAR\n", "Fim"),
            ("A,1,1,32769,CHAR\n", "Fim"),
            // The second column starts inside the first.
            ("A,1,1,10,CHAR\nB,1,10,12,CHAR\n", "sobrepõe"),
            // The same, listed out of order.
            ("B,1,10,12,CHAR\nA,1,1,10,CHAR\n", "sobrepõe"),
        ];
        for (columns, what) in cases {
            let bytes = zip_with_procedure_table(&format!("{LAYOUT_HEADER}{columns}"), "");
            let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &SIGTAP_TABLES));
            assert!(
                error.contains("tb_procedimento")
                    && error.contains(what)
                    && error.contains("coluna"),
                "{columns:?}: {error}"
            );
        }
        // Touching columns and a gap are fine: the first error is the content.
        let ok = format!("{LAYOUT_HEADER}A,1,1,10,CHAR\nB,1,11,12,CHAR\nC,1,20,32768,CHAR\n");
        let bytes = zip_with_procedure_table(&ok, "");
        let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &SIGTAP_TABLES));
        assert!(!error.contains("tb_procedimento"), "{error}");
    }

    #[test]
    fn sigtap_overlapping_columns_fail_before_any_row_is_built() {
        // 64 columns over the same 32.768 characters and lines of 100 KB: each
        // column used to copy the whole line.
        let layout = std::iter::once(LAYOUT_HEADER.to_string())
            .chain((0..64).map(|n| format!("C{n},1,1,32768,CHAR\n")))
            .collect::<String>();
        let data = format!("{}\n", "x".repeat(100_000)).repeat(20);
        let bytes = zip_with_procedure_table(&layout, &data);
        let started = std::time::Instant::now();
        let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &SIGTAP_TABLES));
        assert!(started.elapsed().as_secs_f64() < 1.0);
        assert!(
            error.contains("tb_procedimento") && error.contains("sobrepõe"),
            "{error}"
        );
    }

    #[test]
    fn sigtap_layout_limits_hold_while_the_layout_is_read() {
        // The 65th column fails the layout even when what follows is not a
        // layout row at all.
        let mut layout = LAYOUT_HEADER.to_string();
        for n in 0..65 {
            layout.push_str(&format!("C{n},1,{0},{0},CHAR\n", n + 1));
        }
        layout.push_str("not,a,number,x,CHAR\n");
        let bytes = zip_with_procedure_table(&layout, "");
        let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &SIGTAP_TABLES));
        assert!(
            error.contains("colunas no layout") && error.contains("65 > 64"),
            "{error}"
        );
        // A layout file over 64 KiB.
        let long = format!("{LAYOUT_HEADER}{}", "A,1,1,1,CHAR\n".repeat(6000));
        assert!(long.len() > 64 * 1024);
        let bytes = zip_with_procedure_table(&long, "");
        let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &SIGTAP_TABLES));
        assert!(
            error.contains("bytes do layout") && error.contains(&format!("{} > 65536", 65537)),
            "{error}"
        );
    }

    #[test]
    fn sigtap_materialized_budget_counts_widths_and_keys() {
        // Ten lines of 16 bytes and two columns named by 15 bytes each: the
        // text, plus per line the names, two columns and the row.
        // 160 + 10 * (15 + 15 + 2 * 64 + 64) = 2380.
        let layout = format!(
            "{LAYOUT_HEADER}CO_PROCEDIMENTO,10,1,10,VARCHAR2\nNO_PROCEDIMENTO,5,11,15,VARCHAR2\n"
        );
        let data = "0201010010Nome \n".repeat(10);
        let bytes = zip_with_procedure_table(&layout, &data);
        let limits = |max_materialized_bytes| TableLimits {
            max_materialized_bytes,
            ..SIGTAP_TABLES
        };
        let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &limits(2379)));
        assert!(
            error.contains("bytes materializados das tabelas") && error.contains("2380 > 2379"),
            "{error}"
        );
        let error = error_of(normalize_sigtap_with(&bytes, &[], &ARCHIVE, &limits(2380)));
        assert!(!error.contains("excede o teto"), "{error}");
    }

    #[test]
    fn table_rows_slice_characters_like_skip_and_take() {
        let columns = vec![
            ("A".to_string(), 1, 4),
            ("B".to_string(), 5, 9),
            ("C".to_string(), 12, 30),
        ];
        let lines = ["Ação ñ    x  yz", "ab", "", "áéíóúçãõ0123456789 ,"];
        let rows = table_rows(&lines.join("\n"), &columns);
        // The lines that are empty are not rows.
        assert_eq!(rows.len(), 3);
        for (row, line) in rows
            .iter()
            .zip(lines.iter().filter(|line| !line.is_empty()))
        {
            for (name, start, end) in &columns {
                let expected = line
                    .chars()
                    .skip(start - 1)
                    .take(end - start + 1)
                    .collect::<String>();
                assert_eq!(get(row, name), expected.trim(), "{line:?} {name}");
            }
        }
    }

    #[test]
    fn sigtap_archive_over_limit_fails_before_reading_tables() {
        let bytes = sigtap_zip(1);
        let entries = ZipLimits {
            max_entries: 5,
            ..ARCHIVE
        };
        let error = error_of(normalize_sigtap_with(&bytes, &[], &entries, &SIGTAP_TABLES));
        assert!(error.contains("entradas do ZIP"), "{error}");
    }

    /// A SIGTAP package with the hierarchy tables (two groups, two subgroups,
    /// one form) and the procedures given; the layouts are fixed.
    fn hierarchy_package(procedures: &[&str]) -> Vec<u8> {
        let header = "Coluna,Tamanho,Inicio,Fim,Tipo\n";
        let tables: [(&str, &str, String); 4] = [
            (
                "tb_grupo",
                "CO_GRUPO,2,1,2,CHAR\nNO_GRUPO,58,3,60,CHAR\n",
                "02Procedimentos com finalidade diagnostica\n03Procedimentos clinicos\n".into(),
            ),
            (
                "tb_sub_grupo",
                "CO_GRUPO,2,1,2,CHAR\nCO_SUB_GRUPO,2,3,4,CHAR\nNO_SUB_GRUPO,36,5,40,CHAR\n",
                "0202Diagnostico em laboratorio clinico\n0301Consultas\n".into(),
            ),
            (
                "tb_forma_organizacao",
                "CO_GRUPO,2,1,2,CHAR\nCO_SUB_GRUPO,2,3,4,CHAR\nCO_FORMA_ORGANIZACAO,2,5,6,CHAR\nNO_FORMA_ORGANIZACAO,34,7,40,CHAR\n",
                "020201Exames bioquimicos\n".into(),
            ),
            (
                "tb_procedimento",
                "CO_PROCEDIMENTO,10,1,10,CHAR\nNO_PROCEDIMENTO,30,11,40,CHAR\n",
                procedures.join("\n") + "\n",
            ),
        ];
        let mut entries = vec![];
        for name in ["versao", "config.inf"] {
            entries.push((name.to_string(), b"x".to_vec()));
        }
        for table in ["tb_cid", "rl_procedimento_cid"] {
            entries.push((format!("{table}_layout.txt"), header.as_bytes().to_vec()));
            entries.push((format!("{table}.txt"), Vec::new()));
        }
        for (table, columns, data) in &tables {
            entries.push((
                format!("{table}_layout.txt"),
                format!("{header}{columns}").into_bytes(),
            ));
            entries.push((format!("{table}.txt"), data.clone().into_bytes()));
        }
        let borrowed = entries
            .iter()
            .map(|(name, contents)| (name.as_str(), contents.clone()))
            .collect::<Vec<_>>();
        zip(&borrowed)
    }

    fn mapping_workbook(rows: &[[Cell; 6]]) -> Vec<u8> {
        let head = [
            Cell::Text("Código TUSS"),
            Cell::Text("Termo TUSS"),
            Cell::Text("Código Sigtap Final"),
            Cell::Text("Status Final"),
            Cell::Text("Grau de equivalencia "),
            Cell::Text("Situação do Mapeamento"),
        ];
        let mut all: Vec<&[Cell]> = vec![&head];
        all.extend(rows.iter().map(|row| row.as_slice()));
        zip(&[("mapeamento.xlsx", workbook(&[("Mapeamento ativos", &all)]))])
    }

    #[test]
    fn the_procedure_index_names_the_group_the_subgroup_and_the_form() {
        let bytes = hierarchy_package(&[
            "0202010732Albumina                       ",
            "0301010072Consulta medica                ",
        ]);
        let (_, inputs) = normalize_sigtap_and_inputs_with(
            &bytes,
            &mapping_workbook(&[]),
            &ARCHIVE,
            &SIGTAP_TABLES,
        )
        .unwrap();
        assert_eq!(inputs.procedures.len(), 2);
        let albumin = &inputs.procedures["0202010732"];
        assert_eq!(albumin.name, "Albumina");
        assert_eq!(
            (albumin.group.code.as_str(), albumin.group.name.as_str()),
            ("02", "Procedimentos com finalidade diagnostica")
        );
        assert_eq!(
            (
                albumin.subgroup.code.as_str(),
                albumin.subgroup.name.as_str()
            ),
            ("0202", "Diagnostico em laboratorio clinico")
        );
        assert_eq!(
            (albumin.form.code.as_str(), albumin.form.name.as_str()),
            ("020201", "Exames bioquimicos")
        );
        // A form without a row of its own keeps its code and has no name.
        let visit = &inputs.procedures["0301010072"];
        assert_eq!(visit.group.name, "Procedimentos clinicos");
        assert_eq!(visit.subgroup.name, "Consultas");
        assert_eq!(
            (visit.form.code.as_str(), visit.form.name.as_str()),
            ("030101", "")
        );
    }

    #[test]
    fn the_isolated_run_and_the_full_collection_read_the_same_inputs() {
        let bytes = hierarchy_package(&[
            "0202010732Albumina                       ",
            "0301010072Consulta medica                ",
            "0202010732Repetido                       ",
        ]);
        let ans = mapping_workbook(&[[
            Cell::Number(40301222.0),
            Cell::Text("Albumina - pesquisa"),
            Cell::Number(202010732.0),
            Cell::Text("Mapeado"),
            Cell::Text("1"),
            Cell::Empty,
        ]]);
        let isolated = tuss_inputs(&bytes, &ans).unwrap();
        let (_, collected) =
            normalize_sigtap_and_inputs_with(&bytes, &ans, &ARCHIVE, &SIGTAP_TABLES).unwrap();
        assert_eq!(isolated.procedures, collected.procedures);
        assert_eq!(isolated.mapped, collected.mapped);
        // The first row of a code stays, in both.
        assert_eq!(isolated.procedures["0202010732"].name, "Albumina");
    }

    #[test]
    fn the_mapped_rows_come_raw_whatever_the_group_or_the_values() {
        let bytes = hierarchy_package(&["0202010732Albumina                       "]);
        let ans = mapping_workbook(&[
            [
                Cell::Number(40301222.0),
                Cell::Text("Albumina - pesquisa"),
                Cell::Number(202010732.0),
                Cell::Text("Mapeado"),
                Cell::Text("dúvida"),
                Cell::Text("Validado pelo MS"),
            ],
            // Not mapped: no row.
            [
                Cell::Number(40301230.0),
                Cell::Text("Outro"),
                Cell::Empty,
                Cell::Text("Não existe na Sigtap"),
                Cell::Number(5.0),
                Cell::Empty,
            ],
            // A SIGTAP code that is not in the package, and a grade that is a number.
            [
                Cell::Number(40301249.0),
                Cell::Text("Terceiro"),
                Cell::Number(999999999.0),
                Cell::Text("Mapeado"),
                Cell::Number(2.0),
                Cell::Text("Ativo"),
            ],
        ]);
        let (_, inputs) =
            normalize_sigtap_and_inputs_with(&bytes, &ans, &ARCHIVE, &SIGTAP_TABLES).unwrap();
        assert_eq!(inputs.mapped.len(), 2);
        let first = &inputs.mapped[0];
        assert_eq!(first.tuss_code, "40301222");
        assert_eq!(first.sigtap_code, "0202010732");
        assert_eq!(first.grade, "dúvida");
        assert_eq!(first.situation, "Validado pelo MS");
        // Nothing is refused here: the catalog of the SIGTAP never read these values.
        let second = &inputs.mapped[1];
        assert_eq!(second.sigtap_code, "0999999999");
        assert_eq!(second.grade, "2");
        assert_eq!(second.situation, "Ativo");
    }

    #[test]
    fn ans_crosswalk_reads_the_mapped_rows_through_the_guarded_reader() {
        let book = workbook(&[(
            "Mapeamento ativos",
            &[
                &[
                    Cell::Text("Código TUSS"),
                    Cell::Text("Termo TUSS"),
                    Cell::Text("Código Sigtap Final"),
                    Cell::Text("Status Final"),
                    Cell::Text("Grau de equivalencia"),
                    Cell::Text("Situação do Mapeamento"),
                ],
                &[
                    Cell::Number(10101012.0),
                    Cell::Text("Consulta"),
                    Cell::Number(301010072.0),
                    Cell::Text("Mapeado"),
                    Cell::Number(1.0),
                    Cell::Text("Ativo"),
                ],
            ],
        )]);
        let bytes = zip(&[("mapeamento.xlsx", book)]);
        let diagnostic = BTreeSet::from(["0301010072".to_string()]);
        let tuss = HashMap::from([("10101012".to_string(), HashMap::new())]);
        let rows = crosswalk_rows(&read_ans_rows(&bytes).unwrap(), &diagnostic, &tuss);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["sigtap_code"], "0301010072");
        assert_eq!(rows[0]["tuss_code"], "10101012");
        assert_eq!(rows[0]["equivalence_grade"], "1");
        assert_eq!(rows[0]["mapping_situation"], "Ativo");
        // Another workbook in the ZIP is read the same way and fails on the sheet.
        let other = zip(&[("outra.xlsx", workbook(&[("Outra", &[&[Cell::Text("x")]])]))]);
        assert!(read_ans_rows(&other).is_err());
    }
}
