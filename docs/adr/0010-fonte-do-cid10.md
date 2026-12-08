# 0010 — Fonte do CID-10: SIM v2019 completado pelo CSV DATASUS 2008

- Status: Aceito (esboço aprovado pelo humano em 2026-12-08)
- Data: 2026-12-08
- Tarefa: 2026-12-08-cid10-fhir
- Complementa [0005](0005-tetos-e-procedencia-das-fontes-externas.md). As duas fontes chegam por FTP e HTTP em texto aberto, por isso têm o SHA-256 fixado no código. A decisão 7 do 0005 ("pino de hash não adotado") não vale para elas.

## Contexto

Não existe publicação oficial única, completa e atual do CID-10 brasileiro. O CodeSystem `BRCID10` do IG de terminologia.saude.gov.br não traz conceitos (`content: not-present`). Os candidatos analisados:

| Fonte | Códigos | Nomes | Observação |
|---|---|---|---|
| SIM, tabelas TabWin v2019 (`CID10_01..22.CNV`) | 14.465 | completos e com acento | rótulo cortado no campo de ~100 caracteres; contém todos os códigos do SIGTAP e do CSV 2008; tem U07.1 e U09.9 |
| CSV DATASUS 2008 | 14.233 distintos (263 categorias aparecem também em SUBCATEGORIAS, com o mesmo nome) | completos | sem os códigos novos (COVID e outros) |
| SIGTAP `tb_cid` | 14.246 | abreviados e com erros | — |

O humano escolheu o SIM e mandou cruzar com o CSV 2008 **pelo código**. A comparação de prefixo dos nomes serve só para conferência.

Os arquivos estão em:

- `ftp://ftp.datasus.gov.br/dissemin/publicos/SIM/CID10/TAB/OBITOS_CID10_TAB.zip`, pasta `tabdo/`. É a mesma pasta, com o mesmo SHA-256, do `CNVS_CID10_v2019.rar`. O ZIP muda por causa de outras tabelas (há um `CNES26.DBF` de 2026).
- `http://www2.datasus.gov.br/cid10/V2008/downloads/CID10CSV.zip`, de 2007-10-01. Só responde em HTTP: o HTTPS recusa a conexão, e o 403 vinha da página da pasta.

## Decisão

1. **Catálogo `cid10`.** Os lotes ficam em `cid10/`, com contagem `counts.cid10`. O `sigtap/cid10` e o `cid10_codes` continuam como estão. O formato do documento está no README.
2. **Nome.** Vem do rótulo do SIM. Quando o campo chega ao limite (98 caracteres ou mais, sem continuação na cauda), entra o nome do CSV 2008 com o mesmo código (`display_source = datasus_2008`). Prefixo divergente só gera aviso, depois de normalizar as aspas. Código no limite e sem correspondência no CSV recebe `truncated = true`. Os avisos e os casos especiais vão para `cid10-report.json`.
3. **Marcadores.** O `@`, o `&` e o `#` antes do código não têm legenda no pacote e vão brutos em `sim_marker`, sem interpretação. Nenhum código é descartado por causa deles.
4. **Transporte.** O FTP usa o crate `suppaftp` sem TLS (MIT/Apache-2.0), dentro de `fetch_file_limited`, com o mesmo teto, a mesma gravação, o mesmo `download-control.json` e o mesmo `--reuse-sources` das outras fontes.
5. **Pinos.** O código guarda o SHA-256 de cada um dos 22 `tabdo/CID10_NN.CNV` (não o do ZIP, que muda por outras tabelas) e o do `CID10CSV.zip`. Hash diferente recusa a fonte. O operador deve:
   1. baixar a fonte;
   2. comparar o conteúdo novo com o anterior (`diff` dos CNV decodificados de Windows-1252);
   3. revisar o parse e a regra do nome, se for preciso;
   4. só então atualizar o hash em `src/cid10.rs`.

## Consequências

- Uma atualização do CID-10 no SIM exige rever o pino, e não passa sem que alguém veja. É o esperado de uma lista que muda pouco.
- O gerador passa a depender de saída FTP (porta 21, modo passivo).
- O `ZipLimits` próprio (`CID10_SIM_ARCHIVE`) cobre as 1.032 entradas do ZIP, que o `ARCHIVE` (1.000) recusaria.
- Nas fontes de hoje: 2.199 nomes chegam ao limite, 2.193 deles são completados pelo CSV, há 1 aviso (B95.2, em que o SIM tem o nome mais novo) e 6 códigos ficam `truncated`. Quatro desses seis parecem completos, mas a regra não tem como saber.

## Revisão — ciclo 1 (2026-12-08)

Decisões do humano e achados da revisão, que valem sobre o texto acima.

