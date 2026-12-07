# 0008 — Catálogo clínico dos medicamentos notificados

- Status: Aceito (plano `plan-clinico-notificados.md` aprovado pelo humano em 2026-12-06, com as respostas 1 a 8 iguais à recomendação e, depois, o campo explícito `catalog`; os tetos dos ciclos 2 a 5 do `clinical_medicines`, decisões 11 a 13 do 0007, valem também para o catálogo novo).
- Data: 2026-12-06
- Tarefa: 2026-12-04-medicamentos-consulta-cmed (Parte 2, adendo dos notificados)
- Complementa: [0001](0001-dependencias-entre-catalogos-em-memoria.md) (etapa 5, consumidora nova; descartes movidos), [0003](0003-catalogo-medicamentos-clinicos-agrupados.md) (base nova `no_substance` no conjunto da decisão 4; nas decisões 6 a 8, a etapa clínica é a 4ª de 10, a projeção retida inclui as linhas notificadas e as listas da Portaria 344 e a projeção são descartadas depois da etapa 5, não da 4; o escopo da decisão 2 continua valendo para o `clinical_medicines`), [0006](0006-medicamentos-da-consulta-e-da-lista-pmc-cmed.md) (campo aditivo `notified_product` em `medicines`), [0007](0007-grupo-clinico-para-a-tela-de-prescricao.md) (o formato do grupo passa a ser o de dois catálogos; campos `catalog`, `free_entry` e `brands[].synonyms`). Não substitui nenhuma decisão.

## Contexto

O humano pediu (2026-12-06): "os notificados precisam aparecer na busca, e vai fica a cargo do médico informar embalagem e dose", e depois: "talvez um catalogo clinico separado, com estrutura de dados parecida, que a aplicação possa manter tudo em uma unica tabela".

Os medicamentos notificados (baixo risco, dinamizados, fitoterápicos notificados) não têm registro: em `medicines` são `notification:<CO_SEQ_NOTIFICACAO>`. Na consulta de 2026-11-11 são 6.858 ativos, nenhum com `SUBSTANCIAS_MEDICAMENTOS`, tarja, restrição, lista da Portaria 344 ou apresentação; a lista PMC da CMED liga só por registro, então nenhum tem oferta. Há também 3 `process:` notificados ativos sem princípio ativo nem texto do produto, radiofármacos (`Fluordopa (18F)` ×2, `Florbetabeno (18F)`); os dois `Fluordopa (18F)` têm restrições (`Adulto`, `Hospitalar` e, num, `Venda sob Prescrição Médica`), nenhuma que declare tipo de receita. O `clinical_medicines` (0003) agrupa só registros ativos com princípio ativo, e o humano decidiu que ele continua assim.

Toda linha de notificado traz `DS_PRODUTO_NOTIFICADO`, o produto da notificação (`ÓLEO MINERAL 100% C`, `CINA 1C`, `SIMETICONA 75 MG/ML (EMULSÃO ORAL) C`): 808 textos distintos, maior 352 bytes. O nome comercial não serve para agrupar: 2.817 notificados se chamam `N?O DECLARADO`, 24 `teste`, 232 trazem entidades HTML.

## Decisão

1. **Catálogo próprio.** `clinical_notified_medicines` (valor de `--catalog`, contagem no manifesto), lotes em `clinical-notified-medicines/batch-*.json`, módulo `src/clinical_notified.rs`. O `clinical_medicines` mantém o escopo do 0003.
2. **Escopo.** Item de `medicines` ativo, com `authorization_type` `NOTIFICADO`, sem princípio ativo e com texto de agrupamento: `notified_product` não vazio ou, só para `process:` sem ele, o `name`. Um `notification:` sem texto fica fora e é contado no log. Notificado com princípio ativo continua no `clinical_medicines`. Em 2026-11-11: 6.861 itens (6.858 `notification:` e os 3 radiofármacos).
3. **Grupo = texto do produto + forma.** `key` = `notificado:` + `normalize_text(texto)` + `|` + forma canônica do 0003 (`NAO INFORMADA` sem forma). O texto não é interpretado (nem substância, nem concentração, nem forma). Nome comercial e texto do produto que normalizam igual, na mesma forma, caem no mesmo grupo. `name` = o texto como veio (sem espaços nas pontas) do primeiro registro na ordem do agrupamento; o título não entra na chave.
4. **`id` com prefixo do catálogo.** `cn-` + 16 hexadecimais do SHA-256 da `key` (o `clinical_medicines` segue com `cm-`). A verificação de duplicado de cada catálogo só enxerga o próprio catálogo, e numa execução isolada o outro nem existe: o prefixo garante, por construção, que nenhum `id` dos dois coincide numa tabela única. O namespace `notificado:` da `key` também impede `key` iguais. O prefixo identifica a origem da linha, e o campo `catalog` (decisão 6) a diz por extenso.
5. **Mesmo formato, mesmo código.** O grupo sai do mesmo `render` do 0007, pelas mesmas funções de `src/clinical.rs` (`assemble`, `group_facts`, `render`, `form_labels`, `check_name_sizes`); os dois catálogos têm o mesmo conjunto de campos, verificado por teste. As diferenças são regras sobre fatos do grupo, válidas nos dois catálogos:
   - grupo com título próprio: `name` = título; sem ele, o nome das substâncias (como no 0003);
   - `dcb_complete` é `false` quando o grupo não tem substância;
   - grupo sem substância cuja sugestão sai `none`/`no_rule` (nenhum voto declarado) publica a base `no_substance` no grupo, nas marcas, em `audit.portaria_rule` e nas regras das marcas: "sem substância para conferir a Portaria 344; o tipo de receita fica com o médico". `no_rule` afirmaria uma conferência que não houve. Com voto declarado no texto de restrição, vale a votação do 0003.
