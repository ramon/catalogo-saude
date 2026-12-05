# 0007 — Grupo clínico organizado para a tela de prescrição

- Status: Aceito (plano `plan-clinico.md` da parte 2 aprovado pelo humano em 2026-12-05, com as cinco recomendações). Substitui em parte o [0003](0003-catalogo-medicamentos-clinicos-agrupados.md): na decisão 2, o último item ("apresentações dentro do grupo por concentração; cada apresentação lista os registros"); na decisão 4, o lugar onde a base, os votos e as regras são publicados; na decisão 5, o lugar das divergências. A regra de agrupamento, a chave, o `id` e a regra de sugestão continuam as do 0003. Substitui em parte o [0006](0006-medicamentos-da-consulta-e-da-lista-pmc-cmed.md) na decisão 12, só nos caminhos dos campos copiados para o clínico.
- Data: 2026-12-05
- Tarefa: 2026-12-04-medicamentos-consulta-cmed (Parte 2, sem tarefa própria por decisão do humano)
- Relacionados: [0001](0001-dependencias-entre-catalogos-em-memoria.md) (a etapa continua a 4ª de 9, sem dependência nova), [0002](0002-legendas-regulatorias-versionadas-com-fonte.md) (critério das tabelas revisáveis em `references/`), [0003](0003-catalogo-medicamentos-clinicos-agrupados.md), [0006](0006-medicamentos-da-consulta-e-da-lista-pmc-cmed.md)

## Contexto

O consumidor do `clinical_medicines` é uma tela de prescrição (referência visual da tarefa): o título é a substância e a forma (`Olanzapina · Comprimido revestido`); o resumo traz a tarja, os fabricantes e as doses; o médico prescreve pela substância (padrão) ou por uma marca, escolhe a dose e, opcionalmente, a embalagem (`7 unidades`, `30 unidades`); a farmácia dispensa uma oferta (marca, EAN, preço).

O formato que saiu do 0003 e do 0006 publica o grupo como `presentations[]` (uma por concentração) com `items[]` (uma linha da lista PMC cada) e `registrations[]` com os campos de auditoria misturados aos de exibição. Faltam à tela a embalagem como escolha (quantidade e unidade), a marca de uso hospitalar na embalagem, o rótulo da forma com acento e um resumo do grupo; e a regra da Portaria, os votos e as divergências, que servem para explicar e conferir a sugestão, ficam no mesmo nível dos dados que a tela mostra.

Decisões do humano (2026-12-04, `design/clinico-estrutura-decisoes.md` da tarefa): embalagem com quantidade lida da descrição (unidades em sólidos, volume em líquidos, sem número quando ilegível); embalagem hospitalar marcada, e a aplicação filtra; tarja do grupo como lista das tarjas dos registros, com a regra de exibição na aplicação; as 26 alíquotas do `pmc` em cada oferta; auditoria numa chave dentro do grupo; `form_label` com acento, do texto original da forma.

## Decisão

1. **Agrupamento, chave e `id` não mudam.** Os grupos são os do 0003 (mesmos registros, mesma forma canônica, mesma `key`, mesmo `id`). Com as mesmas fontes, o conjunto de pares (`id`, `key`) é idêntico ao do formato anterior. As doses continuam agrupadas pela `concentration_key`, que muda só na decisão 8.
2. **Estrutura do grupo.** Campos de identificação inalterados (`id`, `key`, `name`, `form`, `source_forms`, `dcb_complete`, `substances`, `portaria_344_lists`), mais:
   - `form_label`: o texto original da forma com acento (decisão 6), ou `null`.
   - `summary`: `manufacturers` (nomes distintos dos fabricantes das marcas, ordenados), `doses` (os textos de concentração, na ordem de `doses[]`), `tarjas` (união ordenada das tarjas das marcas; a regra de exibição é da aplicação) e `sncr_suggestion` (a parte de decisão da sugestão do grupo, decisão 5).
   - `doses[]`: uma por concentração (o antigo `presentations[]`), com `concentration`, `concentration_key`, `registrations` (marcas que oferecem a dose), `sncr_suggestion` (decisão, "qualquer fabricante" nesta dose) e `packages[]`.
   - `doses[].packages[]`: a embalagem (decisões 3 e 4), com `key`, `containers`, `quantity`, `unit`, `total`, `label`, `hospital_restricted` e `offers[]`.
   - `offers[]`: uma linha da lista PMC (o antigo `items[]`), com os mesmos campos e mais `brand` (nome da marca) e `manufacturer`; o `pmc` continua o objeto de 26 alíquotas em centavos inteiros (ADR 0006, decisão 10).
   - `brands[]`: uma por registro do grupo (o antigo `registrations[]`), com os campos de identificação e exibição do registro, `sncr_suggestion` (decisão, marca escolhida) e `doses[]` (`concentration_key`, `sncr_suggestion` da marca naquela dose e as `key` das embalagens que a marca oferece).
   - `audit`: `portaria_rule` do grupo; a parte de evidência das sugestões do grupo, de cada dose e de cada marca; a regra da Portaria de cada dose; os campos de conferência das marcas; e `divergences`, inalteradas.
