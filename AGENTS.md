# Instruções para agentes

## Escopo e regras de dados

- Este projeto coleta fontes públicas e gera lotes JSON para integração posterior. Não adiciona gravação em banco de dados.
- Preserve os formatos dos lotes e dos arquivos de controle existentes; confira o fluxo em `src/main.rs`, `src/downloads.rs`, `src/anvisa.rs`, `src/cmed.rs`, `src/sigtap.rs`, `src/tuss.rs`, `src/mapa.rs`, `src/clinical_veterinary.rs` e `src/output.rs` antes de alterá-lo. O `mapa_veterinary` (`src/mapa.rs`) tem um arquivo de referência (`tests/fixtures/mapa/products.json`) que não se regrava: o catálogo antigo sai byte a byte igual.
- Mantenha as referências regulatórias existentes em `references/anvisa/`; elas foram copiadas do `_dumps/anvisa` do projeto consumidor.
- Expanda descrições somente com códigos e componentes respaldados pelo [Vocabulário Controlado da Anvisa](https://www.gov.br/anvisa/pt-br/centraisdeconteudo/publicacoes/medicamentos/publicacoes-sobre-medicamentos/vocabulario-controlado.pdf/@@display-file/file), registrados em `references/presentation_abbreviations.json`. Preserve códigos sem correspondência oficial como vieram da fonte; não infira expansões.
- Cada execução conserva as fontes brutas em `runs/<execução>/sources/` e registra os downloads em `download-control.json`. Preserve esses arquivos quando não fizerem parte explícita da tarefa; `--reuse-sources` depende deles, só aceita arquivos `sources/<arquivo>` e valida o SHA-256 (o SHA-1, nas entradas antigas sem `sha256`). `download-control.json` só recebe campos aditivos (`schema_version` 1): binários antigos precisam continuar lendo-o.
- Toda fonte externa (XLSX, ZIP, CSV, corpo HTTP) é lida pelos leitores de `src/source_limits.rs`, que impõem os tetos de tamanho e de forma (ADR 0005). Fora dele, não chame `open_workbook_auto*`, `worksheet_range`, `Xlsx::new`, `ZipArchive::new` nem `Response::text/bytes`; não faça o parse de HTML de fonte fora de `source_limits::parse_html` (nem `Html::parse_document`); confira com `git grep -nE 'ZipArchive::new|Xlsx::new|open_workbook_auto|worksheet_range\(|\.text\(\)\?|response\.(text|bytes)\(\)|parse_document' src/`: as únicas ocorrências esperadas são `src/source_limits.rs` e o teste de fixture de `src/dcb.rs` (`open_workbook_auto_from_rs`). Texto vindo de fonte vai para logs e erros por `log_text`/`log_list` (`src/log_text.rs`).

## Alterações e verificações

- Use a versão do Rust definida em `mise.toml` e execute ferramentas Rust via mise.
- Para mudanças no código, execute `mise exec -- cargo fmt --check` e `mise exec -- cargo check --locked`. Execute `mise exec -- cargo test --locked` quando houver testes relevantes ou quando a tarefa solicitar testes.
- Escreva a documentação humana em português brasileiro; use inglês para código, identificadores e testes.
- Mantenha commits no padrão Conventional Commits. Atualize `Cargo.toml` e `Cargo.lock` juntos ao alterar a versão. Releases usam tags `vMAJOR.MINOR.PATCH`; identifique arquitetura e sistema operacional nos binários publicados e inclua checksum.
- Antes de concluir, revise `git diff --check` e preserve alterações não relacionadas.
