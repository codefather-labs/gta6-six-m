# Example Gamemode: Roleplay (`examples/rp`)

This crate (`rp-domain`) is the **first reference gamemode** built on top of the gamemode-agnostic **SixM** multiplayer framework (`framework/`).

- **100% decoupled from GTA VI / Scarlett / VODKA (`CON-1`, `CON-4`)**
- Demonstrates Accounts, Characters, atomic SQLite Economy/Ledger, weight-limited Inventory, Jobs/Factions, Spatial Interest Grid, RP Chat/Commands (`/me`, `/do`, `/ooc`, `/pm`, `/pay`, `/setjob`), and FiveM-style `ResourceBus`.
- Additional server gamemodes (e.g., `examples/freeroam`, `examples/racing`, `examples/deathmatch`) can be added alongside this folder using the exact same `framework/` crates!
