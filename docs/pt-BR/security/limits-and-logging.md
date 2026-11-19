# Modelo de Segurança: Limites de Recursos e Log de Erros em Quatro Níveis

O Lumen trata todas as entradas de documentos, folhas de estilos, fontes e quadros entre processos como não confiáveis. A segurança apoia-se em três pilares integrados: segurança de memória (`#![forbid(unsafe_code)]`), orçamentos explícitos de recursos (`lumen-limits`) e persistência sanitizada de erros em quatro níveis (`lumen-error`).

---

## 1. Política de Zero `unsafe` no Núcleo

- `[workspace.lints.rust]` define `unsafe_code = "forbid"` em `Cargo.toml`.
- Todos os crates centrais também declaram `#![forbid(unsafe_code)]` na raiz do crate.
- Leitura de tabelas binárias (`lumen-font`), tokenização HTML/CSS (`lumen-html`, `lumen-css`), indexação em arena (`lumen-dom`), rasterização (`lumen-raster-cpu`) e enquadramento IPC (`lumen-ipc`) utilizam exclusivamente slices seguros verificados em limites e aritmética checada.

---

## 2. Orçamentos Nativos Rígidos (`lumen-limits`)

`lumen-limits` previne exaustão de memória, estouro de pilha, overflow em multiplicação de inteiros e negação de serviço algorítmica verificando cada teto com `ResourceLimits`, `check_limit` e `BudgetCounter` antes de alocar ou iterar.

### Tetos Configurados (`ResourceLimits`)

| Campo | Código `LimitKind` | Teto Padrão | `strict_for_tests()` |
| :--- | :--- | ---: | ---: |
| `max_html_bytes` | `HTML_BYTES` | 4 MiB (`4.194.304`) | 64 KiB (`65.536`) |
| `max_css_bytes` | `CSS_BYTES` | 2 MiB (`2.097.152`) | 32 KiB (`32.768`) |
| `max_font_bytes` | `FONT_BYTES` | 8 MiB (`8.388.608`) | 256 KiB (`262.144`) |
| `max_dom_nodes` | `DOM_NODES` | `10.000` | `256` |
| `max_dom_depth` | `DOM_DEPTH` | `256` | `32` |
| `max_attributes_per_element` | `ATTRIBUTES_PER_ELEMENT` | `128` | `16` |
| `max_string_bytes` | `STRING_BYTES` | `65.536` | `4.096` |
| `max_css_rules` | `CSS_RULES` | `8.192` | `256` |
| `max_selectors_per_rule` | `SELECTORS_PER_RULE` | `64` | `16` |
| `max_declarations_per_rule` | `DECLARATIONS_PER_RULE` | `128` | `32` |
| `max_font_glyphs` | `FONT_GLYPHS` | `16.384` | `1.024` |
| `max_glyph_contours` | `GLYPH_CONTOURS` | `128` | `32` |
| `max_glyph_points` | `GLYPH_POINTS` | `2.048` | `512` |
| `max_composite_glyph_depth` | `COMPOSITE_GLYPH_DEPTH` | `16` | `4` |
| `max_layout_boxes` | `LAYOUT_BOXES` | `20.000` | `512` |
| `max_layout_steps` | `LAYOUT_STEPS` | `100.000` | `4.096` |
| `max_display_items` | `DISPLAY_ITEMS` | `50.000` | `2.048` |
| `max_positioned_glyphs` | `POSITIONED_GLYPHS` | `100.000` | `4.096` |
| `max_framebuffer_width` | `FRAMEBUFFER_WIDTH` | `4.096` px | `1.024` px |
| `max_framebuffer_height` | `FRAMEBUFFER_HEIGHT` | `4.096` px | `1.024` px |
| `max_framebuffer_bytes` | `FRAMEBUFFER_BYTES` | 64 MiB (`67.108.864`) | 4 MiB (`4.194.304`) |
| `max_clip_stack_depth` | `CLIP_STACK_DEPTH` | `64` | `16` |
| `max_opacity_stack_depth` | `OPACITY_STACK_DEPTH` | `64` | `16` |
| `max_ipc_frame_bytes` | `IPC_FRAME_BYTES` | 16 MiB (`16.777.216`) | 1 MiB (`1.048.576`) |

- `ResourceLimits::validate_framebuffer_dimensions(width, height)` usa multiplicação verificada (`checked_mul`) antes de validar `max_framebuffer_bytes`, evitando que dimensões forjadas causem overflow em `usize`.
- `BudgetCounter` rastreia o consumo incremental (como `LayoutSteps`) com `saturating_add`, retornando `LimitViolation` sem overflow e sem avançar o estado além do teto.

