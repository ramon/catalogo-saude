# 0004 — Casamento por denominação com a Portaria 344: N-óxido, nome listado mais longo e substância única na regra de dose

- Status: Aceito (plano 2026-12-01-listas-portaria-dcb aprovado em 2026-12-03; o humano aprovou a grafia `di-hidro`, o sulfato de sódio sem lista e a contagem sem hidratação na regra de dose)
- Data: 2026-12-03
- Tarefa: 2026-12-01-listas-portaria-dcb
- Relacionados:
  - [0002](0002-legendas-regulatorias-versionadas-com-fonte.md): referência regulatória versionada com fonte por entrada.
  - [0003](0003-catalogo-medicamentos-clinicos-agrupados.md): o clínico usa `classify_substances`. A decisão 6 precisa o que é "substância única" na regra de dose, sem substituir o 0003.

## Contexto

`PortariaClassifier` (`src/portaria.rs`) é a regra única que dá `portaria_344_lists` a três catálogos:

- `medicines`, quando a receita não identifica uma lista só;
- `dcb`, sempre por nome;
- `clinical_medicines`, por substância, unida às listas da linha DCB.

A comparação é feita sobre `normalize_text`. O nome da lista casa por igualdade. Nas listas cujo adendo inclui sais, éteres, ésteres e isômeros, um derivado casa quando o nome listado aparece como palavra inteira dentro do nome, em qualquer posição.

