# Catálogo Saúde

O Catálogo Saúde reúne dados públicos de medicamentos e outros catálogos de saúde em arquivos JSON prontos para integração. Ele baixa as fontes, cruza os registros relacionados e normaliza os dados; não se conecta nem grava dados diretamente em um banco.

## Catálogos

- **Medicamentos:** consulta de produtos da Anvisa (`TA_CONSULTA_MEDICAMENTOS.CSV`) e lista de preços PMC da CMED (`lista_pmc_<data>.xlsx`, aba `Lista PMC`). Só os medicamentos ativos são publicados; os inativos ficam num arquivo de apoio, só com o identificador de cada um.
- **Cosméticos e produtos de cannabis:** consulta de produtos da Anvisa.
- **Portaria 344:** listas de substâncias sujeitas a controle especial.
- **SIGTAP, TUSS e CID-10:** procedimentos de saúde dos grupos 03 e 04, procedimentos diagnósticos do grupo 02, vínculos com a TUSS e códigos CID-10.
- **Produtos farmacêuticos veterinários:** catálogo público do MAPA exportado do painel Qlik Sense.
- **Biomarcadores:** definições, códigos LOINC, unidades, faixas de referência e bibliografia do fhir-brasil.
- **DCB da Farmacopeia:** denominações comuns brasileiras, número DCB, CAS, classificação e histórico, a partir da lista vigente da Anvisa, com o significado da sigla de classificação e as listas da Portaria 344 de cada denominação.
- **Medicamentos clínicos:** um grupo por medicamento (substâncias DCB e forma farmacêutica), organizado para a tela de prescrição: resumo, doses, embalagens (quantidade e unidade lidas da descrição) e ofertas com preço, as marcas vinculadas e o tipo de receita SNCR sugerido. Derivado de Medicamentos, DCB e Portaria 344.
- **Medicamentos notificados clínicos:** os notificados ativos sem princípio ativo (baixo risco, dinamizados, fitoterápicos), um grupo por texto do produto notificado e forma, no mesmo formato de grupo dos medicamentos clínicos e sem doses nem embalagens: o médico informa a dose e a embalagem. Derivado de Medicamentos e Portaria 344.

O arquivo bruto da lista DCB vigente é preservado em `sources/` e registrado nos controles de download. A DCB só é lida como XLSX, o formato que a Anvisa publica; um arquivo em outro formato (`.xls`, `.ods`, uma página HTML) falha com "formato não suportado (esperado XLSX)". O link da planilha é escolhido só entre os `.xlsx` do item vigente: se a Anvisa publicar só `.xls`, a DCB falha com "não apresentou planilha XLSX", em vez de baixar um arquivo que não seria lido.

## Executar

