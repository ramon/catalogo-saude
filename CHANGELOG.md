# Histórico de alterações

As mudanças relevantes do Catálogo Saúde estão registradas neste arquivo.
O formato segue [Keep a Changelog](https://keepachangelog.com/pt-BR/1.1.0/),
e as versões seguem [Semantic Versioning](https://semver.org/lang/pt-BR/).

## [Unreleased]

### Adicionado

- Catálogo `clinical_medicines` (`--catalog clinical_medicines`), em
  `clinical-medicines/`, gerado na coleta completa como etapa `[4/9]`, depois
  de Portaria 344, Medicamentos e DCB. Agrupa os registros ativos por
  substância DCB e forma farmacêutica, com apresentações por concentração,
  registros vinculados (marca, fabricante, categoria), listas da Portaria 344,
  tipo de receita SNCR sugerido e divergências. A sugestão segue primeiro o
  tipo explícito do cadastro de cada registro, com a Portaria 344 como
  desempate e reserva, e registra a base, os votos e o aviso quando o cadastro
  difere da Portaria. O catálogo `medicines` não muda. As regras de grafia e de
  forma ficam em `references/clinical_medicines.json`, que deve acompanhar o
  executável; sem ele, só `clinical_medicines` falha. O `id` de um grupo muda
  quando muda a sua `key` (por exemplo, com uma nova versão das regras). O
  registro sem tipo declarado vota com a reserva da Portaria 344, inclusive a
  opção "sem receita especial" (`[]`) quando a regra não atribui tipo SNCR. Só
  números DCB formados por dígitos entram no casamento, e um número repetido
  com nomes diferentes é conflito e não casa nenhuma substância. Em `presentations[].items[]`, o
  campo `hospital_restricted` é booleano ("S" vira `true`, "N" vira `false`,
  vazio ou outro valor vira `null`); em `medicines` segue o texto da fonte.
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
  (`[]`) quando não se enquadra. Limitação conhecida: a comparação não
  identifica todos os sais, hidratos e isótopos, e pode marcar derivados que
  não são o mesmo composto.
- `dcb/classifications/`: legenda publicada com a contagem de registros por
  sigla.

### Alterado

- A numeração das etapas da coleta completa passa de `[n/7]` (v0.7.0) para
  `[n/9]`, com as etapas novas de DCB e de medicamentos clínicos. As listas da
  Portaria 344 ficam em memória até a etapa de medicamentos clínicos, a última
  consumidora, e a falha de Portaria 344, Medicamentos ou DCB também interrompe
  `clinical_medicines`.
- Ordem das etapas da coleta completa segue as dependências: `[1/9]` Portaria
  344, `[2/9]` Medicamentos, `[3/9]` DCB, `[4/9]` Medicamentos clínicos, depois
  Cosméticos, Cannabis, SIGTAP, MAPA e Biomarcadores.
- A fonte da Portaria 344 é obtida e normalizada uma única vez por execução e
  reutilizada em memória pelas etapas que dependem dela. Medicamentos deixa de
  baixá-la novamente.
- Uma falha na etapa Portaria 344 interrompe `medicines`, `dcb` e
  `clinical_medicines`, com erro que nomeia a dependência; os demais catálogos
  seguem.
- A lista DCB é localizada pelo título e pelo cabeçalho da planilha, e não pelo
  nome da aba, porque a Anvisa renomeou as abas para "Planilha1" e "Planilha2".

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

## [0.5.1] - 2026-10-31

### Corrigido

- Descobre automaticamente o ZIP SIGTAP mais recente no diretório de tabelas
  do repositório RenatoKR/SIGTAP.

## [0.6.0] - 2026-11-07

### Adicionado

- Catálogo de 260 biomarcadores com códigos LOINC, aliases, unidades e faixas
  de referência, incluindo variantes por sexo, idade e gestação.
- Registro bibliográfico das fontes das faixas, com atribuição e avisos de
  licença do catálogo de origem e do conteúdo LOINC.
- Opção `--catalog biomarkers` para gerar definições e fontes em lotes JSON.

## [0.7.0] - 2026-11-12

### Adicionado

- Catálogo de procedimentos de saúde SIGTAP dos grupos 03 e 04 em
  `sigtap/health-procedures/`, preservando o catálogo diagnóstico do grupo 02.
- Vínculos detalhados entre SIGTAP e TUSS para os procedimentos dos grupos 02,
  03 e 04, com nome TUSS, situação e grau de equivalência publicados pela ANS.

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

[0.5.0]: https://github.com/ramon/catalogo-saude/compare/v0.4.0...v0.5.0
[Unreleased]: https://github.com/ramon/catalogo-saude/compare/v0.7.0...HEAD

[0.5.1]: https://github.com/ramon/catalogo-saude/compare/v0.5.0...v0.5.1
[0.6.0]: https://github.com/ramon/catalogo-saude/compare/v0.5.1...v0.6.0
[0.7.0]: https://github.com/ramon/catalogo-saude/compare/v0.6.0...v0.7.0
[0.3.0]: https://github.com/ramon/catalogo-saude/compare/v0.2.2...v0.3.0
[0.4.0]: https://github.com/ramon/catalogo-saude/compare/v0.3.0...v0.4.0
[0.2.2]: https://github.com/ramon/catalogo-saude/compare/v0.2.1...v0.2.2
[0.1.0]: https://github.com/ramon/catalogo-saude/releases/tag/v0.1.0

[0.2.0]: https://github.com/ramon/catalogo-saude/compare/v0.1.0...v0.2.0

[0.2.1]: https://github.com/ramon/catalogo-saude/compare/v0.2.0...v0.2.1
