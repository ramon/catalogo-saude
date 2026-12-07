# 0001 — Dependências entre catálogos: etapa produtora antes das consumidoras, carregamento único em memória

- Status: Aceito
- Data: 2026-11-30 (revisado em 2026-12-01: ordem das etapas pelas dependências e carregamento único, por decisão do humano)
- Tarefa: 2026-11-30-catalogo-dcb
- Atualizado por: [0003](0003-catalogo-medicamentos-clinicos-agrupados.md): o catálogo `clinical_medicines` é a etapa 4 e a última consumidora; o descarte das listas da Portaria 344 (e da projeção dos medicamentos e das linhas DCB retidas para ele) passa de "logo após o DCB" para depois dessa etapa. Onde este texto diz que `main` descarta as listas após a etapa DCB, leia "após a etapa de medicamentos clínicos".
- Atualizado por: [0008](0008-catalogo-clinico-dos-medicamentos-notificados.md): a etapa 5 (`clinical_notified_medicines`) é a última consumidora da Portaria 344 e dos medicamentos, que passam a ser descartados depois dela; as linhas DCB retidas são descartadas depois da etapa 4, porque a etapa 5 não usa o DCB. A numeração passa a `[n/10]`.

## Contexto

Os catálogos são executados em sequência por `src/main.rs`, cada um dentro de `run_catalog`, que isola falhas: um catálogo que falha registra o erro em `manifest.catalog_errors`, descarta suas contagens e não interrompe os demais. Com `--catalog`, `run_catalog` pula todas as etapas que não são a selecionada.

Até aqui só havia uma dependência entre catálogos: medicamentos precisa das listas da Portaria 344 para preencher `portaria_344_lists`. Ela era resolvida pela variável `portaria_rows` no escopo de `main`: o job de medicamentos (etapa 1) baixava e normalizava a fonte da portaria, e o job da Portaria 344 (etapa 4) reaproveitava as linhas se já existissem, ou baixava de novo, e as consumia com `take()` ao gravar. A ordem das etapas não refletia a dependência, e a mesma fonte podia ser obtida duas vezes na mesma coleta.

O catálogo `dcb` passa a indicar as listas da Portaria 344 de cada denominação e também depende delas. O catálogo `clinical_medicines` (tarefa 2026-11-30-medicamentos-clinicos) vai depender de medicamentos, DCB e Portaria 344.

## Decisão

1. Dependências entre catálogos são resolvidas **em memória, no orquestrador** (`src/main.rs`), não pela leitura dos lotes já gravados em disco. Os módulos de catálogo recebem os dados de que dependem como parâmetros, por exemplo `&[Value]` ou `&PortariaClassifier`, e não conhecem outros jobs.
2. **A ordem das etapas segue as dependências: a etapa produtora vem antes de todas as consumidoras.** Ordem atual: `[1]` Portaria 344, `[2]` Medicamentos, `[3]` DCB; depois as etapas sem dependências (Cosméticos, Cannabis, SIGTAP, MAPA, Biomarcadores), na ordem relativa de antes. Um catálogo novo que depende de outro entra depois do produtor (por exemplo, `clinical_medicines` como etapa 4).
3. **Carregamento único.** Cada fonte compartilhada é obtida e normalizada uma única vez por execução, na própria etapa produtora, por uma função de carregamento única (para a portaria, `load_portaria_rows`: `fetch` seguido de `normalize_portaria`, com a fase `normalize.portaria_344` medindo só a normalização, como antes). O resultado fica num `StageData<T>` (`NotRun`, `Ready(T)`, `Failed(String)`) no escopo de `main`:
   - a produtora atribui `Ready` como última instrução do job, depois de gravar os próprios lotes: o dado só fica disponível se a etapa concluir com sucesso;
   - se a produtora falha, o estado vira `Failed` com a mensagem registrada em `catalog_errors`;
   - nenhuma etapa consome (`take()`) o dado de outra; quem retém um dado só para consumidores posteriores o descarta depois do último consumidor (hoje, `main` descarta as listas da portaria logo após a etapa DCB; um novo consumidor passa a ser o último e move o descarte).
