use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};

use rand::Rng;

use crate::AppResult;

pub const MIN_PORT: u16 = 49_152;
pub const MAX_PORT: u16 = 65_000;
const MAX_ATTEMPTS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllocatedPorts {
    pub db: u16,
    pub api: u16,
    pub frontend: u16,
}

pub fn allocate_port() -> AppResult<u16> {
    let mut rng = rand::thread_rng();

    for _ in 0..MAX_ATTEMPTS {
        let port = rng.gen_range(MIN_PORT..=MAX_PORT);
        let socket = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);

        if let Ok(listener) = TcpListener::bind(socket) {
            drop(listener);
            return Ok(port);
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AddrNotAvailable,
        format!("failed to allocate an open port after {MAX_ATTEMPTS} attempts"),
    )
    .into())
}

pub fn allocate_ports() -> AppResult<AllocatedPorts> {
    let mut rng = rand::thread_rng();
    let mut allocated: Vec<u16> = Vec::with_capacity(3);

    for _ in 0..MAX_ATTEMPTS {
        let port = rng.gen_range(MIN_PORT..=MAX_PORT);
        if allocated.contains(&port) {
            continue;
        }
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        if TcpListener::bind(addr).is_ok() {
            allocated.push(port);
            if allocated.len() == 3 {
                return Ok(AllocatedPorts {
                    db: allocated[0],
                    api: allocated[1],
                    frontend: allocated[2],
                });
            }
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AddrNotAvailable,
        format!("failed to allocate three unique ports after {MAX_ATTEMPTS} attempts"),
    )
    .into())
}