A revisão do catálogo DCB (PR #2, F-eric-4) apontou casos suspeitos no dado real, e a pesquisa (`research.md`, fichas O1–O6, 2026-12-02) os separou assim:

- **Lista errada por nomenclatura:** `óxido de codeína` (CAS 3688-65-1) recebe `A2` pela palavra `codeína`, mas a A1 lista `N-oxicodeína` (item 73). A Convenção Única de 1961 (Lista I) nomeia o codeine-N-oxide entre os derivados N-óxido da morfina. A Portaria não liga os dois nomes no texto.
- **Pró-fármacos, conjugados, éster e cocristal sem fonte:** `gabapentina enacarbila`, `aripiprazol lauroxila` e `cavoxila`, `morfina glicoronida`, `tocoferila de tretinoína`, `cloridrato de tramadol celecoxibe`.
  - Casam pela palavra-base. Enquadrá-los como "sal, éter, éster ou isômero" é uma questão normativa.
  - Não foi achado ato ou posição da Anvisa. O precedente da lisdexanfetamina, pró-fármaco nominado na A3, não traz justificativa.
- **Hidrato e marcação isotópica de nome listado em lista sem adendo de sais:** `sulfato de sódio decaidratado` e `sulfato de sódio (35 S)` ficam sem `D2`.
  - O adendo da D2 remete o controle à Polícia Federal. O Anexo I da Portaria MJSP 204/2022 (consultado em espelho não oficial) lista só "SULFATO DE SÓDIO (anidro)", na Lista VII, que o art. 55 tira de parte do controle.
  - A DCB dá CAS distintos ao anidro (8173, 7757-82-6, D2) e ao decaidratado (9841, 7727-73-3).
  - A fonte do controle distingue a forma física e nada diz sobre isótopos.
- **Grafia:** a Portaria grafa `diidro…` e a DCB e `medicines`, `di-hidro…`. Depois de `normalize_text`, `DI HIDROCODEINA` ≠ `DIIDROCODEINA`.

No clínico, um registro de codeína declara `fosfato de codeína hemi-hidratado` e `fosfato de codeína`. Os dois casam com números DCB distintos (10802 e 2557), e o grupo tem duas substâncias, como o ADR 0003 manda para hidratos com número próprio. A regra de dose (`src/prescription.rs:471`) trata grupo com mais de uma substância como associação e deixa `indeterminate` o que o adendo 2 da A2 resolveria em `RCE` até 100 mg por unidade.

Uma restrição por posição (aceitar o nome-base só no fim, depois de "de", ou seguido de adjetivo de cátion e hidrato) foi medida no dado real. Ela removeu listas de ingredientes de `medicines` grafados fora desse padrão (`clorpromazina cloridrato`, `ribavirina (port. 344/98 lista c 1)`, `lactato de biperideno port 344/98 l c 1`): num classificador de controlados, uma lista fechada de grafias aceitas falha em silêncio.

## Decisão

1. **Sem equivalência de hidrato e isótopo no classificador.**
   - O classificador não equipara hidrato, forma anidra nem marcação isotópica a outro nome.
   - Nas listas com adendo de sais, o hidrato de um sal já casa como derivado.
   - Nas listas sem adendo, vale o nome literal da Portaria, porque a fonte do controle pode distinguir a forma física.
   - Uma chave de nomenclatura, `match_key` em `src/portaria.rs`, aplicada aos nomes das listas e ao ingrediente, une a grafia `di-hidro` à `diidro` da Portaria (`-h` entre letras). `prescription::has_substance` usa a mesma chave, para que o adendo de dose da di-hidrocodeína seja reconhecido.
2. **N-óxido.**
   - Um nome listado `N-oxi<X>`, em que `<X>` também é nome listado em alguma lista, ganha o nome equivalente `óxido de <X>` na mesma lista.
   - A equivalência é derivada do texto da própria Portaria, como os nomes alternativos entre parênteses.
   - A Convenção de 1961 a apoia para a codeína.
3. **Nome listado mais longo.**
   - No casamento por derivado, quando dois nomes listados aparecem no ingrediente e um está contido no outro (`codeína` dentro de `óxido de codeína`), vale só o mais longo. Só disputam o trecho os nomes das listas com adendo de sais, as mesmas que casam por derivado; as exclusões `EXCETO` e de isômeros registrados continuam valendo por lista, antes dos trechos.
   - A precedência do nome listado sobre o derivado, que já existia para o nome inteiro, passa a valer também para o trecho.
4. **Pró-fármacos e conjugados continuam casando pela base.**
   - Sem fonte normativa, nenhuma exclusão é criada. O falso positivo pede receita a mais; o falso negativo dispensaria controle.
   - Se uma fonte aparecer, o caminho previsto é `references/portaria_344_derivative_exclusions.json`, no padrão do ADR 0002:
     - `schema_version`;
     - `sources`, com `id`, `kind`, `title`, `url` e `accessed_at`;
     - `exclusions`, com denominação, grafias, listas das quais não deriva, `reason` e `source`.
   - O arquivo seria embutido no executável (`include_str!`) e validado por teste. A exclusão só bloquearia o derivado naquela lista, nunca um nome listado.
5. **API sem mudança.** A assinatura pública (`PortariaClassifier::new(&[Value])`, `classify`, `classify_substances`) não muda; a precedência da receita em `classify` também não.
6. **Substância única na regra de dose do clínico.**
   - `DoseEvidence.substances` conta as substâncias do grupo distintas pela chave sem hidratação (`MatchRules::hydration_free_key` em `src/substance_match.rs`). A chave é `spelling_key` sem os tokens finais de hidratação: `<prefixo>IDRATADO` (prefixos de `hydrate_prefixes`), todo token que `is_hydrate` reconhece e `ANIDRO`. O vocabulário vem de `references/clinical_medicines.json`, sem ampliar a tabela de prefixos, que também alimenta a camada `spelling` do agrupamento.
   - Hidrato e forma sem qualificador do mesmo sal contam uma vez; sal e base continuam distintos.
   - O agrupamento, a `key`, a `id` e a lista de substâncias do grupo não mudam: hidratos continuam denominações DCB distintas, como no ADR 0003. A decisão infere uma equivalência que o 0003 recusa para o agrupamento ("o catálogo não infere equivalências"). Ela vale só para a contagem da regra de dose, e por isso é tratada como precisão do 0003, não como substituição. Muda só a leitura de "substância única" na regra de dose, porque o adendo fala de "preparações à base de" a substância, sem distinguir o hidrato.
   - A chave não entra no classificador, então `medicines` e `dcb` não mudam por esta decisão.

## Consequências

- Toda mudança de `portaria_344_lists` aparece nos três catálogos ao mesmo tempo.
  - No clínico, mudam também `portaria_rule`, `sncr_suggestion` (votos pela reserva), `divergences` e as regras das apresentações dos grupos afetados.
  - `key` e `id` não mudam, porque não dependem das listas.
  - Na medição, as decisões 2 e 3 só mudam o `óxido de codeína` (A2 → A1).
- A `match_key` une `-h` entre letras sem olhar a palavra, então também gera grafias sem uso para alguns nomes F1 e F2 da Portaria (`beta-hidroxifentanila` vira `BETAIDROXIFENTANILA`, `ciclo-hexil` vira `CICLOEXIL`). Os nomes continuam listados na forma literal, e a união vale nos dois lados da comparação; no dado real, o efeito medido nos três catálogos é só o das denominações `di-hidro`.
- O campo continua sendo uma classificação por nome e derivados, não um enquadramento legal.
  - Pró-fármacos e conjugados que contêm o nome-base casam pela base, e o README diz isso.
  - Um hidrato de nome listado em lista sem adendo de sais fica sem a lista até que a fonte diga o contrário (`sulfato de sódio decaidratado`).
- O registro de codeína com hidrato e sal passa a ter a regra de dose resolvida (`RCE` em 30 e 60 mg). Como ele declara NRA, a sugestão continua NRA e o grupo passa a mostrar a divergência com a Portaria.
- Alternativas descartadas:
  - Restringir a posição do nome-base (lista fechada de sufixos permitidos): removeu listas de ingredientes reais de `medicines`.
  - Chave de hidrato e isótopo global no classificador (plano original de 2026-12-02): o único efeito era o sulfato de sódio, contra a fonte da PF.
  - Equiparar hidratos só nas listas com adendo de sais: o derivado já os cobre, então não teria efeito.
  - Arquivo de exclusões nesta tarefa: nenhuma entrada teria fonte. Lista de exceções como constantes no código: não teria lugar para a fonte (ADR 0002). Arquivo lido em tempo de execução: um pacote sem ele derrubaria os três catálogos.
  - Ler `references/clinical_medicines.json` no classificador: criaria dependência de `medicines` e `dcb` num arquivo que só deve derrubar o clínico, e `substance_match` já depende de `portaria`.
  - Para a decisão 6, contar pela chave do grupo (número DCB): continua dando 2. Unir hidrato e sal no agrupamento: mudaria `key` e `id` e contrariaria o ADR 0003.
