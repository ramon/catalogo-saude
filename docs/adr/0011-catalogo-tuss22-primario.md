# 0011 — Catálogo TUSS 22 como tabela primária, cruzado com o SIGTAP

- Status: Aceito (plano 2026-12-08-tuss22 aprovado pelo humano em 2026-12-08: "segue com o recomendado")
- Data: 2026-12-08
- Tarefa: 2026-12-08-tuss22
- Complementa: [0005](0005-tetos-e-procedencia-das-fontes-externas.md) (a OCL é uma fonte nova, com host e tetos próprios; ver a revisão do 0005), [0002](0002-legendas-regulatorias-versionadas-com-fonte.md) (o formato da referência das categorias), [0001](0001-dependencias-entre-catalogos-em-memoria.md) (o SIGTAP e a planilha da ANS são obtidos uma vez numa coleta completa) e [0010](0010-fonte-do-cid10.md) (o mesmo prazo total de 10 minutos).

## Contexto

O catálogo `sigtap` publica os procedimentos dos grupos 02, 03 e 04 do SIGTAP e, em cada um, os códigos TUSS que a planilha da ANS de 2017 mapeia a ele. A tabela primária é a do SIGTAP: um procedimento da TUSS 22 que não tem vínculo "Mapeado" com um SIGTAP desses grupos não aparece. Medido em 2026-12-08, 2.679 dos 5.755 códigos da tabela da planilha ficam de fora, e a busca por código ou nome TUSS não os encontra.

O pedido do humano é inverter a ordem: a lista é a da TUSS 22, relacionada ao SIGTAP, para buscar o procedimento por código ou nome de qualquer das duas tabelas. O SIGTAP importa sobretudo pela categoria dos procedimentos, e o médico precisa listar só os procedimentos que pode solicitar ao paciente (os exames).

## Decisão

