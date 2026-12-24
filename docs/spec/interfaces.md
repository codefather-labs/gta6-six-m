# Interfaces

Behaviour, boundaries and contracts.

| Id | Name | Contract | Boundaries |
|---|---|---|---|
| **IF-1** | `rp-protocol` | Versioned (`v1`, magic `RP6V`) JSON/MsgPack wire protocol (`ClientMessage`, `ServerMessage`, `WorldSnapshot`, `NuiEnvelope`). | Game-agnostic; shared across server, Rust client, and NUI TS types. |
| **IF-2** | `GameBackend` | Rust trait isolating local player reads, remote entity spawn/update/despawn, NUI focus, and native notifications. | Implemented by `rp-adapter-mock`, `rp-adapter-vodka`, and future `rp-adapter-pc`. |
| **IF-3** | Local NUI IPC (`/nui`) | Localhost WebSocket carrying JSON `NuiEnvelope` presentation events between `rp-client-core` and `rp-nui-ui`. | Strictly presentation/input events; zero gameplay logic in JS. |
