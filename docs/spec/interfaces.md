# Interfaces

Behaviour, boundaries and contracts.

| Id | Name | Contract | Boundaries |
|---|---|---|---|
| **IF-1** | `sixm-protocol` | Versioned (`v1`, magic `RP6V`) JSON/MsgPack wire protocol (`ClientMessage`, `ServerMessage`, `WorldSnapshot`, `NuiEnvelope`). | Game-agnostic; shared across server, Rust client, and NUI TS types. |
| **IF-2** | `GameBackend` | Rust trait isolating local player reads, remote entity spawn/update/despawn, NUI focus, and native notifications. | Implemented by `sixm-adapter-mock`, `sixm-adapter-vodka`, and future `sixm-adapter-pc`. |
| **IF-3** | Local NUI IPC (`/nui`) | Localhost WebSocket carrying JSON `NuiEnvelope` presentation events between `sixm-client-core` and `nui-ui`. | Strictly presentation/input events; zero gameplay logic in JS. |
| **IF-4** | Hybrid Game Event & Callback Bus (`CON-6`) | Typed `GameEvent` & `GameEventKind` (`OnStart`, `OnConnect`, `OnDisconnect`, `OnSpawn`, `OnDie`, `OnRespawn`, `OnTakeHit`, `OnTakeDamage`, `OnCustom`) drained via `GameBackend::drain_events()` (`NativeEventTap` + `PlayerLifecycleTracker`) and dispatched through `sixm-server::EventBus` (`on`, `on_custom`, `on_any`, `GET /api/events`). | Server stamps authoritative `source_session_id` / `source_character_id`; gamemode-agnostic. |