6. **Campos novos nos dois catálogos.**
   - `catalog` (grupo): o nome do catálogo que gerou o grupo, `clinical_medicines` ou `clinical_notified_medicines`, o mesmo valor do `--catalog` e da contagem do manifesto. Existe em todo grupo dos dois catálogos (decisão do humano, depois da aprovação do plano: a aplicação guarda os dois numa tabela única e distingue a linha sem ler o prefixo do `id`). Soma-se ao prefixo `cm-`/`cn-`, não o substitui: o `id` continua único por construção, e o campo é a leitura explícita da origem.
   - `free_entry` (grupo): `true` quando `doses` é `[]`; `brands[].free_entry`: `true` quando a marca não tem dose no grupo. Derivado do fato "sem oferta", não da categoria nem do catálogo: no `clinical_medicines` também marca os registrados sem preço na CMED (1.098 grupos, 2.961 marcas em 2026-11-11). A aplicação pede dose e embalagem em texto ao médico.
   - `brands[].synonyms`: os sinônimos de `medicines` (2.307 notificados têm; nenhum registrado hoje).
   - `notified_product` não vai para o grupo: o título já é o texto como veio. Se o título deixar de ser o texto bruto, o campo entra nos dois catálogos.
7. **Rótulo da forma.** O mapa do 0007 (decisão 6) calculado com as linhas registradas da projeção, o mesmo do `clinical_medicines`, para que a mesma forma tenha o mesmo rótulo nas duas listas (`Glóbulo`, não `GLOBULO`); forma sem entrada nesse mapa usa o mapa calculado, pela mesma regra, com as linhas dos notificados; `NAO INFORMADA` dá `null`. Os textos dos notificados nunca mudam um rótulo do `clinical_medicines`.
8. **Dependências (aplica o 0001).** Etapa `[5/10]`, depois do `clinical_medicines` (`[4/10]`). Depende da Portaria 344 e de `medicines` (projeção retida em memória, a mesma estrutura do clínico, com as linhas registradas e as notificadas) e de `references/clinical_medicines.json` (regras de forma); não depende do DCB nem do `clinical_medicines`. Na execução isolada, carrega medicamentos pela mesma função de carregamento do clínico, sem o DCB. O DCB retido é descartado depois da etapa 4; a Portaria 344 e a projeção, depois da etapa 5. As mensagens de etapa passam de `[n/9]` a `[n/10]`.
9. **Validação por catálogo, com os tetos do 0007.** Cada catálogo valida só as suas linhas, e um catálogo sem linhas no escopo é erro do próprio catálogo. O catálogo novo recebe dados da fonte como o outro e tem os tetos equivalentes aos das decisões 10 a 13 do 0007, com a mesma forma de mensagem (campo, primeiro registro, contagem; nunca o texto), a recusa do catálogo inteiro e nenhum lote parcial:
   - 1 KiB em `name`, `manufacturer` e `notified_product` (o texto que vira o `name` do grupo; maior real 352 bytes, contra 80 e 69 de nome e fabricante);
   - caractere de controle (categoria `Cc`) nesses três campos e em cada sinônimo, nos dois catálogos, porque `synonyms` sai do mesmo `render`;
   - valores distintos por registro em formas (32), classes (16), restrições (48) e tarjas (16), e 1 KiB por valor desses quatro campos (os maiores reais dos notificados são menores que os dos registrados: no máximo 1 forma, nenhuma classe ou tarja e, nos dois `Fluordopa (18F)`, 2 e 3 restrições);
   - **sinônimos:** no máximo 32 valores distintos por registro e 1 KiB por valor, nos dois catálogos (reais: 5 por item e 95 bytes; nenhum registrado tem). A versão aprovada do plano não previa teto de tamanho, porque o sinônimo não é multiplicado pelas ofertas; mas ele é copiado em cada grupo do registro (um por forma, até 32) e o teto global limita os bytes gravados, não a memória enquanto o grupo é gerado. É um desvio do plano, registrado no `dev-report-notificados.md`;
   - `active_ingredients` não entra: o escopo exige que ele não tenha nenhuma substância, e a projeção do catálogo novo não o copia, então um texto grande só de separadores não chega ao grupo;
   - **teto global de bytes na saída** (decisão 12 do 0007), próprio do catálogo novo e contado do mesmo modo, grupo a grupo depois do `render`; o valor está na decisão 11.
   Um notificado fora dos tetos derruba só o catálogo novo, e um registrado, só o `clinical_medicines`.
