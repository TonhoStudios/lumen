# 0.15.0

## Novas funcionalidades

- Formulários HTML enviam campos por GET e POST, com suporte a `action`, `method` e substituições pelo botão de envio. A resposta abre na mesma janela.
- Tentar enviar um formulário incompleto move o foco ao primeiro campo obrigatório inválido. Rótulos associados ativam o controle por clique.

## Correções

- Grupos de rádio com o mesmo nome em formulários distintos mantêm seleções independentes.
- Redirecionamentos HTTP para outra origem removem os cabeçalhos de cookie e autorização da requisição anterior.