4. Os consumidores acessam o dado por `require_or_load`. Com `Failed`, o consumidor **falha inteiro**, sem nova tentativa de carregamento, com uma mensagem que nomeia a dependência e a falha original. Ele nunca grava registros com o campo derivado vazio, porque `[]` em `portaria_344_lists` significa "não se enquadra", não "não foi possível verificar". O consumidor verifica a dependência antes dos próprios downloads.
5. **Execução isolada.** Quando a produtora não roda (`--catalog` de um consumidor), o estado é `NotRun` e o consumidor chama a mesma função de carregamento uma vez, sem gravar os lotes nem as contagens da produtora. O erro desse carregamento fica em `catalog_errors` do consumidor. Se esse carregamento falha, o estado vira `Failed` (e não volta a `NotRun`). Isso é um mecanismo: um eventual segundo consumidor na mesma execução falharia com `etapa portaria_344 falhou: ...`, sem nova tentativa, como no caso da produtora que falha, e só o primeiro consumidor receberia o erro original. Hoje `--catalog` roda um único consumidor por execução, então esse caminho não é alcançável pelo CLI. Assim, `--catalog medicines` mantém a saída de antes (só `medicines/`, com `sources.portaria_344` no manifesto), e `--catalog dcb` segue o mesmo padrão.

## Consequências

- Na coleta completa, a fonte `portaria_344` é obtida e normalizada uma vez, na etapa 1, e aparece uma vez no log de reuso/download.
- Uma falha da etapa Portaria 344 (fonte, normalização ou gravação) derruba `medicines` e `dcb`, cada um com o seu erro no manifesto, sem nova tentativa na mesma coleta. Os demais catálogos seguem. As falhas transitórias continuam cobertas pelas tentativas do próprio `fetch` e pela retomada com `--reuse-sources`.
- `--catalog medicines` e `--catalog dcb` também obtêm (ou reutilizam com `--reuse-sources`) a fonte `portaria_344`, que aparece em `manifest.sources` e em `sources/`, mas não gravam `portaria-344/`.
- As listas da Portaria 344 (poucas centenas de KB) ficam em memória até o último consumidor (hoje, o DCB, depois do qual `main` as descarta, conforme a decisão 3).
- A ordem das etapas em `main.rs` passa a fazer parte do desenho: mover uma etapa para antes do seu produtor quebra a regra. Na coleta completa, `NotRun` num consumidor indica esse erro de ordem.
- A numeração das etapas no log muda; o formato de `download-control.json` não muda, mas a ordem das entradas novas acompanha a nova ordem dos downloads.
- O catálogo `clinical_medicines` segue o mesmo padrão: um `StageData` por dado compartilhado (projeção dos medicamentos, linhas DCB, listas da portaria). Esta decisão não implementa esse catálogo.
- Alternativa descartada: ler `portaria-344/lists/batch-*.json` do disco. O catálogo passaria a depender de artefatos de uma execução anterior ou parcial, que o README diz não serem confiáveis quando o catálogo falha.
- Alternativa descartada: gravar o DCB com `portaria_344_lists: null` quando a portaria falha. Isso criaria um sucesso parcial que o manifesto não representa, já que as contagens e o `catalog_errors` são por catálogo.
- Alternativa descartada (versão anterior deste ADR): manter a ordem antiga (Portaria 344 em 4, DCB em 8) com carregamento preguiçoso (`ensure_portaria_rows`) e nova tentativa por consumidor. A ordem não mostrava as dependências e a mesma fonte podia ser baixada mais de uma vez.
- Alternativa descartada: separar a etapa produtora em "carregar" (sempre que um consumidor precisasse) e "gravar" (só quando selecionada). O carregamento teria de rodar fora do job do consumidor e o erro precisaria ser atribuído a ele à mão; carregar no ramo `NotRun` do próprio consumidor dá essa atribuição dentro de `run_catalog`.
