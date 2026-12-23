# Distribuição do Lumen WebView

A versão 0.16.3 é uma prévia experimental para x64. As APIs podem mudar. O executável e os SDKs compartilham o protocolo 1. A publicação depende de acesso aos registros e de uma versão assinada.

## Executar uma página

Extraia todo o runtime portátil ou instale o runtime compartilhado. Mantenha o processo auxiliar, a biblioteca nativa e o runtime juntos. O Windows usa `%LOCALAPPDATA%\Lumen\Runtime`. No Linux, os pacotes são instalados em `/opt/lumen/runtime` e o executável é `lumen-webview`. Execute sem argumentos para abrir a demonstração.

```powershell
LumenWebView.exe --file "C:\app\index.html" --width 1024 --height 720
LumenWebView.exe --url https://example.org --frameless
LumenWebView.exe --file "C:\app\index.html" --png preview.png
```

## Integrar um cliente

| Linguagem | Pacote | Canal |
| --- | --- | --- |
| Rust | `lumen-webview` | crates.io |
| C / C++ | `lumen-webview` | CMake, vcpkg |
| C# | `Lumen.WebView` | NuGet |
| Python | `lumen-webview` | PyPI |
| Node.js | `lumen-webview` | npm |
| Java | `io.github.tonhostudios:lumen-webview` | Maven Central |
| Go | `github.com/TonhoStudios/lumen/sdk/go` | Go Modules |

O SDK inclui o pacote do runtime, os fontes e exemplos executáveis. O cliente Rust se chama `lumen-runtime-client` no workspace e recebe o nome `lumen-webview` no pacote. O [WebView interno](webview.md) continua disponível para quem desenvolve o motor. No CMake, defina `LUMEN_RUNTIME_DIR`, adicione `sdk/c` como subdiretório e vincule `Lumen::WebView`.

Informe o caminho absoluto do executável no construtor ou defina `LUMEN_RUNTIME`. Sem configuração, os clientes procuram uma pasta portátil `Lumen` ao lado da aplicação e depois a instalação compartilhada. O Python carrega a biblioteca nativa ao lado do runtime. Para C#, copie a biblioteca nativa para junto da aplicação como `LumenWebView.dll` ou `libLumenWebView.so`. Mantenha a versão sincronizada com o runtime.

```python
from lumen_webview import WebView

with WebView(640, 360) as view:
    view.load_html("<title>Preview</title><h1>Lumen</h1>")
    print(view.evaluate("document.title"))
    rgba = view.command("frame")[8:]
```

## Protocolo e propriedade dos recursos

Cada WebView inicia seu próprio runtime com `--stdio`. C, C++, C# e Python usam a ABI nativa. Rust, Node.js, Go e Java usam diretamente o mesmo protocolo por pipes. Uma requisição contém a quantidade de bytes em 32 bits little-endian seguida pelo comando UTF-8 e um argumento opcional separado pelo primeiro espaço. Limite as requisições a 4 MiB mais 32 bytes. As respostas seguem o mesmo formato e começam com um byte de estado, zero para sucesso e um para código de erro. Rejeite respostas acima de 72 MiB. Confira o primeiro campo de `version` antes de carregar um documento.

```text
version    html HTML    file PATH    url URL    address    title
history    back    forward    reload    stop    event    close
resize WIDTH HEIGHT    attach PARENT X Y    show    frame    png
tick MS    click X Y    hover X Y    scroll DX DY    text TEXT
key NAME    focus true|false    eval JS    allow ORIGIN    send TEXT    receive
permissions all|web|local|inline    profile NAME    clear-cookies    clear-storage
```

- Cada chamada recebe uma resposta. `event` consome um evento ou retorna vazio. A fila mantém os 128 mais recentes. Enviar `stop` durante uma carga explícita de URL cancela a operação. Os clientes síncronos serializam as chamadas. Execute chamadas bloqueantes fora da thread da interface. A ABI vincula cada identificador à thread que o criou. Copie os dados dentro do callback.
- `attach` cria uma janela filha do HWND ou XID do X11 informado, em pixels físicos. Use `resize` para redimensionar. `show` abre uma janela separada. Mantenha o cliente ativo enquanto a aplicação precisar dele. `frame` começa com largura e altura em 32 bits little-endian, seguidas por pixels RGBA8 de cima para baixo, com quatro bytes por pixel. Avance os temporizadores fora da tela com `tick`.
- `permissions` controla os próximos carregamentos principais. O padrão é `all`. HTML direto recebe origem opaca. Apenas a aplicação escolhe arquivos locais. Seus recursos ficam restritos ao diretório do documento. Links HTTP(S) navegam pela aplicação. Envios externos de formulário são bloqueados. O runtime carrega os recursos do documento sem habilitar rede direta para scripts no processo auxiliar.
- `eval` aceita código confiável da aplicação e retorna valores primitivos como texto. Chame `allow` com a origem web atual exata antes de trocar mensagens. A página usa `window.lumen.postMessage(text)` e `window.lumen.onmessage`. A aplicação usa `receive` e `send`. A navegação revoga a permissão.
- Os perfis mantêm cookies em memória por WebView. Trocar de perfil substitui o documento e o histórico. O armazenamento do DOM é privado por carregamento. `clear-storage` limpa o perfil ativo e a página. Em uma falha de comunicação, o runtime inicia outro processo auxiliar e emite `recovered`. Recarregue explicitamente. Fechar o cliente encerra o processo auxiliar.
- No Spark, use um cliente por aba. A área de visualização atual pode usar `png` com codificação Base64 no adaptador ou consumir `frame` diretamente. Mapeie as ações das abas para comandos e consulte `history`, `address` e `title`. Preserve a integração atual até validar a migração separadamente.