3. **Embalagem lida da descrição.** A descrição da apresentação (lista PMC) é lida em tokens, sem inferência, por tabelas revisáveis em `references/clinical_medicines.json` (`package_containers`: códigos de recipiente, os do vocabulário controlado da Anvisa e grafias da fonte; `package_units`: palavras de unidade e a unidade publicada, de um conjunto fechado no código: `unidade`, `mL`, `L`, `g`, `mg`, `kg`, `dose`, `acionamento`, `jato`), com `reason` em cada entrada (critério do 0002/0003). A leitura começa no primeiro `CT`/`CX` (ou, sem eles, no primeiro recipiente, com o número logo antes dele) e para no primeiro `+` (acessórios, diluente, kit). `X n <unidade>` dá a quantidade por recipiente; `X n` sem palavra depois dá `n` unidades, se `n` é inteiro (`X 4,5` de uma pomada fica sem número: são gramas que a descrição não nomeia); uma contagem antes de recipiente (`CT 4 FA`, `CX 10 EST X 03 AMP`) multiplica os recipientes; uma palavra desconhecida não conta nada. Sem `X n`, uma contagem explícita de recipientes sem nenhum outro número depois (`CX 25 FA VD INC`) vale `n` unidades. Qualquer outro caso (kit `X 28 + 14`, quantidade só depois do `+`, número colado a uma palavra, recipiente sem contagem e sem quantidade) fica sem número: `quantity`, `unit`, `total`, `containers` e `label` `null`. O número é decimal exato (inteiro e casas), sem ponto flutuante na leitura nem na multiplicação; uma contagem acima de 100.000 recipientes, uma quantidade com mais de 12 dígitos e um total de 15 dígitos ou mais ficam sem número (`Overflow`; nenhum caso real). Em unidades, a embalagem publica `containers` 1 e `quantity` igual ao total, para o resultado não depender de qual oferta chegou primeiro.
4. **Identidade da embalagem dentro da dose.** Em unidades, a embalagem é o total (`CT 2 BL X 15` e `CT BL X 30` são a mesma, `30 unidades`); nas outras unidades, é recipientes × quantidade (`4 × 0,5 mL` e `1 × 2 mL` são diferentes). O recipiente não entra na identidade. A marca hospitalar entra: ofertas com `hospital_restricted` diferente nunca dividem uma embalagem, de modo que filtrar as embalagens hospitalares filtra exatamente as ofertas hospitalares (o mesmo rótulo pode aparecer duas vezes, uma hospitalar). As ofertas sem número formam uma embalagem própria por marca hospitalar (`SEM QUANTIDADE`).
5. **Sugestão dividida em decisão e evidência.** O objeto de sugestão do 0003 é publicado em duas partes, sem perda nem cálculo novo: a decisão (`status`, `types`, `candidate_types`, `basis` e, quando existe, `portaria_check`, que é o aviso que a tela mostra) fica onde a tela a usa (`summary`, `doses[]`, `brands[]`, `brands[].doses[]`); a evidência (`rules`, `votes`, `counts`) e as `portaria_rule` ficam em `audit`. Em `brands[].doses[]`, a sugestão da marca naquela dose é a da marca, salvo quando ela é `by_presentation` (cadastro vazio em grupo com regra de dose): então é a regra da Portaria daquela dose, a mesma que o 0003 manda o consumidor procurar na apresentação.
6. **`form_label`.** Entre todos os textos de forma do catálogo (forma das apresentações e formas declaradas dos registros) cuja forma canônica é a do grupo, vale o de caixa mista mais frequente (empate: ordem do texto); sem texto de caixa mista, o mais frequente em maiúsculas, como veio; `NAO INFORMADA` dá `null`.
7. **Marca hospitalar.** `hospital_restricted` da oferta e da embalagem vem da coluna `RESTRIÇÃO HOSPITALAR` da lista PMC, já lida por `medicines` (ADR 0006, decisão 9). O texto `EMB HOSP` da descrição não é usado.

