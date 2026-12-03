# 0004 — Casamento por denominação com a Portaria 344: N-óxido, grafia di-hidro e substância única na regra de dose

- Status: Aceito (plano 2026-12-01-listas-portaria-dcb aprovado em 2026-12-02; o humano aprovou a grafia `di-hidro`, o sulfato de sódio sem lista e a contagem sem hidratação na regra de dose). Nota: a decisão 3 foi revisada em 2026-12-02, após a aprovação do plano (listas somadas; só par de N-óxido curado suprime a base), e o humano confirmou a decisão 3 estreitada em 2026-12-03.
- Data: 2026-12-02
- Tarefa: 2026-12-01-listas-portaria-dcb
- Relacionados:
  - [0002](0002-legendas-regulatorias-versionadas-com-fonte.md): referência regulatória versionada com fonte por entrada.
  - [0003](0003-catalogo-medicamentos-clinicos-agrupados.md): o clínico usa `classify_substances`. A decisão 6 precisa o que é "substância única" na regra de dose, sem substituir o 0003.

## Contexto

`PortariaClassifier` (`src/portaria.rs`) é a regra única que dá `portaria_344_lists` a três catálogos:

- `medicines`, quando a receita não identifica uma lista só;
- `dcb`, sempre por nome;
- `clinical_medicines`, por substância, unida às listas da linha DCB.

A comparação é feita sobre `normalize_text` e sobre `match_key` (que também une a grafia `di-hidro`, decisão 1); vale a união das duas formas. O nome da lista casa por igualdade. Nas listas cujo adendo inclui sais, éteres, ésteres e isômeros, um derivado casa quando o nome listado aparece como palavra inteira dentro do nome, em qualquer posição.

