# 0002 — Legendas regulatórias como referência versionada com fonte por entrada

- Status: Aceito
- Data: 2026-11-30
- Tarefa: 2026-11-30-catalogo-dcb

## Contexto

A planilha DCB da Anvisa traz na coluna CLASSIFICAÇÃO siglas como `IFA`, `INF`, `HOM`, `BIO`, `EXA`, `PM`, `RAD` e um valor `Outro`, sem legenda. A segunda aba está vazia. A legenda consta na nota 2 da página das Denominações Comuns Brasileiras da Anvisa (fonte primária, acessada em 2026-12-01). Em 2026-11-30 ela havia sido localizada apenas em fonte secundária, porque as páginas consultadas não a exibiam ou responderam HTTP 403; a fonte foi trocada por mudança de dados, como previsto na decisão. A Anvisa pode criar siglas novas a qualquer revisão da lista.

`references/anvisa/` guarda cópias do `_dumps/anvisa` do projeto consumidor (AGENTS.md). Referências mantidas por este projeto, como `references/presentation_abbreviations.json`, ficam na raiz de `references/`.

## Decisão

1. A legenda fica em `references/dcb_classifications.json`, versionada e mantida por este projeto, fora de `references/anvisa/` porque não é cópia do dump do consumidor. Ela tem dois blocos:
   - `sources`: cada fonte com `id`, `kind` (`primary` ou `secondary`), `title`, `url`, `accessed_at` e `cites` (a fonte primária citada, quando a fonte é secundária).
   - `classifications`: cada sigla com `code`, `description` (transcrição literal da fonte, sem escolher entre variantes) e `source` (o `id` de uma das fontes).
2. O código só lê o arquivo. Trocar a fonte secundária pela primária, corrigir uma descrição ou incluir uma sigla é uma mudança de dados, sem alteração no código.
3. Sigla ausente da legenda (`Outro`, siglas futuras, valor vazio) **não é erro**. A sigla é preservada como veio da planilha, e `classification_description` e `classification_source` saem `null`. O log registra as siglas sem legenda e suas contagens, e, à parte, quantas denominações têm a classificação vazia; o valor vazio não gera linha na legenda publicada. O casamento da sigla com a legenda ignora maiúsculas/minúsculas e espaços nas pontas. Não se infere significado (AGENTS.md: "não infira expansões").
4. O arquivo é validado ao ser carregado: `schema_version` igual a 1, siglas únicas, todo `source` presente em `sources`, `kind` de cada fonte igual a `primary` ou `secondary` e `id` de fonte único. Se o arquivo estiver ausente ou inválido, só o catálogo `dcb` falha. O arquivo não entra na lista de presença obrigatória de `reference_root()`, para não derrubar medicamentos e biomarcadores com um pacote antigo.

## Consequências

- Cada registro DCB aponta a fonte da definição, e a legenda completa, com o tipo da fonte (`primary` ou `secondary`), é publicada em `dcb/classifications/`.
- Se alguma fonte for secundária, isso fica visível nos dados (`kind: "secondary"`) e no README.
- O pacote de release precisa incluir `references/dcb_classifications.json`. O empacotamento fica fora do repositório; conferir na próxima release.
- O padrão serve para outras legendas regulatórias futuras, como arquivos na raiz de `references/` com fonte por entrada.
- Alternativa descartada: constantes no código (`match "IFA" => ...`). A troca de fonte exigiria mudar código e não haveria lugar para registrar a procedência.
- Alternativa descartada: guardar a legenda em `references/anvisa/`. Ela se misturaria com as cópias do dump do consumidor.