8. **Ponto e vírgula na `concentration_key`.** A mesma dose escrita `2.5 MG/ML` e `2,5 MG/ML` virava duas doses. A `concentration_key` passa a ler um ponto seguido de um ou dois dígitos como separador decimal (vira vírgula) e um ponto seguido de exatamente três dígitos como separador de milhar (fica como veio, o que já valia para `dose_mg`). Outros usos do ponto não mudam. O texto exibido (`concentration`) continua o original. A mudança afeta só a chave da dose (e o que depende dela: o eleitorado, a ordem e a sugestão por dose), não a `key` nem o `id` do grupo.
9. **Respostas do humano às perguntas do plano (2026-12-05).** (1) `hospital_restricted` vem só da coluna `RESTRIÇÃO HOSPITALAR`; o texto `EMB HOSP` não marca. (2) Recipiente com contagem explícita (`CX 25 FA`) vale a contagem em unidades; sem contagem e sem quantidade (`CT FA VD TRANS`) fica sem número. (3) Recipientes diferentes com a mesma quantidade ficam numa embalagem só. (4) Sem cálculo de dose por aplicação. (5) Normalizar a `concentration_key` (decisão 8).

## Consequências

- O formato do `clinical_medicines` muda de forma incompatível em relação ao master `d95dca8`. O catálogo nunca saiu numa versão publicada (só existe em Unreleased), então a mudança não exige versão nova, mas a tabela de migração abaixo fica registrada para quem consumiu o output do master.
- A tela lê o grupo sem cálculo: título (`name`, `form_label`), resumo, doses, embalagens e ofertas; e, na prescrição por marca, `brands[].doses[]`.
- A leitura da embalagem é parcial por desenho: em 2026-11-09 (lista PMC) e 2026-11-11 (consulta), as 25.260 ofertas formam 11.504 embalagens em 5.189 doses; 23.906 têm `X n`, 406 têm só a contagem de recipientes e 948 ficam sem número: 109 kits, 11 sem embalagem reconhecida e 828 sem número legível. Por diagnóstico aproximado, feito fora do leitor, cerca de 431 dessas 828 têm a quantidade só depois do `+` e cerca de 321 não têm nem contagem nem `X n`. Uma tabela nova de recipientes ou de unidades muda as embalagens (não a chave do grupo) e entra no CHANGELOG.
- Uma mesma `label` pode aparecer em duas embalagens da dose (hospitalar e não hospitalar).
- Recipientes diferentes com a mesma quantidade (seringa preenchida e frasco-ampola de 0,5 mL) dividem a embalagem; a descrição de cada oferta os distingue.
- O output cresce 19% em JSON compacto (37,7 MB para 45,0 MB) e 30% nos lotes gravados (62,3 MB para 81,0 MB), sobretudo por `brand` e `manufacturer` em cada oferta e pela sugestão por marca e dose. O pico de memória não muda (697 MB, dominado pela carga das fontes) e a etapa de gravação do clínico leva cerca de 20% mais tempo.
- A normalização da `concentration_key` (decisão 8) junta 3 doses de 3 grupos e muda a chave de outras 14 doses de 7 grupos (ponto virando vírgula); nenhuma sugestão muda. Uma casa decimal escrita com três dígitos (`0.333 MG/ML`) fica com o ponto, pela regra do milhar.
- `references/clinical_medicines.json` passa a `schema_version` 2, com as duas tabelas novas; o binário recusa a versão 1 com erro que nomeia o arquivo (só `clinical_medicines` falha).

## Tabela de migração (master `d95dca8` → este ADR)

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
| (novo) | `summary.manufacturers`, `summary.doses`, `summary.tarjas`, `doses[].packages[]`, `brands[].doses[]` |

## Alternativas descartadas

- Publicar os dois formatos (antigo e novo): o catálogo não tem versão publicada; dobraria o output e a manutenção.
- Ler a embalagem da `expanded_description`: o texto expandido depende da tabela do vocabulário e perde o código (`FA`, `SER`), que é o que a leitura precisa.
- Mover a leitura da embalagem para `medicines` (campo novo nas apresentações): muda um catálogo aprovado e fora do pedido; pode ser feito depois sem mudar este formato.
- Inferir a quantidade de um recipiente sem número (`CT FA VD` como 1 unidade) ou somar kits (`X 28 + 14`): contraria "sem número quando ilegível".
- Separar a embalagem por recipiente: exigiria nomear recipientes (expansão pelo vocabulário) e dividiria a escolha de quantidade da tela.
- Juntar ofertas hospitalares e não hospitalares numa embalagem com a marca "todas hospitalares": a aplicação teria de filtrar também as ofertas.
- Calcular a dose por aplicação de injetáveis (`5 MG/ML × 0,5 mL = 2,5 mg`): fora do pedido; pergunta ao humano no plano.
