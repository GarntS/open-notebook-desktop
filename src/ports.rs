use std::collections::HashSet;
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
    let mut reserved = HashSet::new();

    let mut next_unique_port = || -> AppResult<u16> {
        for _ in 0..MAX_ATTEMPTS {
            let port = allocate_port()?;
            if reserved.insert(port) {
                return Ok(port);
            }
        }

        Err(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            format!("failed to allocate three unique ports after {MAX_ATTEMPTS} attempts"),
        )
        .into())
    };

    Ok(AllocatedPorts {
        db: next_unique_port()?,
        api: next_unique_port()?,
        frontend: next_unique_port()?,
    })
}