## Compilar e publicar

Use Rust estável, Python 3.11+, Node.js com npm, Go 1.21+, JDK 17+, .NET 10, ferramentas de compilação C/C++, Inno Setup 6 no Windows e dpkg e rpm no Linux. O teste de assinatura usa cryptography para Python com uma chave descartável.

```sh
cargo build --workspace --release --locked
python tools/distribution/integration.py
python tools/distribution/package.py
python tools/distribution/smoke.py
python tools/distribution/registries.py
python tools/distribution/test_update.py
```

A saída fica em `target/distribution/0.16.3`. Verifique `SHA256SUMS` antes da instalação. O atualizador offline aceita `--apply CAMINHO_DO_UPDATE_LUP` e `--rollback`. Feche as instâncias antes de atualizar. A atualização deve ser assinada para a plataforma e ter versão compatível mais recente. Compilações locais sem chave configurada rejeitam atualizações. Não há downloads automáticos.

### Publicação por tag

Defina a variável do repositório `LUMEN_UPDATE_PUBLIC_KEY` com a chave pública Ed25519 de 32 bytes em hexadecimal. Para o primeiro lançamento, defina `LUMEN_FIRST_RELEASE_TAG=v0.16.1` e envie essa tag manualmente quando estiver pronto. Antes de assinar, o fluxo consulta os quatro nomes ainda sem publicação e confere o pacote provisório de `tonhostudios` no npm. Uma falha na consulta ou um conflito interrompe a publicação. Ao repetir o fluxo, um pacote existente exige o marcador de conclusão correspondente no rascunho. Uma consulta sem resultados não reserva o nome.

Após o primeiro lançamento, confirme a titularidade dos cinco pacotes e defina `LUMEN_REGISTRY_NAMES_VERIFIED=true` para as próximas versões. Remova `LUMEN_FIRST_RELEASE_TAG` após a conclusão. Nenhuma dessas variáveis dispara a publicação.

Restrinja o ambiente `release` a tags de versão. Guarde nele apenas `LUMEN_UPDATE_KEY_B64` (PEM PKCS#8 em base64), `GPG_PRIVATE_KEY` (chave de assinatura ASCII para uso não interativo), `CENTRAL_TOKEN` (base64 do usuário e da senha do token do Central separados por dois-pontos) e `CARGO_REGISTRY_TOKEN`. Publique a chave pública GPG antes do envio ao Maven. Um token Rust limitado a `publish-new` cobre apenas o primeiro envio da crate.

Configure a publicação confiável no PyPI e npm (`lumen-webview`) e no NuGet (`Lumen.WebView`, proprietário `Tonho`). Cada política deve indicar `TonhoStudios/lumen`, workflow `release.yml` e ambiente `release`. Habilite a publicação direta no npm com a tag `preview`. Apenas o job de publicação solicita tokens OIDC. Twine e npm se autenticam automaticamente. NuGet/login fornece uma chave temporária à etapa de envio do .NET. Execute `python tools/distribution/test_release.py` para testar a lógica de publicação localmente, sem rede.

O fluxo compila para as duas plataformas, verifica assinaturas nos testes, assina atualizações e somas de verificação, cria um rascunho e registra os envios concluídos. Repita o job que falhou com os mesmos artefatos. Confira qualquer registro que tenha aceitado um envio antes de gravar o marcador de conclusão. O registro Git do vcpkg usa a branch `lumen-vcpkg` e o módulo Go usa a tag `sdk/go/vVERSÃO` (por exemplo `sdk/go/v0.16.2`). O lançamento no GitHub recebe a marca experimental. Alguns registros tratam a versão numérica como estável.
