# 0003 — Catálogo de medicamentos clínicos agrupados por substância DCB e forma

- Status: Aceito (plano 2026-11-30-medicamentos-clinicos aprovado em 2026-12-01)
- Data: 2026-11-30 (seção Orquestração revisada em 2026-12-01, com o ADR 0001; regra de sugestão, decisões 4 e 5, revisada em 2026-12-01 por decisão do humano: cadastro primeiro, Portaria como desempate e reserva; no mesmo dia, o humano definiu que só o tipo explícito do texto de restrição conta como tipo do cadastro, que os registros sem tipo declarado votam com a reserva da Portaria, que "retenção de receita" vale RET só sem lista 344, e confirmou o eleitorado das apresentações)
- Tarefa: 2026-11-30-medicamentos-clinicos
- Relacionados: [0001](0001-dependencias-entre-catalogos-em-memoria.md) (dependências entre catálogos em memória), [0002](0002-legendas-regulatorias-versionadas-com-fonte.md) (legendas regulatórias versionadas)

## Contexto

O catálogo `medicines` publica um item por registro (processo) da Anvisa. Um sistema de prescrição que consome esses lotes mostra o mesmo medicamento várias vezes, uma por fabricante, e cada registro traz um tipo de receita SNCR (`sncr_prescription_types`) derivado do texto de restrição do próprio registro ou, sem texto explícito, das listas do registro. Esses tipos divergem para a mesma substância: 71 de 366 substâncias controladas têm registros com tipos diferentes (ex.: escitalopram C1 com registros RCE e NRA; Ansitec, buspirona C1, com restrição 537 "Notificação de Receita A").

O médico escolhe o medicamento, depois a apresentação; o tipo de receita é sugerido e pode ser alterado. Às vezes ele prescreve uma marca específica.

## Decisão

1. Criar um catálogo novo, `clinical_medicines` (saída `clinical-medicines/`), derivado em memória dos registros ativos de `medicines`, da lista DCB e das listas da Portaria 344. O catálogo `medicines` não muda (campos, lotes e ordem).
2. Grupo = conjunto de substâncias + forma farmacêutica canônica.
   - Substância: número DCB quando a denominação casa com a lista DCB (casamento por chave normalizada em camadas: exata, grafia, qualificador); sem casamento, o nome normalizado da fonte. Sais e hidratos são denominações DCB distintas e não são reduzidos à base.
   - Forma: forma física declarada no registro (`CO_FORMA_FISICA`), canonicalizada só como chave de agrupamento por uma tabela revisável em `references/`; a via entra quando faz parte da forma (ex.: "SOLUCAO INJETAVEL"). Não há campo de via inferido, e grafias distintas da fonte ("SOLUCAO" e "SOLUCAO ORAL") não são unidas.
   - Regras revisáveis (formas, grafias de hidratação, forma do nome de sais, qualificadores) em `references/clinical_medicines.json`, cada entrada com justificativa. Seguindo o critério do ADR 0002, o arquivo fica fora da lista obrigatória de `reference_root()`: ausente ou inválido, só `clinical_medicines` falha.
   - Escopo: só registros ativos com princípio ativo.
   - Apresentações dentro do grupo por concentração; cada apresentação lista os registros (marcas) que a oferecem.