1. **Catálogo novo `tuss`.** `--catalog tuss`, etapa `[12/12]` da coleta completa. Os lotes ficam em `tuss/procedures/batch-*.json`, ordenados por `code`, com `counts.tuss_procedures` e o relatório `tuss-report.json`. O catálogo `sigtap` não muda (a saída de `sigtap/*` é idêntica byte a byte, conferida com as mesmas fontes).
2. **Fonte: a OCL da ANS.** A tabela vem da API pública `consulta-ocl.apps.sa-1a.mendixcloud.com` (`/ANS/source` dá o total; `/ANS/concepts/tuss-22?page=N` dá 25 conceitos por página). Os 5.969 conceitos de 2026-12-08 são todos vigentes (dois terminam em 2026-12-31). O site da ANS declara todo o seu conteúdo sob CC BY-ND 3.0 (Atribuição-SemDerivações); não foram encontrados termos específicos para a tabela TUSS na OCL. O gerador copia o código, o nome e as datas, sem alterá-los. Sem pino de SHA: a fonte é HTTPS e viva (ADR 0005, decisão 7), ao contrário das do CID-10.
3. **Um item por código TUSS, com a lista de SIGTAP vinculados.** O vínculo é a linha "Mapeado" da aba "Mapeamento ativos" da planilha da ANS de 2017 (o único de-para oficial), cujo SIGTAP existe no pacote SIGTAP, **de qualquer grupo** (o filtro 02/03/04 e o `tb_tuss` do catálogo `sigtap` não valem aqui). Cada vínculo traz o código, o nome, o grupo, o subgrupo e a forma de organização do SIGTAP, o grau de equivalência (`"1"` a `"5"`, `"dúvida"` ou `null`) e se o Ministério da Saúde validou o mapeamento. TUSS sem vínculo entra com a lista vazia. Valor desconhecido de grau ou de situação recusa o catálogo, em vez de publicar um dado que ninguém conferiu. Pares repetidos ficam com a primeira linha e vão para o relatório.
4. **Área pelo primeiro dígito.** 1 a 4, médica; 5, outros profissionais; 8, odontológica.
5. **Categoria pelo prefixo do código.** A categoria é o grupo da estrutura dos códigos (`4.03` é `403…`). **Os nomes são do projeto**: foram inferidos pelo agente Hank a partir dos termos de cada grupo e aprovados pelo humano em 2026-12-08 (inclusive os dos grupos 3.01 a 3.16 e o 4.13, "Exames especializados"). Não são os nomes da CBHPM, que são protegidos (© AMB), e nenhum nome de cabeçalho da CBHPM entra no repositório. O motivo: nenhuma fonte oficial pública dá grupo a todos os códigos (a tabela tuss-64 foi descartada por lenta e parcial; a tuss-63 cobre só uma parte). O `code` da categoria é o texto do prefixo ou da faixa (`"4.03"`, `"2.01-2.02"`, `"81-87"`, `"5"`); o filtro usa o `code`, e renomear uma categoria muda só o `display`.
6. **Exame por subgrupo.** A marca `exam` diz que o médico pode solicitar o procedimento ao paciente. Vale o subgrupo de 5 dígitos (`40316` é 4.03.16), conforme a classificação do Otlet que cruza a estrutura da CBHPM 2016 (só os códigos) com a tabela tuss-63 da ANS: no capítulo 4, todos os subgrupos são exame, **exceto** `40202`, `40401` a `40404`, `40499`, `40710` (terapia com radioisótopo), `40813`, `40814` (trombólise e ablação, intervencionistas), `40902`, `41002`, `41102` e `41203` a `41206`; fora do capítulo 4, só o `20102` (Holter, MAPA, tilt). O vínculo com um SIGTAP do grupo 02 não é critério (traz ruído, como a cauterização de córnea). Resultado de 2026-12-08: 2.809 exames (2.424 no capítulo 4 mais os 15 do `20102` e os 370 da odontologia). Os 15 códigos que a CBHPM 2016 não tem (subgrupos `30102`, `31603`, `40325`, `40602`, `40903`, `41003` e `41103`) entram com o subgrupo **inferido** (`inferred`), e o relatório os conta.
7. **Odontologia toda exame, provisoriamente.** Os 370 códigos 81 a 87 saem como exame (`exam_prefixes_other.provisional`). Separar exame de tratamento fica como follow-up.
8. **Código fora da tabela.** Subgrupo desconhecido nos capítulos 1 a 4, com o grupo conhecido: o item é publicado com a área e a categoria do grupo e `exam: false`, e o código vai para `unclassified_subgroups` do relatório e para o `stderr`; o catálogo não falha. Grupo ou faixa desconhecidos (nenhum prefixo de categoria casa): o catálogo falha com os códigos, porque ninguém publica sem categoria. Referência ausente ou inválida: só o catálogo `tuss` falha (o arquivo não entra em `reference_root()`, como no 0002).
9. **Referência versionada.** `references/tuss_categories.json`, no formato do 0002 (`schema_version`, `sources` com `kind` e `cites`), com as áreas, as categorias e os prefixos, os subgrupos (`prefix`, `exam`, `inferred`) e os prefixos de exame dos outros capítulos. Só códigos, nomes do projeto e booleanos.
10. **Transporte.** Páginas em série, com o retry de `retryable_download_error`, tempo de 180 s por requisição e prazo total de 10 minutos para a sequência (o mesmo do FTP do CID-10): estourar o prazo é erro sem nova tentativa. Corpo sempre por `bounded_bytes`. A tabela inteira é preservada em `sources/` como um JSON (`ans_tuss22`, `{"total_sources": N, "concepts": [...]}`), só depois de conferida, e `--reuse-sources` a lê sem rede (com a conferência do SHA-256 de `fetch_file`).

## Consequências

- O catálogo tem os 5.969 códigos, 3.068 deles com SIGTAP (4.137 vínculos) e 2.901 com a lista vazia. A busca por código ou nome, tanto da TUSS quanto do SIGTAP, e o filtro por exame, área e categoria ficam por conta da API.
- O gerador passa a precisar de saída HTTPS para o host da OCL. O serviço às vezes responde devagar (uma requisição levou mais de 120 s em 2026-12-08, as seguintes 0,2 s): o prazo total e o retry existem por isso. A coleta completa das 239 páginas levou cerca de 18 s.
- Dois códigos vencem em 2026-12-31. O catálogo publica as datas (`valid_from`, `valid_until`, `implementation_until`) e não filtra; quem consome compara a data.
- A categorização é derivada da estrutura da CBHPM e de uma tabela da ANS, cujo site é CC BY-ND 3.0 (sem derivações). Se essa licença alcançar a categoria e a marca de exame (pergunta em aberto, follow-up de consulta jurídica ou à ANS), os nomes e a marca mudam em `references/`, sem tocar no código.
- A planilha da ANS é de 2017 (TUSS de 2016); um código TUSS mais novo não tem vínculo e entra com a lista vazia.

## Alternativas descartadas

- SIGTAP como tabela primária (o `sigtap` de hoje): deixa 2.679 códigos TUSS de fora.
- Grupo pela tabela tuss-64: lenta e parcial. A tuss-63 no catálogo: os nomes próprios foram aprovados.
- Nomes de cabeçalho da CBHPM: protegidos (© AMB).
- O grupo 02 do SIGTAP como sinal de exame: ruído (cauterização de córnea, amniorredução).
- Pino de SHA do conteúdo da OCL: a fonte é viva e em HTTPS.
