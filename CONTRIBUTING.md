# Contributing to SIXM

Thank you for your interest in contributing to **SIXM** — the open-source, Hexagonal-architecture multiplayer framework for Grand Theft Auto VI!

## Architectural Guardrails (Must Follow)

Before opening a pull request, review [docs/spec/constraints.md](docs/spec/constraints.md):

1. **CON-1 (Zero Game Coupling in Core):** `sixm-protocol`, `rp-domain`, `sixm-server`, and `sixm-client-core` must never depend on GTA VI memory offsets, Scarlett specifics, or VODKA internals. All build-specific code lives exclusively inside `crates/rp-adapter-*`.
2. **CON-2 (Rust Backend & Clean Game Dir):** Never commit proprietary game files (`Game/`), third-party launchers (`VodkaLauncher*`), or compiled artifacts.
3. **CON-3 (Presentation-Only NUI):** All client logic executes in Rust (`sixm-client-core`). `nui-ui` is strictly presentation-only HTML/CSS/TypeScript communicating over local WebSocket IPC.
4. **CON-4 (Gamemode-Agnostic & Living World):** Core framework primitives must support any gamemode (RP, freeroam, racing, DM). Default world policy preserves full ambient world life (NPCs, traffic, aircraft, wildlife, police) while suppressing only story-campaign missions and intro cutscenes.

## Local Development & Verification

```powershell
# Run Rust workspace tests (headless, no GTA VI required)
cd framework
cargo test -p sixm-protocol -p rp-domain -p sixm-server -p sixm-client-core -p sixm-adapter-mock

# Typecheck, test, and build the presentation-only NUI overlay
cd nui-ui
npm ci
npm run typecheck
npm test
npm run build
```

## Pull Request Checklist

- [ ] Unit tests & mocked integration tests pass locally.
- [ ] No GTA VI build-specific code leaked outside `rp-adapter-*`.
- [ ] Documentation under `docs/` updated if interfaces or constraints changed.
