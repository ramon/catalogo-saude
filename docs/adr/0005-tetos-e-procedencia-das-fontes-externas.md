# 0005 — Tetos e procedência das fontes externas

- Status: Aceito (plano 2026-12-01-fontes-externas-seguranca aprovado em 2026-12-04, com as sete recomendações do plano); revisto em 2026-12-04 após o ciclo 0 (orçamento de bytes materializados; teto de bytes dos medicamentos em 2× o tamanho de 2026-12-04)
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

Na revisão do ciclo 0, o Vingador e o Mestre dos Magos mostraram que tetos de unidades não bastam: arquivos de 10 KB a 1 MB levavam a gigabytes porque o texto era copiado por unidade (nome de coluna por célula, shared string por referência, cabeçalho do MAPA por linha), porque a contagem de linhas do CSV ignorava `\r` e porque colunas sobrepostas do layout do SIGTAP copiavam a linha inteira.

## Decisão

1. **Tetos e orçamento num só lugar.** `src/source_limits.rs` concentra os tetos (bytes por fonte; ZIP; planilha; CSV; tabelas do SIGTAP; HTML) e os leitores protegidos. Além dos tetos de unidades, cada leitor tem um **orçamento de bytes materializados** (`ByteBudget`): texto copiado mais um custo fixo por linha, campo ou célula, conferido antes de alocar ou a cada unidade. Texto que se repete por unidade é compartilhado; quando a forma de saída obriga a cópia, ela é cobrada do orçamento. Contagens usam o mesmo analisador que constrói os dados. Cada teto tem folga mínima de cerca de 4,5× sobre a fonte real medida, registrada no README, **exceto os tetos de bytes dos três arquivos de medicamentos**, que valem 2× o tamanho de referência medido em 2026-12-04 (decisão 10). Um teto excedido gera `LimitExceeded` (fonte, o quê, valor, teto), que não é retentado e derruba só o catálogo da fonte (e os catálogos que dependem dela).
2. **Fronteira.** Fora de `source_limits`, nenhum módulo abre XLSX/ZIP de fonte, lê corpo HTTP sem teto nem faz o parse de HTML de fonte. Ficam proibidos fora dele: `open_workbook_auto*`, `worksheet_range`, `Xlsx::new`, `ZipArchive::new`, `Response::text/bytes` e `Html::parse_document`. Quem precisa de ZIP recebe o arquivo checado de `open_zip`, corpo HTTP sai de `bounded_text`/`bounded_bytes`, e HTML de fonte sai de `parse_html`, com teto de bytes e prazo de parse conferido entre pedaços.
3. **ZIP medido, não declarado.** Antes de qualquer leitura, as entradas são descompactadas em streaming com `take(teto+1)` para medir o tamanho real (número de entradas, tamanho por entrada, total).
4. **Planilhas em streaming.** As planilhas são lidas só como XLSX, célula a célula (`worksheet_cells_reader`), com tetos de caixa (linhas, colunas, linhas × colunas), de células não vazias (orçamento por pasta de trabalho) e de 32.767 caracteres por célula. Só depois vira `Range`, do mesmo jeito que o calamine monta o `Range`. Um teste de equivalência com as planilhas reais garante o mesmo resultado. Os bytes de texto de cada célula, inclusive cada referência a uma shared string (a leitura a copia), são cobrados de um orçamento por pasta de trabalho; quem copia texto por linha (as chaves do MAPA) cobra a cópia do mesmo orçamento. Um ZIP sem `xl/workbook.xml` (um ODS, por exemplo) é "formato não suportado".
5. **CSV medido pelo próprio analisador.** O tamanho decodificado máximo é cobrado do orçamento (4× o teto de bytes da fonte) antes de decodificar. Depois, uma pré-passada com `csv-core` (mesma configuração do leitor, sem alocar) roda sobre exatamente o texto decodificado que o leitor vai ler (o BOM de um arquivo Windows-1252 decodificado já não é um BOM para nenhum dos dois), conta registros e campos por registro e mede o cabeçalho; falha no primeiro excesso de campos, de bytes do cabeçalho ou de registros × colunas, e só então cobra do orçamento a estimativa de memória das linhas. As linhas guardam o registro e um índice de cabeçalho compartilhado. Leitores em streaming têm teto por linha.
6. **Procedência.** Uma fonte preservada só é aceita como `sources/<arquivo>` (validação léxica; links simbólicos dentro de `sources/` são seguidos). O controle grava `sha256` e `url` além de `sha1` (mudança aditiva, `schema_version` 1). A reutilização valida o SHA-256, ou o SHA-1 nas entradas antigas (que seguem válidas, sem regravar o controle, e registram no manifesto a URL pedida), e o manifesto registra a URL gravada. Os links da DCB (coleção, item e planilha) só são aceitos em `https://bibliotecadigital.anvisa.gov.br`, e o `download_url` do SIGTAP só em `https://raw.githubusercontent.com` (único host observado na API de conteúdos do GitHub em 2026-12-04, sem redirecionamento). Redirecionamentos só são seguidos para `https` no mesmo host e porta do endereço pedido (até 10); qualquer outro é erro, sem nova tentativa. O controle e o manifesto registram o URL final da resposta. A planilha da DCB só é escolhida entre links `.xlsx`.
7. **Premissa.** A pasta de saída é confiável. Um pino de hash fora da pasta não foi adotado: não há ameaça concreta que o justifique. O hash detecta corrupção e truncamento, não adulteração por quem pode escrever na pasta. O SHA-256 publicado no `manifest.json` permite ao consumidor conferir a fonte.
8. **Logs.** Todo texto vindo de fonte passa por `log_text` (`src/log_text.rs`), que escapa Cc, Cf, Zl e Zp e trunca em 80 caracteres; `log_excerpt` faz o mesmo com outro limite, para trechos de diagnóstico do servidor (240 caracteres). As listas em avisos mostram no máximo 10 itens. Como rede de segurança para erros de bibliotecas (XML, CSV, ZIP) que citam o conteúdo da fonte, a mensagem de falha de cada catálogo passa por `log_escape` (o mesmo escape, sem truncar) antes de ir ao log e ao `catalog_errors` do manifesto. O `download_url` do SIGTAP é usado, gravado e impresso na forma já interpretada pela `Url` (que remove tabulações e quebras de linha e codifica os demais caracteres).
9. **Tabelas de largura fixa (SIGTAP).** O layout tem teto de bytes (64 KiB) e de colunas (64, conferido durante a leitura); cada coluna tem `1 ≤ Inicio ≤ Fim ≤ 32.768` e as colunas não se sobrepõem; a estimativa de memória de todas as tabelas é cobrada de um orçamento (1 GiB) antes de montar as linhas.
10. **Arquivos de medicamentos: teto de bytes em 2× o tamanho de referência.** O teto de bytes de `medicines_consultation`, `medicines_open` e `medicines_prices` é o dobro do tamanho de cada arquivo em 2026-12-04 (`Content-Length`, `Last-Modified` do mesmo dia), arredondado para cima em MiB: 115.190.840 B, 46.158.347 B e 10.671.353 B dão 220, 89 e 21 MiB. Os arquivos de 2026-11-11 (114.866.963, 46.062.137 e 10.670.502 B) cabem. Acima do teto, a fonte é recusada, e a mensagem de `LimitExceeded` diz o tamanho encontrado, o teto e que o teto é 2× o tamanho de referência (com o tamanho e a data). O orçamento de bytes materializados do CSV (4× o teto) cai junto: 880, 356 e 84 MiB, no pior caso de 1.320 MiB para a etapa. Se a Anvisa publicar arquivos maiores que o dobro, a versão seguinte revê a referência em `src/source_limits.rs`.

