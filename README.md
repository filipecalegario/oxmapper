# oxmapper

Reimplementação em Rust do [libmapper](https://github.com/libmapper/libmapper), compatível no protocolo com a versão em C. Não é um binding: para usar a lib em C a partir de Rust já existe o `libmapper-rs`.

## Objetivos

1. Fazer mapeamentos direto no browser, sem servidor Python intermediário.
2. Rodar devices em embarcados: ESP32, Bela e similares.
3. Interoperar com o ecossistema atual (webmapper, Max/Pd, Python, devices em C).

## Arquitetura

O ponto central é um núcleo `no_std` + `alloc` e sans-IO: ele contém o modelo de dados, o codec OSC, a máquina de estados do protocolo e, mais tarde, o motor de expressões, mas nunca abre sockets nem lê o relógio. Cada plataforma tem um runtime fino que entrega pacotes e o instante atual ao núcleo e envia o que ele produz.

| Crate | Papel | Alvo |
| --- | --- | --- |
| `oxmapper-core` | Modelo, OSC, protocolo, expressões. Sem E/S. | qualquer (`no_std`) |
| `oxmapper` | Runtime com UDP multicast e TCP | desktop, Linux, Bela |
| `oxmapper-gateway` | Ponte entre o barramento multicast e WebSocket | desktop ou servidor na rede local |
| `oxmapper-wasm` | Grafo e edição de mapas no browser | `wasm32-unknown-unknown` |
| `oxmapper-esp` (futuro) | Runtime para ESP32 | via `esp-idf-svc` (std) primeiro, `embassy` depois |

### Browser

Browsers não falam UDP nem multicast. Por isso o `oxmapper-wasm` roda o mesmo núcleo dentro da página e conversa com o `oxmapper-gateway` por WebSocket; o gateway só repassa pacotes OSC entre o WebSocket e a rede. A lógica do protocolo fica toda no browser, e o gateway pode ser burro e pequeno o bastante para rodar num Raspberry Pi ou no próprio notebook.

### Bela

O Bela roda Linux, então usa o crate `oxmapper` normal. O cuidado é com a thread de áudio, que não pode bloquear nem alocar: a API para atualizar e ler sinais a partir dela deve usar filas sem lock, deixando rede e protocolo numa thread auxiliar.

### ESP32

O caminho mais curto é `esp-idf-svc`, que oferece `std` e sockets com multicast, reaproveitando quase todo o runtime de desktop. Uma versão `no_std` com `embassy-net` vem depois, se memória ou consumo exigirem.

## Roteiro

1. Codec OSC, registro de nome (`/name/probe`, `/name/registered`) e anúncio (`/device`). Meta: o device aparece no webmapper.
2. Sinais e mapas diretos ou lineares entre um device oxmapper e um device em C.
3. Gateway WebSocket e o primeiro grafo no browser.
4. Motor de expressões, com os casos de `test/testparser.c` do libmapper como testes diferenciais.
5. Instâncias, mapas convergentes e troca do local de processamento.
6. Runtime ESP32.

O libmapper em C (clonado ao lado, em `../libmapper`) serve de referência e de oráculo nos testes de interoperabilidade.

## Licença

LGPL-2.1-or-later, a mesma do libmapper, já que o código é escrito lendo a implementação original.