6. **Remissão em `replaced_by`.** O SIM termina 13 nomes com ` >> <código>` (A90 e A91 apontam para A97; U80, U800, U801, U808, U81, U810, U818, U88, U89, U898 e U899, para U82). O gerador tira a remissão do `display` e a publica no campo novo `replaced_by`: `null` ou o código **sem ponto**, no mesmo formato de `code`. O código antigo continua na lista. **O contrato do documento muda de 8 para 9 campos**: `catalog`, `code`, `code_dotted`, `kind`, `display`, `display_source`, `truncated`, `sim_marker`, `replaced_by` (o JSON sai com as chaves em ordem alfabética). Quem lê o lote com `deny_unknown_fields` precisa do campo. A execução **falha** (não só avisa) quando o nome tem `>>` fora do formato ` >> <código>` no fim, ou quando o destino não existe na lista: o conjunto de códigos é fechado e fixado por hash, então um destino ausente é um erro da fonte, e publicar um ponteiro que o consumidor não resolve seria pior que recusar. O `display` publicado nunca traz `>>`.
7. **Espaços do nome.** Os espaços repetidos viram um só e as pontas saem (7 nomes, como A32.7, J09 e G04.1), nos nomes do SIM e do CSV 2008. A conferência do prefixo usa os nomes já reduzidos, então um espaço duplo não gera aviso.
8. **Prazo do download FTP.** Além do tempo de cada leitura (180 s), o download inteiro (conexão, login e corpo) tem prazo de 600 s por tentativa. Passado o prazo, o erro cita a fonte e o prazo, as duas conexões são fechadas e o laço de nova tentativa não repete (o erro não é de E/S).
9. **Sem pino do ZIP de óbitos inteiro.** O `OBITOS_CID10_TAB.zip` traz outras tabelas que mudam (há um `CNES26.DBF` de 2026), então um hash do ZIP quebraria sem que o CID-10 tenha mudado. Bastam os pinos por tabela (22 CNV e o CSV 2008) e os limites do `open_zip` (entradas, bytes por entrada e bytes no total), que cobrem o resto do ZIP.

## Apêndice — pinos medidos em 2026-12-08

`CID10CSV.zip`: `84f23809275575f751255048064bbb244b0de33fd5987ab98df0f98e5f5d2c95`.

`OBITOS_CID10_TAB/tabdo/` (o nome está em maiúsculas; no ZIP, `CID10_19`, `CID10_21` e `CID10_22` terminam em `.cnv`):

```
CID10_01.CNV 828ed0d5cfbe5048b43e2e2ea5677a44e03cf48ad43b50fbfa48252953eb6b2b
CID10_02.CNV 285811310232b4d06d48739d63c40da9e6bf10087145cba4d0ed9d8d4a7b81a7
CID10_03.CNV 0dc9e96e58aae99e5a25b6a883c318bffe422332161ad3aff9827b02d5764c5f
CID10_04.CNV c39ca5f316fa30906f5062bf6a3dc319df491840a383f5a5b10c1eb88bc588d9
CID10_05.CNV 060b869224aa18166cb0c8fedd2a07a4a65e43018674140649842ba11fa58121
CID10_06.CNV 5c4076970132547b535c81e0beb450f9273ea6f6e99937da21bffedb9943b543
CID10_07.CNV 6f6f01672a6a668bef4c6c22a9eac9f05a093ab261ac717c537d03a5daa86e57
CID10_08.CNV 05e4bd029f9151422d4cc79ad36f4842a240c19e7962dec4c49a8a99c487d328
CID10_09.CNV 0f00a62afed083241441bf2442d83382a7630a5ea87364e2058bc264def5d3fc
CID10_10.CNV 00f0ad03f7e31a414ff752c7f875725cbd48ffe8102afb16b7617a79e150aa3d
CID10_11.CNV 327e9ecc816c1d5c22cf3ca20ac74161826f89e62109892eab4bf09c1f64e798
CID10_12.CNV dffb2ba2cefe502fcc15a05b57bd8c11fbdf05cc073f9a66f9ff346a910d3619
CID10_13.CNV 8b44033391c29735864b5bac646fefc487eb016446007c3fb672fb060684922f
CID10_14.CNV 4a6bbb6fb0d302269b7123d367920e0e4b3b4999a069107fab7af2b143fe3be5
CID10_15.CNV d2f3a37e8f8a78da752eb88787b1b78a4b5b0551fd6cfbf59686b1ebcc2ee4a3
CID10_16.CNV 1c0f549659bbd0fc909a6e141c24e01ff44d4161fe85cf8140e27fa0cbba1f82
CID10_17.CNV 0ae744941d56bf0ff2cad6a1c046f22c7089c4425ace04e1ba306c9780db0a99
CID10_18.CNV cf88d3380bd50c869eda9da59acbbfa6d4ec31f09bb5315f17f28d9e97d63bc6
CID10_19.CNV 78d109448b0a18abee8fb81cd37f7d00ec30540e96fc614d5e3ef0e6101d6d3b
CID10_20.CNV 7d9ecceae9ed2226404591839a7a3ec9d15884c95e3ca84775a5a5938fd8924a
CID10_21.CNV 82f707bb4074d106abccddf6689e2f6d7c1c2c206cedcbf37faf551e7a102d5a
CID10_22.CNV f5bccffded7757010b83c628230702725dbc05b2a996dc8427a78ee96729f4fd
```
