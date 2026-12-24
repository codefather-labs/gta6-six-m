# Invariants

What holds always, and how it is checked.

| Id | Invariant | Checked by |
|---|---|---|
| **INV-1** | **Zero GTA VI coupling in server & domain.** `sixm-protocol`, `rp-domain`, and `sixm-server` never import game-specific memory/native crates and compile/test headlessly. | `cargo test -p sixm-protocol -p rp-domain -p sixm-server` |
| **INV-2** | **Economy non-negativity & atomicity.** Cash and bank balances never go negative; failed transfers roll back atomically in SQLite. | `rp-domain` unit test `economy_prevents_negative_balance_and_rolls_back` + SQLite `CHECK (cash >= 0)` / `CHECK (bank >= 0)`. |
| **INV-3** | **Debug router strictly gated off by default.** `/debug/*` routes are never mounted unless `MULTITOOL_DEBUG_MODE=1`. | `sixm-server` unit test `debug_router_is_absent_when_debug_mode_is_off`. |