3. Identificador estável: `cm-` + 16 primeiros hexadecimais do SHA-256 da chave legível `<substâncias ordenadas unidas por "+">|<forma canônica>`. A chave legível também é publicada.
4. O tipo SNCR sugerido vem primeiro do cadastro e só depois da Portaria 344.
   - **Tipo do cadastro (tipo declarado):** só o tipo explícito do texto de restrição do registro ("Notificação de Receita A/B/B2" → NRA/NRB/NRB2; "Receita de Controle Especial" → RCE). O texto "retenção de receita" declara RET somente quando o grupo não se enquadra em nenhuma lista 344. O tipo que `medicines` deriva das listas do próprio registro quando falta texto explícito (`sncr_prescription_types`) não é tipo do cadastro: não vota como cadastro e só é publicado para auditoria. A leitura do texto tem uma fonte única, a mesma função usada por `medicines` (`prescription::restriction_text_types`, extraída de `classify_prescriptions` sem mudança de comportamento), aplicada às restrições do registro na projeção interna do catálogo. Registro sem tipo declarado tem cadastro vazio.
   - **Regra da Portaria:** listas em que as substâncias se enquadram, com critério só por substância (`PortariaClassifier::classify_substances`). Quando um adendo depende de dose ou formulação, a regra é resolvida por apresentação (mg por unidade posológica em forma unitária, substância única) ou fica indeterminada, com os tipos candidatos. Associações com regra de dose ficam indeterminadas (a concentração não é atribuída por posição), e "liberação prolongada" não é tratada como a "liberação controlada" do adendo da oxicodona. Ela é publicada à parte (`portaria_rule`) no grupo e em cada apresentação.
   - **Marca escolhida (registro):** vale o tipo do cadastro do registro. Com cadastro vazio, vale a regra da Portaria (por apresentação, quando depende de dose).
   - **Qualquer fabricante (grupo e apresentação):** cada registro com tipo declarado vota uma vez, e a opção de voto é o seu conjunto de tipos. O registro sem tipo declarado vota com a reserva da Portaria, isto é, com o tipo que a regra da Portaria do escopo daria a ele; se essa regra não resolve um tipo (indeterminada, por apresentação, sem lista ou resolvida sem tipo), ele não vota. Os votos publicados separam os declarados dos dados pela reserva.
     - Nenhum voto declarado: vale a regra da Portaria, como base da sugestão (os votos pela reserva sozinhos não viram "cadastro").
     - Uma só opção: unanimidade.
     - Várias opções: vence a que coincide com a regra da Portaria (igual ao tipo resolvido, ou contida nos candidatos quando a regra é indeterminada).
     - Nenhuma opção coincide: vence a maioria. Se mais de uma coincidir, vence a maioria entre as que coincidem.
     - Empate na maior contagem: sugestão indeterminada, com as opções empatadas como candidatas. Não há desempate arbitrário.
   - **Eleitorado:** no grupo, todos os registros do grupo. Na apresentação de grupo sem regra de dose, a apresentação herda o grupo, porque o tipo do cadastro é um por registro e a cobertura de apresentações é parcial. Na apresentação de grupo com regra de dose, votam os registros que a oferecem, e a reserva de quem não declara tipo é a regra de dose daquela apresentação. A herança do grupo em apresentações sem regra de dose foi confirmada pelo humano.
   - **Base:** toda sugestão publica a base (cadastro do registro, unanimidade, desempate pela Portaria, maioria, empate, Portaria por lista, Portaria por dose, sem regra), os votos com as contagens (declarados e pela reserva) e as regras da Portaria do escopo, para que a interface explique a sugestão ao médico.
5. Quando o tipo sugerido pelo cadastro difere da regra da Portaria do escopo, a sugestão traz um aviso (`portaria_check`), sem mudar o tipo sugerido. Exemplo: Ansitec, buspirona C1, com cadastro "Notificação de Receita A": a sugestão da marca é NRA, com aviso de que a Portaria indica RCE. Os demais registros de buspirona só têm "retenção de receita", não declaram tipo e votam RCE pela reserva da Portaria, então o grupo e as apresentações sugerem RCE por desempate, sem aviso, e o Ansitec aparece como registro que difere da Portaria. O grupo registra as divergências com contagens e registros, dentro do próprio grupo (não há arquivo separado):
   - registros cujos tipos declarados divergem entre si (os votos pela reserva não contam);
   - registros que diferem da Portaria;
   - registros com listas diferentes das do grupo.

### Orquestração (aplica o ADR 0001)

As dependências do catálogo seguem o [ADR 0001](0001-dependencias-entre-catalogos-em-memoria.md): etapa produtora antes das consumidoras, carregamento único em memória no orquestrador (`StageData` e `require_or_load` em `src/main.rs`), nenhuma etapa consome o dado de outra e o dependente falha inteiro, sem nova tentativa, quando a dependência não está disponível. Esta tarefa acrescenta:

