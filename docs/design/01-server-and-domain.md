# Контур 1: Авторитетный RP-сервер, игровой-независимый домен и FiveM-подобная платформа ресурсов

> Строго соблюдает **CON-1** (нулевая связность сервера/домена с GTA VI/Scarlett/VODKA), **CON-2** (весь серверный стек на Rust), **CON-3** (клиентская логика на Rust, NUI — только презентация).

---

## 0. Диагностика текущего MVP-каркаса
- Уже есть: `sixm-protocol` (`RP6V` v1, JSON + MsgPack), `rp-domain` (`SqliteStorage`, `SpatialGrid`, `ResourceBus`, `parse_chat_input`), `sixm-server` (Axum WS, 20 Hz тик, env-gated Debug Router).
- Что закрываем при переходе к production-уровню:
  1. Атомарный `transfer_item` в одной БД-транзакции (исключение дюпа).
  2. RBAC/права на команды (`/setjob`, `/ban`) + проверка дистанции для `/pay` + белый список `RegisterNetEvent` (вместо ретрансляции сырых `ResourceEvent`).
  3. Античит-валидация `UpdateTransform` (NaN/Inf, скорость/телепорты, серверный контроль `health`/`armor`).
  4. Асинхронный `sqlx` пул + bounded outbound каналы (backpressure) + `MsgPack` по умолчанию.
  5. `routing_bucket` (измерения/инстансы для интерьеров и экрана создания персонажа).

---

## 1. Декомпозиция домена (`rp-domain`)
1. **Accounts & Auth**: `Account`, `ExternalIdentity` (LocalDev / Discord / Steam / OIDC), `Sanction`, `AuthProviderPort`.
2. **Characters & Appearance**: слоты персонажей, game-agnostic `AppearanceProfile { schema_version, model_key, features }`, `CharacterVitals`, `routing_bucket`.
3. **Economy, Banking & Ledger**: `BankAccount` (Character / Faction / Business / StateTreasury), append-only `LedgerEntry` с `idempotency_key`, целочисленные суммы (`i64`), paycheck-планировщик.
4. **Inventory & World Drops**: каталог `ItemDefinition`, полиморфные `ContainerId` (`Character`, `VehicleTrunk`, `VehicleGlovebox`, `PropertyStash`, `FactionArmory`, `WorldDrop`), единая транзакция `move_item` с детерминированной сортировкой блокировок.
5. **Jobs, Factions & RBAC**: иерархия прав (`AccountRole` + `JobGrade` + гранты, формат `domain.action.scope`), обязательный `PermissionService::authorize`.
6. **Vehicles & Properties**: `OwnedVehicle` (гаражи, ключи, багажник), `Property` (интерьер через `routing_bucket`, сташ, замки).
7. **RP Chat & Proximity Voice Signaling**: каналы (`Whisper`/`Local`/`Shout`/`Me`/`Do`/`Radio`/`Faction`/`Ooc`/`Admin`) по `(routing_bucket, distance)` + сигнализация для LiveKit (WebRTC SFU) или встроенного Rust UDP Opus-ретранслятора.

---

## 2. FiveM-подобная платформа ресурсов (`rp-resources`)
- Декларативный манифест `rp_resource.toml` (зависимости, скрипты, NUI-файлы, exports, capabilities).
- **Рекомендуемый рантайм**:
  - Уровень 1: встроенные Rust-модули (`RpResource`) для ядра;
  - Уровень 2: **Luau (`mlua`, feature `luau`)** с песочницей (лимит памяти + interrupt-лимит инструкций) на сервере и внутри Rust `sixm-client-core`, мгновенный hot-reload (`ensure` / `restart` / `stop`);
  - Уровень 3 (опционально в Phase C+): WASM (`wasmtime`).
- Три примитива общения: `TriggerServerEvent` (белый список `RegisterNetEvent`), `TriggerClientEvent` / `TriggerLatentClientEvent`, типизированный `RpcRequest`/`RpcResponse` с `correlation_id`.

---

## 3. Авторитетный сервер, Spatial Buckets и Персистентность
- **Пайплайн**: WS-задачи (`RP6V` MsgPack + RateLimiter) -> bounded очередь команд -> 20 Hz Simulation Loop (валидация, SpatialWorld, дельта-снапшоты) -> раздельные bounded каналы (дроп старых снапшотов, никогда не дропаем надёжные RP-события) -> async `sqlx` persistence worker.
- **SpatialWorld**: ключ `(routing_bucket, cell_x, cell_y)`, жизненный цикл `EntitySpawn` / `WorldSnapshot` / `EntityDespawn`, distance-based LOD (20/10/5 Hz).
- **БД**: `sqlx` с единым async `StoragePort`: **SQLite WAL** (разработка, тесты, до ~64–128 игроков) -> **PostgreSQL** (`DATABASE_URL`, 128–500+ игроков).

---

## 4. Поэтапный план (Milestones)
- **Phase A**: `sqlx` (SQLite WAL), атомарный `transfer_item`, RBAC, `routing_bucket`, bounded backpressure, базовый серверный античит (speed/teleport/health).
- **Phase B**: крейт `rp-resources` + Luau (`mlua`) + hot-reload + RPC, расширенный домен (`AppearanceProfile`, `OwnedVehicle`, `Property`), эталонные Luau-ресурсы (`rp-core-chat`, `rp-banking`, `rp-police`).
- **Phase C**: PostgreSQL backend, Spatial LOD + delta compression, Proximity Voice Signaling, Prometheus `/metrics` и Admin API, нагрузочный тест на 200+ mock-ботов (`p99 tick < 15 ms`).
