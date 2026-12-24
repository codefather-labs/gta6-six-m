# Детальные планы проектирования по контурам (`docs/design/`)

Четыре архитектурных плана подготовлены параллельными контурами и опираются на общую спецификацию (`docs/spec/constraints.md`: `CON-1`, `CON-2`, `CON-3`):

1. **[01-server-and-domain.md](01-server-and-domain.md)** — Авторитетный Rust RP-сервер, игровой-независимый домен, SQLite -> PostgreSQL, FiveM-подобная система ресурсов на Luau (`mlua`) и серверный античит.
2. **[02-client-core-and-netcode.md](02-client-core-and-netcode.md)** — Rust клиентский бэкенд (`sixm-client-core`), гибридный транспорт (WebSocket + QUIC Datagrams `quinn`), OneSync-модель владения, интерполяция и Frame-Pumped `GameBackend`.
3. **[03-scarlett-re-and-adapter.md](03-scarlett-re-and-adapter.md)** — Интеграция `sixm-adapter-vodka` (`.dll`/`.asi`) с `game_scarlett_master.exe` (`1.0.2.1`) / VODKA / VISE, пошаговый RE-план, SEH Circuit Breaker и контракт миграции на `sixm-adapter-pc`.
4. **[04-launcher-and-nui.md](04-launcher-and-nui.md)** — Rust-лаунчер, нативный прозрачный WebView2-оверлей поверх `vodka.exe`, мульти-ресурсная NUI-платформа (`nui://`, `<iframe sandbox>`, CSP, SHA-256 кеш).

---

## Приоритетный первый шаг: Вертикальный срез #1 (`journal#26`)

По решению пользователя начинаем **не** со всех систем сразу, а с одного минимального рабочего сквозного контура:
1. **Минимальный `sixm-server` + генератор тестовых ботов (`sixm-bot`)** — боты подключаются как обычные клиенты и спавнятся/двигаются рядом с координатами локального игрока.
2. **Минимальный клиент + простой запуск через `sixm-launcher` -> VODKA** с нашим `sixm_adapter_vodka.asi` (и базовый прозрачный оверлей/диагностика).
3. **Прицельный RE `game_scarlett_master.exe` (и проверка VISE/ViceHook)** для FiveM-подобного freeroam-цикла:
   - свободный спавн игрока без зависимости от сюжетных миссий;
   - чтение координат локального игрока на скриптовом тике;
   - спавн и перемещение удалённых педов-ботов рядом с игроком в мире GTA VI.