6. A etapa `clinical_medicines` é a 4ª de 9, logo depois das suas três produtoras: `[1]` Portaria 344 (listas), `[2]` Medicamentos (projeção compacta dos registros ativos com princípio ativo) e `[3]` DCB (linhas). Ela só reusa o que essas etapas carregaram; nenhuma fonte é obtida de novo.
7. A etapa Medicamentos retém a projeção e a etapa DCB retém as linhas (gravando uma cópia), só em coleta completa (`--catalog` ausente) e só se a etapa concluir com sucesso. O orquestrador descarta os dois logo depois da etapa 4, antes dos demais catálogos. Como a etapa 4 passa a ser a última consumidora das listas da Portaria 344, o descarte das listas, que o ADR 0001 (decisão 3) põe depois do DCB, passa para depois da etapa 4, junto dos outros dois.
8. Executada sozinha (`--catalog clinical_medicines`), as etapas 1 a 3 não rodam, e a etapa 4 lê as regras locais (`references/clinical_medicines.json`) e carrega uma vez, nesta ordem, as listas da Portaria 344, os medicamentos (obtenção, normalização e projeção) e a DCB, com as mesmas funções de carregamento das etapas produtoras, sem gravar os lotes nem as contagens desses catálogos.

## Consequências

- O consumidor ganha uma entrada por medicamento clínico, com marcas vinculadas para busca e prescrição de marca.
- O identificador muda quando muda a chave: alteração da tabela de formas ou de grafias, nova denominação DCB que passe a casar com uma substância antes sem casamento, ou mudança do conjunto de substâncias. Essas mudanças entram no CHANGELOG como alteração de identificadores.
- Grafias de forma distintas na fonte ("SOLUCAO" e "SOLUCAO ORAL") e hidratos com número DCB próprio continuam em grupos separados: o catálogo não infere equivalências.
- A sugestão é apoio à decisão: os campos de origem de cada registro continuam publicados para auditoria.
- A sugestão respeita o cadastro de cada fabricante: escolhida a marca, vale o cadastro dela. Em "qualquer fabricante", a Portaria entra como voto dos registros sem tipo declarado e como desempate; um cadastro unânime (ou majoritário sem coincidência) que contraria a Portaria só vira a sugestão quando todos os registros do escopo declaram tipo, e sempre com aviso visível. A Portaria não impõe um tipo que nenhum registro do escopo indicou, nem por cadastro nem pela reserva.
- Como só o texto explícito conta como cadastro, os votos declarados são escassos (cerca de 6% dos registros elegíveis têm texto explícito, mais os RET de grupos sem lista). Os registros sem tipo declarado votam com a reserva da Portaria, então, com regra resolvida e pelo menos um registro sem tipo no escopo, a sugestão do grupo ou da apresentação é sempre a da Portaria: um único cadastro contra a Portaria não decide o grupo (ex.: buspirona RCE). A sugestão contrária à Portaria fica restrita a escopos em que todos os registros declaram tipo e nenhum declara o da Portaria, ou em que a regra não resolve tipo. Em troca, cadastros divergentes num grupo grande aparecem só como aviso no registro e nos votos.
- A Portaria não vota disfarçada de cadastro: o tipo derivado das listas do registro fica fora da votação.
- O tipo declarado pode diferir do `sncr_prescription_types` de `medicines` também quando há texto explícito, porque `medicines` ignora o texto em C2, C3, C5 e B1 especial; no catálogo clínico, o texto vale.
- O catálogo `medicines` continua igual (campos e valores). A leitura do texto de restrição é compartilhada com ele; uma mudança nessa leitura muda os dois catálogos.
- A projeção lê todas as restrições do registro, não só as do tipo P; hoje só textos do tipo P mencionam receita, e um teste de guarda sobre a tabela de restrições protege essa premissa.
- A numeração das etapas passa a `[n/9]`: Portaria 344, Medicamentos, DCB, Medicamentos clínicos e depois Cosméticos, Cannabis, SIGTAP, MAPA e Biomarcadores.
- Uma falha da Portaria 344, de Medicamentos ou da DCB derruba também `clinical_medicines`, com um erro que nomeia a primeira dependência indisponível (nessa ordem, depois da leitura das regras locais). Nenhuma fonte é obtida duas vezes na mesma coleta.
- A projeção dos medicamentos e as linhas DCB ficam em memória entre as etapas 2–3 e 4.
- `clinical_medicines` depende também de `references/dcb_classifications.json` (ADR 0002), exigido por `dcb::collect`, e de `references/clinical_medicines.json`. A falta de qualquer um derruba só os catálogos que o usam; o pacote de release precisa levar os dois.
- As listas da Portaria 344 ficam em memória uma etapa a mais (até a etapa 4), não até o fim da coleta.
- Uma dependência nova do catálogo entra como etapa produtora antes da 4 (ADR 0001), ou exige revisar este ADR.
