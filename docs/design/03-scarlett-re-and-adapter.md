# Контур 3: Архитектурный и RE-план для GTA VI Scarlett (`1.0.2.1`) / VODKA Native Adapter (`sixm-adapter-vodka`) и миграции на будущий PC-релиз

> Документ базируется на текущем состоянии репозитория (`docs/ARCHITECTURE.md`, `docs/RE_SCARLETT_NOTES.md`, `VodkaLauncher/README.md`, `framework/crates/sixm-adapter-vodka/`, `framework/crates/sixm-client-core/src/backend.rs`).

---

## 1. Сравнение стратегий интеграции в VODKA и абстракция за `VodkaGameBackend`

В среде VODKA (`VodkaLauncher/vodka.exe`, загрузка из `mods/` или `LARP_MODS_DIR` при `LARP_NO_MODS=0`) сосуществуют два отдельных контура моддинга: **Native mods** (на базе LarpCity + ViceHook для `.dll`/`.asi`) и **VISE** (отдельный загрузчик плагинов и Luau-скриптов через `vise-luau.asi`).

### 1.1. Матрица сравнения подходов

| Критерий | A. Прямой AOB-хукинг `game_scarlett_master.exe` | B. Интеграция через VISE (C++ Plugin ABI / `vise-luau.asi` мост) | C. Интеграция через ViceHook (`.asi` + экспорты хука/тикеров) |
| --- | --- | --- | --- |
| **Зависимости** | Нулевые внешние зависимости (достаточно `sixm_adapter_vodka.asi` в `LARP_MODS_DIR`) | Требует установленного VISE; зависит от его версии и стабильности ABI | Требует совместимого ViceHook рядом с `.asi` в VODKA |
| **Время до первого рабочего прототипа** | Высокое (требуется полный RE тика, Native Registration Table, пулов) | **Минимальное**, если VISE уже предоставляет `invoke_native` и `on_script_tick` | Среднее (упрощает тик/жизненный цикл, но не всегда даёт полный доступ к пулам) |
| **Контроль над памятью и потоками** | Максимальный (прямое чтение `CPedFactory`, пулов, SEH-изоляция, детерминированный хук) | Ограничен экспортируемым API; при использовании Luau — доп. оверхед сериализации и GC | Средний (зависит от предоставляемых коллбэков) |
| **Устойчивость к конфликтам модов** | Риск двойного хука одного и того же пролога, если активен VISE/ViceHook | Низкий риск конфликтов, т. к. VISE сам мультиплексирует хуки | Низкий риск конфликтов в рамках ViceHook |
| **Переносимость на PC-релиз** | Паттерны и оффсеты меняются, но сам паттерн-сканер (`scanner.rs`) и архитектура invoker переиспользуются | Зависит от того, выйдет ли VISE на PC (и какой будет ABI) | Зависит от PC-порта ViceHook (аналогично ScriptHookV) |

### 1.2. Рекомендуемая гибридная стратегия (Adapter Driver Pattern)

Не привязывать `VodkaGameBackend` жестко к одному механизму. Вместо этого ввести внутри `sixm-adapter-vodka` внутренний трейт **`ScarlettDriver`** (приватный для крейта адаптера) и выбирать драйвер динамически на старте (с приоритетом через env-переменную `RP_VODKA_DRIVER=auto|vise|direct|fallback`):

```text
sixm-client-core (GameBackend trait)
        │
        ▼
VodkaGameBackend (thread-safe state + command queue + telemetry)
        │
        ├──► VisePluginDriver      (Phase A/B: если в процессе найдены экспорты VISE/ViceHook C-ABI)
        ├──► DirectScarlettDriver  (Phase B/C: прямой AOB-скан + detour в game_scarlett_master.exe)
        └──► DiagnosticFallback    (Safe default: без обращения к памяти игры, 100% crash-safe)
```

---

## 2. Пошаговый RE-план для `game_scarlett_master.exe` (PE32+ amd64, `1.0.2.1`)

Целевой бинарник (по статическим данным `docs/RE_SCARLETT_NOTES.md`):
- **Файл:** `Game/game_scarlett_master.exe`, PE32+ / amd64, размер `120,181,760` байт, `ImageBase = 0x140000000`.
- **SHA-256:** `e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993`, **Imphash:** `eb03ed12c66f4960e523f3c2c37b3970`.
- **Важно:** Внутри процесса VODKA `game_scarlett_master.exe` может быть загружен не как основной модуль (`GetModuleHandleW(NULL)` вернёт `vodka.exe`), а как отдельный маппинг/модуль.

### Шаг 2.1. Build Fingerprint Guard
1. Найти базовый адрес `game_scarlett_master.exe` в адресном пространстве процесса VODKA.
2. Проверить DOS/NT-заголовки (`IMAGE_NT_HEADERS64`): `SizeOfImage`, `TimeDateStamp`, `CheckSum` и границы секции `.text`.
3. Проверить соответствие `expected_size_bytes` и `expected_sha256` (один раз при старте фонового потока, вне `DllMain`).
4. При несовпадении — перевести в `AdapterMode::DiagnosticFallback`.