É necessário ter o [mise](https://mise.jdx.dev/) instalado. O projeto fixa a versão do Rust em `mise.toml`; instale-a e execute uma coleta em um diretório próprio:

```sh
mise install
mise exec -- cargo run --release -- --output ./runs/minha-coleta
```

O comando exibe o andamento de cada fonte e etapa. Para escolher outro tamanho de lote, use `--batch-size` (o padrão é `1000`).

Para gerar somente um catálogo, use `--catalog` com um dos valores `medicines`, `cosmetics`, `cannabis`, `portaria_344`, `sigtap`, `mapa_veterinary`, `biomarkers`, `dcb`, `clinical_medicines` ou `clinical_notified_medicines`. Por exemplo, `--catalog dcb` processa apenas a lista vigente de DCB; como o DCB indica as listas da Portaria 344, essa execução também obtém (ou reutiliza, com `--reuse-sources`) a fonte da Portaria 344, sem gravar `portaria-344/`. O mesmo vale para `--catalog medicines`, que obtém a consulta e a lista PMC (o link da lista é descoberto na página da CMED; com `--reuse-sources` e a lista preservada, a página não é consultada). `--catalog clinical_medicines` obtém uma vez as listas da Portaria 344, a consulta, a lista PMC e a lista DCB, sem gravar `portaria-344/`, `medicines/` nem `dcb/`. `--catalog clinical_notified_medicines` obtém uma vez as listas da Portaria 344, a consulta e a lista PMC, sem o DCB e sem gravar `portaria-344/` nem `medicines/`.

Na coleta completa, as etapas seguem as dependências entre os catálogos: `[1/10]` Portaria 344, `[2/10]` Medicamentos, `[3/10]` DCB, `[4/10]` Medicamentos clínicos, `[5/10]` Medicamentos notificados, `[6/10]` Cosméticos, `[7/10]` Cannabis, `[8/10]` SIGTAP, TUSS e CID-10, `[9/10]` MAPA e `[10/10]` Biomarcadores.

Também é possível baixar o executável da [versão v0.7.0](https://github.com/ramon/catalogo-saude/releases/tag/v0.7.0), publicada para Linux x86_64 com GNU libc. O pacote `catalogo-saude-v0.7.0-x86_64-unknown-linux-gnu.tar.gz` inclui o executável e as referências necessárias. Depois de extrair o pacote:

```sh
./catalogo-saude-release-v0.7.0/catalogo-saude --output ./runs/minha-coleta
```

O executável recebe as mesmas opções da CLI, por exemplo `--output` e `--batch-size`. Mantenha a pasta `references/` incluída no pacote junto ao executável; ela permite executar a coleta fora do repositório. As referências do pacote têm prioridade sobre as da pasta atual.

## Biomarcadores e faixas de referência

O catálogo `biomarkers` deriva das definições mantidas pelo projeto [fhir-brasil](https://github.com/Precisa-Saude/fhir-brasil), versão 2.0.0. Ele gera `biomarkers/definitions/` com os biomarcadores, aliases, códigos LOINC, nomes em português e inglês, unidades, metadados de seção e faixas de referência com variantes por sexo, idade e gestação. `biomarkers/sources/` contém o registro bibliográfico citado pelas chaves `source` das faixas. Cada registro indica o projeto e a versão de origem.

A cópia de referência fica em `references/biomarkers.json`; o aviso de atribuição e as licenças estão em `references/fhir-brasil-ATTRIBUTION.md` e `references/fhir-brasil-APACHE-2.0.txt`. O catálogo é local e não baixa fontes durante a execução. Para regenerar os lotes com a cópia atual, use `--catalog biomarkers`.

## Denominações Comuns Brasileiras

O catálogo `dcb` descobre o item marcado como vigente na coleção [Farmacopeia: Denominações Comuns Brasileiras](https://bibliotecadigital.anvisa.gov.br/jspui/handle/anvisa/11933), baixa a planilha XLSX e gera `dcb/batch-000001.json`. O arquivo baixado é preservado em `sources/` e pode ser reutilizado com `--reuse-sources`; nesse caso a coleta não consulta a coleção, e o `manifest.json` registra em `sources.dcb.url` a URL gravada no `download-control.json` (o endereço da planilha baixada) ou, nas entradas antigas, que não têm `url`, a URL da coleção. Os links da coleção, do item e da planilha só são seguidos em `https://bibliotecadigital.anvisa.gov.br`.

A lista é localizada pelo conteúdo, nunca pelo nome da aba: o catálogo procura, aba por aba, a linha de cabeçalho com `Nº DCB`, `DENOMINAÇÃO COMUM BRASILEIRA`, `Nº CAS` e `CLASSIFICAÇÃO` (e, quando existir, `HISTÓRICO`). Funciona com as abas genéricas atuais (`Planilha1`, `Planilha2`) e com o layout antigo, sem a coluna de histórico. Se mais de uma aba tiver registros, vale a que tiver o título `LISTA DCB - CONSOLIDADA` acima do cabeçalho, e a leitura para nela (as abas seguintes não são lidas); sem título, a primeira. No máximo duas abas ficam em memória, e a leitura respeita os tetos da seção "Tetos das fontes externas".

Cada registro tem os campos abaixo, ordenados por `dcb_number` numérico:

| Campo | Tipo | Conteúdo |
|---|---|---|
| `dcb_number` | texto | Número DCB, sem espaços nas pontas (`"1"`, não `"1.0"`). É a chave da substância. Duplicatas e vazios são mantidos e avisados no log. |
| `name` | texto | Denominação, como na planilha. |
| `cas` | texto | Número CAS, `""` quando vazio; pode conter notas como `[Ref. 3]`. |
| `classification` | texto | Sigla da planilha, `""` quando vazia. |
| `classification_description` | texto ou `null` | Significado da sigla, conforme `references/dcb_classifications.json`. |
| `classification_source` | texto ou `null` | URL da fonte da definição. |
| `history` | texto ou `null` | Coluna `HISTÓRICO`; `null` se a coluna não existe ou a célula está vazia. |
| `portaria_344_lists` | array de texto | Códigos ordenados das listas da Portaria 344, como `["C1"]`; `[]` quando a denominação não se enquadra. |

A Anvisa esclarece que a classificação não representa aprovação de finalidade de uso para o insumo.

### Legenda das classificações

A legenda das siglas fica em `references/dcb_classifications.json`, com a fonte de cada definição. A fonte é primária: a nota 2 (“Legenda da Classificação”) da página [Denominações Comuns Brasileiras](https://www.gov.br/anvisa/pt-br/assuntos/farmacopeia/dcb) da Anvisa, acessada em 2026-12-01. As definições são transcrições literais, sem expansão. Para trocar a fonte, corrigir uma descrição ou incluir uma sigla, basta alterar esse arquivo, que deve acompanhar o executável no pacote de release. A sigla da planilha é casada com a legenda sem diferenciar maiúsculas de minúsculas e ignorando espaços nas pontas (`ifa` vira `IFA` na contagem), mas o campo `classification` de cada registro mantém o valor da planilha. Cada fonte da legenda tem um `id` único, referenciado pelo campo `source` de cada sigla, e um `kind` (`primary` ou `secondary`); o arquivo é validado ao ser carregado e, se estiver inválido, só o catálogo `dcb` falha. Siglas sem legenda (`Outro` e siglas futuras) são mantidas como vieram, com `classification_description` e `classification_source` `null`, e aparecem no log com a contagem (`DCB: siglas sem legenda: ...`); a classificação vazia também fica `null` e aparece no log como `DCB: denominações sem classificação: N`, mas não gera linha na legenda publicada. A coleta não falha por nenhum dos dois. Texto da planilha impresso no log tem escapados os caracteres de controle, os de formato (bidirecionais, largura zero, BOM, hífen condicional) e os separadores de linha e de parágrafo, e é truncado em 80 caracteres; as listas de avisos mostram no máximo 10 itens (`N valores, primeiros 10: …`).

A legenda completa é publicada em `dcb/classifications/batch-000001.json`, com uma linha por sigla da legenda e, depois, uma por sigla da planilha sem legenda: `code`, `description`, `record_count` e `source` (com `kind`, `title`, `url`, `accessed_at` e a fonte citada). O `manifest.json` traz `counts.dcb` e `counts.dcb_classifications`.

### Listas da Portaria 344 no DCB

`portaria_344_lists` usa as mesmas listas da fonte baixada e a mesma regra de casamento por substância dos medicamentos (comparação sem caixa, acentos e pontuação, nomes alternativos, sais, ésteres e isômeros apenas nas listas cujo adendo os inclui, limite de palavra, exceções, precedência de nome listado, equivalência de N-óxido, soma das listas nos derivados e a grafia `di-hidro`). O DCB não tem tipo de receita, portanto o casamento é sempre nominal e difere de `portaria_344_lists` dos medicamentos, em que a receita tem precedência. Limites:

- O campo indica as listas em que a substância é nominada, não o regime de uma preparação. Adendos que dependem de dose, concentração, forma ou associação (como difenoxilato com atropina na A1, oxicodona de liberação controlada, codeína, tramadol e dextropropoxifeno até 100 mg na A2) não são resolvidos pela denominação.
- Não há vínculo entre sal e substância base: `cloridrato de tramadol` não aponta para o DCB de `tramadol`, mas recebe `["A2"]` porque o adendo da lista inclui os sais.
- Denominações HOM, PM e EXA podem casar com listas de plantas (E), precursores (D1/D2) ou proscritas (F1 a F4). Isso é enquadramento nominal, não indicação de uso.
- Como a regra é compartilhada com os medicamentos, ela não é alterada pelo catálogo DCB.
- **Equivalências além da igualdade de nome:**
  - N-óxido: a Portaria lista `N-oxicodeína` e `N-oximorfina` na A1, enquanto a DCB e os registros escrevem `óxido de codeína`. Quando a base (`codeína`) também é nome listado, `óxido de <base>` vale como o N-óxido, na mesma lista. Por isso `óxido de codeína` recebe `["A1"]` e não `["A2"]`. A base é a Convenção Única sobre Entorpecentes de 1961, Lista I, que nomeia o N-óxido de codeína entre os derivados N-óxido da morfina, e a leitura da Portaria. A Portaria não faz essa ligação no texto, a Rev.11 (2024) do ST/CND/1/Add.1 não nomeia o N-óxido de codeína, e a lista amarela da INCB não foi consultada (acesso negado). O caso é apoiado, não confirmado.
  - Listas somadas nos derivados: as listas que casam uma denominação por derivado se somam. Um nome listado contido num nome mais longo de outra lista não tira a lista do nome menor (`cloridrato de tramadol celecoxibe` recebe `["A2", "C1"]`; uma entrada hipotética `DE MORFINA` em outra lista não tiraria a A1 de `sulfato de morfina`, e a Portaria de 2026-11-11 não tem essa entrada). A única exceção é um par de N-óxido curado no código, hoje só A1 `N-oxicodeína` com A2 `codeína`: `cloridrato de óxido de codeína` recebe `["A1"]`, não `["A1", "A2"]`, desde que a A1 aceite o ingrediente (uma exclusão `EXCETO` da A1 devolve a base). Qualquer outro N-óxido cuja base esteja em outra lista soma as listas, também na forma nua `óxido de <base>` (o alias gerado deixa de ser nome listado inteiro). Um `óxido de <base>` que a Portaria escreve sem entrada `N-oxi<base>` soma as listas nos sais e, na forma nua, vale só a lista que o escreve. Cada lista decide antes se aceita o ingrediente (adendo de sais, exceções, isômeros) e só então procura os seus nomes, na grafia literal e na da chave `di-hidro`. Um N-óxido de uma lista cuja base está em outra, fora dos pares curados, é registrado no log (`Portaria 344: N-óxido …`) e não interrompe a coleta.
  - Grafia `di-hidro`: a Portaria escreve `diidrocodeína` e `diidroergotamina`, e a DCB, `di-hidrocodeína`. A regra une as duas grafias (`di-hidrocodeína` recebe `["A2"]` e `mesilato de di-hidroergotamina`, `["D1"]`). A mesma união vale para o adendo de dose da di-hidrocodeína no catálogo clínico.
- **Limitação conhecida:** `portaria_344_lists` é uma classificação por nome e derivados, não um enquadramento legal.
  - Pró-fármacos, conjugados, ésteres e cocristais casam pelo nome-base: `gabapentina enacarbila`, `aripiprazol cavoxila` e `aripiprazol lauroxila` recebem `["C1"]`, `morfina glicoronida` recebe `["A1"]`, `tocoferila de tretinoína` recebe `["C2"]` e `cloridrato de tramadol celecoxibe` recebe `["A2", "C1"]`. Não encontramos ato nem posição da Anvisa que os inclua ou os exclua (os adendos falam de "sais, éteres, ésteres e isômeros"), e o precedente da `lisdexanfetamina`, pró-fármaco nomeado na A3, não traz justificativa no texto. Fica o padrão conservador: o falso positivo pede receita a mais, e o falso negativo dispensaria controle. Uma fonte oficial que diga o contrário seria registrada como exclusão versionada com fonte (ADR 0004).
  - Hidrato e forma radiomarcada de um nome listado em lista sem adendo de sais não recebem a lista: `sulfato de sódio` recebe `["D2"]`, mas `sulfato de sódio decaidratado` e `sulfato de sódio (35 S)` ficam `[]`. Isso não é tratado como falso negativo: o adendo da D2 remete o controle à Polícia Federal, e o Anexo I da Portaria MJSP 204/2022, atualizado pela 223/2022 (lido num espelho não oficial), lista "sulfato de sódio (anidro)", sem dizer nada sobre hidrato ou isótopo; a DCB também separa o anidro (nº 8173, CAS 7757-82-6) do decaidratado (nº 9841, CAS 7727-73-3). A D2 não gera tipo SNCR, então a escolha muda o rótulo, não a receita.
- **Proveniência dos exemplos:** os exemplos desta seção são reproduzidos pelo teste `real_lists_classify_the_reviewed_denominations` (`src/portaria.rs`) sobre a Portaria 344 versionada em `tests/fixtures/portaria_344/` (Anexo I, Atualização N. 101, RDC 1.036/2026, coletada em 2026-11-11, SHA-256 `e0387364df1b160539cda23adf3fda8de78c8c2628fb8b5d8b65a0949155eab6`, conferido por `real_lists_fixture_matches_its_provenance`; ver `PROVENANCE.md`). O número DCB e o CAS de cada denominação estão em comentário no teste. Os nomes existem na planilha DCB `dcb-20261130T154314.685Z.xlsx` (SHA-256 `827a9bb632a789d6864168f4136c1b5fd085a5cf669f47e74b749a43831f1fc0`), dado de contexto que o teste não reproduz. O teste fixa a classificação contra essa edição da Portaria, não contra a vigente.

Se a fonte da Portaria 344 não puder ser obtida, o catálogo `dcb` falha inteiro, em vez de gravar `[]`, que significaria "não se enquadra".

## Medicamentos clínicos agrupados

O catálogo `clinical_medicines` agrupa os registros de `medicines` por medicamento clínico: o mesmo medicamento deixa de aparecer uma vez por fabricante. Gera `clinical-medicines/batch-*.json`: cada lote é um array JSON de grupos. Na coleta completa é a etapa `[4/10]`: reutiliza em memória as listas da Portaria 344 (etapa 1), os medicamentos (etapa 2) e as linhas DCB (etapa 3), sem obter nenhuma fonte de novo. Com `--catalog clinical_medicines`, essas fontes são obtidas uma vez, sem gravar os lotes dos outros catálogos. Se uma das três etapas falhar, `clinical_medicines` falha com o erro da dependência, sem nova tentativa; os demais catálogos seguem. Os registros vêm de `medicines` no formato do ADR 0006 (identificadores `registration:`, `notification:` e `process:`; preço no objeto `pmc`). O formato do grupo é o mesmo do catálogo `clinical_notified_medicines` (seção "Medicamentos notificados clínicos"): a aplicação pode guardar os dois numa tabela só, e cada grupo traz o campo `catalog` (`clinical_medicines` aqui) e o prefixo `cm-` no `id`.

A sugestão de tipo de receita é apoio à decisão do médico, que pode alterá-la. Ela não substitui a Portaria 344 nem o texto de restrição do registro, e o catálogo preserva em cada registro os campos de origem para conferência.

### Escopo, chave e identificador

Entram os registros com `regulatory_status` `Ativo` e princípio ativo (`active_ingredients`, dividido por `,`, `;`, `|` e `+`). Um grupo reúne as mesmas substâncias e a mesma forma farmacêutica canônica:

- `key`: `<substâncias ordenadas unidas por +>|<forma canônica>`, por exemplo `dcb:3513|COMPRIMIDO REVESTIDO`. A substância é `dcb:<número DCB>` quando casa com a lista DCB e `nome:<chave>` quando não casa (`dcb_complete: false`).
- `id`: `cm-` mais os 16 primeiros dígitos hexadecimais do SHA-256 da `key`. É estável entre coletas feitas com as mesmas fontes (Medicamentos e DCB) e a mesma versão das regras (`references/clinical_medicines.json` e o código de casamento e de normalização de forma), mas muda quando a `key` muda: alteração das tabelas de regras entre versões do programa, nova edição das fontes (Medicamentos ou DCB), nova denominação DCB que passe a casar com uma substância antes sem casamento, número DCB que passe a ter nomes conflitantes (as substâncias deixam de casar e viram `nome:<chave>`), ou mudança do conjunto de substâncias. Nesses casos, reconcilie os grupos pela `key`, não pelo `id`. A troca da fonte de apresentações (ADR 0006) mudou o conjunto de grupos: dos 3.957 da base, 374 `key` deixaram de existir e 736 são novas (3.583 nos dois, com o mesmo `id`), porque os registros passaram para outros grupos (320 dos 374 têm todos os registros ativos em outros grupos), ficaram sem apresentação (52) ou os dois (2); a reconciliação por `process_number` entre `medicines` antigo e novo vale só para os ativos. Dois grupos com o mesmo `id` na mesma execução são um erro.
- Os grupos saem ordenados por `key`.

### Casamento com a DCB

O nome de cada substância do registro é casado com `name` da lista DCB, em três camadas, parando na primeira que encontra candidato: `exact` (texto normalizado igual), `spelling` (grafias de hidratação como `di-hidratado` e `diidratado`, concordância de gênero e `diclofenaco de sódio` × `diclofenaco sódico`) e `qualifier` (a camada anterior sem qualificadores como `anidro` e `micronizado`). Mais de um `dcb_number` na mesma camada dá `ambiguous` (com `candidates`), e sem candidato, `unmatched`. Nenhuma camada reduz um sal ou hidrato à base: `cloridrato de buspirona` e `buspirona` são denominações DCB distintas. Cada substância publicada traz `dcb_number`, `name`, `cas`, `classification`, `match`, `source_names` (o texto da fonte) e `portaria_344_lists`. Só entram no casamento linhas DCB com `dcb_number` formado apenas por dígitos e com nome; as demais são ignoradas. Linhas com o mesmo número e o mesmo nome (depois de normalizado) contam uma vez. Um número repetido com nomes diferentes é conflito: nenhuma das denominações desse número casa, as substâncias ficam `unmatched` (`nome:<chave>`) em vez de se fundirem num grupo só, e o log informa a quantidade de números conflitantes.

### Forma e apresentações

A forma de um grupo vem de `physical_forms` do registro, normalizada só para servir de chave: texto sem acentos e em maiúsculas, com os tokens da tabela substituídos (`P` por `PARA`) ou removidos (`SIMPLES`, `GELATINOSA`). Grafias distintas da fonte, como `SOLUCAO` e `SOLUCAO ORAL`, ficam em grupos separados; o texto original fica em `source_forms`. Registro sem forma vai para `NAO INFORMADA`.

As apresentações (preços CMED) de um registro são distribuídas pelos grupos do registro, nesta ordem:

1. A forma da apresentação é uma das formas do registro: vale esse grupo.
2. A forma da apresentação não consta do registro: se for compatível por prefixo com uma única forma do registro (`CAPSULA` e `CAPSULA DURA`), vale a forma do registro; senão, a forma própria da apresentação cria (ou entra em) um grupo, e o registro passa a integrá-lo.
3. A apresentação não tem forma: vale a forma única do registro; se o registro não declara forma e as apresentações trazem uma só forma, vale essa; se não há forma em lugar nenhum, a apresentação vai para `NAO INFORMADA`, o grupo do próprio registro.
4. Apresentação sem forma em registro com várias formas (declaradas ou, sem declaração, próprias das apresentações) não escolhe entre elas: fica fora dos grupos e aparece em `audit.brands[].unassigned_presentations` do registro (lista das descrições, repetida em todos os grupos do registro). Registro sem apresentações entra no grupo, e a marca (`brands[]`) fica com `doses: []`; grupo sem nenhuma apresentação tem `doses: []`. Kits (pó e diluente com formas separadas) entram em dois grupos.

Dentro do grupo, as apresentações são agrupadas em **doses** por concentração: `concentration_key` é o texto da concentração em maiúsculas e sem espaços (`20  MG` e `20 MG` viram `20MG`), e `concentration` mostra o primeiro texto original. Os pontos são lidos assim (ADR 0007, decisão 8): depois de um dígito e antes de um ou dois dígitos, é separador decimal e vira vírgula na chave (`2.5 MG/ML` e `2,5 MG/ML` são a mesma dose, `2,5MG/ML`); o ponto de um número que começa com `0` (`0.333 MG/ML`) é decimal com qualquer quantidade de dígitos (`0,333MG/ML`), porque nenhum milhar começa por zero; depois de um dígito e antes de exatamente três dígitos, é separador de milhar e **sai da chave** (`1.000 MG` e `1000 MG` são a mesma dose, `1000MG`; `100.000 UI/G` é `100000UI/G`); qualquer outro ponto fica como veio. Quando o mesmo registro escreve a mesma concentração com ponto e com vírgula (`17.602 G` e `17,602 G`), o ponto daquele texto, naquele registro, é decimal, e as duas grafias são uma dose só (`17,602G`); só vale dentro do registro e para o texto inteiro. Limite: um número de três casas decimais que a fonte escreve com ponto (`9.532`), sem a grafia com vírgula no mesmo registro, é lido como milhar (`9532`); `concentration`, o texto exibido, e `audit.doses[].source_concentrations`, os textos com que a dose foi escrita, mostram o original. A ordem é natural, pelo valor do número (`5MG` antes de `10MG` e de `1000MG`), e `SEM CONCENTRACAO` fica por último. Cada dose lista os registros que a oferecem (`registrations`) e as embalagens (`packages`); cada embalagem, as ofertas (EAN, GGREM, descrição e os preços PMC).

**Embalagem.** A quantidade e a unidade vêm da `description` da apresentação (texto da lista PMC), lida em tokens, sem inferência (`src/package.rs`, com as tabelas `package_containers` e `package_units` de `references/clinical_medicines.json`). A leitura começa no primeiro `CT` ou `CX` (sem eles, no primeiro código de recipiente, com o número logo antes dele) e para no primeiro `+`: o que vem depois é acessório, diluente ou o resto de um kit.

- `CT 4 FA`, `CT 2 X SER` e `CX 10 EST X 03 AMP` contam recipientes (`containers`: 4, 2 e 30); `CT X 3 CAR` também.
- `X 0,5 ML` é a quantidade por recipiente e a unidade (`mL`, `L`, `g`, `mg`, `kg`, `dose`, `acionamento`, `jato`); `X 30`, sem palavra de unidade (ou antes de `(`), são 30 `unidade`s, desde que o número seja inteiro (`X 4,5` fica sem número). Uma palavra desconhecida depois de `X n` não conta nada.
- Sem `X n`, uma contagem explícita de recipientes sem nenhum outro número depois (`CX 25 FA VD INC`) vale essa contagem em unidades (25).
- Todo o resto fica **sem número**, e `containers`, `quantity`, `unit`, `total` e `label` são `null`: kit (`X 28 + 14`), quantidade só depois do `+`, número colado a uma palavra, recipiente sem contagem e sem quantidade (`CT FA VD TRANS`), descrição sem recipiente, contagem acima de 100.000, quantidade com mais de 12 dígitos ou com mais de 6 casas decimais (e abaixo de `0,00001`, que o JSON escreveria em notação científica) e total com 15 dígitos ou mais. O texto `EMB HOSP` da descrição não conta; o log traz o total de ofertas sem número e o motivo.
- A unidade vem do texto, não da forma: o pó para suspensão sai em `mL` (o volume reconstituído) e o granulado, em `g`.

A **identidade** da embalagem dentro da dose (`packages[].key`) é: em unidades, o total (`30UN`; `CT 2 BL X 15` e `CT BL X 30` são a mesma embalagem, com `containers` 1 e `quantity` 30); nas outras unidades, recipientes × quantidade (`4X0,5ML`; `4 × 0,5 mL` e `1 × 2 mL` são embalagens diferentes); sem número, `SEM QUANTIDADE`. O tipo do recipiente não entra: seringa preenchida e frasco-ampola com a mesma quantidade ficam na mesma embalagem, e a `description` de cada oferta os distingue. A restrição hospitalar entra: a chave ganha o sufixo `|HOSPITALAR` (`hospital_restricted: true`) ou `|HOSPITALAR DESCONHECIDO` (`null`), de modo que o mesmo `label` pode aparecer duas vezes na dose (`60UN` e `60UN|HOSPITALAR`) e filtrar as embalagens hospitalares filtra exatamente as ofertas hospitalares. `hospital_restricted` vem só da coluna `RESTRIÇÃO HOSPITALAR` da lista PMC. As embalagens saem na ordem: com número antes das sem número; por unidade (`unidade`, `mL`, `L`, `g`, `mg`, `kg`, `dose`, `acionamento`, `jato`), por `total` e por `containers`; e a não hospitalar antes da hospitalar. Uma tabela de recipientes ou de unidades nova muda as embalagens (não a `key` do grupo) e entra no CHANGELOG.

**`form_label`** é o texto original da forma, com acento (`Solução Injetável`), e `null` em `NAO INFORMADA`. Entre todos os textos de forma do catálogo (da apresentação e do registro) que a forma canônica do grupo lê, valem os de caixa mista, se houver, e entre eles o mais frequente (empate: a ordem do texto); sem texto de caixa mista, o mais frequente em maiúsculas, como veio (`PO INJETAVEL`). Se o catálogo tem a mesma forma por extenso (`para` no lugar de `p/`), vale o texto por extenso, mesmo que o abreviado seja o mais frequente (`Solução para Infusão`); a comparação expande `p/` só para casar os textos, e o rótulo é sempre um texto da fonte. Sem variante por extenso (`Emulsão p/ Infusão`), o texto fica como veio. A caixa é a da fonte; a aplicação pode mudá-la.

### Estrutura de um grupo

O grupo serve a tela de prescrição sem cálculo: título (`name` e `form_label`), resumo, doses, embalagens e ofertas, e as marcas para a prescrição por marca. Os dados de conferência (regra da Portaria, votos, divergências) ficam em `audit` (ADR 0007).

O exemplo abaixo é ilustrativo e não é JSON válido: `…`, `{}` e `"..."` abreviam conteúdo. Os formatos dos objetos abreviados estão descritos depois do exemplo.

```json
{
  "id": "cm-…", "catalog": "clinical_medicines", "key": "dcb:3513|COMPRIMIDO REVESTIDO", "name": "oxalato de escitalopram",
  "form": "COMPRIMIDO REVESTIDO", "form_label": "Comprimido Revestido", "source_forms": ["…"],
  "dcb_complete": true,
  "substances": [{"dcb_number": "3513", "name": "…", "cas": "…", "classification": "IFA",
                  "match": "exact", "source_names": ["…"], "portaria_344_lists": ["C1"]}],
  "portaria_344_lists": ["C1"], "free_entry": false,
  "summary": {"manufacturers": ["…"], "doses": ["10 MG", "20 MG"], "tarjas": ["Vermelha"],
              "sncr_suggestion": {"status": "resolved", "types": ["RCE"], "candidate_types": ["RCE"],
                                  "basis": "registrations_portaria_tiebreak", "portaria_check": {}}},
  "doses": [{"concentration": "10 MG", "concentration_key": "10MG", "registrations": ["registration:…"],
             "sncr_suggestion": {},
             "packages": [{"key": "30UN", "containers": 1, "quantity": 30, "unit": "unidade", "total": 30,
                           "label": "30 unidades", "hospital_restricted": false,
                           "offers": [{"registration": "registration:…", "brand": "…", "manufacturer": "…",
                                       "registration_number": "…", "ean": "…", "ggrem": "…",
                                       "description": "…", "expanded_description": "…",
                                       "physical_form": "…", "hospital_restricted": false, "pmc": {}}]}]}],
  "brands": [{"source_identifier": "registration:…", "name": "…", "manufacturer": "…",
              "regulatory_category": "…", "tarja": [], "synonyms": [], "free_entry": false,
              "sncr_suggestion": {}, "doses": [{"concentration_key": "10MG", "sncr_suggestion": {}, "packages": ["30UN"]}]}],
  "audit": {"portaria_rule": {}, "sncr_suggestion": {"rules": ["C1"], "votes": [], "counts": {}},
            "doses": [{"concentration_key": "10MG", "portaria_rule": {}, "sncr_suggestion": {}}],
            "brands": [{"source_identifier": "registration:…", "declared_prescription_types": [],
                        "sncr_prescription_types": [], "portaria_344_lists": [],
                        "sncr_suggestion": {}, "unassigned_presentations": []}],
            "divergences": {"has_divergence": true, "sncr_types": {}, "portaria_344_lists": {}}}
}
```

`brands[]` permite buscar por marca (`name`), fabricante e categoria (referência, genérico, similar). As listas 344 do grupo são a união, por substância, das listas da linha DCB e do casamento nominal da substância com a Portaria 344; não vêm de `portaria_344_lists` dos registros, que podem ter sido definidas pela receita.

Formatos dos objetos abreviados no exemplo:

- `catalog`: o nome do catálogo que gerou o grupo, `clinical_medicines` aqui e `clinical_notified_medicines` no catálogo dos notificados; o mesmo valor do `--catalog` e da contagem do `manifest.json`. Existe em todo grupo dos dois catálogos, para a aplicação distinguir a linha numa tabela única sem ler o prefixo do `id` (`cm-` ou `cn-`), que continua garantindo que nenhum `id` dos dois coincida.
- `free_entry` (grupo): `true` quando o grupo não tem dose (`doses: []`), ou seja, nenhuma oferta com preço da CMED; a aplicação pede a dose e a embalagem ao médico, em texto. `brands[].free_entry`: `true` quando a marca não tem dose no grupo (`brands[].doses: []`); pode ser `true` numa marca de um grupo que tem doses de outras marcas. Vale também para os registrados sem preço na CMED (1.098 dos 4.319 grupos e 2.961 das 11.925 marcas em 2026-11-11).
- `brands[].synonyms`: os sinônimos do produto, como `medicines` os publica (`[]` em todo registrado hoje).

- `summary`: `manufacturers` (nomes distintos dos fabricantes das ofertas do grupo, ordenados, só das marcas que têm oferta em alguma dose; a marca sem oferta fica em `brands[]` com `doses: []` e o seu fabricante não entra no resumo; `[]` sem oferta; a tela mostra o tamanho da lista), `doses` (os `doses[].concentration`, na ordem de `doses[]`; `[]` sem oferta), `tarjas` (a união ordenada e sem repetição das `tarja` das marcas, `[]` quando nenhuma marca tem tarja; a regra de exibição fica com a aplicação) e `sncr_suggestion` (a decisão do grupo, "qualquer fabricante").
- `doses[]`: `concentration`, `concentration_key`, `registrations`, `sncr_suggestion` (a decisão de "qualquer fabricante" nesta dose) e `packages[]`.
- `doses[].packages[]`: `key`, `containers`, `quantity`, `unit`, `total`, `label`, `hospital_restricted` e `offers[]`, como em "Forma e apresentações". `quantity` e `total` são números JSON (inteiro sem parte fracionária, `0.5` com fração); a conta é feita em decimal exato. `label` é o texto para a tela: `30 unidades` (`1 unidade`), `0,5 mL`, `3,5 g`, `500 mg`, `6 L`, `4 × 0,5 mL`, `50 × 10 g`, `4 × 5 L`, `120 doses` (`3 × 1 dose`), `60 acionamentos`, `200 jatos`.
- `offers[]` traz uma linha por apresentação do registro (CMED): `registration` (`source_identifier`), `brand` (o `name` da marca), `manufacturer`, `registration_number`, `ean`, `ggrem`, `description`, `expanded_description`, `physical_form`, `hospital_restricted` e `pmc`. `hospital_restricted` é booleano (`true` para `Sim` e `false` para `Não` na lista da CMED) e `null` quando a lista não o informa; vem de `medicines` sem conversão. `pmc` é o mesmo objeto de `medicines` (as 26 chaves de preço em centavos inteiros, abaixo), ou `null`; `maximum_price` deixou de existir.
- `brands[]` traz `source_identifier`, `regulatory_identifier`, `name`, `manufacturer`, `manufacturer_cnpj`, `reference`, `regulatory_category`, `tarja`, `therapeutic_classes` e `regulatory_restrictions` (textos de restrição), que vêm de `medicines` sem alteração; `sncr_suggestion` (a decisão da marca escolhida) e `doses[]`: as doses que a marca oferece (`concentration_key`), cada uma com a `sncr_suggestion` da marca naquela dose e `packages`, as `key` das embalagens da dose que têm oferta da marca. Marca sem oferta tem `doses: []`.
- `audit`: `portaria_rule` (a regra da Portaria do grupo); `sncr_suggestion` (a evidência do grupo: `rules`, `votes` e `counts`); `doses[]` (`concentration_key`, `source_concentrations`, os textos de concentração com que a dose foi escrita, aparados, ordenados e sem repetição, `[]` na dose sem concentração; `portaria_rule` e `sncr_suggestion`, a evidência da dose, na ordem de `doses[]`); `brands[]` (`source_identifier`, `declared_prescription_types`, `sncr_prescription_types`, `portaria_344_lists` (as listas do próprio registro, só para conferência), `sncr_suggestion` (a evidência da marca) e `unassigned_presentations`, na ordem de `brands[]`); e `divergences`.
- `sncr_suggestion` fora de `audit` (a decisão): `status`, `types`, `candidate_types`, `basis` e, quando a sugestão vem do cadastro, `portaria_check`. Dentro de `audit` (a evidência): `rules` e, no grupo, na dose e na marca votados, `votes` e `counts`. A decisão e a evidência juntas são o objeto de sugestão inteiro; `audit.portaria_rule` e `audit.doses[].portaria_rule` têm os dois (`status`, `types`, `candidate_types`, `basis` e `rules`).
- `votes[]`: `{types, count, declared, portaria_fallback, matches_portaria}`.
- `portaria_check`: `{result, expected, candidate_types, rules}`, em que `expected` é o tipo resolvido pela regra da Portaria do escopo.
- `audit.divergences.sncr_types.differs_from_portaria[]`: `{registration, indicated, expected, candidate_types, rules}`; `audit.divergences.portaria_344_lists.divergent[]`: `{registration, indicated, expected}`; `audit.divergences.sncr_types.indicated[]`: `{types, count, registrations}`.

### Sugestão de tipo de receita

O tipo sugerido segue primeiro o que o cadastro de cada registro informa, e a Portaria 344 é desempate e reserva.

Nesta seção, "apresentação" é a dose do grupo (`doses[]`, que antes se chamava `presentations[]`), "registro" e "marca" são `brands[]`, e a regra, os votos e as contagens ficam em `audit`; a decisão que a tela lê fica em `summary`, `doses[]` e `brands[]` (ver "Estrutura de um grupo").

**Tipo declarado no cadastro (`audit.brands[].declared_prescription_types`).** Só o tipo explícito do texto de restrição do registro conta: `Notificação de Receita A/B/B2` (`NRA`, `NRB`, `NRB2`) e `Receita de Controle Especial` (`RCE`). "Retenção de receita" vale `RET` somente quando o grupo não tem lista 344; em grupo com lista, não é tipo e o registro fica sem tipo declarado. O `sncr_prescription_types` de `medicines`, que sem texto explícito deriva o tipo das listas do próprio registro, aparece em `audit.brands[]` só para auditoria e não vota. O texto vale mesmo onde `medicines` o ignora (C2, C3, C5 e B1 de fenobarbital), de modo que o declarado pode diferir do publicado em `medicines`.

**Regra da Portaria (`audit.portaria_rule`, e `audit.doses[].portaria_rule` em cada dose).** Calculada só pelas substâncias (nunca pelo texto): A1, A2 e A3 dão `NRA`; B1, `NRB` (`RCE` para fenobarbital, metilfenobarbital, barbital, barbexaclona e perampanel); B2, `NRB2`; C1, `RCE`; C2, `NRR` e C5, `RCE` dependem da via, lida só da forma farmacêutica: forma sistêmica (oral, injetável, cápsula, comprimido) dá o tipo; forma tópica (creme, gel, pomada, dermatológica) resolve para nenhum tipo (`types: []`); sem evidência de via, a regra fica `indeterminate`, com o tipo como candidato; C3, nenhum tipo, exceto talidomida, `NRT`. Listas sem tipo SNCR (C4, precursores etc.) resolvem para nenhum tipo (`resolved` com `types: []`), diferente de `none`, que significa que nenhuma lista se aplica. Adendos que dependem de dose ou formulação (tabela abaixo) são resolvidos por apresentação, só em substância única e com a concentração `MG`, `G` ou `MCG` por unidade; os limiares de tramadol, codeína e afins, dextropropoxifeno e nalbufina exigem também forma unitária, e o da oxicodona de liberação controlada (40 mg) não checa a forma unitária; senão ficam `indeterminate`, com os tipos candidatos `NRA` e `RCE`. Quando há apresentações, o grupo fica `by_presentation` e cada apresentação traz a sua regra; sem nenhuma apresentação, vale o parágrafo "Eleitorado por escopo".

| Adendo | Substâncias | Condição | Resultado | Condição da norma que o código não verifica |
|---|---|---|---|---|
| A2 adendo 3 | tramadol | forma unitária (comprimido, cápsula, drágea, supositório, óvulo, pastilha, goma) e dose por unidade | até 100 mg `RCE`; acima, `NRA`; outra forma ou sem dose, `indeterminate` | nenhuma |
| A2 adendo 2 | codeína, diidrocodeína, acetildiidrocodeína, etilmorfina, folcodina, nicodicodina e norcodeína | idem | idem (o limite de 100 mg por unidade posológica é verificado) | "concentração não ultrapasse a 2,5% nas preparações de formas indivisíveis" (o código não verifica a concentração em %; ver nota abaixo da tabela) |
| A2 adendo 4 | dextropropoxifeno | idem | idem | "concentração não ultrapasse 2,5% nas preparações indivisíveis" (a leitura e o que o código verifica são os da nota abaixo da tabela) |
| A2 adendo 5 | nalbufina | idem | até 10 mg `RCE`; acima, `NRA`; outra forma ou sem dose, `indeterminate` | nenhuma |
| A2 adendo 6 | propiram | qualquer | sempre `indeterminate`, mesmo com dose | até 100 mg/unidade só se associado a pelo menos igual quantidade de metilcelulose |
| A1 adendo 2 | difenoxilato | qualquer | sempre `indeterminate`, mesmo com dose | até 2,5 mg/unidade com atropina equivalente a pelo menos 1% |
| A1 adendo 3 | ópio | qualquer | sempre `indeterminate`, mesmo com dose | até 5 mg de morfina anidra/mL (mg/mL não é convertido em dose por unidade) |
| A1 adendo 5 | oxicodona | forma do grupo com "liberação" e "controlada", e dose por unidade (a forma unitária não é checada) | até 40 mg `RCE`; acima, `NRA`; sem dose, `indeterminate` | a norma fala só em comprimido de liberação controlada; o código resolve por dose em qualquer forma do grupo com "liberação" e "controlada" (cápsula, solução etc.) |
| A1 adendo 5 | oxicodona | forma do grupo unitária sem "liberação" (comprimido comum) | `NRA`, sem dose | nenhuma |
| A1 adendo 5 | oxicodona | forma do grupo com "liberação" sem "controlada" (por exemplo, prolongada) | `indeterminate` | nenhuma |
| A1 adendo 5 | oxicodona | forma do grupo não unitária sem "liberação" (por exemplo, solução oral) | `indeterminate` | nenhuma |
| A1 adendo 8 | buprenorfina | forma que não é adesivo | `NRA` | nenhuma |
| A1 adendo 8 | buprenorfina | adesivo | `indeterminate` | matriz sem reservatório (não se prova pela descrição) |

A numeração dos adendos ("A2 adendo 3" etc.) é a da página da Anvisa com as listas da Portaria 344, que o projeto baixa (fonte `portaria_344`): ela numera os itens do ADENDO de cada lista.

**"Preparações de formas indivisíveis" (codeína e afins, dextropropoxifeno).** A norma não define o termo. A leitura adotada vem da Convenção Única sobre Entorpecentes de 1961 (Lista III, promulgada pelo Decreto 54.216/1964), de onde o adendo parece derivar. A origem da expressão ("preparados não divididos" / "undivided preparations") vem de um resumo do texto do Decreto 54.216/1964 e de uma fonte secundária em inglês, não conferidos no texto oficial. Lida assim, são preparações não divididas em unidades posológicas (solução, xarope, pó a granel). Assim, a condição de 100 mg por unidade posológica vale para a forma unitária, e a de 2,5% vale para a não dividida. O código segue essa leitura: em forma unitária a dose de 100 mg decide, `RCE` até e `NRA` acima; em forma não unitária o resultado é `indeterminate`, porque o código não verifica a concentração em %. Nenhuma fonte consultada classifica supositório ou óvulo como indivisível ou como unidade posológica; o código os trata como unidade posológica por inferência. Como a norma não define o termo, a leitura é uma inferência e pode mudar se a Anvisa esclarecer.

Os limiares são inclusivos. Em associação (mais de uma substância distinta; um hidrato ou forma anidra e a forma sem qualificador do mesmo sal, como `fosfato de codeína hemi-hidratado` e `fosfato de codeína`, contam uma vez, exceto em sais escritos "de sódio" ou "de potássio", cujo hidrato não é unido à forma sem qualificador e segue como associação), toda linha da tabela é `indeterminate`. Quando um adendo se aplica à substância, o grupo só passa a `by_presentation` se a regra do grupo, sem dose, ficar `indeterminate`; oxicodona em comprimido comum resolve sem dose e o grupo não muda. Nas linhas `indeterminate` da tabela, a última coluna diz o que a norma exige e o código não verifica ("nenhuma" quando a indeterminação vem só da forma ou da dose que o código verifica): o caso fica sem tipo resolvido em vez de receber um tipo por suposição.

**Votação em "qualquer fabricante".** No grupo e na apresentação, cada registro com tipo declarado vota uma vez, e a opção é o conjunto inteiro de tipos (`["NRB","RCE"]` é uma opção própria). O registro sem tipo declarado vota com a reserva da Portaria, isto é, com o que a regra do escopo daria a ele. Se a regra está resolvida, a reserva é o seu tipo; se está resolvida sem tipo SNCR (C4, C3 sem talidomida, C2 e C5 tópicos, precursores), a reserva é a opção `[]`, "sem receita especial"; se não está resolvida (indeterminada, por apresentação ou sem lista), ele se abstém. `votes[].declared` conta os votos de cadastro e `votes[].portaria_fallback`, os votos pela reserva. A opção `[]` só aparece em `votes` como voto pela reserva (`declared: 0`): nenhum registro declara `[]`. Sem nenhum voto declarado, vale a própria regra da Portaria. Com uma única opção, há unanimidade. Com várias, vence a que coincide com a Portaria; sem coincidência, vence a maioria; empate na maior contagem dá `indeterminate`, com as opções empatadas em `candidate_types` (não há desempate arbitrário). Como o registro sem tipo vota com a Portaria, com regra resolvida (com ou sem tipo) um único cadastro contra a Portaria não decide o grupo: o grupo e as apresentações seguem a Portaria, e o cadastro divergente aparece como aviso no registro. Por exemplo, na lenalidomida em cápsula (C3, sem tipo SNCR) um cadastro declara `RCE`, mas o grupo sugere `[]`. O consumidor deve tratar `types: []` com `status: "resolved"` como sugestão válida ("sem receita especial"), e não como ausência de dado.

**Eleitorado por escopo.** O grupo vota com todos os seus registros. Sem regra de dose, a apresentação herda a sugestão do grupo (o tipo do cadastro é do registro, não da concentração, e a cobertura de apresentações é parcial). Com regra de dose, cada apresentação vota só com os registros que a oferecem, usando a regra de dose da apresentação, e a sugestão do grupo é `by_presentation`, com `candidate_types` e, só como informação, os votos declarados de todos os registros. Registros sem apresentações num grupo com regra de dose não votam em nenhuma apresentação; aparecem em `audit.divergences.sncr_types.indicated` e nos `votes` de `audit.sncr_suggestion` do grupo. Grupo com regra de dose e sem nenhuma apresentação não é `by_presentation` (não há apresentação a escolher): vota como grupo sem regra de dose, com todos os registros; se nenhum registro declara tipo, a sugestão é a própria regra, `indeterminate` com os tipos candidatos da regra (`basis: "portaria_344_dose"`).

**Marca escolhida.** A sugestão de `brands[].sncr_suggestion` depende de o registro declarar tipo e de o grupo ter regra de dose:

- Tipo declarado: a sugestão é o tipo do registro (`basis: "registration"`), mesmo em grupo de dose.
- Cadastro vazio em grupo sem regra de dose: a sugestão é a reserva da Portaria (a regra do grupo).
- Cadastro vazio em grupo com regra de dose: o registro que oferece apresentações fica `status: "by_presentation"`, e o consumidor deve esperar a escolha da apresentação e então usar a regra da Portaria dela, que `brands[].doses[].sncr_suggestion` já traz para cada dose que a marca oferece (a mesma de `audit.doses[].portaria_rule`). O registro sem nenhuma apresentação no grupo não tem como resolver por dose e fica `indeterminate`, com os tipos candidatos da regra do grupo; o médico escolhe entre eles.

**Aviso (`portaria_check`).** Toda sugestão baseada no cadastro (registro, grupo e apresentação) compara os tipos sugeridos com a regra da Portaria do escopo, sem mudar a sugestão: `agrees`; `differs` (é o aviso que a interface deve mostrar, por exemplo Ansitec `NRA` contra a lista C1, que indica `RCE`); `compatible` (regra indeterminada que contém o tipo); `not_applicable` (sem lista 344) e `not_comparable` (empate).

| `basis` | Significado, para a interface |
|---|---|
| `registration` | Tipo informado no cadastro deste registro. |
| `registrations_unanimous` | Todos os votos do escopo indicam o mesmo tipo. |
| `registrations_portaria_tiebreak` | Os votos divergem e vence o tipo que coincide com a Portaria, que pode ser `[]` ("sem receita especial"), quando a regra é resolvida sem tipo SNCR e os registros sem tipo votam nela. |
| `registrations_majority` | Os votos divergem e vence o mais votado: entre todos, quando nenhum coincide com a Portaria, ou entre os que coincidem, quando mais de um coincide. |
| `registrations_tie` | Os votos empatam; o médico escolhe entre `candidate_types`. |
| `portaria_344_list` | Nenhum registro do escopo declara tipo; vale a lista da Portaria. |
| `portaria_344_dose` | Vale o adendo de dose ou formulação da Portaria (ou depende da apresentação); também vale para o grupo de dose sem apresentação, quando nenhum registro declara tipo (regra do grupo, `indeterminate`). |
| `no_rule` | Nenhum registro declara tipo e nenhuma lista 344 se aplica. |

`status` é `resolved`, `indeterminate`, `by_presentation` ou `none`. `types` fica vazio fora de `resolved`; dentro de `resolved`, `types: []` é a sugestão "sem receita especial" (regra sem tipo SNCR, como C4, ou voto dos registros sem tipo pela reserva `[]`), e não ausência de dado. `candidate_types` traz as opções quando há dúvida. `rules` lista as listas e os adendos da Portaria do escopo. `votes` e `counts` (`registrations`, `with_type`, `without_type`, `portaria_fallback`) existem na evidência (`audit`) do grupo e da dose, e na da marca só quando ela é votada; ver "Estrutura de um grupo".

Uso pelo sistema de prescrição: a busca por marca indexa `brands[].name`. Em "qualquer fabricante", depois de escolhida a dose, vale `doses[].sncr_suggestion` (antes disso, `summary.sncr_suggestion` do grupo é uma prévia). Para uma marca específica, as doses são filtradas por `doses[].registrations` e vale `brands[].sncr_suggestion`; depois de escolhida a dose, vale `brands[].doses[].sncr_suggestion` dessa marca, que já traz a regra da dose quando a marca é `by_presentation` (marca sem tipo declarado em grupo de dose), e `indeterminate` pede a escolha do médico. A tela não precisa de `audit`, que serve à explicação e à conferência.

### Divergências

As divergências ficam dentro de cada grupo (`audit.divergences`); não há arquivo separado.

- `sncr_types.indicated`: distribuição de `declared_prescription_types` com contagem e registros, incluindo `[]` (cadastro vazio).
- `sncr_types.registrations_disagree` ("registros divergem entre si"): algum escopo votado tem mais de uma opção entre os votos declarados. Um cadastro contra a reserva da Portaria não é isso.
- `sncr_types.differs_from_portaria` ("registro difere da Portaria"): registros com `portaria_check.result == "differs"`.
- `portaria_344_lists.divergent`: registros cujas listas não vazias diferem das do grupo.
- `has_divergence` é verdadeiro se alguma das três ocorrer. Tipo vazio nunca é divergência.

### Limites

- Associações com regra de dose (tramadol com paracetamol, por exemplo) ficam `indeterminate`: a concentração não é atribuída a uma substância pela posição.
- "Liberação prolongada" não equivale a "liberação controlada" do adendo da oxicodona; o tipo fica `indeterminate`.
- Oxicodona: a forma do grupo com "liberação" e "controlada" usa o limiar de 40 mg sem checar se a forma é unitária (a norma cita comprimido); forma não unitária sem "liberação" fica `indeterminate`.
- Condições da norma não verificadas (metilcelulose do propiram, atropina do difenoxilato, mg/mL de morfina do ópio): o caso fica `indeterminate`, como mostra a tabela de adendos.
- Codeína e afins e dextropropoxifeno: a norma exige também concentração até 2,5% nas preparações "de formas indivisíveis", termo que ela não define (lido como não divididas em unidades posológicas). O código não verifica a concentração em %: a forma unitária (inclusive supositório e óvulo, por inferência) é decidida só pelos 100 mg (`RCE` até, `NRA` acima), e a forma não unitária fica `indeterminate`. Pela leitura adotada, a condição de 2,5% não se aplica à forma unitária, e por isso não há lacuna nela.
- O limite de dose é comparado com o valor declarado, sem converter o sal em base.
- Sal e base são denominações distintas, e hidratos com número DCB próprio ficam em grupos separados. Na regra de dose, porém, o hidrato ou a forma anidra e a forma sem qualificador do mesmo sal contam como uma substância (a chave `key` e o `id` não mudam). Limite: isso não vale para sais escritos "de sódio" ou "de potássio" (`diclofenaco de sódio hidratado` e `diclofenaco de sódio`): o grupo segue como associação, `indeterminate`, o erro conservador de antes.
- Grafias de forma distintas ficam em grupos separados.
- A cobertura de apresentações é parcial: muitos registros ativos não têm preços CMED e entram só em `brands`, com `doses: []` e `free_entry: true`.
- `X n` sem palavra de unidade depois conta unidades, mesmo quando o recipiente sugere volume: a latanoprosta `... CT FLAC PLAS PEBD TRANS X 10` (`cm-ab9a18ba4874c486`, 14 ofertas de forma líquida) sai `10 unidades`, não `10 mL`. A leitura não adivinha a unidade; regras novas para esses casos são follow-up, e as tabelas de embalagem aceitam entradas novas sem mudar a `key` do grupo.
- **Teto de 1 KiB em marca e fabricante.** `name` e `manufacturer` de cada registro (copiados em cada oferta) têm no máximo 1.024 bytes em UTF-8; acima disso o catálogo `clinical_medicines` é recusado inteiro, sem lotes parciais, e o log traz o campo, o primeiro registro, o tamanho e a quantidade de registros acima do teto (`Medicamentos clínicos recusados: 210 registros com marca (name) ou fabricante (manufacturer) acima do teto de 1024 bytes (ADR 0007); o primeiro é registration:100290212, campo name, com 1025 bytes`). Os outros catálogos seguem. Hoje o maior nome tem 173 bytes e o maior fabricante, 118.
- **Teto de valores distintos por registro, de 1 KiB por valor e caracteres de controle.** Um registro ativo com princípio ativo que tenha mais de 32 formas físicas, 16 classes terapêuticas, 48 restrições ou 16 tarjas distintas (os maiores reais: 8, 4, 9 e 3), ou um caractere de controle (categoria Unicode `Cc`: tabulação, quebra de linha, `\u0001`, DEL, C1) em `name`, `manufacturer` ou em um sinônimo (nenhum real tem), ou mais de 32 sinônimos distintos ou um sinônimo de mais de 1.024 bytes (os maiores reais: 5 e 95 bytes), recusa o catálogo `clinical_medicines` inteiro, como o teto de 1 KiB: sem lotes parciais, os outros catálogos seguem, e o log traz o campo, o primeiro registro e a quantidade de registros (`Medicamentos clínicos recusados: 1 registro com mais valores distintos do que o teto em um campo multivalorado (ADR 0007); o primeiro é registration:101860033, campo physical_forms, com 8001 valores distintos (teto de 32)`; `... 210 registros com caractere de controle em marca (name) ou fabricante (manufacturer) ou sinônimo (synonyms) (ADR 0007); o primeiro é registration:100290212, campo name`). Cada valor de forma, classe, restrição e tarja também tem no máximo 1.024 bytes em UTF-8; acima disso o catálogo é recusado do mesmo modo, com o campo, o primeiro registro, o tamanho e a quantidade de registros (`... 210 registros com um valor acima do teto de 1024 bytes em um campo multivalorado (ADR 0007); o primeiro é registration:100290212, campo physical_forms, com 1025 bytes`). O maior valor real tem 93 bytes e nenhum registro real é recusado (ADR 0007, decisão 11).
- **Teto global de 400 MB na saída.** Os tetos por campo não limitam o produto (valores × grupos × ofertas): a saída do catálogo `clinical_medicines` tem no máximo 400.000.000 bytes (a real tem 82.195.826 com os campos do ADR 0008, e 81.300.082 antes deles), os bytes que a gravação dos lotes escreve, contados grupo a grupo durante a geração. O catálogo que passar disso é recusado inteiro, sem lotes parciais, e o log traz o teto, o grupo e os bytes alcançados (`Medicamentos clínicos recusados: a saída passaria do teto de 400000000 bytes (ADR 0007); ao gerar o grupo 3502 de 22111 (cm-61a32af8b95b13d0) ela chegou a 400031678 bytes; nenhum lote foi gravado`); os outros catálogos seguem, e o log do catálogo traz a saída (`saída de 81300082 bytes (teto de 400000000)`). O teto limita os bytes de saída (o JSON), não a memória: a memória fica em várias vezes isso, por causa dos `Value` e dos buffers do lote (contra 680 MiB da lista real). O maior pico medido é 2,13 GiB com o catálogo aceito e pelo menos 2,9 GiB até a recusa; é uma medida, não uma prova. Gravar lote a lote baixaria o pico, mas quebraria a garantia "sem lote parcial", e essa troca não foi feita (ADR 0007, decisão 12).
- **Teto de substâncias por registro.** Um registro com mais de 256 substâncias distintas, ou com mais de 16 KiB (16.384 bytes) em `active_ingredients`, recusa o catálogo `clinical_medicines` inteiro, sem lotes parciais e com mensagem no log (os maiores reais têm 43 substâncias e 1.506 bytes; nenhum registro real é recusado, e a saída real não muda). As substâncias são copiadas em cada grupo do registro antes de o teto global contar (ADR 0007, decisão 13).
- Depois de um ponto lido como decimal, ou de uma vírgula da fonte, os pontos seguintes ficam na chave como vieram, com qualquer número de dígitos: `1.23.456 MG` é `1,23.456MG`, não `1,23456MG`, e `1.5.25 MG` é `1,5.25MG`, não `1,5,25MG` (nenhuma dose real muda).
- O ponto de milhar sai da chave da dose também onde a fonte quis um decimal (ver acima, `9.532`): o grupo `cm-0cc3f852631e097a` tem `(9532+1049+3039+12,5)MG`.

### Migração do formato (master `d95dca8`)

O formato do grupo mudou de forma incompatível (ADR 0007). O catálogo `clinical_medicines` ainda não saiu numa versão publicada (só existe em Unreleased), então a mudança não tem versão nova; a tabela serve a quem leu o output do master `d95dca8`. A `key` e o `id` dos grupos não mudam; muda só a `concentration_key` das doses, em 52 grupos (20 doses se fundem em outra, em 12 grupos, e 60 só trocam a chave: o ponto vira vírgula e o ponto de milhar sai; 5.192 doses viram 5.172; ver acima), e a ordem das doses em 7 grupos, porque a chave sem o ponto de milhar ordena pelo valor.

| Antes | Depois |
|---|---|
| `id`, `key`, `name`, `form`, `source_forms`, `dcb_complete`, `substances`, `portaria_344_lists` | iguais |
| `form_label` (forma canônica em caixa de título, sem acento: `Solucao Injetavel`) | `form_label` (texto original: `Solução Injetável`; `null` em `NAO INFORMADA`) |
| `portaria_rule` | `audit.portaria_rule` |
| `sncr_suggestion` (`status`, `types`, `candidate_types`, `basis`, `portaria_check`) | `summary.sncr_suggestion` |
| `sncr_suggestion` (`rules`, `votes`, `counts`) | `audit.sncr_suggestion` |
| `presentations[]` | `doses[]` |
| `presentations[].concentration`, `.concentration_key`, `.registrations` | `doses[].concentration`, `.concentration_key`, `.registrations` |
| `presentations[].portaria_rule` | `audit.doses[].portaria_rule` (pela `concentration_key`) |
| `presentations[].sncr_suggestion` (decisão / evidência) | `doses[].sncr_suggestion` / `audit.doses[].sncr_suggestion` |
| `presentations[].items[]` | `doses[].packages[].offers[]` (mesmos campos, mais `brand` e `manufacturer`) |
| `registrations[]` | `brands[]` |
| `registrations[]`: `source_identifier`, `regulatory_identifier`, `name`, `manufacturer`, `manufacturer_cnpj`, `regulatory_category`, `reference`, `tarja`, `therapeutic_classes`, `regulatory_restrictions` | iguais em `brands[]` |
| `registrations[].sncr_suggestion` (decisão / `rules`) | `brands[].sncr_suggestion` / `audit.brands[].sncr_suggestion` |
| `registrations[].declared_prescription_types`, `.sncr_prescription_types`, `.portaria_344_lists`, `.unassigned_presentations` | `audit.brands[]` (pelo `source_identifier`) |
| `registrations[].concentrations` (textos) | `brands[].doses[].concentration_key` (o texto está em `doses[].concentration`) |
| `divergences` | `audit.divergences` (igual) |
| (novo) | `summary.manufacturers`, `summary.doses`, `summary.tarjas`, `doses[].packages[]`, `brands[].doses[]`, `audit.doses[].source_concentrations` |
| (novo, ADR 0008) | `catalog`, `free_entry` (grupo e `brands[]`) e `brands[].synonyms`; os `id`, `key` e o resto do grupo não mudam |

### Regras de referência

`references/clinical_medicines.json` (`schema_version` 2) reúne as tabelas revisáveis: substituição e remoção de tokens de forma, prefixos de hidratação, grafias, forma do nome de sais (`de sódio` e `sódico`), qualificadores ignorados e, para a leitura da embalagem, `package_containers` (códigos de recipiente: os do Vocabulário Controlado da Anvisa e grafias da fonte) e `package_units` (palavras de unidade e a unidade publicada, de um conjunto fechado). Cada entrada exige `reason`, e o arquivo é validado ao ser carregado (código normalizado, sem repetição, e nenhum código nas duas tabelas de embalagem). `abbreviation` de `form_token_replacements` é opcional e booleano (`true` marca uma abreviação que o `form_label` troca pela grafia por extenso quando ela existe); outro tipo (`"true"`, `1`, `null`) é recusado com erro que nomeia o arquivo e a entrada. O binário recusa a `schema_version` 1, com erro que nomeia o arquivo. Ele acompanha o executável no pacote de release, junto de `references/dcb_classifications.json`, que o carregamento da DCB (usado por `clinical_medicines`) também lê. O arquivo de regras é lido antes de qualquer dependência: se estiver ausente ou inválido, só `clinical_medicines` falha, e os demais catálogos seguem. Em `--catalog clinical_medicines` isolado, nenhuma fonte é obtida nesse caso; sem `dcb_classifications.json`, a falha vem do carregamento da DCB, depois de obtidas as listas da Portaria 344 e as fontes de medicamentos e antes de obter a planilha DCB.

## Medicamentos notificados clínicos

O catálogo `clinical_notified_medicines` (ADR 0008) leva à busca os medicamentos notificados ativos sem princípio ativo (baixo risco, dinamizados e fitoterápicos notificados), que o `clinical_medicines` não cobre: o escopo daquele catálogo continua sendo o dos registros ativos com princípio ativo. Gera `clinical-notified-medicines/batch-*.json`, no formato de grupo do `clinical_medicines` (seção anterior), pelo mesmo código, para que a aplicação mantenha os dois numa tabela só. A dose e a embalagem ficam a cargo do médico: o grupo não tem doses nem ofertas e traz `free_entry: true`.

- **Escopo.** Item de `medicines` com `regulatory_status` `Ativo`, `authorization_type` `NOTIFICADO`, sem princípio ativo e com um texto para agrupar: o `notified_product` (o produto da notificação, `DS_PRODUTO_NOTIFICADO`) ou, só nos `process:` que não o têm, o nome comercial. Em 2026-11-11: 6.861 itens (6.858 `notification:` e 3 radiofármacos `process:`: `Fluordopa (18F)` duas vezes e `Florbetabeno (18F)`). Uma notificação sem o texto do produto fica fora e é contada no log (nenhuma hoje): o nome comercial dela pode ser `N?O DECLARADO`, e agrupar por ele juntaria produtos diferentes. Os 101 notificados com princípio ativo (gases e radiofármacos) continuam no `clinical_medicines`, e os 13 registrados sem princípio ativo ficam fora dos dois.
- **Chave e identificador.** `key`: `notificado:<texto do produto sem acento, em maiúsculas e sem pontuação>|<forma canônica>` (`NAO INFORMADA` sem forma), por exemplo `notificado:CINA 1C|GLOBULO`. O texto não é interpretado: nem substância, nem concentração, nem forma. `id`: `cn-` mais os 16 primeiros dígitos hexadecimais do SHA-256 da `key`; o `clinical_medicines` usa `cm-`, e nenhum `id` (nem `key`) dos dois catálogos coincide. Muda quando muda o texto (normalizado) ou a forma: reconcilie pela `key`.
- **Título.** `name` é o texto do produto como veio da Anvisa, com a pontuação, o ` C` final e a dinamização (`SIMETICONA 75 MG/ML (EMULSÃO ORAL) C`, `CINA 1C`, `ÓLEO MINERAL 100% C`); nos `process:`, o nome comercial. As marcas (`brands[]`) trazem o nome comercial como veio de `medicines`, inclusive `N?O DECLARADO` (2.817 notificados), `teste` e entidades HTML; a correção disso em `medicines` é um acompanhamento.
- **Campos.** Os mesmos do `clinical_medicines`: `substances: []`, `dcb_complete: false`, `doses: []`, `free_entry: true` no grupo e em cada marca, `summary.manufacturers: []`, `brands[].synonyms` (2.307 notificados têm, 2.756 textos), `catalog` `clinical_notified_medicines`. Um teste confere que os dois catálogos publicam o mesmo conjunto de campos.
- **Tipo de receita.** Sem substância não há o que conferir na Portaria 344: a sugestão é `status` `none` e `types` `[]` com `basis` `no_substance` (no grupo, nas marcas e em `audit.portaria_rule`), no lugar de `no_rule`, que afirmaria uma conferência que não houve. O tipo de receita fica com o médico. Se um texto de restrição declarasse um tipo, valeria a votação do `clinical_medicines` (só os dois `Fluordopa (18F)` têm restrições, `Adulto`, `Hospitalar` e `Venda sob Prescrição Médica`, e nenhuma declara tipo). **Ressalva:** a Portaria proscreve da homeopatia plantas da lista E e substâncias da lista F (Art. 61), e o catálogo não lê o texto do produto, então não detecta `ANHALONIUM 4C` (nome latino que sugere o peiote, lista E) nem `STRYCHNINUM 3C` (sugere a estricnina, lista F4), três notificações cada em 2026-11-11, sem correspondência confirmada em fonte; ficam sem sugestão.
- **Rótulo da forma.** `form_label` usa o mapa de rótulos dos registrados (o mesmo do `clinical_medicines`): a mesma forma tem o mesmo rótulo nas duas listas (`Glóbulo`, `Comprimido`, `Solução Oral`, não `GLOBULO`). Uma forma que os registrados não tenham usa os textos dos notificados, e `NAO INFORMADA` dá `null` (todo baixo risco e fitoterápico: a forma está no texto do produto; 255 dos 1.761 grupos). Os textos dos notificados nunca mudam um rótulo do `clinical_medicines`.
- **Dependências.** Etapa `[5/10]`, depois do `clinical_medicines`. Reutiliza em memória a Portaria 344 e os medicamentos, e lê as regras de forma de `references/clinical_medicines.json`; **não depende do DCB** nem do `clinical_medicines`. Falha do DCB derruba só o `clinical_medicines`; falha da Portaria 344 ou de `medicines` derruba os dois; um notificado fora dos tetos derruba só este catálogo, e um registrado, só o outro. Catálogo sem linhas no escopo é erro (`Nenhum medicamento notificado ativo para agrupar`). A execução isolada, com `--catalog clinical_notified_medicines`, carrega os medicamentos pela mesma função do `clinical_medicines` e não obtém o DCB.
- **Tetos.** Os do `clinical_medicines` (ADR 0007, decisões 10 a 13), com a mesma forma de mensagem (`Medicamentos notificados recusados: ...`) e sem lotes parciais: 1 KiB em `name`, `manufacturer` e `notified_product` (o maior texto real tem 352 bytes), caractere de controle nesses campos e em cada sinônimo, valores distintos por registro e 1 KiB por valor nas formas, classes, restrições e tarjas, e sinônimos (32 e 1 KiB). O teto global é próprio: a saída tem no máximo 40.000.000 bytes (a real tem 9.692.170, 4,1 vezes de folga); o log traz o tamanho e o teto.

Medido em 2026-12-07 (fontes de 2026-11-11 e a lista PMC de 2026-11-09, binário `--release`, `--catalog clinical_notified_medicines`): 6.861 itens em 1.761 grupos, 2 lotes (4,6 e 5,1 MB, 9,7 MB), maior grupo `ÓLEO MINERAL 100% C` (`cn-d47cf7662cece8ba`, 177 marcas, 172 KB), 9,7 s e pico de 696 mil KiB (cerca de 680 MiB; o carregamento dos medicamentos, 8,9 s, domina; a etapa leva 0,4 s).

Para o `clinical_medicines`, `free_entry` e `brands[].synonyms` são os únicos campos novos: os 4.319 grupos têm o mesmo `id`, `key` e conteúdo de antes, fora `catalog`, `free_entry` e `brands[].synonyms`.

## Arquivos gerados

Cada coleta cria um diretório com os lotes JSON por catálogo, os arquivos brutos usados e dois arquivos de controle:

- `manifest.json`: fontes e URLs, SHA-256, quantidade de registros e tempo de cada etapa.
- `download-control.json`: nome e data de cada download, caminho do arquivo (sempre `sources/<arquivo>`), `url` de origem, e os hashes `sha256` (o que a reutilização valida) e `sha1` (mantido para binários antigos e validado só nas entradas sem `sha256`).
- `sources/`: cópias dos arquivos baixados, preservadas para consulta e reprocessamento.

Os lotes de medicamentos, cosméticos e cannabis são separados por situação regulatória. Os medicamentos publicam só os ativos, mais o arquivo de apoio dos inativos (veja "Medicamentos: identificador, situação e apresentações"):

```text
medicines/ativo/batch-000001.json
medicines/inactive.json
cosmetics/ativo/batch-000001.json
cosmetics/inativos/batch-000001.json
cannabis/ativo/batch-000001.json
cannabis/inativos/batch-000001.json
```

O MAPA gera `mapa-veterinary/products/batch-000001.json` com a estrutura comum de produto e `presentations` usada em medicamentos. Cada apresentação vem de `Apresentação do Produto`; concentração, EAN, GGREM e preço ficam `null`, pois a fonte não os informa. `Indicação` e `Modo de Uso` são preservados em `indications` e `directions`. A detecção de controle usa exclusivamente os dados do Qlik, sem download ou cruzamento com listas da Portaria MAPA. Outros dados específicos de veterinária, como espécies, via de administração, advertências e datas de registro, ficam em `veterinary_details`; datas seriais do Excel são convertidas para `AAAA-MM-DD`. Campos sem correspondência mantêm `null` ou arrays vazios, sem inferências. O arquivo XLSX bruto fica em `sources/` e entra em `download-control.json`; como o link `qUrl` expira, a exportação é sempre gerada e baixada na mesma execução, inclusive com `--reuse-sources`.

O XLSX exportado inclui também `CS_GRUPO_CONTROLE` e `ST_INSUMO_CONTROLADO_PRODUTO`, obtidos em uma tabela temporária da sessão Qlik, sem alterar o painel. Valores distintos são agregados por linha do produto para evitar duplicação quando há mais de um grupo ou insumo. Em `veterinary_details`, `control_groups` preserva os grupos informados pelo MAPA (atualmente A1, A2, B, C1 e C5), sem converter B em B1; `controlled_ingredient_flags` preserva os indicadores S/N de seus insumos. `is_controlled` é `true` quando há grupo, algum insumo com indicador S ou característica adicional CONTROLADO; é `false` quando não há indicação positiva e existe indicador N ou característica NÃO CONTROLADO; nos demais casos, é `null`. Evidências positivas prevalecem sobre negativas, inclusive em produtos com insumos S e N. A ausência de grupo não significa que o produto não seja controlado.

O campo `mapa_controlled_substance_lists` é mantido vazio para preservar o formato dos lotes existentes. Consulte `veterinary_details.is_controlled` e `veterinary_details.control_groups` para a indicação de controle da fonte; não há inferência por princípio ativo. Fontes brutas de execuções anteriores são preservadas.

A pasta `ativo/` recebe medicamentos com situação `Ativo`, cosméticos com `S` e cannabis com `Válido`. Nos cosméticos e na cannabis, a pasta `inativos/` recebe `N` e `Caduco/Cancelado`; os medicamentos não têm `inativos/` (os `batch-*.json` que sobrarem nessa pasta de uma versão anterior são removidos, e a pasta também, se ficar vazia). Os valores de `regulatory_status` são preservados nos registros; situações desconhecidas interrompem a execução.

Cada pasta possui numeração própria, com até mil registros por lote por padrão. As duas pastas de cosméticos e cannabis são criadas mesmo quando uma delas estiver vazia. Ao reprocessar, são removidos os lotes antigos dessas pastas e, após a gravação, os lotes do formato anterior diretamente na pasta do catálogo (nos medicamentos, `medicines/batch-*.json`). Outros arquivos são preservados. Portaria 344, SIGTAP, MAPA e biomarcadores ficam em `portaria-344/lists/`, `sigtap/`, `mapa-veterinary/products/` e `biomarkers/`, respectivamente. O DCB grava as denominações em `dcb/batch-*.json` e a legenda das classificações em `dcb/classifications/`. Os medicamentos clínicos ficam em `clinical-medicines/batch-*.json`. O SIGTAP grava os procedimentos de saúde dos grupos 03 e 04 em `sigtap/health-procedures/`, preserva os procedimentos diagnósticos do grupo 02 em `sigtap/procedures/` e publica os vínculos TUSS detalhados para esses grupos em `sigtap/tuss-mappings/`.

Guarde o diretório da coleta se quiser manter as fontes usadas. Para normalizar novamente usando esses downloads, informe o mesmo diretório e `--reuse-sources`:

```sh
mise exec -- cargo run --release -- --output ./runs/minha-coleta --reuse-sources
```

O loader só aceita arquivos `sources/<arquivo>` (caminho absoluto, `..`, subpasta ou outra pasta no `download-control.json` são erro), confere o tamanho contra o teto da fonte e valida o SHA-256 antes de reutilizar cada fonte; nas entradas antigas, só com SHA-1 e sem `url`, valida o SHA-1, sem regravar o controle. Se um arquivo preservado tiver sido alterado, o catálogo correspondente falha em vez de usar esse arquivo silenciosamente; os demais continuam. Links simbólicos dentro de `sources/` são aceitos (a validação do nome é léxica). O hash detecta corrupção e truncamento, não adulteração por quem pode escrever na pasta de saída: ela é uma premissa de confiança, e o `manifest.json` publicado leva o SHA-256 de cada fonte para quem consome conferir.

Downloads interrompidos por falhas de conexão, corpo incompleto ou HTTP 408/429/500/502/503/504 são repetidos até quatro tentativas, com intervalos de 1, 2 e 4 segundos. Cada tentativa reinicia a transferência e descarta o arquivo parcial; somente downloads completos entram no controle. Erros permanentes, como HTTP 404 ou falta de permissão de escrita, não recebem essas tentativas.

Uma falha de download, normalização ou gravação de um catálogo não interrompe os demais. O `manifest.json` é gravado ao final e inclui `catalog_errors`, um objeto com os erros por catálogo, somente quando houver falhas. As contagens do catálogo que falhou são omitidas; lotes existentes ou parciais desse catálogo não devem ser considerados uma geração concluída. SIGTAP, TUSS e CID-10 são processados como uma etapa conjunta, pois compartilham fontes e cruzamentos.

A execução termina com código diferente de zero **depois de processar todos os catálogos**, se algum falhar. Para retomar aproveitando as fontes completas, execute novamente com o mesmo `--output` e `--reuse-sources`. A Portaria 344 é a primeira etapa: as listas são obtidas uma única vez e reutilizadas em memória por medicamentos, DCB e os medicamentos clínicos e notificados. Se a Portaria 344 falhar (fonte, normalização ou gravação), esses quatro catálogos também falham, cada um com o seu erro em `catalog_errors` e sem nova tentativa na mesma coleta, e os demais catálogos seguem; as falhas transitórias de download já são repetidas pelo próprio download. Medicamentos clínicos também falha se medicamentos ou DCB falharem, e medicamentos notificados, se medicamentos falhar (o DCB não conta). Com `--catalog medicines`, `--catalog dcb`, `--catalog clinical_medicines` ou `--catalog clinical_notified_medicines`, as dependências são obtidas sem gravar os lotes dos outros catálogos.

## Medicamentos: identificador, situação e apresentações

O catálogo `medicines` (ADR 0006) lê só a consulta da Anvisa e a lista PMC da CMED. A consulta tem uma linha por apresentação do registro, e o catálogo tem um item por produto.

**Identificador.** `source_identifier` é, nesta ordem, `registration:<NU_REGISTRO_PRODUTO>`, `notification:<CO_SEQ_NOTIFICACAO>` (notificados sem registro) ou `process:<NU_PROCESSO>` (notificados sem registro e sem número de notificação: em 2026-11-11, 107 produtos como oxigênio medicinal e radiofármacos, 104 ativos). Os números ficam como estão na fonte, sem tirar nem acrescentar zeros. **`regulatory_identifier` mudou de significado:** antes era o número do processo da fonte aberta (ou, sem ele, o do registro); agora é o número do identificador novo (o registro, nos registrados). Quem usava o campo como processo deve usar `process_number`, que traz o `NU_PROCESSO` (ou `null`); `authorization_type` traz `REGISTRADO` ou `NOTIFICADO`. Um produto sem registro, notificação nem processo é descartado e contado no log (nenhum em 2026-11-11). Um identificador cujas linhas tenham mais de um `CO_SEQ_PRODUTO` continua sendo um item, e o log o conta (nenhum em 2026-11-11).

**`notified_product`** (campo aditivo, ADR 0008): o `DS_PRODUTO_NOTIFICADO` da primeira linha ativa, sem espaços nas pontas, ou `null` (nenhum registrado nem `process:` tem; os 6.858 `notification:` ativos têm, com 808 textos distintos e o maior com 352 bytes). É o produto da notificação (`CINA 1C`, `ÓLEO MINERAL 100% C`) e a única forma de o texto chegar ao catálogo dos notificados clínicos.

**Migração do formato antigo** (base de 2026-11-11, 43.665 itens; ADR 0006, decisão 5):

| Identificador antigo | Novo | Como conciliar | Itens |
|---|---|---|---:|
| `process:<P>` de um produto registrado (o antigo tirava os zeros à esquerda de `P`) | `registration:<NU_REGISTRO_PRODUTO>` | `process_number` do item novo é `P`; o item antigo não tinha `process_number` | 32.880 |
| `process:<P>` de um notificado sem número de notificação | `process:<NU_PROCESSO>` | o mesmo identificador | 107 |
| `process:<P>` de um notificado que passe a ter número de notificação | `notification:<CO_SEQ_NOTIFICACAO>` | `process_number` do item novo é `P` | 0 |
| `sequence:<S>:<nome>:<empresa>:<categoria>` | `notification:<S>` | `S` é o `CO_SEQ_NOTIFICACAO` (igual ao `CO_SEQ_PRODUTO` nas 21.404 linhas sem processo nem registro); some o sufixo; **não é 1:1**: 3 `notification:` (29115, 46412, 53701) recebem 2 `sequence:` antigos cada, o mesmo produto com duas categorias (10.678 antigos, 10.675 novos) | 10.678 |
| `registration:<N>` (só de produto sem processo) | `registration:<N>` | o mesmo número | 0 |

Preço (mesma migração):

| Antes | Agora | Como converter |
|---|---|---|
| `maximum_price`: decimal em reais, o PF 18% da tabela da Anvisa (ex.: `12.34`) | sem equivalente; o PF não é publicado | não há conversão: é outro preço |
| (não existia) `pmc.<chave>`: o PMC da lista CMED | inteiro em centavos (R$ 1.927,21 é `192721`) | reais = valor / 100 |

Os zeros à esquerda passam a ser mantidos: nenhum `NU_PROCESSO` os tem em 2026-11-11, e 2 registros, ambos inativos, têm. A reconciliação por `process_number` só existe para os ativos: o `inactive.json` traz só o identificador novo.

**Só ativos.** Um produto é ativo quando pelo menos uma das suas linhas tem `VALIDADE_SITUACAO` `Ativo`; só ele entra no catálogo, com todos os campos, apresentações e preços. Os campos escalares (nome, empresa, categoria, substâncias) vêm da primeira linha ativa, e os conjuntos (formas, restrições, tarjas, sinônimos, substâncias que classificam na Portaria 344, classes) reúnem só as linhas ativas: a linha de uma situação que acabou não empresta nada ao produto ativo (em 2026-11-11 isso não muda nenhum item). **`medicines/inactive.json`** é um array JSON, ordenado e sem repetição, com o `source_identifier` (`registration:…`, `notification:…` ou `process:…`) de cada produto inativo: só o índice, para o consumidor tratar a desativação, sem nome, empresa, preço nem cruzamento. O manifesto traz `counts.medicines_inactive`. Só a etapa `medicines` grava o arquivo (`--catalog clinical_medicines` isolado não o grava).

**Apresentações e preços.** Cada linha da lista PMC é uma apresentação, ligada ao produto ativo por igualdade exata entre os 9 primeiros dígitos do `REGISTRO` (13 dígitos) e o `NU_REGISTRO_PRODUTO`. Não há junção por prefixo, e um registro de tamanho diferente de 9 (22 em 2026-11-11, todos inativos, como `15`) não é completado com zeros nem recebe apresentação. Linhas da lista com `REGISTRO` que não tenha 13 dígitos (uma, `-`) são ignoradas e contadas no log. Notificados e produtos com `process:` não têm apresentação. Como a lista é mensal e a consulta é diária, um registro novo pode ficar sem apresentação até a próxima lista. Cada apresentação traz `registration_number`, `ggrem`, `ean` e `additional_eans` (`EAN 2` e `EAN 3`; o marcador `-` vira ausência), `description`, `expanded_description`, `concentration` e `physical_form` (o expansor de descrições, sem mudança), `active_ingredient`, `hospital_restricted` e `icms_exempt` (`Sim` é `true`, `Não` é `false`, outro valor é `null`) e `pmc`. `hospital_restricted` tinha o texto cru da tabela de preços (`"S"`, `"N"` ou `""`) e agora é booleano ou `null`; no catálogo clínico já era.

**`pmc`** (campo novo de preço, o preço máximo ao consumidor; o `maximum_price`, que era o PF 18% da tabela de preços da Anvisa, saiu sem equivalente) é um objeto com o preço máximo ao consumidor em todas as alíquotas da lista, **em centavos, como inteiro** (R$ 1.927,21 é `192721`; para ter reais, divida por 100): `without_taxes`, `icms_0`, `icms_12`, `icms_12_alc`, `icms_17`, `icms_17_alc`, `icms_17_5`, `icms_17_5_alc`, `icms_18`, `icms_18_alc`, `icms_19`, `icms_19_alc`, `icms_19_5`, `icms_19_5_alc`, `icms_20`, `icms_20_alc`, `icms_20_5`, `icms_20_5_alc`, `icms_21`, `icms_21_alc`, `icms_22`, `icms_22_alc`, `icms_22_5`, `icms_22_5_alc`, `icms_23` e `icms_23_alc` (`alc` é a Área de Livre Comércio). As chaves saem em ordem alfabética, como em todo JSON do projeto. O valor é um inteiro em centavos ou `null`. O texto é lido no formato brasileiro (`9211,18`, `1.234,56`) e convertido direto para inteiro, sem número de ponto flutuante: a parte inteira (o ponto só vale como separador de milhar, em grupos de três, nunca como decimal: `54.23` não é preço) vezes 100, mais os centavos. Sem casas decimais, são reais inteiros (`12` é `1200`); com uma casa, décimos de real (`1,5` é `150`); com duas, os centavos (`1,05` é `105`); com mais de duas, não é preço (`1,234`). O asterisco final das apresentações isentas de ICMS é retirado. É preço o valor entre R$ 0 e R$ 50 milhões (`5000000000` centavos; o maior da lista é R$ 4.436.063,11, `443606311`). Exemplo: a célula `1927,21` sai `192721`. `null` quando a célula está vazia; todo outro valor que não seja preço (texto fora do formato, com mais de duas casas decimais, não finito, negativo, acima do teto) vira `null` e entra no aviso agregado do log, com a contagem e até 10 exemplos (nenhum em 2026-11-09). As apresentações de uso hospitalar não têm PMC (nota iii da lista): o objeto tem as 26 chaves, todas `null` (3.791 apresentações de produtos ativos em 2026-11-09). Não se publica o PF.

## Listas da Portaria 344 nos medicamentos

Cada medicamento inclui `portaria_344_lists`, um array ordenado de códigos como `["A2"]` ou `["C1", "C5"]`. A classificação usa as mesmas listas da fonte baixada que geram os lotes em `portaria-344/lists/`.

Primeiro são consideradas as restrições regulatórias do tipo `P` e sua descrição: quando o tipo de receita identifica uma única lista, ela é usada diretamente. Se a receita não identificar uma lista ou corresponder a várias (como a notificação A), a busca usa as substâncias de todas as linhas de consulta do produto. Sem substâncias na consulta, a lista não é determinada.

A comparação ignora diferenças de caixa, acentos e pontuação, considera nomes alternativos da lista e aceita o nome da substância dentro de um composto, como `cloridrato de tramadol`, quando o adendo da lista inclui essas formas. Os limites entre palavras evitam confundir nomes como `metadona` e `levometadona`. Adendos de padrões analíticos não autorizam essa inclusão para medicamentos; nomes explicitamente listados e exceções identificáveis têm precedência. Regras condicionais de dose, concentração ou uso não são calculadas a partir do nome da substância.

A regra de casamento é a mesma do catálogo DCB: além da igualdade, vale a equivalência de N-óxido (`óxido de codeína` é A1), a soma das listas nos derivados (só o par de N-óxido curado, A1 `N-oxicodeína` sobre A2 `codeína`, prevalece sobre a base) e a grafia `di-hidro` da DCB (a Portaria escreve `diidro`; `mesilato de di-hidroergotamina` é D1). Pró-fármacos e conjugados casam pelo nome-base, sem fonte da Anvisa que diga o contrário, e hidratos de nomes listados em listas sem adendo de sais não recebem a lista. A seção "Listas da Portaria 344 no DCB" traz os exemplos, a proveniência e as limitações.

Sem restrição do tipo `P` ou sem correspondência suficiente, o campo é `[]`; esse valor indica que a lista não foi determinada pelo cruzamento. Os demais campos dos medicamentos e os formatos dos arquivos de controle são preservados.

## Classes terapêuticas

O campo `therapeutic_classes` vem da consulta: os códigos da coluna `CO_CATEGORIA_PRODUTO` (separados por vírgula quando o produto tem mais de uma classe) das linhas ativas do produto são decodificados por `references/anvisa/classe_terapeutica.json` (a coleta de `medicines` e de `clinical_medicines` exige esse arquivo na pasta `references/` que acompanha o executável), como `ANTIDIABETICOS` ou `ANTILIPEMICOS`. Todas as classes de um código multivalorado entram, sem duplicatas e em ordem. Um código que não está na referência (`A02` e `L01AA` em 2026-11-11, em 2 produtos ativos) sai como veio da fonte, sem inferência, e o log conta os códigos e os produtos. Notificados e produtos sem código ficam com `[]`. A classe terapêutica da lista da CMED não é usada. Em 2026-11-11 o resultado é igual ao texto `CLASSE_TERAPEUTICA` dos dados abertos nos 32.878 registros que os dois arquivos têm em comum (654 com código multivalorado).

## Tipos de receita do SNCR

O medicamento inclui `sncr_prescription_types`, um array ordenado com os tipos determinados: `NRA`, `NRB`, `NRB2`, `NRR`, `NRT`, `RCE` e `RET`. Restrições específicas do tipo `P` têm prioridade sobre o enquadramento geral da lista, preservando casos como A2 com RCE. Retenção informada sem vínculo com a Portaria 344 gera `RET`, não `RCE`.

O cruzamento distingue talidomida (`NRT`) dos demais C3 e exige evidência de uso sistêmico para C2 (`NRR`). Formas tópicas de C2/C5 não recebem esses tipos. As exceções nominais de B1, como fenobarbital, usam RCE. Quando a restrição não resolve um adendo dependente de dose ou formulação, o catálogo deixa o tipo indeterminado; não usa o volume da embalagem como dose. C3 fora de talidomida e listas de precursores/proibição não geram um dos sete tipos automaticamente.

O catálogo [Medicamentos clínicos agrupados](#medicamentos-clínicos-agrupados) sugere o tipo por medicamento a partir do cadastro e usa a Portaria 344 como desempate e reserva; a regra acima, de `medicines`, não muda.

`[]` significa que nenhum desses tipos foi determinado; não significa dispensa de prescrição. As listas, restrições e descrições originais continuam disponíveis para conferência. A fundamentação e as exceções estão em [pesquisa sobre o SNCR](docs/research/sncr-prescription-types.md).

## Descrições de apresentações

As descrições de apresentações usam o [Vocabulário Controlado da Anvisa](https://www.gov.br/anvisa/pt-br/centraisdeconteudo/publicacoes/medicamentos/publicacoes-sobre-medicamentos/vocabulario-controlado.pdf/@@display-file/file) para expandir formas farmacêuticas, vias de administração e embalagens. Siglas sem correspondência nesse vocabulário permanecem como vieram da fonte.

Cada apresentação também inclui `concentration` e `physical_form`. A concentração mantém o texto e as unidades da fonte, inclusive associações (`600 MG + 200 UI`), razões (`50 MCG/ML`), percentuais e decimais com vírgula. A forma é extraída dos códigos conhecidos no início da apresentação, após a concentração, incluindo a via quando reconhecida; embalagens e acessórios são excluídos. Exemplo: `50 MCG/ML SOL INJ CX 5 AMP X 10 ML` gera `concentration: "50 MCG/ML"` e `physical_form: "Solução Injetável"`.

Campos não identificados recebem `null`. Códigos sem correspondência oficial, como `COMP`, não ganham expansão presumida. `description`, `expanded_description` e o campo `physical_forms` do produto são preservados. A concentração não é convertida em dose, nem associada por posição a uma substância.

## Tetos das fontes externas

Toda fonte externa é medida antes de ser materializada em memória (ADR 0005, `src/source_limits.rs`). Os tetos de unidades (linhas, colunas, células) não bastam sozinhos: texto copiado por unidade é o que enche a memória. Por isso cada leitor também tem um **orçamento de bytes materializados**, cobrado antes de alocar. A fonte que passa de um teto falha sozinha, sem nova tentativa e sem deixar arquivo parcial nem entrada no `download-control.json`, com uma mensagem como `Fonte dcb: colunas da planilha excede o teto (16384 > 256); os tetos ficam em src/source_limits.rs`. Os tetos são fixos no código, sem opção de linha de comando, e cada constante documenta o que foi medido (2026-11-11; a planilha DCB, em 2026-11-30; os arquivos de medicamentos também em 2026-12-04) separado do teto. A folga sobre a fonte real é de pelo menos cerca de 4,5 vezes, **exceto o teto de bytes dos dois arquivos de medicamentos (a consulta e a lista PMC), que é 2 vezes o tamanho de referência, o orçamento de bytes materializados da consulta (4× o teto), e os tetos de forma da planilha da lista PMC, de 2,08 a 2,76 vezes o medido (4,9 vezes nas entradas do ZIP)** (abaixo). **O orçamento cobre a leitura (download, descompactação, decodificação e registros), não a normalização.** Na junção dos medicamentos, cada linha da lista PMC vira no máximo uma apresentação de um só produto, e o índice por registro é montado uma vez: a memória cresce linearmente com as linhas da lista, que estão sob os tetos da planilha e o teto de 256 apresentações por registro (ADR 0006, decisões 3 e 13; casos medidos abaixo). As cópias das tabelas do SIGTAP, que rodam depois da leitura, não estão sob o orçamento e ficam para a tarefa 2026-12-04-limites-normalizacao.

**Falha de uma fonte e dependentes.** O catálogo da fonte falha sozinho, mas não os que dependem dele: a Portaria 344 alimenta Medicamentos e DCB, e Portaria, Medicamentos e DCB alimentam os medicamentos clínicos; Portaria e Medicamentos alimentam os notificados. Um teto excedido na Portaria 344 derruba, portanto, `medicines`, `dcb`, `clinical_medicines` e `clinical_notified_medicines`; um teto excedido na consulta ou na lista PMC (ou a falta do seu link na página da CMED) derruba também os dois clínicos; um teto excedido na DCB derruba também `clinical_medicines`, e não os notificados. Cosméticos, cannabis, SIGTAP, MAPA e biomarcadores seguem.

**Quando um teto dispara (operador).** A mensagem vai para o `stderr` e para `catalog_errors` do `manifest.json`, com a fonte, o quê, o valor encontrado e o teto. Confira o SHA-256 e a `url` da fonte no `download-control.json` (ou no `manifest.json` de uma execução anterior): se o arquivo é o publicado e cresceu de verdade, abra uma nova versão do programa com o teto revisto em `src/source_limits.rs`; se não for, trate-o como fonte suspeita. `--reuse-sources` não contorna o teto: o arquivo preservado passa pelos mesmos tetos de bytes e de forma antes de ser lido.

**Bytes por fonte** (download, reutilização e exportação do MAPA):

| Fonte | Medido | Teto |
|---|---:|---:|
| `cosmetics` | 230,0 MB (2026-11-11) | 1 GiB |
| `medicines_consultation` (`TA_CONSULTA_MEDICAMENTOS.CSV`) | 115.190.840 B (referência, 2026-12-04) | 220 MiB (2× a referência) |
| `medicines_pmc` (`lista_pmc_<data>.xlsx` da CMED) | 12.844.990 B (referência, 2026-12-04; lista de 2026-11-09) | 25 MiB (2× a referência) |
| `sigtap`, `ans_tuss_sigtap`, `mapa_veterinary_pharmaceutical_products` | 2,2 / 1,1 / 1,3 MB (2026-11-11) | 64 MiB |
| `dcb` | 0,58 MB (2026-11-30) | 32 MiB |
| `portaria_344` | 0,37 MB (2026-11-11) | 2 MiB (a página é lida como HTML) |
| `cannabis` | 20 KB (2026-11-11) | 16 MiB |
| Páginas da DCB (coleção e item) | 127.781 e 119.645 B (2026-12-04) | 1 MiB |
| Página da CMED (de onde se descobre a lista PMC) | 467.203 B (2026-12-04) | 4 MiB |
| Listagem do GitHub, corpos do MAPA e de erro | 6.387 B (listagem) | 8 MiB |

**Medicamentos: 2× o tamanho de referência.** `TA_CONSULTA_MEDICAMENTOS` passou de cerca de 43,6 mil para cerca de 229,5 mil linhas entre 2026-09-30 e 2026-11-11, com os registros e apresentações distintos estáveis (cerca de 33 mil): a Anvisa deve corrigir o arquivo. Por decisão de 2026-12-04, o teto da consulta e o da lista PMC são o dobro do tamanho medido nesse dia (`Content-Length`), arredondado para cima em MiB. Os arquivos de 2026-11-11 (a consulta, 114.866.963 B) e a lista de 2026-11-09 (12.844.990 B) cabem. Acima do teto a fonte é recusada, com uma mensagem como `Fonte medicines_pmc: bytes declarados (Content-Length) excede o teto (26214401 > 26214400); o teto é 2× o tamanho de referência (12844990 bytes em 2026-12-04); os tetos ficam em src/source_limits.rs`. O valor é o declarado pelo servidor (`Content-Length`) ou, sem ele, "ao menos" o que já foi lido quando o corpo é cortado (a conferência é feita a cada bloco de 64 KiB). Para aceitar arquivos maiores é preciso uma nova versão, com a referência revista em `src/source_limits.rs`.

**ZIP e XLSX.** O tamanho é medido descompactando cada entrada sem guardá-la, nunca pelo tamanho declarado no cabeçalho (o `zip` não limita o deflate pelo tamanho declarado):

| Preset | Entradas | Por entrada | Total |
|---|---:|---:|---:|
| ZIP do SIGTAP e da ANS | 1.000 (real 87) | 256 MiB (real 17,6 MB) | 512 MiB (real 34,2 MB) |
| XLSX (DCB, MAPA, ANS) | 1.000 (real 22) | 32 MiB (real 4,15 MB) | 64 MiB (real 11,5 MB) |
| XLSX da lista PMC da CMED | 64 (real 13) | 160 MiB para uma aba (real 70.257.049 B, `sheet2.xml`) | 192 MiB (real 79.194.524 B) |

Um ZIP sem `xl/workbook.xml` (um ODS, por exemplo) falha com "formato não suportado (esperado XLSX)". As entradas de um XLSX são classificadas pelo nome como o calamine as procura (`\` como `/`, minúsculas ASCII): uma aba (`xl/worksheets/sheet<n>.xml`) tem o teto de uma entrada; o `sharedStrings.xml`, que o leitor carrega inteiro ao abrir a planilha, tem teto próprio, também medido descompactando, **em qualquer pasta e grafia do nome**: 32 MiB nas planilhas comuns e 20 MiB na lista PMC (real 8.891.810 B); qualquer outra parte (`workbook.xml`, `styles.xml`, relações, desenhos) tem 32 MiB nas planilhas comuns (a maior real é 2,7 MB, num desenho da ANS) e 4 MiB na lista PMC (a maior real são 10.525 B, 399×; uma parte hostil de 31 MB custava até 157 MB de memória antes do teto). Entradas cujos nomes só diferem por caixa ou barra recusam a planilha, e os elementos `sheet` declarados em todo `workbook.xml` são contados antes da abertura: no máximo 64 nas planilhas comuns e 4 na lista PMC (real 2), porque o calamine aloca um registro por elemento antes de qualquer limite.

**Planilhas**, lidas célula a célula, por aba, com orçamentos por pasta de trabalho. Limites: 64 abas; 250.000 linhas e 256 colunas na caixa das células usadas; 1.000.000 de linhas × colunas (a alocação densa custa cerca de 32 bytes por posição); 2.000.000 de células não vazias; 32.767 caracteres por célula; 64 MiB de texto, contando cada referência a uma shared string (a leitura a copia) e, no MAPA, as chaves copiadas para cada linha. Medido: 2, 5 e 1 abas na DCB, na ANS e no MAPA; caixa de até 103.220 posições e 103.220 células não vazias; texto de até 5,02 MB no MAPA (mais 1,9 MB de chaves), 1,64 MB na ANS e 1,36 MB na DCB. A caixa é medida pelas posições reais das células, e não pela tag `<dimension>`, que pode mentir. **A lista PMC da CMED** é maior e tem limites próprios (`CMED_PMC_WORKBOOK`), de 2,08 a 2,76 vezes o que ela mede (lista de 2026-11-09, aba `Lista PMC`): 4 abas declaradas (real 2), 60.000 linhas (real 26.695, 2,25×), 160 colunas (real 74, 2,16×), 4.500.000 posições (real 1.975.430, 2,28×), 4.000.000 de células não vazias (real 1.922.172, 2,08×) e 40 MiB de texto (real 15.173.908 B, 2,76×); o teto de bytes do arquivo, de 2×, dispara primeiro num crescimento proporcional. Só a aba de nome exato `Lista PMC` é lida; a aba `Cabeçalho`, com as notas, não. A lista também é recusada com menos de 10.000 apresentações (tem 26.693: uma lista vazia ou cortada publicaria todos os produtos sem preço) e com mais de 256 apresentações em um registro (os 9 primeiros dígitos do `REGISTRO`; o máximo real é 57, a mediana 2; 4,49×). **Casos medidos da normalização** (`--release`, `--catalog clinical_medicines`, consulta de 2026-11-11): a lista real usa 680 MiB de pico; listas sintéticas de 234 registros ativos com 256 apresentações (59.904 linhas, perto do limite de linhas) usam 884 MiB com a mesma descrição em todas as linhas, 1.094 MiB com uma descrição diferente em cada uma e 1.218 MiB (1,8×, o maior medido) com 500 caracteres a mais em cada descrição; com 220 linhas completas por registro (51.480 linhas) e descrições diferentes, 974 MiB. Antes do teto por registro, 59.999 linhas num só registro custavam cerca de 2,0 GB, e agora esse arquivo é recusado em 0,6 s. O custo é linear nas apresentações (cerca de 15 KB cada) e limitado pelos tetos de linhas, de texto e de células, mas é uma medida, não uma prova: a normalização não tem orçamento de bytes próprio. Esses números são do catálogo clínico anterior ao ADR 0007. O catálogo clínico atual copia a marca e o fabricante em cada oferta, e por isso um registro com `name` ou `manufacturer` acima de 1 KiB (1.024 bytes) recusa o catálogo `clinical_medicines` (os maiores reais têm 173 e 118 bytes); com o formato novo e os tetos, o pico das sondas do ciclo 2 foi 1.655 MiB (1,62 GiB, 2,4 vezes a lista real) com 357 MB de saída (53.760 ofertas, marca e fabricante de 1.024 bytes e 500 caracteres a mais em cada descrição), e o maior pico medido depois, com o teto global, é 2,13 GiB com o catálogo aceito e pelo menos 2,9 GiB até a recusa; o catálogo clínico tem ainda um teto global de 400 MB de saída (ADR 0007, decisão 12), que recusa os casos acima dele (470 MB com concentrações longas, 602 a 764 MB com valores de 1 KiB, e os de mais de 1 GB das sondas de formas atribuídas pela lista PMC e de `reference` e `regulatory_category` grandes), e um registro com mais de 32 formas distintas ou um caractere de controle em marca ou fabricante também recusa o catálogo, e uma lista de 20 registros × 256 apresentações com nome e fabricante de 100.000 bytes, que antes gerava 1.020 MB e 2,5 GiB de pico, é recusada em 12,6 s.

**CSV de medicamentos e cannabis.** Uma pré-passada com `csv-core` (o mesmo analisador do leitor, sobre os mesmos bytes) conta registros e campos sem alocar: `\n`, `\r` e `\r\n` terminam registros, e aspas valem como no leitor. Limites: 512 campos por registro (o cabeçalho incluído), 16 KiB de cabeçalho e 100.000.000 de registros × colunas; medido: 45 colunas, 750 B de cabeçalho e 10.329.300 células (a consulta, com 229.540 registros). As linhas guardam o registro e um índice do cabeçalho compartilhado por todas, e o orçamento de bytes materializados é **4 vezes o teto de bytes da fonte**: 880 MiB (consulta) e 64 MiB (cannabis). A estimativa (texto decodificado duas vezes, 160 B por registro, 8 B por campo) da consulta de 2026-11-11 é 350 MB (63 KB a cannabis), 2,6 vezes abaixo do orçamento; um arquivo de até 2× o tamanho de referência, com a mesma forma, cabe, com folga de apenas 1,32 vez (se a forma mudar, o orçamento dispara antes do teto de bytes, com a mensagem `bytes materializados (estimativa)`, que não cita a regra 2×). Cosméticos (lidos em streaming): 64 KiB por linha, 10.000.000 de linhas e 512 colunas; medido: 401 B na maior linha, 1.215.965 linhas e 34 colunas.

**Cabeçalho dos CSVs.** O código guarda só o SHA-256 da linha de cabeçalho de cada fonte CSV (`CSV_HEADER_SHA256`, em `src/source_limits.rs`): `medicines_consultation`, `cannabis`, `cosmetics` e os 41 layouts (`*_layout.txt`) do ZIP do SIGTAP, que têm o mesmo cabeçalho. O hash é do texto da linha já decodificado (Windows-1252; os layouts, UTF-8), sem um BOM inicial e sem o terminador (a linha vai até o primeiro `\r` ou `\n`), sem nenhuma outra normalização. Se o hash difere (coluna renomeada, removida, reordenada ou acrescentada), a fonte é recusada e o catálogo falha com `Fonte medicines_consultation: cabeçalho do CSV diferente do esperado (SHA-256 esperado …, encontrado …); a fonte foi recusada. Revise o código que lê esta fonte para o novo cabeçalho e atualize o hash em src/source_limits.rs (CSV_HEADER_SHA256)`. **Operador:** revise o código que lê a fonte e só depois atualize o hash. Para calcular o valor de um arquivo da Anvisa: `head -n1 arquivo.csv | tr -d '\r\n' | iconv -f cp1252 -t utf-8 | sha256sum`; de um layout do SIGTAP: `unzip -p tabela.zip tb_cid_layout.txt | head -n1 | tr -d '\r\n' | sha256sum`. Os hashes vêm das fontes de 2026-09-30 e de 2026-11-11, de cabeçalho idêntico. Ficam de fora as tabelas `tb_*.txt` do SIGTAP (largura fixa, sem cabeçalho), as partições temporárias dos cosméticos e o XLSX da ANS (não é CSV). A regra não detecta linhas duplicadas. Os testes de integração usam a linha real de cada CSV em `tests/fixtures/csv_headers/` (dado de teste).

**Cabeçalho da lista PMC.** A planilha tem a sua tabela de hashes (`SHEET_HEADER_SHA256`, em `src/source_limits.rs`). O cabeçalho é a primeira linha, entre as 32 primeiras da aba `Lista PMC`, cuja coluna A é `SUBSTÂNCIA` (na lista de 2026-11-09, a linha 1). O hash é o SHA-256 das células da linha, da coluna A até a última não vazia, cada uma como o texto lido, unidas por tabulação (U+0009), em UTF-8, sem nenhuma normalização: o U+00A0 no fim de `DESTINAÇÃO COMERCIAL` e os dois espaços de `PMC 12 %  ALC` contam. **Uma exceção declarada:** a coluna `COMERCIALIZAÇÃO <ano>` (`COMERCIALIZAÇÃO 2025` na lista de 2026-11-09, mesmo depois de o ano virar) entra no hash como `COMERCIALIZAÇÃO <ano>` quando a célula é, inteira, `COMERCIALIZAÇÃO ` e exatamente 4 dígitos (`SHEET_HEADER_VARIABLE_CELLS`, só para a lista PMC); outra grafia (inclusive o texto `COMERCIALIZAÇÃO <ano>` escrito de fato), outra posição ou uma segunda coluna assim recusam a fonte. O ano lido vai para o log. Portanto a virada do ano não derruba `medicines` nem `clinical_medicines`. Hash diferente recusa a fonte e derruba os dois, com `Fonte medicines_pmc: cabeçalho da planilha diferente do esperado (SHA-256 esperado …, encontrado …); a fonte foi recusada. Revise o código que lê esta fonte para o novo cabeçalho e atualize o hash em src/source_limits.rs (SHEET_HEADER_SHA256)`.

**Operador: a lista PMC foi recusada pelo cabeçalho** (uma coluna foi renomeada, removida, reordenada ou acrescentada; o ano não é a causa). Passos:

1. Compare o cabeçalho novo com `tests/fixtures/sheet_headers/medicines_pmc.txt` (a linha real de 2026-11-09, com `COMERCIALIZAÇÃO 2025`) e veja o que mudou. O hash encontrado vem na mensagem.
2. Confira em `src/cmed.rs` que as colunas lidas (`REGISTRO`, `CÓDIGO GGREM`, `EAN 1` a `3`, `APRESENTAÇÃO`, `SUBSTÂNCIA`, as 26 colunas `PMC`, `RESTRIÇÃO HOSPITALAR` e `ICMS 0%`) seguem com o mesmo nome e significado, e ajuste o leitor se não.
3. Troque a fixture pela linha nova. Se o nome da coluna do ano mudou de forma (deixou de ser `COMERCIALIZAÇÃO` + espaço + 4 dígitos), ajuste `SHEET_HEADER_VARIABLE_CELLS`.
4. Grave em `SHEET_HEADER_SHA256` o hash que o programa encontrou (já com a célula do ano substituída) e atualize o mesmo valor no teste `the_header_fixture_is_the_one_the_code_records`, de `src/cmed.rs`.
5. Rode `mise exec -- cargo test --locked` e o teste com a lista real: `CATALOGO_CMED_PMC=<lista.xlsx> mise exec -- cargo test --release -- --ignored --nocapture pmc_list` (imprime as margens contra os tetos).
6. Publique uma nova versão do programa: o hash mora no código, e só o binário novo lê a lista nova. Há um hash por fonte: as listas já preservadas com o cabeçalho antigo deixam de valer para o binário novo e precisam ser baixadas de novo.
7. A lista que foi baixada e recusada fica em `sources/`, fora do `download-control.json` (o programa a retira do controle, para que `--reuse-sources` não a encontre como a mais nova): o `--reuse-sources` seguinte usa a última lista aceita, ou baixa de novo se não houver. O arquivo recusado pode ser apagado depois da conferência.

O programa não publica a coluna do ano. A linha real do cabeçalho está em `tests/fixtures/sheet_headers/medicines_pmc.txt` (dado de teste).

**Testes com as fontes reais.** Alguns testes só rodam sob demanda (`#[ignore]`), com arquivos preservados: `CATALOGO_REAL_SOURCES=<pasta de sources/>` (leitor protegido contra o calamine, cabeçalhos e CSV de medicamentos), `CATALOGO_CMED_PMC=<lista_pmc_*.xlsx>` (a lista PMC contra os tetos e o hash; imprime as margens), `CATALOGO_CMED_PAGE=<precos.html>` (a página da CMED salva, com o link da lista) e `CATALOGO_PORTARIA_PAGES=<caminhos separados por :>` (blocos da Portaria). Rode, por exemplo, `mise exec -- cargo test --release -- --ignored --nocapture <nome>`.

**SIGTAP.** O layout de cada tabela tem teto de 64 KiB (medido 551 B) e 64 colunas (medido 16), conferido enquanto é lido. Cada coluna precisa de `1 ≤ Inicio ≤ Fim ≤ 32.768` (medido: `Fim` até 4.154) e as colunas não podem se sobrepor. As tabelas somam até 20.000.000 de linhas × colunas (medido 1.454.861 em 41 tabelas) e a estimativa de memória delas, até 1 GiB (medido: cerca de 172 MB).

**HTML.** O parse das páginas da DCB e da Portaria é feito em pedaços de 16 KiB com prazo de 10 s por página (o parser do HTML não é linear no aninhamento dos elementos: 200 KB de `<div>` dentro de `<div>` levam segundos). As páginas reais levam de 2 a 13 ms em release. Na Portaria, o texto de cada `p` e `tr` inclui toda a subárvore, então elementos aninhados repetiam o mesmo texto por nível (200 KB de tabelas aninhadas levavam 167 MB e 3,9 s): o aninhamento de `p`/`tr` tem teto de 16 elementos (medido 2) e o texto dos blocos, um orçamento de 16 MiB (medido 199.412 B), cobrado texto a texto antes de juntá-lo. Os blocos das Portarias reais são idênticos aos de antes.

**Memória medida.** Com as fontes de 2026-11-11, o pico de RSS da etapa de medicamentos (`/usr/bin/time -v`, `--reuse-sources --catalog medicines`) caiu de 2,23 GiB (2.341.764 KB, antes do orçamento de bytes e do cabeçalho compartilhado, cerca de 150 bytes por célula) para 0,77 GiB (808.376 KB); com a consulta e a lista PMC de 2026-11-09 (ADR 0006), é 0,66 GiB (696.204 KB; 11 a 13 s, medido em 2026-12-04), contra 790 MiB (809.044 KB, 38 s) do binário anterior medido na mesma máquina. O catálogo DCB isolado usa cerca de 37 MB.

**Premissa da pasta de saída.** A pasta de saída (`sources/`, `download-control.json`) é uma premissa de confiança. O SHA-256 detecta corrupção e truncamento, não adulteração por quem pode escrever nela; quem consome os lotes confere o SHA-256 publicado no `manifest.json`.

**Endereços aceitos.** Os links da DCB (coleção, item e planilha) só valem em `https://bibliotecadigital.anvisa.gov.br`, o link da lista PMC (descoberto na página da CMED, `https://www.gov.br/anvisa/pt-br/assuntos/medicamentos/cmed/precos`) só em `https://www.gov.br`, na pasta `/anvisa/pt-br/assuntos/medicamentos/cmed/precos/` (entre os links `lista_pmc_<8 dígitos>_<dígitos>.xlsx` da página vale o de data e carimbo maiores, com a data de calendário e não futura; a lista PMVG não casa; um link de outro endereço, de outra pasta ou de data inválida é ignorado e contado no log, sem derrubar a descoberta) e o `download_url` do SIGTAP só em `https://raw.githubusercontent.com`, o único host que a API de conteúdos do GitHub devolveu para o repositório em 2026-12-04. Redirecionamentos só são seguidos para `https`, no mesmo host e porta do endereço pedido (até 10); qualquer outro é erro do catálogo, sem nova tentativa. O `download-control.json` e o `manifest.json` registram o URL final da resposta. Em 2026-12-04 nenhuma fonte fixa redirecionava (o MAPA não foi conferido).

## Memória e processamento de cosméticos

A coleta libera as fontes que já não são necessárias. Downloads e validação de hashes leem e gravam os arquivos em blocos; a normalização de cosméticos lê e decodifica uma linha por vez. As fontes brutas continuam preservadas em `sources/`, com os mesmos campos de controle e validação SHA-256 (SHA-1 nas entradas antigas) para reutilização.

Os cosméticos usam 32 partições CSV temporárias, agrupadas pelo número de processo. Cada partição é deduplicada separadamente, mantendo a validação de registros conflitantes e a precedência da situação inativa. Os registros em memória usam campos compactos e compartilham nomes de fabricantes. Os lotes finais continuam separados em `ativo/` e `inativos/`, com numeração contínua por pasta. A ordem dos cosméticos nos lotes pode variar entre execuções.

As partições são criadas no diretório da coleta e removidas ao terminar, inclusive nos erros tratados. Esse processamento usa espaço temporário em disco; uma interrupção abrupta do processo pode deixar a pasta `.cosmetics-partitions-*`, sem alterar as fontes brutas.

### Medir alterações

O script de benchmark requer Python 3 e Linux com `/proc`. Compile antes da medição para excluir o tempo de compilação:

```sh
mise exec -- cargo build --release --locked
python3 scripts/benchmark_memory.py \
  --binary target/release/catalogo-saude \
  --source-run runs/minha-coleta \
  --output runs/benchmark-memoria \
  --label referencia
```

Após uma alteração, recompile e repita com outro nome, comparando com a referência:

```sh
python3 scripts/benchmark_memory.py \
  --binary target/release/catalogo-saude \
  --source-run runs/minha-coleta \
  --output runs/benchmark-memoria \
  --label alteracao \
  --baseline runs/benchmark-memoria/referencia.json
```

O script usa as mesmas fontes preservadas e lotes de 1.000 registros. Registra tempo externo, pico RSS do processo e amostras de memória por etapa, além de arquivar o binário e os logs. A comparação verifica hashes das fontes, contagens e uma assinatura SHA-256 do conteúdo JSON de todos os registros ordenados por assinatura; diferenças apenas na ordem dos lotes não afetam a verificação. A cópia preparatória das fontes e a verificação dos JSONs ficam fora do tempo medido. Os dados finais de cada medição ficam em `work/`, que é reprocessado a cada versão.

## Fontes

- [Consultas de produtos da Anvisa](https://dados.anvisa.gov.br/dados/CONSULTAS/PRODUTOS/)
- [Preços de medicamentos da CMED (lista PMC)](https://www.gov.br/anvisa/pt-br/assuntos/medicamentos/cmed/precos)
- [Portaria SVS/MS nº 344/1998](https://anvisalegis.datalegis.net/)
- [Tabelas SIGTAP](https://github.com/RenatoKR/SIGTAP)
- [Tabelas TISS da ANS](https://www.gov.br/ans/pt-br/assuntos/prestadores/padrao-para-troca-de-informacao-de-saude-suplementar-tiss)
- [Produtos farmacêuticos veterinários do MAPA](https://mapa-indicadores.agricultura.gov.br/publico/extensions/Produtos_Farmaceuticos/Produtos_Farmaceuticos.html)

## Licença

Este projeto está disponível sob a licença [MIT](LICENSE).
