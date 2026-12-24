# Контур 2: Rust Client Backend (`sixm-client-core`), синхронизация мультиплеера и Netcode

> Строго соблюдает **CON-1** (нулевая связность с GTA VI/Scarlett/VODKA) и **CON-2 / CON-3** (вся сетевая и клиентская логика в Rust).

---

## 1. Двухканальный гибридный транспорт (Dual-Channel Transport)
- **Control-Plane (Reliable)**: WebSocket (`RP6V` + `MsgPack`) — авторизация, чат, инвентарь, экономика, ресурсы, спавн/деспавн, смена владельца (`ownership_epoch`), посадка в транспорт.
- **Fast-Path (Unreliable)**: **QUIC Datagrams (RFC 9221, чистый Rust `quinn`)** поверх UDP (30–60 Hz, <= 1200 B MTU) — трансформы педов/авто/пропов, физика авто, анимации, 3D Proximity Voice (Opus).
- **Автоматический Fallback**: при блокировке UDP (жёсткий NAT/firewall) прозрачная деградация на бинарный WebSocket (20 Hz).
- **Квантизация**: кватернион *smallest-three* (6 байт), `heading` (`u16`), скорость (`3 × i16`).
- **Clock Sync**: `ClockSyncPing`/`Pong` раз в 1 с, медианный фильтр по 9 замерам, плавный дрейф часов ±2 мс/с, реальный `ping_ms` в NUI HUD.

---

## 2. OneSync-модель сущностей и владения
- **Жёсткое разделение `NetEntityId(u64)` и `LocalEntityHandle(u64)`**: игровой движок может выгружать/пересоздавать хендлы по LOD; адаптер держит двустороннюю таблицу `EntityHandleTable` и переспавнивает прокси при потере хендла.
- **Типы сущностей (`EntityKind`)**: `Ped`, `Vehicle`, `Prop` с разделением состояния на Reliable Lifecycle, Fast-Path Kinematics (30–60 Hz) и Medium-Frequency (оружие/прицел/анимации/фары/двери, 5–15 Hz).
- **Миграция владения (`ownership_epoch: u32`)**:
  - Сервер — единственный арбитр. Пакеты с устаревшей эпохой отбрасываются (исключает split-brain).
  - Посадка на место водителя атомарно передаёт владение автомобилем; при выходе/дисконнекте владение переходит пассажиру -> ближайшему игроку -> `Parked/Frozen`.
  - Гистерезис spatial scope (`R_enter = 250 м`, `R_exit = 285 м`) исключает мерцание спавна/деспавна.

---

## 3. Сглаживание и скрытие задержек
- Двухконтурная модель: сетевой поток `tokio` кладёт снэпшоты в `SnapshotRingBuffer<T, 32>`, а игровой кадр сэмплирует на `render_time_ms = local_monotonic_ms + clock_offset_ms - interp_delay_ms`.
- Адаптивный `interp_delay_ms = clamp(2 * interval + jitter_p95, 50ms, 220ms)`.
- **Cubic Hermite Spline** для авто + **SLERP** для кватернионов + ограниченный **Dead Reckoning** (до 150–200 мс с затуханием скорости) + экспоненциальный **Error Smoothing** при расхождениях `< 3 м` (и snap при `>= 3 м`).

---

## 4. Эволюция трейта `GameBackend` (Frame-Pumped Command Buffer)
Чтобы нативы RAGE никогда не вызывались из потоков `tokio`, `GameBackend` эволюционирует в модель `FrameCommandBatch`:
- `capabilities(&self) -> BackendCapabilities` (позволяет `sixm-adapter-vodka` включать хуки поэтапно: сначала педы, потом авто, потом анимации).
- `sample_local_world(&self) -> LocalWorldSample` (вызывается в игровом потоке адаптера).
- `apply_frame_commands(&self, commands: &[BackendCommand])` (атомарное применение интерполированных команд за кадр).
- `sixm-adapter-mock`, `sixm-adapter-vodka` и будущий `sixm-adapter-pc` реализуют ровно этот один интерфейс.

---

## 5. Поэтапный план (Milestones)
- **Phase A**: бинарный `MsgPack` на WS, `ClockSync`, `SnapshotRingBuffer` + Hermite/SLERP/Dead Reckoning, перевод `GameBackend` на `FrameCommandBatch` + `BackendCapabilities`.
- **Phase B**: `quinn` QUIC Datagrams + WS fallback, `PROTOCOL_VERSION = 2` (`NetEntityId`, `VehicleKinematics`), OneSync Ownership & гистерезис scope, тесты с 20+ ботами и пересадкой в авто.
- **Phase C**: анимации/оружие/урон, 3D Proximity Voice (Opus over QUIC), `ServerCorrection`, сетевая телеметрия в NUI Debug Inspector.
