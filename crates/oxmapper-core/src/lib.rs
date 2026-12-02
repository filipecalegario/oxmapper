//! Núcleo do oxmapper: modelo de dados, codec OSC e máquina de estados do
//! protocolo libmapper, sem nenhuma E/S.
//!
//! O núcleo é `no_std` + `alloc` e "sans-IO": ele nunca abre sockets nem lê o
//! relógio. Quem o embala (desktop/Bela, ESP32, browser) entrega pacotes
//! recebidos e o instante atual, e recolhe os pacotes a enviar. Assim o mesmo
//! código roda em todas as plataformas e pode ser testado de forma
//! determinística.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

/// Instante em microssegundos, numa base de tempo escolhida pelo runtime.
pub type Micros = u64;

/// Para onde um pacote vai ou de onde ele veio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Endpoint {
    /// Barramento multicast de administração (por padrão 224.0.1.3:7570).
    Bus,
    /// Endereço unicast de um par: IPv4 e porta.
    Peer { addr: [u8; 4], port: u16 },
}

/// Pacote OSC já serializado, pronto para o transporte.
#[derive(Clone, Debug)]
pub struct Transmit {
    pub to: Endpoint,
    pub payload: Vec<u8>,
}

/// Contrato entre o núcleo e qualquer runtime.
///
/// O runtime faz o laço:
/// 1. `handle_packet` para cada datagrama recebido;
/// 2. `poll_transmit` até devolver `None`, enviando cada pacote;
/// 3. dorme até `poll_timeout` (ou até chegar outro pacote) e chama `handle_timeout`.
pub trait SansIo {
    fn handle_packet(&mut self, from: Endpoint, data: &[u8], now: Micros);
    fn handle_timeout(&mut self, now: Micros);
    fn poll_transmit(&mut self) -> Option<Transmit>;
    fn poll_timeout(&self) -> Option<Micros>;
}
