# Spec: Port Allocation

---

## Overview

All four services bind exclusively to `127.0.0.1`. Three ports must be allocated at
launcher startup: one for SurrealDB, one for FastAPI, one for the Next.js frontend.

Ports are allocated dynamically at runtime from the IANA dynamic/ephemeral range to
avoid conflicts with common development ports (3000, 5000, 8000, 8080, etc.).

No port numbers are hardcoded anywhere in the launcher.

---

## Allocation range

```
49152 – 65000
```

The upper bound is set slightly below 65535 to avoid the very top of the range,
which some platforms reserve. The lower bound is the IANA start of the dynamic range.

---

## Algorithm

Ports are allocated **sequentially** (one at a time), not concurrently, to minimize
the TOCTOU window between checking and binding.

```rust
fn allocate_port() -> Result<u16, Error> {
    let mut rng = rand::thread_rng();
    for _ in 0..100 {  // max attempts before error
        let port = rng.gen_range(49152..=65000);
        match TcpListener::bind(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            port
        )) {
            Ok(listener) => {
                drop(listener);  // release immediately
                return Ok(port);
            }
            Err(_) => continue,
        }
    }
    Err(Error::NoPortAvailable)
}

// Allocate all three ports before any process starts
let db_port       = allocate_port()?;
let api_port      = allocate_port()?;
let frontend_port = allocate_port()?;
```

After 100 failed attempts, the launcher treats this as a fatal error (extremely
unlikely in practice).

---

## TOCTOU race

There is a small race between dropping the `TcpListener` and the child process
binding to the same port. This is acceptable:

- The ephemeral range (49152–65000) contains ~15,000 ports. The probability that
  another process binds the exact same port in the milliseconds between check and
  child process startup is negligible.
- If the race is lost: the affected child process fails to bind and its health check
  times out. The launcher detects this (health check failure), shows the error splash,
  and the user can retry with freshly allocated ports.

The spec does not require solving this race.

---

## Port communication to services

Ports are passed to each service via environment variables and/or CLI flags:

| Service | Port variable | CLI flag |
|---------|---------------|----------|
| SurrealDB | — | `--bind 127.0.0.1:{db_port}` |
| FastAPI | `API_PORT={api_port}` | — (reads from env via `run_api.py`) |
| FastAPI | `API_HOST=127.0.0.1` | — |
| worker | `SURREAL_URL=ws://127.0.0.1:{db_port}/rpc` | — |
| Next.js | `PORT={frontend_port}` | — |
| Next.js | `HOSTNAME=127.0.0.1` | — |
| Next.js | `INTERNAL_API_URL=http://127.0.0.1:{api_port}` | — |

---

## Binding restriction

All services must be configured to bind to `127.0.0.1` only (loopback), never
`0.0.0.0` (all interfaces). This is enforced through the env vars and CLI flags
listed above.

The launcher does not add any firewall rules; it relies on the services to honor
the bind address it passes.

---

## `.env` update

After allocating ports, the launcher updates `{app_data}/config/.env` with the
current `db_port`:

```
SURREAL_URL = ws://127.0.0.1:{db_port}/rpc
```

This is done via `config.rs`'s selective update function before spawning any
processes. See `specs/config.md` for details.