## Consequências

- Uma fonte inflada falha em segundos com mensagem clara; as demais seguem (com a exceção da cascata: Portaria 344 alimenta Medicamentos e DCB, que alimentam os medicamentos clínicos).
- Crescimento real de fonte além da folga exige nova versão com teto revisto. A mensagem aponta o arquivo.
- A DCB deixa de aceitar `.xls`/`.ods`: só XLSX, com erro claro.
- Os tetos são fixos no código, sem opção de linha de comando.
- O teto de CSV (100 milhões de células) é uma guarda de forma; a memória é limitada pelo orçamento. Com o cabeçalho compartilhado, uma célula custa cerca de 8 bytes de índice mais o texto, contra cerca de 150 bytes antes (2,23 GiB de RSS na etapa de medicamentos com as fontes de 2026-11-11; medido depois da mudança, com as mesmas fontes: 808.376 KB, 0,77 GiB). O orçamento é 4× o teto de bytes da fonte; o pior caso da etapa de medicamentos, com as três fontes no teto de bytes, soma 880 + 356 + 84 MiB = 1.320 MiB (era da ordem de dezenas de GB).
- A estimativa de memória das fontes reais (consulta 350 MB, aberto 150 MB, preços 37 MB, medida por `csv_rows_match_the_reference_on_real_sources`) fica 2,6×, 2,5× e 2,4× abaixo do orçamento: um arquivo de até 2× o tamanho de referência, com a mesma forma, cabe.
- Uma fonte que passe a redirecionar para outro host falha com mensagem clara até que o ADR seja revisto.
- As páginas da DCB e a Portaria têm teto de bytes (1 e 2 MiB) e o parse de HTML tem prazo (10 s por página, conferido a cada 16 KiB): o parse do html5ever é superlinear no aninhamento. As páginas reais levam de 2 a 13 ms (release), 790× ou mais de folga.
- A cópia da DCB mantida até a etapa de medicamentos clínicos não é projetada (cerca de 10 a 20 MB contra um pico de cerca de 580 MiB), o que preserva a decisão 7 do ADR 0003.
- Cada ZIP/XLSX é descompactado uma vez a mais (menos de 50 MB no total hoje); o ZIP da ANS e do MAPA ainda é descompactado duas vezes (follow-up).
- Novos leitores de fonte devem usar `source_limits`. A revisão de arquitetura confere a fronteira com `git grep`.
- `download-control.json` antigo continua válido, e binários antigos leem o novo.

## Alternativas descartadas

- Confiar no tamanho declarado do ZIP ou na tag `<dimension>`: ambos podem mentir.
- `canonicalize` + prefixo: quebra fluxos com links simbólicos sem proteger contra quem escreve na pasta.
- Teto global único de bytes: não protege leitores com amplificação alta, como o HTML.
- Opção de linha de comando para os tetos: superfície nova sem demanda.
- Contar `\n` e `\r` lexicamente no CSV: aspas mudam o que é terminador e o que é campo; só o analisador conta certo.
- Prazo de parse em thread separada: a thread não pode ser interrompida e continuaria consumindo CPU e memória.
- Guarda léxica de aninhamento antes do parse de HTML: o html5ever interpreta comentários, títulos, scripts e fechamentos de outro jeito, e a contagem léxica subestima a profundidade real.
- Teto de bytes dos medicamentos com folga de 4,5× ou 9×: o humano decidiu, em 2026-12-04, recusar o que passar de 2× o tamanho atual, para que o crescimento anormal do arquivo apareça como erro claro e não como consumo de memória.
- Crate de categoria Unicode: dependência nova para cerca de 21 faixas Cf, geradas do UCD 17.0.
