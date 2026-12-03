# Proveniência da fixture da Portaria 344

`portaria_344-20261111T135336.000Z.html` é uma cópia byte a byte da fonte da Portaria SVS/MS nº 344/1998 coletada pelo programa na execução `full-local-20261111`.

| Campo | Valor |
|---|---|
| URL | `https://anvisalegis.datalegis.net/action/ActionDatalegis.php?acao=abrirTextoAto&cod_menu=8542&cod_modulo=310&link=S&numeroAto=00000344&orgao=SVS%2FMS&seqAto=000&tipo=POR&valorAno=1998` |
| Coletada em | 2026-11-11T13:53:36Z |
| Tamanho | 371.673 bytes |
| SHA-256 | `e0387364df1b160539cda23adf3fda8de78c8c2628fb8b5d8b65a0949155eab6` |
| SHA-1 (`download-control.json`) | `01ee551d212cbac77dbb2dd2d65224a2895516e1` |
| Texto | Anexo I, Atualização N. 101, "Redação dada pela Resolução da Diretoria Colegiada Anvisa nº 1.036, de 09/07/2026" |

## Por que o arquivo está no repositório

Os exemplos do README (`portaria_344_lists` de `óxido de codeína`, `sulfato de sódio decaidratado` e outros) são classificações contra uma versão específica da Portaria. Os testes de `src/portaria.rs` (`real_lists_fixture_matches_its_provenance` e `real_lists_classify_the_reviewed_denominations`) classificam a partir desta fonte, normalizada com `normalize_portaria`. O teste `real_lists_fixture_matches_its_provenance` confere o SHA-256 do arquivo; os demais testes não o repetem. Cada exemplo é reproduzível sem rede e sem depender da versão vigente.

A fixture não acompanha a Portaria vigente: uma revisão nova da norma pode mudar a saída real sem mudar os testes. Para atualizar, substitua o arquivo, o SHA-256 do teste e esta tabela, e reconfira os exemplos.

O `.gitattributes` da raiz marca o arquivo com `-text -whitespace` para que o Git preserve os bytes (a fonte tem espaços finais, tabulações e bytes que não são UTF-8) e `git diff --check` não o reprove. Esses bytes fazem parte da prova do SHA-256.