---

## 3. Log de Erros em Quatro Níveis (`lumen-error`)

Todo erro em tempo de execução, violação de limite, degradação de subsistema e panic não tratado passa por `lumen-error` (`LumenError`, `record`, `report_error`, `install_panic_hook`) e é persistido em formato JSON Lines (`ErrorLogEntry`) em quatro arquivos separados por severidade.

### Níveis de Severidade e Arquivos

| `ErrorTier` | Arquivo de Log | Falhas Esperadas |
| :--- | :--- | :--- |
| `Critical` | `critical.jsonl` | Quedas de processo, panics não tratados (`install_panic_hook`), falhas de inicialização de sandbox/IPC, falhas de inicialização de GPU/janela, erros irrecuperáveis de inicialização |
| `High` | `high.jsonl` | Falhas centrais de pipeline: quadros IPC corrompidos ou acima do limite, falha de recuperação de queda de processo de conteúdo, violações de política TLS/segurança, violações críticas de limite de recurso |
| `Medium` | `medium.jsonl` | Degradação recuperável de subsistema: HTML/CSS/fonte/imagem malformado rejeitado pelos limites, timeout de requisição de rede, fallback não fatal de renderização |
| `Low` | `low.jsonl` | Eventos menores não críticos: propriedades ou regras CSS desconhecidas ignoradas, falha em metadados opcionais, falha silenciosa em verificação em segundo plano |

### Locais de Armazenamento (`default_log_dir`)

Os logs são gravados em `<app_config_dir>/logs/errors/` conforme o sistema operacional:

- **Windows:** `%APPDATA%\Lumen\logs\errors\` (fallback: `%USERPROFILE%\AppData\Roaming\Lumen\logs\errors\`)
- **Linux:** `$XDG_CONFIG_HOME/lumen/logs/errors/` (fallback: `$HOME/.config/lumen/logs/errors/`)
- **Sobrescrita Explícita:** variável de ambiente `LUMEN_LOG_DIR`, `set_log_dir_override(...)` ou `ScopedThreadLogDir::new_temp(...)` por thread para testes automatizados isolados.
- **Fallback:** `<system_temp_dir>/lumen/logs/errors/` quando nenhuma variável de diretório de configuração do usuário estiver definida.

### Esquema JSONL

Cada registro escrito por `ErrorLogger::write_error` é um objeto JSON compacto em uma única linha encerrada por `\n`:

```json
{"timestamp_ms":1700000000000,"tier":"high","subsystem":"ipc","code":"IPC_FRAME_BYTES","message":"resource limit IPC_FRAME_BYTES exceeded: attempted 20971520 (limit 16777216)"}
```

Identificadores válidos de `Subsystem`: `limits`, `dom`, `html`, `css`, `font`, `layout`, `display`, `raster_cpu`, `ipc`, `engine`, `cli`.

---

## 4. Sanitização Obrigatória de Logs (`sanitize_message`)

`LumenError::new` e `ErrorLogEntry::to_json_line` sempre sanitizam o texto de erro antes da gravação para impedir que segredos ou conteúdo bruto do usuário cheguem ao disco:

1. **Normalização de Caracteres de Controle:** Converte e colapsa caracteres de controle (`\n`, `\r`, `\t`, etc.) em espaços simples, prevenindo injeção de linhas no JSONL.
2. **Redação de Credenciais em URL:** Substitui userinfo embutido em URLs (`esquema://usuario:senha@host/...`) por `esquema://[REDACTED]@host/...`.
3. **Redação de Tokens Bearer:** Substitui payloads `Bearer <token>` por `Bearer [REDACTED]`.
4. **Redação de Pares Chave-Valor Sensíveis:** Mascara valores associados a chaves sensíveis (`authorization`, `proxy-authorization`, `x-api-key`, `api_key`, `apikey`, `access_token`, `refresh_token`, `auth_token`, `session_id`, `token`, `password`, `passwd`, `secret`, `client_secret`, `private_key`, `access_key`, `credential`, `credentials`, `cookie`, `set-cookie`) para `[REDACTED]`.
5. **Padrões Conhecidos de Tokens:** Mascara tokens reconhecíveis (como JWTs iniciados em `eyJ` ou chaves prefixadas como `sk_`, `ghp_`, `gho_`) para `[REDACTED]`.
6. **Limite de Tamanho UTF-8:** Trunca mensagens sanitizadas com segurança em fronteiras de caracteres UTF-8 até no máximo `512` bytes.