10. **`notified_product` em `medicines`.** `DS_PRODUTO_NOTIFICADO` da primeira linha ativa, sem espaços nas pontas, ou `null`. Campo aditivo; é o único caminho do texto até o catálogo novo.
11. **Teto global do catálogo novo.** A saída do `clinical_notified_medicines` tem, no máximo, **40.000.000 bytes** (os bytes que `write_batches` grava, contados como na decisão 12 do 0007), contra 9.692.170 bytes medidos em 2026-12-07 com as fontes de 2026-11-11 (4,1 vezes de folga; o código confere na compilação que o teto tem pelo menos 4 vezes o tamanho real medido). O valor é próprio do catálogo: o teto de 400 MB do `clinical_medicines` seria 45 vezes o real do novo e não limitaria nada. O que passar do teto recusa o catálogo novo, sem lotes, com a mensagem da decisão 12 do 0007.

## Consequências

- Os notificados aparecem na busca em 1.761 grupos (medido em 2026-12-07 com as fontes de 2026-11-11: 6.861 itens, 1.759 grupos pelos 6.858 `notification:` e 2 pelos 3 radiofármacos; o maior, `ÓLEO MINERAL 100% C`, com 177 marcas e 172 KB), 9,7 MB (9.692.170 bytes contados para o teto) em 2 lotes, 255 deles sem `form_label` (a forma está no texto do produto). A etapa leva 0,4 s e o pico de memória não muda (696 mil KiB, dominado pela carga das fontes).
- O `clinical_medicines` mantém grupos, `id`, `key` e conteúdo; ganha só `catalog`, `free_entry` (grupo e marca) e `brands[].synonyms` (`[]` hoje): +0,9 MB nos lotes (81,3 para 82,2 MB, +1,1%; com isso a folga do teto de 400 MB do 0007 passa de 4,9 a 4,87 vezes, e o `assert` do código usa os 82.195.836 bytes dos lotes).
- A aplicação importa duas pastas para a mesma tabela e distingue a origem pelo campo `catalog` de cada grupo (e, redundantemente, pelo prefixo do `id`).
- O mesmo produto pode aparecer duas vezes na busca, registrado (`Simeticona · Emulsão oral`) e notificado (`SIMETICONA 75 MG/ML (EMULSÃO ORAL) C`); unir exigiria ler o texto livre.
- O `id` do grupo notificado muda quando muda o texto do produto (normalizado) ou a forma.
- O título herda o texto da Anvisa (` C` final em baixo risco e fitoterápicos, dinamização nos dinamizados) e as marcas herdam `N?O DECLARADO`, `teste` e entidades HTML; a correção em `medicines` é follow-up.
- O tipo de receita dos notificados fica com o médico. Notificados cujo nome latino sugere item proscrito para homeopatia pela Portaria (Art. 61: planta da lista E, substância da lista F) não são detectados: `ANHALONIUM 4C` (sugere o peiote, lista E) e `STRYCHNINUM 3C` (sugere a estricnina, lista F4), três notificações cada em 2026-11-11, correspondência não confirmada em fonte. Ressalva no README.
- Falha do DCB derruba só o `clinical_medicines`; falha da Portaria 344 ou de `medicines` derruba os dois catálogos clínicos; um notificado fora dos tetos derruba só o catálogo novo.
- `src/clinical.rs` expõe ao módulo novo, como `pub(crate)`, as peças do formato; uma mudança no formato vale para os dois catálogos.

## Alternativas descartadas

- Notificados dentro do `clinical_medicines` (rascunho anterior deste ADR): muda o escopo do 0003, contra a decisão do humano.
- Um grupo por notificação: 177 resultados `ÓLEO MINERAL 100% C`, 2.817 títulos `N?O DECLARADO`.
- Agrupar por nome comercial e forma: 2.762 produtos em quatro grupos `N?O DECLARADO`.
- Ler substância, concentração e forma do texto para unir aos grupos DCB: inferência sobre texto livre.
- Mesmo prefixo `cm-` nos dois catálogos: a não colisão dependeria do hash e do namespace da chave, sem verificação possível entre catálogos.
- `render` próprio do catálogo novo, ou um modo "notificado" no `render`: duas cópias do formato, ou condições de catálogo espalhadas pelo formato.
- Rótulo só pelos textos dos notificados (`COMPRIMIDO`, `GLOBULO` ao lado de `Comprimido`, `Glóbulo`), ou pelos textos dos dois juntos (mudaria rótulos do `clinical_medicines`).
- Etapa dependente do `clinical_medicines` para herdar o mapa de rótulos: falha do DCB derrubaria os notificados.
- Os 3 radiofármacos no `clinical_medicines`: mudaria o escopo do 0003 e exigiria uma chave sem DCB no `clinical.rs`.
- Levar o texto por um caminho lateral em `src/main.rs`, sem publicar em `medicines`: esconde um dado útil e duplica a passagem de dados.
