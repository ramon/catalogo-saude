# 0005 — Tetos e procedência das fontes externas

- Status: Aceito (plano 2026-12-01-fontes-externas-seguranca aprovado em 2026-12-04, com as sete recomendações do plano)
- Data: 2026-12-04
- Tarefa: 2026-12-01-fontes-externas-seguranca
- Relacionados:
  - [0003](0003-catalogo-medicamentos-clinicos-agrupados.md): a decisão 7 (cópia da DCB até a etapa 4) segue valendo; os tetos valem nos dois caminhos que obtêm a DCB e os medicamentos.

## Contexto

Os catálogos leem fontes externas: CSV da Anvisa, HTML da Portaria 344, ZIP do SIGTAP e da ANS, e XLSX da DCB, do MAPA e da ANS. Até aqui nenhuma leitura tinha teto. O Vingador mostrou que um XLSX de 27 MB passa de 2,1 GB de RSS sem terminar (F-vingador-1, tarefa 2026-11-30-catalogo-dcb).

Nas crates em uso há três agravantes:

- O zip 8.6 não limita o deflate pelo tamanho declarado da entrada.
- `Xlsx::new` do calamine 0.36 carrega `sharedStrings` inteiro na abertura.
- `Range::from_sparse` aloca a caixa densa (linhas × colunas): duas células em cantos opostos pedem bilhões de posições.

A reutilização (`--reuse-sources`) aceitava qualquer `filename` do `download-control.json`, inclusive absoluto ou com `..`. Validava só o SHA-1 gravado ao lado do arquivo e registrava no manifesto a URL pedida, não a da fonte reutilizada (F-vingador-2).

Os logs copiavam texto das fontes só com Cc escapado (F-vingador-4/F-eric-5).

## Decisão

1. **Tetos num só lugar.** `src/source_limits.rs` concentra os tetos (bytes por fonte; ZIP; planilha; CSV) e os leitores protegidos. Cada teto é uma constante com folga mínima de cerca de 4,5× sobre a fonte real medida, registrada no README. Um teto excedido gera `LimitExceeded` (fonte, o quê, valor, teto), que não é retentado e derruba só o catálogo da fonte.
2. **Fronteira.** Fora de `source_limits`, nenhum módulo abre XLSX/ZIP de fonte nem lê corpo HTTP sem teto. Ficam proibidos fora dele: `open_workbook_auto*`, `worksheet_range`, `Xlsx::new`, `ZipArchive::new` e `Response::text/bytes`. Quem precisa de ZIP recebe o arquivo já checado de `open_zip`, e corpo HTTP sai de `bounded_text`/`bounded_bytes`.
3. **ZIP medido, não declarado.** Antes de qualquer leitura, as entradas são descompactadas em streaming com `take(teto+1)` para medir o tamanho real (número de entradas, tamanho por entrada, total).
4. **Planilhas em streaming.** As planilhas são lidas só como XLSX, célula a célula (`worksheet_cells_reader`), com tetos de caixa (linhas, colunas, linhas × colunas), de células não vazias (orçamento por pasta de trabalho) e de 32.767 caracteres por célula. Só depois vira `Range`, do mesmo jeito que o calamine monta o `Range`. Um teste de equivalência com as planilhas reais garante o mesmo resultado.
5. **CSV com forma checada antes de alocar.** Os CSV são checados antes de alocar: colunas do cabeçalho e linhas (contagem de `\n`) × colunas. Leitores em streaming têm teto por linha.
6. **Procedência.** Uma fonte preservada só é aceita como `sources/<arquivo>` (validação léxica; links simbólicos dentro de `sources/` são seguidos). O controle grava `sha256` e `url` além de `sha1` (mudança aditiva, `schema_version` 1). A reutilização valida o SHA-256, ou o SHA-1 nas entradas antigas (que seguem válidas, sem regravar o controle, e registram no manifesto a URL pedida), e o manifesto registra a URL gravada. Os links da DCB (coleção, item e planilha) só são aceitos em `https://bibliotecadigital.anvisa.gov.br`, e o `download_url` do SIGTAP só em `https://raw.githubusercontent.com` (único host observado na API de conteúdos do GitHub em 2026-12-04, sem redirecionamento). A conferência é feita no endereço, antes da requisição; um redirecionamento do servidor para outro host não é refeito. O limite fica registrado como pendência.
7. **Premissa.** A pasta de saída é confiável. Um pino de hash fora da pasta não foi adotado: não há ameaça concreta que o justifique. O hash detecta corrupção e truncamento, não adulteração por quem pode escrever na pasta. O SHA-256 publicado no `manifest.json` permite ao consumidor conferir a fonte.
8. **Logs.** Todo texto vindo de fonte passa por `log_text` (`src/log_text.rs`), que escapa Cc, Cf, Zl e Zp e trunca em 80 caracteres; `log_excerpt` faz o mesmo com outro limite, para trechos de diagnóstico do servidor (240 caracteres). As listas em avisos mostram no máximo 10 itens. Como rede de segurança para erros de bibliotecas (XML, CSV, ZIP) que citam o conteúdo da fonte, a mensagem de falha de cada catálogo passa por `log_escape` (o mesmo escape, sem truncar) antes de ir ao log e ao `catalog_errors` do manifesto. O `download_url` do SIGTAP é usado, gravado e impresso na forma já interpretada pela `Url` (que remove tabulações e quebras de linha e codifica os demais caracteres).

## Consequências

- Uma fonte inflada falha em segundos com mensagem clara; as demais seguem.
- Crescimento real de fonte além da folga exige nova versão com teto revisto. A mensagem aponta o arquivo.
- A DCB deixa de aceitar `.xls`/`.ods`: só XLSX, com erro claro.
- Os tetos são fixos no código, sem opção de linha de comando.
- O teto de CSV (100 milhões de células) barra a amplificação absurda, mas não é um teto de memória confortável: `csv_rows` guarda um mapa por linha. Com as fontes de 2026-11-11 (cerca de 16 milhões de células nas três fontes), a etapa de medicamentos chega a 2,23 GiB de RSS, cerca de 150 bytes por célula; no teto, uma fonte pediria da ordem de 10 a 15 GB. Reduzir o teto (por exemplo, para 50 milhões) ou reescrever `csv_rows` em streaming são os caminhos se isso for um problema.
- A cópia da DCB mantida até a etapa de medicamentos clínicos não é projetada (cerca de 10 a 20 MB contra um pico de cerca de 580 MiB), o que preserva a decisão 7 do ADR 0003.
- Cada ZIP/XLSX é descompactado uma vez a mais (menos de 50 MB no total hoje).
- Novos leitores de fonte devem usar `source_limits`. A revisão de arquitetura confere a fronteira com `git grep`.
- `download-control.json` antigo continua válido, e binários antigos leem o novo.

## Alternativas descartadas

- Confiar no tamanho declarado do ZIP ou na tag `<dimension>`: ambos podem mentir.
- `canonicalize` + prefixo: quebra fluxos com links simbólicos sem proteger contra quem escreve na pasta.
- Teto global único de bytes: não protege leitores com amplificação alta, como o HTML.
- Opção de linha de comando para os tetos: superfície nova sem demanda.
- Crate de categoria Unicode: dependência nova para cerca de 21 faixas Cf, geradas do UCD 17.0.