A revisão do catálogo DCB (PR #2, F-eric-4) apontou casos suspeitos no dado real, e a pesquisa (`research.md`, fichas O1–O6, 2026-12-02) os separou assim:

- **Lista errada por nomenclatura:** `óxido de codeína` (CAS 3688-65-1) recebe `A2` pela palavra `codeína`, mas a A1 lista `N-oxicodeína` (item 73). A Convenção Única de 1961 (Lista I) nomeia o codeine-N-oxide entre os derivados N-óxido da morfina. A Portaria não liga os dois nomes no texto, e o ST/CND/1/Add.1/Rev.11 (2024) não o nomeia: a base é a Convenção de 1961 e a leitura da Portaria, não uma confirmação.
- **Pró-fármacos, conjugados, éster e cocristal sem fonte:** `gabapentina enacarbila`, `aripiprazol lauroxila` e `cavoxila`, `morfina glicoronida`, `tocoferila de tretinoína`, `cloridrato de tramadol celecoxibe`.
  - Casam pela palavra-base. Enquadrá-los como "sal, éter, éster ou isômero" é uma questão normativa.
  - Não encontramos ato ou posição da Anvisa. O precedente da lisdexanfetamina, pró-fármaco nominado na A3, não traz justificativa.
- **Hidrato e marcação isotópica de nome listado em lista sem adendo de sais:** `sulfato de sódio decaidratado` e `sulfato de sódio (35 S)` ficam sem `D2`.
  - O adendo da D2 remete o controle à Polícia Federal. O Anexo I da Portaria MJSP 204/2022, atualizado pela 223/2022 (consultado em espelho não oficial), lista só "SULFATO DE SÓDIO (anidro)", na Lista VII, que o art. 55 tira de parte do controle.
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
   - Uma chave de nomenclatura, `match_key` em `src/portaria.rs`, aplicada aos nomes das listas e ao ingrediente, une a grafia `di-hidro` à `diidro` da Portaria (`-h` entre letras; o hífen é o ASCII, qualquer pontuação de travessão (`\p{Pd}`: U+2010 a U+2015, U+FF0D e outros) ou, fora dessa classe, o hífen condicional U+00AD e os sinais de menos U+2212, U+207B e U+208B). `prescription::has_substance` usa a mesma chave, para que o adendo de dose da di-hidrocodeína seja reconhecido.
2. **N-óxido.**
   - Um nome listado `N-oxi<X>`, em que `<X>` também é nome listado em alguma lista, ganha o nome equivalente `óxido de <X>` na mesma lista. O nome é sempre gerado, mesmo que a lista já escreva `óxido de <X>`.
   - A equivalência é derivada do texto da própria Portaria, como os nomes alternativos entre parênteses.
   - A Convenção de 1961 a apoia para a codeína; a Rev.11 (2024) não nomeia o N-óxido de codeína. A decisão é apoiada, não confirmada.
3. **Listas somadas no derivado; só um par de N-óxido curado suprime a base.**
   - Cada lista decide antes se aceita o ingrediente: precisa de adendo de sais, e as suas exclusões `EXCETO` e a de isômeros de medicamentos registrados são aplicadas ao ingrediente antes de procurar os nomes. A exclusão é testada nas duas formas do ingrediente e do adendo (literal e `match_key`), para que `diidro` no adendo exclua `di-hidro` no ingrediente e o contrário. Só as listas que aceitam procuram os seus nomes, como palavras inteiras, nas duas formas do ingrediente (`normalize_text` e `match_key`); vale a união das duas formas.
   - As listas que casam se somam. Um nome listado contido num nome listado mais longo de outra lista não tira a lista do nome menor: o `sulfato de morfina` continua A1 mesmo que outra lista traga um nome que contenha `morfina`.
   - Única exceção: os pares de N-óxido curados na constante `CURATED_N_OXIDE_PAIRS` de `src/portaria.rs`, como `(lista do N-óxido, base, lista da base)`. Hoje só `(A1, codeína, A2)`: A1 `N-oxicodeína` e A2 `codeína`. Nesse par, a ocorrência de `codeína` que fecha uma ocorrência de `óxido de codeína` não conta para a A2, desde que a A1 tenha aceitado o ingrediente. Se ela o recusar (exclusão), a base volta a contar. É a mesma precedência que o nome inteiro já tem (`óxido de codeína` é nome da A1 e por isso não recebe A2) estendida aos sais: `cloridrato de óxido de codeína` recebe A1, não A1 e A2.
   - Qualquer outro par, em que o N-óxido de uma lista e a base de outra se encontram, soma as listas, como qualquer outro nome contido noutro. Isso vale também para a forma nua: o alias gerado de um par não curado (`óxido de metadona` com `N-oximetadona` na C1) não é nome listado inteiro, e `óxido de metadona` recebe a lista do N-óxido e as das bases, como os seus sais. Já um `óxido de <X>` que a lista escreve sem uma entrada `N-oxi<X>` não suprime a base: nos sais soma as listas (`cloridrato de óxido de codeína` com A1 `óxido de codeína` e A2 `codeína` é A1 e A2), e a forma nua, por ser nome listado inteiro, recebe só a lista que o escreve. Fora do par curado, as listas sempre se somam. A curadoria existe porque uma entrada nova numa lista menos restritiva (por exemplo `N-oximetadona` na C1, F2, B1 ou D1) tiraria a A1 de `cloridrato de óxido de metadona` se o N-óxido prevalecesse sempre. O alias é gerado sempre que a lista tem `N-oxi<X>`, inclusive quando ela também escreve `óxido de <X>`, e só a constante decide se ele suprime a base. A forma nua só deixa de ser nome listado inteiro (`exact_names`) quando o alias foi gerado e o par não é curado; um `óxido de <X>` escrito pela Portaria continua nome listado.
  - Por que uma constante: o par ordena dois nomes que a própria Portaria lista (`N-oxicodeína`, `codeína`), não exclui nada, então não cabe no arquivo de exclusões com fonte da decisão 4 deste ADR (no padrão do ADR 0002), e descartá-lo devolveria `cloridrato de óxido de codeína` à A2 junto com a A1. O apoio dele (Convenção de 1961) é o da decisão 2. A constante fica ao lado do código que a aplica, e um par novo só entra depois da revisão que o teste `real_lists_have_one_cross_list_n_oxide` provoca.
   - A precedência do nome listado inteiro sobre o derivado (`exact_names`) não muda.
   - Na mesma lista, suprimir o trecho menor não muda nada, porque o resultado é um conjunto de listas.
   - Não se adota uma ordem de "lista mais restritiva". O texto da Portaria não ordena as listas entre si, nenhum caso medido precisa de ordem, e uma ordem que ponha as proscritas acima da A1 manteria o caso relatado (uma entrada hipotética `DE MORFINA` na F2 tiraria a A1 de todos os sais de morfina; a Portaria de 2026-11-11 não tem essa entrada).
   - Os N-óxidos gerados cuja base é nome de outra lista e que não são um par curado são registrados no log uma vez por execução (`Portaria 344: …`), e os derivados somam as listas. Na fonte de 2026-11-11 há um só par entre listas, o curado: `óxido de codeína` (A1) e `codeína` (A2). Um teste fixa esse conjunto na fixture versionada (`real_lists_have_one_cross_list_n_oxide`) e exige que nenhum par fique fora da constante: ele falha quando uma revisão da Portaria traz um par novo, e esse é o gatilho para decidir se o par é curado ou fica somado. Em execução, o par novo gera aviso, não falha: uma revisão da Portaria não deve derrubar os três catálogos.
   - Limite: a exclusão (`EXCETO`, `EXCETUA`, `EXCLUI`) vale para o adendo inteiro, não só para a cláusula que ela abre. Uma denominação citada em qualquer ponto de um adendo que tenha uma dessas palavras deixa de ser derivado daquela lista. Nenhum adendo da Portaria de 2026-11-11 está nesse caso, e o texto não é cortado porque o fim da cláusula não é confiável.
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
   - Limite: um sal escrito "de sódio" ou "de potássio" não é unido ao seu hidrato. `spelling_key` só troca o `de sódio` final por `sódico` (e o de potássio por `potássico`) no fim do texto, e o qualificador de hidratação o desloca; `diclofenaco de sódio hidratado` e `diclofenaco de sódio` continuam duas substâncias. O erro é conservador (o grupo segue `indeterminate`, como antes) e nenhum grupo de dose real é afetado. Um teste (`assert_ne!` em `hydration_free_key_drops_trailing_hydration_qualifiers`) fixa o limite.

## Consequências

- Toda mudança de `portaria_344_lists` aparece nos três catálogos ao mesmo tempo.
  - No clínico, mudam também `portaria_rule`, `sncr_suggestion` (votos pela reserva), `divergences` e as regras das apresentações dos grupos afetados.
  - `key` e `id` não mudam, porque não dependem das listas.
  - Na medição, as decisões 2 e 3 só mudam o `óxido de codeína` (A2 → A1).
  - A decisão 3 não muda a saída no dado real em relação à regra do nome listado mais longo (commit `0d7306b`; diff de regressão sobre as mesmas fontes, medido sobre o binário do commit `1a6c5e5`, o último a mudar código de produção; os commits seguintes mudam só documentação, e o passo 8 está no `dev-report.md`, Ciclo 3: 13 denominações DCB, 11 registros de `medicines` e 3 grupos do clínico mudam, os mesmos da regra anterior, e `key` e `id` ficam iguais). Os 37 pares de nomes de listas diferentes em que um contém o outro (por exemplo `piperidina` da D1 em nomes da F1 e da F2, `viminol` da A1 em `2F-viminol` da F1) passam a somar as duas listas nos derivados; na medição, nenhuma classificação muda por isso, e só o par do N-óxido de codeína fica fixado em teste.
- A `match_key` une `-h` entre letras sem olhar a palavra, então também gera grafias sem uso para alguns nomes F1 e F2 da Portaria (`beta-hidroxifentanila` vira `BETAIDROXIFENTANILA`, `ciclo-hexil` vira `CICLOEXIL`). Os nomes continuam listados na forma literal, e a união vale nos dois lados da comparação; no dado real, o efeito medido nos três catálogos é só o das denominações `di-hidro`.
- O campo continua sendo uma classificação por nome e derivados, não um enquadramento legal.
  - Pró-fármacos e conjugados que contêm o nome-base casam pela base, e o README diz isso.
  - Um hidrato de nome listado em lista sem adendo de sais fica sem a lista até que a fonte diga o contrário (`sulfato de sódio decaidratado`).
- O registro de codeína com hidrato e sal passa a ter a regra de dose resolvida (`RCE` em 30 e 60 mg). Como ele declara NRA, a sugestão continua NRA e o grupo passa a mostrar a divergência com a Portaria.
- Alternativas descartadas:
  - Nome listado mais longo de qualquer lista (primeira versão da decisão 3, commit `0d7306b`): uma entrada de outra lista, mesmo espúria, apagava a lista controlada de todos os sais do nome menor (falso negativo), e as exclusões eram aplicadas depois dos trechos.
  - Precedência da lista mais restritiva: sem ordem no texto da Portaria e sem caso que a exija; não protege contra o caso acima.
  - N-óxido gerado sempre prevalece sobre a base (versão aprovada com o plano e implementada até o commit `c11ad1d`): uma entrada `N-oxi<X>` em lista menos restritiva tiraria a A1 da base `<X>`. Foi trocada pela constante de pares curados, confirmada pelo humano em 2026-12-03.
  - Restringir a posição do nome-base (lista fechada de sufixos permitidos): removeu listas de ingredientes reais de `medicines`.
  - Chave de hidrato e isótopo global no classificador (plano original de 2026-12-02): o único efeito era o sulfato de sódio, contra a fonte da PF.
  - Equiparar hidratos só nas listas com adendo de sais: o derivado já os cobre, então não teria efeito.
  - Arquivo de exclusões nesta tarefa: nenhuma entrada teria fonte. Lista de exceções como constantes no código: não teria lugar para a fonte (ADR 0002). Arquivo lido em tempo de execução: um pacote sem ele derrubaria os três catálogos.
  - Ler `references/clinical_medicines.json` no classificador: criaria dependência de `medicines` e `dcb` num arquivo que só deve derrubar o clínico, e `substance_match` já depende de `portaria`.
  - Para a decisão 6, contar pela chave do grupo (número DCB): continua dando 2. Unir hidrato e sal no agrupamento: mudaria `key` e `id` e contrariaria o ADR 0003.
