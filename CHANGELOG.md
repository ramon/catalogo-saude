# Histórico de alterações

As mudanças relevantes do Catálogo Saúde estão registradas neste arquivo.
O formato segue [Keep a Changelog](https://keepachangelog.com/pt-BR/1.1.0/),
e as versões seguem [Semantic Versioning](https://semver.org/lang/pt-BR/).

## [Unreleased]

## [0.8.0] - 2026-12-14

### Adicionado

- Catálogo `clinical_veterinary_medicines` (`--catalog clinical_veterinary_medicines`,
  etapa `[10/13]`, ADR 0012): os produtos veterinários ativos do MAPA no formato de
  grupo dos medicamentos clínicos, em `clinical-veterinary-medicines/batch-*.json`,
  com `counts.clinical_veterinary_medicines` e o relatório
  `clinical-veterinary-medicines-report.json`. Um grupo por texto do princípio ativo
  do MAPA e forma (ou por nome do produto e forma, sem princípio ativo), com
  marcas por registro, bloco `veterinary` (espécies, via, apresentações,
  advertências, controle) e `prescription` pela Portaria MAPA 837/2025, Art. 3º
  (controlado) ou sem tipo (não controlado e desconhecido). Em 2026-12-14: 1.504
  grupos e 2.268 marcas (2.502 linhas ativas: 2.276 nos grupos, 129 sem registro e
  97 não aplicadas no animal), 8,1 MB. Sai do `mapa_veterinary`, que não muda
  (byte a byte): a coleta completa reusa as linhas da etapa MAPA, então há uma
  exportação por execução. Campos sem dado na fonte (preço, EAN, GGREM,
  concentração) ficam vazios, e os campos regulatórios humanos são omitidos.
  O titular (`manufacturer` e `manufacturer_cnpj`) sai só quando o documento é um
  CNPJ de 14 dígitos: CPF, documento mascarado ou ausente deixam o titular vazio,
  para não publicar pessoa física (ADR 0012). Produtos sem espécie-alvo animal
  (instalação, "não se aplica", desinfetantes sem espécie) vão ao relatório.
  Os rótulos das etapas da coleta completa passam de `/12` a `/13`.
- Catálogo `tuss` (`--catalog tuss`, etapa `[12/12]`, ADR 0011): um documento por
  código da TUSS 22 (5.969 em 2026-12-08), cruzado com o SIGTAP, em
  `tuss/procedures/batch-*.json`, com `counts.tuss_procedures` e o relatório
  `tuss-report.json`. A tabela vem da API da OCL da ANS
  (`consulta-ocl.apps.sa-1a.mendixcloud.com`, 239 páginas lidas em série, com
  prazo total de 10 minutos), é conferida e preservada em `sources/` como
  `ans_tuss22` (`--reuse-sources` a lê sem rede); sem pino de SHA, por ser uma
  fonte viva em HTTPS. Cada documento traz `code`, `display`, `valid_from`,
  `valid_until`, `implementation_until`, `area` (`medical`, `other_professionals`
  ou `dental`), `category` (o grupo pelo prefixo do código, 35 categorias com
  nomes do projeto, genéricos de especialidade, aprovados em 2026-12-08; alguns
  coincidem com cabeçalhos de grupo da CBHPM e alguns com nomes públicos dos grupos (tabela tuss-63 da ANS),
  `exam` (marca por
  subgrupo: 2.809 exames, com a odontologia toda como exame, provisoriamente) e
  `sigtap`: a lista, vazia quando não há, dos vínculos "Mapeado" da planilha da
  ANS de 2017 com um SIGTAP do pacote **de qualquer grupo** (3.068 códigos com
  SIGTAP, 4.137 vínculos), com o código, o nome, o grupo, o subgrupo e a forma de
  organização, o grau de equivalência (`"1"` a `"5"`, `"dúvida"` ou `null`) e
  `ms_validated`. Um subgrupo que a referência não conhece sai como não exame e
  vai para `unclassified_subgroups`; um grupo desconhecido, ou grau ou situação
  fora do conhecido, recusa só o catálogo `tuss`. Referência nova:
  `references/tuss_categories.json` (formato do ADR 0002). Tetos novos em
  `src/source_limits.rs`: `ans_tuss22` 8 MiB, `OCL_PAGE_LIMIT` 256 KiB e
  `OCL_MAX_PAGES` 300 (teto de contagem, com a folga de 1,26× declarada no ADR
  0005). O nome sai com as pontas aparadas e os espaços repetidos colapsados; o
  relatório marca com `differs` o par repetido cuja linha deixada de fora tem
  grau ou situação diferentes. Licença: o site da ANS declara o seu conteúdo sob
  CC BY-ND 3.0, e o README ("TUSS 22") pede a citação da fonte.
- Catálogo `cid10` (`--catalog cid10`, etapa `[11/11]`, ADR 0010): 14.465
  códigos da CID-10 (2.065 categorias e 12.400 subcategorias) em
  `cid10/batch-*.json`, com `counts.cid10`, ordenados por `code`. O código e o
  nome vêm das tabelas do SIM v2019 (`OBITOS_CID10_TAB.zip`, `tabdo/CID10_01..22.CNV`,
  por FTP anônimo em modo passivo); quando o nome chega ao limite do campo (98
  caracteres ou mais), o nome completo vem do CSV DATASUS 2008 (`CID10CSV.zip`,
  por HTTP) pelo mesmo código. O documento traz 9 campos: `code`, `code_dotted`,
  `kind`, `display`, `display_source`, `truncated`, `sim_marker` (`@`, `&` ou `#`,
  bruto) e `replaced_by` (`null` ou o código, sem ponto, para o qual o SIM remete
  o código: A90 e A91 a A97, e 11 códigos U8x a U82; o gerador tira o ` >> <código>`
  do `display`, que também sai sem espaço repetido). O
  `cid10-report.json` lista os nomes cortados (6), os que continuam na cauda
  (1) e os avisos de prefixo (1). O SHA-256 de cada uma das 22 tabelas CNV e do
  `CID10CSV.zip` está fixado em `src/cid10.rs`: hash diferente recusa a fonte
  (procedimento de atualização no ADR 0010). Tetos de sanidade do resultado em
  `CEILINGS`; tetos de bytes `cid10_sim` (48 MiB) e `cid10_datasus_2008` (2 MiB) e
  `CID10_SIM_ARCHIVE` (4.096 entradas) em `src/source_limits.rs`. O
  `sigtap/cid10` não muda.
- Transporte FTP (`src/ftp.rs`, crate `suppaftp` sem TLS): download anônimo,
  passivo e binário, dentro de `fetch_file_limited`, com o mesmo teto (por `SIZE`
  e pelo corpo), a mesma gravação, o mesmo `download-control.json` e o mesmo
  `--reuse-sources`. A coleta passa a precisar de saída FTP (porta 21). O
  download tem prazo total de 10 minutos por tentativa, com erro claro e sem nova
  tentativa.
- O laço de nova tentativa de download de todas as fontes (não só do FTP) passa a
  repetir também `WouldBlock` (o tempo esgotado de leitura no Unix) e
  `ConnectionRefused`, que antes falhavam na primeira tentativa.
- Os rótulos das etapas da coleta completa passam de `/10` a `/11`.
- Os rótulos das etapas da coleta completa passam de `/11` a `/12` (a etapa nova é a `[12/12]`, que depende da `[8/12]`).
- `src/sigtap.rs` expõe o índice de procedimentos do pacote (com o nome do grupo, do subgrupo e da forma) e as linhas "Mapeado" da planilha da ANS, que o `normalize_sigtap_and_inputs` também usa. A saída de `sigtap/*` não muda (mesmo SHA-256 de cada arquivo, com as mesmas fontes). Numa coleta completa o catálogo `tuss` reaproveita o que a etapa do SIGTAP leu (ADR 0001).
- Leitura da lista PMC da CMED (`src/cmed.rs`): o link da lista mais recente é
  descoberto na página da CMED (só `https://www.gov.br`, na pasta
  `/anvisa/pt-br/assuntos/medicamentos/cmed/precos/`, com data de calendário
  que não seja futura; um link fora disso é ignorado e contado no log, sem
  derrubar a descoberta); o arquivo é limitado a 2× o tamanho de 2026-12-04
  (25 MiB); a planilha tem tetos próprios de forma (60.000 linhas, 160
  colunas, 4.000.000 de células, 20 MiB de `sharedStrings.xml`, 4 abas
  declaradas no máximo), e a lista é recusada com menos de 10.000 apresentações
  (tem 26.693) ou com mais de 256 em um registro (o máximo real é 57); o
  cabeçalho da aba `Lista PMC` é conferido por hash (`SHEET_HEADER_SHA256`), e
  a coluna `COMERCIALIZAÇÃO <ano>` é uma célula variável declarada: o ano não
  entra no hash (a virada do ano não derruba `medicines`) e vai para o log. O
  preço é lido no formato brasileiro, com o ponto só como separador de milhar,
  direto do texto para um inteiro em centavos (`1.927,21` é `192721`), e vale
  se estiver entre R$ 0 e R$ 50 milhões (5.000.000.000 centavos); os outros
  valores não vazios (inclusive com mais de duas casas decimais) viram `null` e
  são contados no aviso do log. Uma lista baixada e
  recusada sai do `download-control.json`, para o `--reuse-sources` seguinte
  não a reutilizar como a mais nova.
- Todo XLSX (DCB, MAPA, ANS e a lista PMC) tem as entradas do ZIP classificadas
  pelo nome que o calamine procura (barra invertida como `/`, minúsculas):
  `sharedStrings.xml` em qualquer pasta e caixa tem teto próprio (32 MiB nas
  planilhas comuns e 20 MiB na lista PMC, que mede 8.891.810 B); qualquer parte
  que não seja aba (`workbook.xml`, `styles.xml`, relações) tem 32 MiB nas
  planilhas comuns e 4 MiB na lista PMC (a maior real tem 10.525 B); nomes
  que só diferem por caixa ou barra recusam a planilha; os elementos `sheet`
  declarados no `workbook.xml` são contados antes da abertura (64 nas planilhas
  comuns, 4 na lista PMC).
- Catálogo `clinical_medicines` (`--catalog clinical_medicines`), em
  `clinical-medicines/`, gerado na coleta completa como etapa `[4/10]`, depois
  de Portaria 344, Medicamentos e DCB. Agrupa os registros ativos por
  substância DCB e forma farmacêutica e organiza cada grupo para a tela de
  prescrição (ADR 0007): `form_label` com o texto original da forma (com
  acento; se o catálogo tem a forma por extenso, `para` no lugar de `p/`, vale
  o texto por extenso), `summary` (fabricantes, doses, lista de tarjas e a sugestão de tipo
  de receita), `doses[]` por concentração, `doses[].packages[]` (quantidade e
  unidade lidas da descrição: unidades nos sólidos, volume nos líquidos, sem
  número quando ilegível; `hospital_restricted` da coluna `RESTRIÇÃO
  HOSPITALAR`), `packages[].offers[]` (marca, fabricante, EAN, GGREM e o `pmc`
  de 26 alíquotas em centavos inteiros), `brands[]` (a marca, com as doses e as
  embalagens que oferece) e `audit` (regra da Portaria, votos, contagens e
  divergências). A sugestão de tipo de receita segue primeiro o tipo
  explícito do cadastro de cada registro, com a Portaria 344 como desempate e
  reserva. As regras de grafia, de forma e de embalagem ficam em
  `references/clinical_medicines.json` (`schema_version` 2, com as tabelas
  `package_containers` e `package_units`), que deve acompanhar o executável;
  sem ele (ou com ele inválido), `clinical_medicines` e
  `clinical_notified_medicines` falham, e os demais catálogos seguem. O `id` de
  um grupo muda quando muda
  a sua `key` (por exemplo, com uma nova versão das regras); uma tabela de
  embalagem nova muda as embalagens, não a `key`. O registro sem tipo
  declarado vota com a reserva da Portaria 344, inclusive a opção "sem receita
  especial" (`[]`) quando a regra não atribui tipo SNCR. Só números DCB
  formados por dígitos entram no casamento, e um número repetido com nomes
  diferentes é conflito e não casa nenhuma substância. A mesma dose escrita
  `2.5 MG/ML` e `2,5 MG/ML` é uma dose só (um ponto antes de um ou dois
  dígitos é decimal; o `0.` inicial de um número é sempre decimal: `0.333
  MG/ML` é `0,333MG/ML`), e `5.000 UI` e `5000 UI` também (o ponto de milhar,
  antes de exatamente três dígitos, sai da chave; quando o mesmo registro
  escreve `17.602 G` e `17,602 G`, o ponto é decimal e a dose é uma só). Em
  relação ao master `d95dca8`, 52 grupos têm doses com a chave mudada (60
  doses só trocam a chave e 20 se fundem em outras, em 12 grupos; 5.192 doses
  viram 5.172) e a ordem das doses muda em 7 grupos (`1000UI` ordena pelo
  valor); `audit.doses[].source_concentrations` guarda os textos com que cada
  dose foi escrita. `summary.manufacturers` traz só os fabricantes das ofertas
  do grupo (a marca sem oferta fica em `brands[]` com `doses: []`). Marca
  (`name`) e fabricante acima de 1 KiB recusam o catálogo `clinical_medicines`
  (o maior real tem 173 e 118 bytes), com mensagem no log; o mesmo vale para
  um registro com mais de 32 formas físicas, 16 classes terapêuticas, 48
  restrições ou 16 tarjas distintas (os maiores reais: 8, 4, 9 e 3), para um
  valor de forma, classe, restrição ou tarja acima de 1 KiB (o maior real tem 93
  bytes), para uma referência, categoria regulatória, CNPJ ou identificador
  acima de 512, 128, 64, 128 e 128 bytes (os maiores reais: 104, 28, 14, 25 e 17) e
  para um caractere de controle em marca, fabricante, nesses campos ou em
  sinônimo (nenhum real; os sinônimos têm também teto de 32 valores e 1 KiB
  cada); depois de um
  ponto lido como decimal ou de uma vírgula da fonte, os pontos seguintes da
  chave ficam como vieram, com qualquer número de dígitos (`1.23.456MG` é
  `1,23.456MG` e `1.5.25MG` é `1,5.25MG`; nenhuma dose real muda); a saída do
  catálogo `clinical_medicines` tem no máximo 400 MB (a real tem 82,2 MB),
  contados grupo a grupo durante a geração, e acima disso o catálogo é
  recusado, sem lotes parciais e com mensagem no log (o teto limita os bytes de
  saída, não a memória; o maior pico medido é 2,13 GiB com o catálogo aceito e
  pelo menos 2,9 GiB até a recusa, contra 680 MiB da lista real; gravar lote
  a lote baixaria o pico, mas quebraria a garantia "sem lote parcial", e essa
  troca não foi feita); um catálogo com mais de 173.913 grupos ou 500.000
  marcas nos grupos (o que cabe nos 400 MB: nenhum grupo tem menos de 2.300
  bytes, nenhuma marca menos de 800) é recusado ao agrupar, no primeiro limite
  ultrapassado, antes de gerar os grupos (os reais: 4.319 grupos e 11.925
  marcas); o mesmo vale para mais de 1.739.130 entradas de substância nos
  grupos (cada substância é copiada em cada grupo do registro e nenhuma entrada
  ocupa menos de 230 bytes; os reais são 7.738 nos 4.319 grupos, e uma
  substância que o grupo já tem é fundida); um registro com mais de 256 substâncias distintas ou
  16 KiB em `active_ingredients` também recusa o catálogo (os maiores reais:
  43 e 1.506 bytes); uma quantidade de
  embalagem com mais de 6 casas decimais fica sem número; `abbreviation` de
  `form_token_replacements` que não seja booleano é recusado. Em `doses[].packages[].offers[]`,
  o campo `hospital_restricted` é booleano, copiado de `medicines` (que o lê
  como `Sim`/`Não` da lista PMC da CMED; ver "Alterado (incompatível)"), e o
  preço é o objeto `pmc`. A tabela de migração do formato do master
  `d95dca8` (`presentations[]` → `doses[]`, `items[]` → `packages[].offers[]`,
  `registrations[]` → `brands[]`, regra e votos → `audit`) está no README e no
  ADR 0007; o catálogo ainda não saiu numa versão publicada.
- Catálogo `clinical_notified_medicines` (`--catalog
  clinical_notified_medicines`), em `clinical-notified-medicines/`, gerado na
  coleta completa como etapa `[5/10]` (ADR 0008): os medicamentos notificados
  ativos sem princípio ativo (baixo risco, dinamizados, fitoterápicos), que o
  `clinical_medicines` não cobre, em um grupo por texto do produto notificado
  e forma (`key` `notificado:<texto>|<forma>`, `id` `cn-` mais 32 dígitos
  hexadecimais do SHA-256 da `key`, `name` o texto como veio), no mesmo formato
  de grupo do
  `clinical_medicines` e sem doses nem embalagens (`free_entry: true`: o médico
  informa a dose e a embalagem), para a aplicação guardar os dois numa tabela
  só. Na base da consulta de 2026-11-11: 6.861 itens em 1.761 grupos (6.858 `notification:` e os 3
  radiofármacos `process:`), 9,7 MB em 2 lotes. Sem substância, a sugestão de
  tipo de receita é `none` com base `no_substance`. Não depende do DCB:
  falha do DCB derruba só o `clinical_medicines`. Tem os tetos do
  `clinical_medicines` (1 KiB em marca e fabricante e 2 KiB no produto
  notificado, que nomeia o grupo; caracteres de controle, valores distintos,
  referência, categoria, CNPJ e identificadores, sinônimos, grupos e marcas
  por teto da saída), com o teto global de 40 MB (4,1 vezes a saída real,
  9,72 MB), e recusa o catálogo inteiro, sem lotes parciais, ao passá-los. Os
  textos dos grupos vêm da Anvisa e da notificação e não são confiáveis: o
  consumidor escapa o que exibe (entidades HTML e caracteres bidirecionais
  passam como vieram).
- `notified_product` em cada item de `medicines` (aditivo): o
  `DS_PRODUTO_NOTIFICADO` da primeira linha ativa, sem espaços nas pontas, ou
  `null`. Não vai ao grupo: o `name` do grupo é esse mesmo texto.
- Catálogo DCB separado (`--catalog dcb`), com as denominações comuns
  brasileiras da Anvisa, em `dcb/`. Cada registro traz `dcb_number`, `name`,
  `cas`, `classification`, `history` (histórico da denominação) e os campos
  novos abaixo.
- `classification_description` e `classification_source` em cada registro: o
  significado da sigla de classificação (IFA, INF, BIO etc.) vem de
  `references/dcb_classifications.json`, que é versionado e traz a fonte de
  cada entrada (a legenda oficial da Anvisa, em fonte primária). Siglas sem legenda (ex.: `Outro`) saem com `null` e geram aviso
  no log.
- `portaria_344_lists` em cada registro DCB: lista ordenada das listas da
  Portaria 344 em que a denominação se enquadra (ex.: `["C1"]`), com a mesma
  fonte e regra de casamento por substância do catálogo `portaria_344`. Vazio
  (`[]`) quando não se enquadra. É uma classificação por nome e derivados, não
  um enquadramento legal: pró-fármacos e conjugados casam pelo nome-base, e
  hidratos de nomes listados em listas sem adendo de sais não recebem a lista
  (ver "Listas da Portaria 344 no DCB" no README).
- `dcb/classifications/`: legenda publicada com a contagem de registros por
  sigla.

- **`RET` pela lista da IN 360/2025 (ADR 0009).** `references/in_360_2025.json`,
  embutido no executável, traz as 131 substâncias antimicrobianas do art. 1º e
  os 5 agonistas do GLP-1 do art. 2º da IN 360/2025, com a fonte, o trecho
  citado e a transcrição literal de cada item na tradução oficial em inglês e
  no texto em português (Normas Brasil e base de normas da Anvisa), e a razão
  de cada nome que não é transcrição literal. Um arquivo inválido derruba os
  três catálogos que o usam (`catalog_errors`), sem nunca gravar `[]` no lugar
  de `RET`. O casamento é por palavra inteira do nome do ingrediente (sais,
  éteres e ésteres incluídos, RDC 471/2021), pelas grafias do arquivo e pelo
  número DCB; vale a substância isolada ou em associação e qualquer via.
  - `medicines`: campo novo `retention_list` (`null` ou `{norm, applies,
    exclusions, items}`). O produto de uso sob prescrição com substância da
    lista e sem tipo passa a `RET` (228 dos 991 registros que casam; 655 para
    883 com `RET` na consulta de 2026-11-11); o tipo explícito do texto e o
    tipo das listas da Portaria 344 seguem vencendo, e o vazio que é da
    Portaria (C3, adendo de A1 ou A2 sem dose, C2 e C5 sem via tópica
    comprovada) segue vazio. Isentos de prescrição (`Venda sem Prescrição
    Médica` como único texto de venda; 34 registros, 30 com neomicina, 24 deles
    com bacitracina) e antimicrobianos de uso exclusivo hospitalar
    (art. 1º, § 1º; 59 registros sem tipo) não recebem `RET`.
  - `clinical_medicines`: a regra do escopo (`audit.portaria_rule`) passa a ser
    a da Portaria ajustada pela IN 360/2025, e os registros sem tipo declarado
    votam com ela. Bases novas em `sncr_suggestion.basis` (contrato com os
    consumidores, ADR 0009 decisão 10): `in_360_2025` (`resolved`, `["RET"]`),
    `in_360_2025_excluded` e `in_360_2025_prescription_exempt` (`none`, `[]`);
    rótulos novos em `rules` (`IN 360/2025 art. 1º`, `art. 2º`, `art. 1º § 1º`
    e os dois de "uso sob prescrição"). 482 dos 4.319 grupos mudam; os
    registros com `NRA` ou `RCE` declarados em substância da lista seguem
    como vieram e aparecem como `differs` com esperado `RET`.
  - `clinical_notified_medicines`: sem mudança (a saída é idêntica).
  - A saída do `clinical_medicines` passa de 82.195.826 a 82.806.758 bytes
    contados para o teto (82.806.768 em disco, com os colchetes dos 5 lotes;
    4,8 vezes de folga no teto de 400 MB).
- ADR 0009; o 0003 passa a "substituído em parte por 0009". A pesquisa
  `docs/research/sncr-prescription-types.md` ganha a norma, as fontes e as
  decisões, e o link da IN 360/2025, que devolvia "URL inválida", é trocado
  pelo da base de normas da Anvisa.

### Alterado (incompatível)

- **`sncr_prescription_types` e `sncr_suggestion` com a IN 360/2025 (ADR 0009).**
  Em `medicines`, `[]` deixa de ser o resultado do produto de uso sob prescrição
  com substância da lista da IN 360/2025 e sem texto de retenção: agora é `RET`
  (228 registros). No `clinical_medicines`, `sncr_suggestion.basis` ganha três
  valores (`in_360_2025`, `in_360_2025_excluded`,
  `in_360_2025_prescription_exempt`), `rules` ganha cinco rótulos e
  `portaria_check` de um cadastro `RET` passa de `not_applicable` a `agrees`;
  um consumidor com enumeração fechada de `basis` precisa conhecê-los.
  `retention_list` é campo novo de `medicines` (`null` sem substância da lista).

- **`name` e `regulatory_category` de `medicines`: `NÃO DECLARADO` e
  `FITOTERÁPICO` (ADR 0008).** A fonte escreve o nome `NÃO DECLARADO` como
  `N?O DECLARADO` e a categoria `FITOTERÁPICO` como `FITOTER?PICO` (um byte
  `0x3F` no arquivo, não uma perda da decodificação: os acentos dos outros
  campos saem certos). Agora o valor inteiro `N?O DECLARADO` sai `NÃO
  DECLARADO` em `name` (2.817 itens ativos, todos notificados) e em
  `notified_product` (nenhum), e o valor inteiro `FITOTER?PICO` sai
  `FITOTERÁPICO` em `regulatory_category` (61 itens ativos, todos notificados),
  nos lotes de `medicines` e nas marcas do `clinical_notified_medicines`; a
  ordem das marcas muda em 4 grupos. A saída do `clinical_medicines` não muda.
  Nenhum outro `?` da fonte é tocado.
- **Os grupos dos dois catálogos clínicos ganham campos (ADR 0008).** Todo
  grupo traz `catalog` (`clinical_medicines` ou `clinical_notified_medicines`,
  o nome do catálogo, para distinguir a linha numa tabela única), `free_entry`
  (`true` quando o grupo não tem doses, 1.098 dos 4.319 grupos) e, em cada
  marca, `free_entry` (marca sem dose no grupo, 2.961 das 11.925) e `synonyms`
  (`[]` nos registrados). `id`, `key` e o resto do grupo não mudam. Os
  sinônimos têm teto de 32 valores e 1 KiB cada, e um caractere de controle
  neles ou em marca e fabricante recusa o catálogo. Como o formato do grupo
  ainda não saiu em versão publicada, entra com ele.
- **`clinical_medicines` muda de formato do grupo (schema 2, ADR 0007).** Quem
  lê o grupo do master `d95dca8` precisa trocar os campos: `presentations[]`
  → `doses[]`; `presentations[].items[]` → `doses[].packages[].offers[]` (a
  oferta perde `maximum_price` e ganha `pmc`, com 26 alíquotas em centavos
  inteiros); `registrations[]` → `brands[]`; `sncr_suggestion` →
  `summary.sncr_suggestion` (decisão) e `audit.sncr_suggestion` (regras e
  votos); `portaria_rule` → `audit.portaria_rule`; `divergences` →
  `audit.divergences`; `form_label` passa do texto em caixa de título sem
  acento (`Solucao Injetavel`) ao texto original (`Solução Injetável`). `id`,
  `key`, `name`, `form`, `substances` e `portaria_344_lists` não mudam. A
  tabela campo a campo está no README ("Migração do formato") e no ADR 0007.
  O grupo ainda não saiu em versão publicada, então a mudança não tem versão
  própria: entra na versão em que o catálogo for publicado.
- **`medicines` (e, por consequência, `clinical_medicines`) muda de formato**
  (ADR 0006). Próxima versão sugerida: 0.8.0 (SemVer 0.x: a quebra vai no
  minor); a versão é definida na preparação da release.
  - Fontes: só a consulta da Anvisa (`TA_CONSULTA_MEDICAMENTOS.CSV`) e a lista
    PMC da CMED (`lista_pmc_<data>.xlsx`, aba `Lista PMC`, link descoberto na
    página da CMED em `www.gov.br`, sob os tetos do ADR 0005). Os dados abertos
    e a tabela de preços da Anvisa deixam de ser obtidos e lidos.
  - `source_identifier` passa a ser `registration:<NU_REGISTRO_PRODUTO>`,
    `notification:<CO_SEQ_NOTIFICACAO>` (notificados sem registro) ou
    `process:<NU_PROCESSO>` (os 107 notificados sem registro e sem número de
    notificação, como oxigênio medicinal e radiofármacos: 104 ativos). Os
    números ficam como na fonte, sem zeros acrescentados ou retirados.
    **`regulatory_identifier` mudou de significado:** era o número do processo
    da fonte aberta (ou, sem ele, o do registro) e passa a ser o número do
    identificador novo; quem o usava como processo deve usar `process_number`.
  - **Migração dos identificadores** (base de 2026-11-11, 43.665 itens):
    `process:<P>` de um registrado (32.880 itens) vira
    `registration:<NU_REGISTRO_PRODUTO>`, e o item novo traz `P` em
    `process_number` (o antigo não tinha `process_number`; o antigo tirava os
    zeros à esquerda de `P`); `process:<P>` de um notificado sem número de
    notificação (107) continua `process:<NU_PROCESSO>`;
    `sequence:<S>:<nome>:<empresa>:<categoria>` (10.678) vira
    `notification:<S>` (`S` é o `CO_SEQ_NOTIFICACAO`, igual ao `CO_SEQ_PRODUTO` nas 21.404 linhas sem processo nem registro; o sufixo some; são 10.675 `notification:` novos, porque 3 deles, 29115, 46412 e 53701, recebem 2 `sequence:` antigos cada, o mesmo produto com duas categorias); um
    `process:<P>` de notificado que passe a ter número de notificação viraria
    `notification:<N>` (nenhum hoje); `registration:<N>` antigo (só de produto
    sem processo) continua o mesmo (nenhum hoje). Os zeros à esquerda agora
    ficam (nenhum `NU_PROCESSO` os tem; 2 registros inativos têm). A
    reconciliação por `process_number` vale só para os ativos: o
    `inactive.json` traz só o identificador novo.
  - O catálogo publica só os produtos ativos (alguma linha da consulta com
    `VALIDADE_SITUACAO` `Ativo`), cerca de 17,3 mil itens contra 43,7 mil. Os
    inativos saem de `medicines/inativos/` (a pasta é removida) e ficam só como
    índice em `medicines/inactive.json`: um array ordenado com o
    `source_identifier` de cada inativo, sem outros dados. O manifesto ganha
    `counts.medicines_inactive`.
  - Apresentações e preço vêm da lista PMC, ligados por igualdade exata dos 9
    primeiros dígitos do `REGISTRO` com o `NU_REGISTRO_PRODUTO`; sem junção por
    prefixo e sem completar zeros (um registro de tamanho diferente de 9 fica
    como publicado e sem apresentações). `maximum_price` (PF 18%) sai sem
    equivalente: o `pmc` é outro preço (o preço máximo ao consumidor), não o
    PF, e o PF não é publicado. **O preço é um inteiro em centavos**
    (`"1927,21"` na lista é `192721` no JSON; o antigo `maximum_price` era um
    decimal em reais, e quem lê o `pmc` divide por 100 para ter reais). Entra o
    objeto `pmc` com as 26 alíquotas (`without_taxes`, `icms_0` a `icms_23`
    com as variantes `_alc`), `null` quando vazio (apresentações hospitalares:
    todas `null`). Entram `additional_eans` e `icms_exempt`;
    `hospital_restricted` era o texto cru `ST_REST_HOSP` (`"S"`, `"N"`,
    `""`) e passa a ser `true`/`false`/`null` (`Sim`/`Não`/outro da CMED); no
    catálogo clínico já era booleano.
  - `therapeutic_classes` vem da consulta: `CO_CATEGORIA_PRODUTO` decodificado
    por `references/anvisa/classe_terapeutica.json` (agora exigido na pasta
    `references/`), com todas as classes de um código multivalorado; um código
    fora da referência sai como veio e é contado no log. Formas, restrições,
    tarjas, sinônimos, substâncias e classes do produto ativo vêm só das suas
    linhas ativas (em 2026-11-11 nenhum item muda por isso).
  - Campos novos do produto: `process_number` e `authorization_type`. Nome,
    empresa, CNPJ, categoria e tipo de produto passam a vir da consulta (nomes
    deixam de ser maiúsculos e cortados em 70 caracteres).
  - O catálogo clínico copia `pmc` (campo novo de preço) e
    `hospital_restricted`; o `maximum_price` (PF 18%) saiu sem equivalente. Os
    registros e itens usam os identificadores novos.
    Como as apresentações mudam, a sugestão SNCR e as regras de dose de alguns
    grupos mudam com elas, e o conjunto de grupos troca: dos 3.957 da base, 374
    `key` deixam de existir e 736 são novas (3.583 nos dois, com o mesmo `id`);
    reconcilie pela `key`.

- Casamento por denominação com as listas da Portaria 344 (regra compartilhada
  por `medicines`, `dcb` e `clinical_medicines`, ADR 0004). Uma equivalência
  nova: `óxido de <base>` vale como o N-óxido que a Portaria lista como
  `N-oxi<base>` quando a base é nome listado. Num par curado no código, hoje só
  A1 `N-oxicodeína` com A2 `codeína`, esse N-óxido prevalece sobre a base nos
  derivados (`cloridrato de óxido de codeína` é A1, não A1 e A2). Fora isso,
  nomes de listas diferentes que se contêm somam as listas, inclusive na forma
  nua `óxido de <base>` de um par não curado (`óxido de metadona` com
  `N-oximetadona` numa lista menos restritiva soma a A1 da metadona e a lista do N-óxido), e cada
  lista aplica as suas exceções antes de procurar os nomes. A grafia `di-hidro` da DCB,
  inclusive com hífens Unicode, passa a casar com a `diidro` da Portaria,
  inclusive no adendo de dose da di-hidrocodeína. Medido sobre as mesmas fontes
  (coleta de 2026-11-11 e DCB de 2026-11-30), contra a versão anterior:
  - `dcb`: 13 de 12.760 denominações mudam em `portaria_344_lists`.
    `óxido de codeína` passa de `["A2"]` para `["A1"]`. Passam de `[]` para uma
    lista: A2, `acetildi-hidrocodeína`, `di-hidrocodeína` e os quatro sais de
    di-hidrocodeína (`hemitartarato`, `cloridrato`, `fosfato`, `tiocianato`);
    A1, `di-hidromorfina` e `metildi-hidromorfina`; D1, `di-hidroergotamina`,
    `mesilato de di-hidroergotamina`, `tartarato de di-hidroergotamina` e
    `di-hidroergometrina`.
  - `medicines`: 11 de 43.665 registros (5 ativos e 6 inativos), todos com
    `mesilato de di-hidroergotamina`, passam de `[]` para `["D1"]`.
    `sncr_prescription_types` não muda (a D1 não gera tipo SNCR).
  - `clinical_medicines`: os conjuntos de `key` e `id` não mudam. Dois grupos
    ativos (`dcb:1642+dcb:3021+dcb:3121|COMPRIMIDO` e
    `dcb:1642+dcb:3021+dcb:9564|COMPRIMIDO`) passam de sem regra (`none`) para
    D1, `resolved` sem tipo SNCR, e a sugestão passa a seguir a reserva `[]`
    (sem receita especial).
  - `portaria-344/` não muda. `gabapentina enacarbila`, `aripiprazol cavoxila`,
    `aripiprazol lauroxila`, `morfina glicoronida`, `tocoferila de tretinoína`,
    `cloridrato de tramadol celecoxibe`, `sulfato de sódio decaidratado` e
    `sulfato de sódio (35 S)` ficam como estavam, com teste e justificativa no
    README.
- Regra de dose do `clinical_medicines`: um hidrato ou forma anidra e a forma
  sem qualificador do mesmo sal (`fosfato de codeína hemi-hidratado` e
  `fosfato de codeína`) contam como uma substância, não como associação
  (exceto em sais escritos "de sódio" ou "de potássio", cujo hidrato segue
  como associação). Agrupamento, `key` e `id` não mudam. O grupo
  `cm-56141ddfdfe36dc2` (CODEIN, comprimido) passa a ter `portaria_rule` `RCE`
  nas apresentações de 30 MG e 60 MG (A2, adendo 2). O registro declara NRA, e
  a sugestão continua NRA; o grupo e o registro passam a aparecer como
  divergentes da Portaria (`portaria_check` `differs`,
  `divergences.has_divergence` `true`). Solução e injetável seguem
  `indeterminate`.
- A seção "Listas da Portaria 344 no DCB" do README troca a limitação genérica
  pelas regras novas, pelas limitações que ficam e pela proveniência dos
  exemplos: a Portaria 344 usada nos testes está versionada em
  `tests/fixtures/portaria_344/` com o SHA-256 conferido por teste.
- A numeração das etapas da coleta completa passa de `[n/7]` (v0.7.0) para
  `[n/10]`, com as etapas novas de DCB, de medicamentos clínicos e de
  medicamentos notificados. As listas da Portaria 344 e os medicamentos ficam
  em memória até a etapa de medicamentos notificados, a última consumidora, e
  as linhas do DCB até a de medicamentos clínicos, que é a última a usá-las. A
  falha de Portaria 344, Medicamentos ou DCB também interrompe
  `clinical_medicines`, e a de Portaria 344 ou Medicamentos, também
  `clinical_notified_medicines` (o DCB não conta).
- Ordem das etapas da coleta completa segue as dependências: `[1/10]` Portaria
  344, `[2/10]` Medicamentos, `[3/10]` DCB, `[4/10]` Medicamentos clínicos,
  `[5/10]` Medicamentos notificados, depois Cosméticos, Cannabis, SIGTAP, MAPA
  e Biomarcadores.
- A fonte da Portaria 344 é obtida e normalizada uma única vez por execução e
  reutilizada em memória pelas etapas que dependem dela. Medicamentos deixa de
  baixá-la novamente.
- Uma falha na etapa Portaria 344 interrompe `medicines`, `dcb` e
  `clinical_medicines`, com erro que nomeia a dependência; os demais catálogos
  seguem.
- A lista DCB é localizada pelo título e pelo cabeçalho da planilha, e não pelo
  nome da aba, porque a Anvisa renomeou as abas para "Planilha1" e "Planilha2".
- A planilha DCB só é lida como XLSX (formato que a Anvisa publica). Um arquivo
  `.xls`, `.ods` ou uma página HTML no lugar da planilha falha com
  "formato não suportado (esperado XLSX)".
- A lista DCB é lida aba por aba e a leitura para na primeira aba com o título
  `LISTA DCB - CONSOLIDADA`; no máximo duas abas ficam em memória. Sem título,
  vale a primeira aba com a lista, como antes.
- Com `--reuse-sources`, `sources.<fonte>.url` do `manifest.json` passa a ser a
  URL gravada no `download-control.json` quando existe (na DCB, o endereço da
  planilha baixada, e não o da coleção). Entradas antigas, sem `url`, seguem
  registrando a URL pedida.

### Removido

- As fontes `medicines_open` (`DADOS_ABERTOS_MEDICAMENTOS.csv`) e
  `medicines_prices` (`TA_PRECOS_MEDICAMENTOS.csv`), com seus tetos de bytes e
  hashes de cabeçalho. Entradas antigas delas no `download-control.json` são
  ignoradas.

### Corrigido

- `--catalog dcb` volta a funcionar com a planilha atual da Anvisa, que falhava
  com "Planilha DCB sem aba da lista consolidada" por procurar a aba pelo nome.
  O layout antigo (aba com "lista" no nome, sem coluna HISTÓRICO) continua
  aceito.
- Sinônimos de medicamentos não são mais cortados na vírgula decimal: uma
  vírgula entre dois dígitos (ex.: "Solução de cloreto de sódio 0,9%") passa a
  fazer parte do sinônimo. Vírgula fora de número e ponto e vírgula continuam
  separando valores, e os demais campos multivalorados mantêm o comportamento
  anterior.
- Testes de isolamento de catálogos deixam de depender de uma contagem fixa de
  etapas (`[5/6]`): agora verificam que a execução chegou à última etapa
  informada no log e que a etapa SIGTAP ocorre após a de cosméticos.

### Segurança

- Tetos de tamanho e de forma para toda fonte externa (ADR 0005), com um
  orçamento de bytes materializados em cada leitor, porque tetos de unidades
  não bastam (arquivos de 10 KB a 1 MB chegavam a gigabytes quando o texto era
  copiado por unidade): bytes por fonte no download, na reutilização e nas
  páginas de descoberta; ZIP medido pela descompactação real (entradas, bytes
  por entrada e total), não pelo tamanho declarado; planilhas lidas célula a
  célula, com teto de linhas, colunas, linhas × colunas (1 milhão), células,
  caracteres por célula e bytes de texto por pasta de trabalho (cada
  referência a uma shared string e as chaves do MAPA contam); CSV de
  medicamentos e cannabis medido por uma pré-passada com o mesmo analisador do
  leitor (conta `\r`, `\n` e `\r\n`; 512 campos por registro, 16 KiB de
  cabeçalho, 100 milhões de registros × colunas) e um orçamento de 4× o teto de
  bytes da fonte; cosméticos com teto de bytes por linha, linhas e colunas;
  SIGTAP com layout de até 64 KiB e 64 colunas, `1 ≤ Inicio ≤ Fim ≤ 32.768`
  sem sobreposição e um orçamento de 1 GiB para as tabelas; HTML da DCB (1 MiB)
  e da Portaria (2 MiB) com prazo de 10 s de parse. Uma fonte acima do teto
  falha só no catálogo dela (e nos que dependem dela: Portaria 344 alimenta
  Medicamentos e DCB, e estes alimentam os medicamentos clínicos), sem nova
  tentativa, com a mensagem `Fonte <fonte>: <o quê> excede o teto
  (<encontrado> > <teto>)`. Os tetos valem também para as fontes de
  medicamentos e para a DCB obtidas pelo catálogo `clinical_medicines`. Uma
  planilha com células esparsas nos cantos opostos (cerca de 17 bilhões de
  posições na alocação densa) falha em menos de um segundo.
- Cabeçalho dos CSVs conferido por SHA-256: o código guarda só o hash da linha
  de cabeçalho (sem BOM e sem terminador, texto já decodificado) de
  `medicines_consultation`, `cannabis`, `cosmetics` e dos layouts do SIGTAP. Se diferir, a fonte é recusada e o
  catálogo falha com a fonte, o hash esperado, o encontrado e o que fazer
  (revisar o código e atualizar o hash em `src/source_limits.rs`). A regra não
  pega linhas duplicadas.
- Portaria 344: aninhamento de `p`/`tr` limitado a 16 elementos e orçamento de
  16 MiB para o texto dos blocos, cobrado texto a texto (tabelas aninhadas
  copiavam o texto por nível: 200 KB levavam 167 MB e 3,9 s). A saída com a
  Portaria real é idêntica.
- O orçamento de bytes materializados cobre a leitura das fontes, não a
  normalização. A dos medicamentos tem casos medidos (junção linear, teto de
  256 apresentações por registro: de 884 MiB a 1.218 MiB de pico contra 680 MiB
  da lista real, em listas sintéticas no limite de linhas; ADR 0006); as cópias do SIGTAP seguem sem pior caso garantido e ficam para a
  tarefa 2026-12-04-limites-normalizacao. O orçamento da consulta (4× o teto)
  deixa só 1,32 vez de folga sobre um arquivo de 2× o tamanho de referência.
- Teto de bytes dos arquivos de medicamentos em 2× o tamanho de 2026-12-04
  (`TA_CONSULTA_MEDICAMENTOS` 115.190.840 B e a lista PMC da CMED 12.844.990
  B): 220 e 25 MiB. Acima disso a fonte é recusada, e a mensagem diz o tamanho
  encontrado, o teto e que ele é 2× o tamanho de referência.
- Redirecionamentos só são seguidos para `https`, no mesmo host e porta (até
  10); qualquer outro é erro da fonte. O controle e o manifesto registram o URL
  final da resposta. A planilha da DCB só é escolhida entre links `.xlsx`.
- O pico de memória da etapa de medicamentos caiu de 2,23 GiB para 0,77 GiB
  com as fontes de 2026-11-11 (cabeçalho do CSV compartilhado entre as linhas).
- `--reuse-sources` só aceita fontes preservadas em `sources/<arquivo>`
  (caminho absoluto, `..` ou subpasta no `download-control.json` são erro, não
  "fonte ausente"). A integridade passa a ser o SHA-256, gravado com a `url`
  de origem no `download-control.json`; as entradas antigas, só com SHA-1,
  continuam válidas, sem regravar o controle. A pasta de saída é uma premissa
  de confiança: o hash detecta corrupção, não adulteração por quem escreve
  nela.
- Os links da DCB (coleção, item e planilha) só são seguidos em
  `https://bibliotecadigital.anvisa.gov.br`, e o `download_url` do SIGTAP só em
  `https://raw.githubusercontent.com`.
- O texto de fontes copiado para logs e erros escapa também os caracteres de
  formato (bidirecionais, largura zero, BOM, hífen condicional) e os separadores
  de linha e de parágrafo (U+2028, U+2029), além dos de controle. Listas de
  aviso mostram no máximo 10 itens (`N valores, primeiros 10: …`). A mensagem de falha de cada catálogo (log e `catalog_errors` do manifesto) passa pelo mesmo escape, sem truncar, e o `download_url` do SIGTAP é usado na forma interpretada pela `Url`.

## [0.7.0] - 2026-11-12

### Adicionado

- Catálogo de procedimentos de saúde SIGTAP dos grupos 03 e 04 em
  `sigtap/health-procedures/`, preservando o catálogo diagnóstico do grupo 02.
- Vínculos detalhados entre SIGTAP e TUSS para os procedimentos dos grupos 02,
  03 e 04, com nome TUSS, situação e grau de equivalência publicados pela ANS.

## [0.6.0] - 2026-11-07

### Adicionado

- Catálogo de 260 biomarcadores com códigos LOINC, aliases, unidades e faixas
  de referência, incluindo variantes por sexo, idade e gestação.
- Registro bibliográfico das fontes das faixas, com atribuição e avisos de
  licença do catálogo de origem e do conteúdo LOINC.
- Opção `--catalog biomarkers` para gerar definições e fontes em lotes JSON.

## [0.5.1] - 2026-10-31

### Corrigido

- Descobre automaticamente o ZIP SIGTAP mais recente no diretório de tabelas
  do repositório RenatoKR/SIGTAP.

## [0.5.0] - 2026-10-19

### Adicionado

- Exportação dos campos `CS_GRUPO_CONTROLE` e `ST_INSUMO_CONTROLADO_PRODUTO`
  do Qlik, agregados por linha para preservar produtos com múltiplos grupos.
- Campos `is_controlled`, `control_groups` e `controlled_ingredient_flags` em
  `veterinary_details`, usando exclusivamente informações da fonte.

### Alterado

- Removidos o download e o cruzamento com a Portaria MAPA nº 837/2025.
  `mapa_controlled_substance_lists` permanece vazio para preservar o formato;
  consumidores devem usar os novos campos de `veterinary_details`.
- Grupos do Qlik preservados sem conversão de B para B1; ausência de informação
  de controle representada por `is_controlled: null`.

### Corrigido

- Testes de isolamento atualizados para os seis catálogos, sem pressupor que
  apenas as oito fontes da fixture existam após a execução.

## [0.4.0] - 2026-10-15

### Adicionado

- Cruzamento dos princípios ativos dos produtos veterinários com as listas de
  substâncias controladas da Portaria MAPA nº 837/2025, em
  `mapa_controlled_substance_lists`.

## [0.3.0] - 2026-10-15

### Adicionado

- Coleta do catálogo de produtos farmacêuticos veterinários do MAPA via HTTP,
  WebSocket JSON-RPC e exportação XLSX do painel Qlik Sense.
- Normalização dos produtos MAPA na estrutura comum com `presentations`,
  preservando dados veterinários específicos e datas de registro.
- Opção `--catalog mapa_veterinary`.

### Corrigido

- Expõe `Modo de Uso` como `directions` no produto normalizado, ao lado de
  `Indicação` (`indications`).

## [0.2.2] - 2026-10-13

### Adicionado

- Opção `--catalog` para gerar somente um catálogo: `medicines`, `cosmetics`,
  `cannabis`, `portaria_344` ou `sigtap`.

### Corrigido

- Deriva subgrupo e forma de organização SIGTAP dos prefixos do código do
  procedimento, em vez de campos ausentes na tabela de procedimentos.

## [0.2.1] - 2026-10-02

### Corrigido

- Falhas de um catálogo não interrompem os demais. O manifesto final registra
  os erros em `catalog_errors`, omite contagens dos catálogos incompletos e a CLI
  retorna erro somente depois de concluir as outras etapas.
- Downloads interrompidos ou respostas HTTP temporárias recebem até quatro
  tentativas, com espera progressiva e descarte dos arquivos parciais.
- A Portaria 344 continua sendo processada mesmo quando medicamentos falha,
  e referências ausentes deixam de impedir os catálogos independentes.
- A identificação HTTP do cliente acompanha a versão publicada.

## [0.2.0] - 2026-10-02

### Adicionado

- Listas da Portaria 344 e tipos de receita do SNCR nos medicamentos, com
  distinção de exceções por substância e via de uso.
- Classes terapêuticas informadas nos dados abertos da Anvisa.
- Concentração e forma física em campos próprios das apresentações,
  preservando as descrições originais.
- Script e relatórios de medição de memória e cobertura dos dados.
- Referências regulatórias no pacote distribuído, carregadas junto ao executável.

### Alterado

- Lotes de medicamentos, cannabis e cosméticos separados em `ativo/` e
  `inativos/`, com numeração independente. Integrações que leem os caminhos
  anteriores precisam ser atualizadas.
- Cosméticos processados em partições temporárias, com deduplicação incremental,
  e downloads/validação de fontes em blocos. O pico médio de memória caiu de
  1.814,6 MiB para 582,6 MiB nas medições da otimização; o enriquecimento posterior
  dos medicamentos foi validado separadamente.

## [0.1.0] - 2026-09-30

### Adicionado

- Coleta e normalização de medicamentos, cosméticos, produtos de cannabis,
  Portaria 344 e catálogos SIGTAP, TUSS e CID-10 em lotes JSON.
- Preservação das fontes baixadas e registro de metadados, datas e hashes para
  auditoria e reutilização.
- Expansão de descrições de apresentações com base no Vocabulário Controlado da
  Anvisa.
- Binário para Linux x86_64 com GNU libc.

[Unreleased]: https://github.com/ramon/catalogo-saude/compare/v0.8.0...HEAD
[0.8.0]: https://github.com/ramon/catalogo-saude/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/ramon/catalogo-saude/compare/v0.6.0...v0.7.0
[0.6.0]: https://github.com/ramon/catalogo-saude/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/ramon/catalogo-saude/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/ramon/catalogo-saude/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/ramon/catalogo-saude/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/ramon/catalogo-saude/compare/v0.2.2...v0.3.0
[0.2.2]: https://github.com/ramon/catalogo-saude/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/ramon/catalogo-saude/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/ramon/catalogo-saude/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/ramon/catalogo-saude/releases/tag/v0.1.0
