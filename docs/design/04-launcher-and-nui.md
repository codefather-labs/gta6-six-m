# Контур 4: Rust Client Launcher, Native Transparent Overlay и FiveM-style Multi-Resource NUI Platform

> Строго соблюдает **CON-1** (независимость от Scarlett/VODKA), **CON-2** (лаунчер и хостинг на Rust, оригинальные файлы `Game/` и `VodkaLauncher*/` не изменяются) и **CON-3** (вся клиентская логика в Rust; HTML/CSS/TS — строго слой презентации).

---

## 1. Архитектура прозрачного оверлея поверх VODKA (`vodka.exe`)
- **Основная стратегия (Фазы A–B)**: отдельное прозрачное borderless Win32 + **WebView2** окно (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE`, `DefaultBackgroundColor(0,0,0,0)`), отслеживающее клиентскую область `HWND` окна `vodka.exe` через `SetWinEventHook` (`LOCATIONCHANGE`, `FOREGROUND`, `MINIMIZE`, `DESTROY`).
  - Максимальная стабильность: краш HTML/WebView2 не роняет `vodka.exe` и не конфликтует с D3D12/RDNA слоем VODKA.
  - Полная переносимость на будущий PC-релиз GTA VI.
  - Опционально в Фазе C (за интерфейсом `OverlaySurface`): D3D12 `Present` hook + shared texture для Exclusive Fullscreen и OBS Game Capture.
- **Управление фокусом (`NuiFocusMode`)**:
  - `GameActive` (`WS_EX_TRANSPARENT` вкл) -> все клики и клавиши идут в игру;
  - `NuiInteractive` (`WS_EX_TRANSPARENT` выкл + `SetForegroundWindow(overlay_hwnd)`) -> ввод в чат/меню/инвентарь;
  - Аварийный сброс фокуса по `Esc` (150 мс таймаут или `Shift+Esc`) — исключает «залипание» курсора.

---

## 2. FiveM-style мульти-ресурсная NUI-платформа
- **Двухуровневая изоляция**: `nui-ui` выступает как **Host Shell** (`nui://__shell__/index.html`), держащий единственное WebSocket-соединение к `sixm-client-core` (`/nui`), и монтирующий ресурсы сервера в изолированные `<iframe sandbox="allow-scripts allow-forms">` по виртуальной схеме **`nui://<resource>/<path>`** (`ICoreWebView2CustomSchemeRegistration`).
- **Аналоги `SendNUIMessage` / `RegisterNUICallback`**:
  - Расширение `NuiEnvelope`: `MountResource`, `UnmountResource`, `SetResourceVisibility`, `ResourceMessage`, `ResourceCallbackRequest/Response`, `keep_input`.
  - Preload `nui-bridge.js` даёт `window.rpNui.invoke(cb, data)` + опциональный shim `fetch("https://<resource>/<callback>")` для портирования FiveM-интерфейсов.
- **Кеширование и безопасность**:
  - Контентно-адресуемый кеш `%LOCALAPPDATA%\LeonidaRP\cache\blobs\<sha256>` с проверкой SHA-256.
  - Запрет `file://` и path traversal (файлы отдаются строго по манифесту `(resource, path) -> sha256`).
  - Строгий CSP (`default-src 'none'; connect-src 'none'; frame-ancestors nui://__shell__`).
  - Одноразовый 256-битный `RP_NUI_IPC_TOKEN` + проверка `Origin` на `ws://127.0.0.1:<port>/nui`.

---

## 3. UX и функциональность Rust Client Launcher (`sixm-launcher`)
- Единое нативное Windows-приложение на Rust (`windows` + `webview2-com`) без Electron и без Node.js в runtime:
  - **Окно 1 (Launcher)**: Server Browser (Master List, асинхронный ping/онлайн/теги, проверка совместимости `sixm-protocol`), профиль и токены в Windows DPAPI.
  - **Автодетект VODKA и стейджинг**: DXGI-определение GPU (AMD `0x1002` -> `VodkaLauncherRdna`, иначе `VodkaLauncher`), изолированная staging-папка `%LOCALAPPDATA%\LeonidaRP\staging\mods\` с копированием и SHA-256 проверкой `sixm_adapter_vodka.asi`, запуск с `LARP_NO_MODS=0` и `LARP_MODS_DIR`, watchdog дочернего процесса.
  - **Окно 2 (Transparent Overlay)**: автоматически привязывается к `vodka_hwnd` после старта игры.

---

## 4. Поэтапный план (Milestones)
- **Фаза A (MVP)**: нативное окно `sixm-launcher` на WebView2, DXGI-автовыбор VODKA/RDNA, staging `sixm_adapter_vodka.asi`, прозрачный WebView2-оверлей с трекингом `vodka_hwnd`, `RP_NUI_IPC_TOKEN` и `Esc`-сброс фокуса.
- **Фаза B**: виртуальная схема `nui://`, контент-адресуемый SHA-256 кеш, Host Shell + `<iframe sandbox>` + `nui-bridge.js`, полноценный Server Browser и DPAPI-профиль.
- **Фаза C**: `SetNuiFocusKeepInput`, опциональный D3D12-режим (`OverlaySurface`), hot-reload локальных NUI-ресурсов и `F8` DevTools.
