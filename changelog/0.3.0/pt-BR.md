# Changelog — 0.3.0

## Novas funcionalidades

- Adicionado `lumen-net` (`#![forbid(unsafe_code)]`): cliente HTTP/1.1 e TLS 1.2/1.3 fail-closed com limites rígidos baseado em `rustls` (`0.23.46`) e âncoras CA da Mozilla (`webpki-roots` `1.0.11`), aplicando validação estrita de certificados, descompressão limitada de respostas `gzip`/`deflate`, teto de redirecionamentos, timeouts de conexão/leitura e política de URL/origem bloqueando acesso a `file://` a partir de origens `http://`/`https://`.
- Adicionados tetos de rede em `lumen-limits` (`max_url_bytes`, `max_http_header_bytes`, `max_http_headers`, `max_http_body_bytes`, `max_redirects`, `max_subresources_per_document`, `net_connect_timeout_ms` e `net_read_timeout_ms`) com as respectivas variantes de `LimitKind`.
- Adicionada a variante `Subsystem::Net` (`"net"`) em `lumen-error` para registro sanitizado de erros de rede e TLS em quatro níveis, mascarando automaticamente credenciais em URLs, cabeçalhos de autorização/cookie e tokens secretos.
- Adicionada extração de `<link rel="stylesheet">` (`StylesheetSource` em `lumen-dom` e `lumen-html`) e carregamento limitado de folhas de estilo e `<img src>` remotos em `lumen-engine` respeitando `max_subresources_per_document`.
- Adicionado suporte a URLs `http://` e `https://` em `lumen-cli render` e `lumen-cli open` em conjunto com arquivos HTML locais.

## Melhorias

- Estendido `lumen-ipc` com `HostToNet::CancelFetch` e `NetToHost::FetchError` e testes limitados de roundtrip em quadros `LIPC`.
- Refatorada a descompressão DEFLATE em `lumen-image` para expor os utilitários limitados `inflate_zlib_bounded`, `inflate_raw_deflate_bounded` e `compress_raw_deflate_fixed`, reutilizados por `lumen-net` com `0` dependências extras.
- Atualizado `DEPENDENCIES.md` com versões exatas, autores, licenças SPDX e avisos literais de copyright para `rustls`, `webpki-roots` e todos os pacotes transitivos e de build travados, preservando `0` dependências externas nos outros `14` crates do workspace.
- Atualizados `UNSAFE_AUDIT.md` (`14` de `15` crates do workspace com `#![forbid(unsafe_code)]`), `.github/workflows/ci.yml` (verificação de isolamento de dependências em `lumen-net` e portão de binário release `< 8 MB`), `README.md` e a documentação bilíngue sincronizada (`docs/en/` e `docs/pt-BR/`) para o Marco 3 (`0.3.0`).