### Шаг 2.2. Хук главного игрового / скриптового тика (Game Script Thread Tick)
> **Критическое ограничение RAGE:** Нативные функции движка RAGE используют TLS (`scrThread::s_CurrentThread`) и **должны вызываться строго из потока скриптового движка / главного игрового тика**.

1. Найти `rage::scrThread::Tick` / `GtaThread::Run` / `CTheScripts::Process` по строковым ссылкам системных скриптов (`main`, `startup`, `freemode`, `ambient`).
2. Сохранить AOB-сигнатуру пролога в `SCARLETT_HOOK_SLOTS.game_tick_hook_pattern` и реализовать минимальный trampoline/detour (`retour` / `minhook-sys`), который на каждом тике дренирует ограниченную порцию команд (`max_commands_per_tick = 32..64`) и обновляет `LocalPlayerSample`.

### Шаг 2.3. Native Registration Table & Invoker
1. Найти `RegisterNative` по массовым вызовам с 64-битными хэшами нативов и адресами обработчиков.
2. Через `scanner::resolve_rip_relative` извлечь `s_NativeRegistrationTable` -> `SCARLETT_HOOK_SLOTS.native_registration_table_pattern`.
3. Реализовать 16-байтно выровненный `NativeContext` (с RAGE-паддингом `Vector3`) и однократное кэширование хэндлеров в `NativeTableCache`.

### Шаг 2.4. Чтение локального игрока
- **Phase B (через Native Invoker):** `PLAYER_PED_ID`, `GET_ENTITY_COORDS`, `GET_ENTITY_VELOCITY`, `GET_ENTITY_HEADING`, `GET_ENTITY_HEALTH`, `GET_PED_ARMOUR`, `IS_PED_IN_ANY_VEHICLE`, `GET_VEHICLE_PED_IS_IN`.
- **Phase C (оптимизация):** прямое чтение `CPedFactory` / `CNavigation` -> запись в `RwLock<LocalPlayerSample>` на скриптовом тике.

### Шаг 2.5. Спавн и управление удалёнными педами и транспортом
- Конечный автомат стриминга моделей: `PendingModelLoad -> Spawned { handle } -> Despawning` (`REQUEST_MODEL` -> `HAS_MODEL_LOADED` -> `CREATE_PED`/`CREATE_VEHICLE` -> `SET_MODEL_AS_NO_LONGER_NEEDED`).
- Изоляция удалённых педов от AI (`SET_ENTITY_AS_MISSION_ENTITY`, `SET_BLOCKING_OF_NON_TEMPORARY_EVENTS`, `CLEAR_PED_TASKS_IMMEDIATELY`).
- Применение интерполированных координат (`SET_ENTITY_COORDS_NO_OFFSET`, `SET_ENTITY_HEADING`, `SET_ENTITY_VELOCITY`) и массовая очистка при disconnect/shutdown.

### Шаг 2.6. Отключение вмешательства сюжетного режима (Story Mode Suppression — аналог FiveM `spawnmanager`)
- Розыск: `SET_MAX_WANTED_LEVEL(0)`, `CLEAR_PLAYER_WANTED_LEVEL`.
- Сюжетные миссии/триггеры: остановка/фильтрация сюжетных `scrThread` по белому списку, свободный спавн игрока в заданной точке без миссионных блокировок.
- Плотность трафика/NPC и блокировка управления при открытом NUI (`DISABLE_ALL_CONTROL_ACTIONS(0)`).

---

## 3. Безопасность от крашей и стабильность внутри VODKA

1. **SEH + `catch_unwind`:** запрет unwind через FFI; Windows SEH-обёртка вокруг сканирования памяти (с `VirtualQuery`) и каждого вызова натива; **Circuit Breaker** — при первом исключении лог + откат в `DiagnosticFallback`.
2. **Очередь команд (`Tokio -> GameTick`):** bounded non-blocking очередь с коалесцингом `update_remote_entity` (ровно одно обновление на сущность за тик).
3. **Телеметрия и файловый логгер:** `logs/sixm-adapter-vodka.log` + статус адаптера в NUI Debug Inspector.

---

## 4. Контракт миграции на официальный PC-релиз (`sixm-adapter-pc`)

При выходе ПК-версии общие примитивы (`scanner`, SEH Circuit Breaker, очередь `Tokio -> GameTick`, конечный автомат стриминга моделей) выносятся в `sixm-adapter-common`. Заменяется только крейт адаптера (`sixm-adapter-vodka` -> `sixm-adapter-pc`); `sixm-protocol`, `rp-domain`, `sixm-server`, `sixm-client-core` и `nui-ui` не меняются.

---

## 5. Поэтапный план (Milestones)
- **Phase A:** `BuildFingerprintGuard`, SEH Circuit Breaker, bounded-очередь команд с коалесцингом, файловый логгер, инспекция VISE/ViceHook.
- **Phase B:** `VisePluginDriver` / `DirectScarlettDriver`, хук скриптового тика, Native Invoker, свободный спавн и чтение локального игрока, NUI focus lock.
- **Phase C:** Стриминг моделей, спавн и движение удалённых педов/ботов рядом с игроком, Story Mode Suppression, стресс-тест 30+ минут.
