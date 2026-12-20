# Lumen WebView

**Prévia experimental 0.16.1** — O [componente Rust](../architecture/webview.md) e os [SDKs do runtime](../architecture/distribution.md) oferecem janelas incorporadas, páginas independentes e quadros fora da tela.

## Validação

1. Executar os exemplos, os testes dos SDKs e as páginas servidas por HTTP local. Comparar os quadros RGBA8 de referência no Windows e no Linux.
2. Verificar requisições bloqueadas, cancelamento, isolamento entre perfis, falha e recuperação do processo auxiliar e atualizações assinadas.
3. Validar separadamente o cliente distribuído no Spark. O Spark controla a interface do navegador e as abas. Preservar sua integração atual com o motor até o adaptador passar nas verificações de compatibilidade.

## Trabalho restante

Atender pelo host os pedidos que uma página faz depois de carregar (`fetch()`, scripts e imagens adicionados por scripts), para que aplicações que carregam código sob demanda iniciem dentro de um WebView. Acompanhar estabilidade da API, perfis persistentes, cobertura de plataformas e integração com o navegador antes de uma versão estável. O fluxo de tags publica artefatos experimentais após a configuração das assinaturas e dos registros.
