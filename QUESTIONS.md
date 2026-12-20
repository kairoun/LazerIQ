# Вопросы к утру и принятые инженерные решения (Rust Rewrite — этапы 4B–7)

Этот файл фиксирует автономные инженерные решения, принятые при завершении этапов 4B–7, и открытые вопросы, которые стоит решить перед слиянием ветки `rust-rewrite` в `main`.

---

## 1. Удаление legacy Python-кода и C#-лаунчера перед merge в `main`

- **Что сделано по умолчанию (безопасно и обратимо):**
  В ветке `rust-rewrite` исходные файлы `backend/*.py`, `tests/*.py`, `requirements.txt` и `packaging/windows_launcher/` **НЕ удалялись** — чтобы вы при желании могли ещё раз прогнать сравнение с Python-сервером или откатиться. При этом все скрипты сборки (`packaging/build_appimage.sh`, `packaging/build_windows.ps1`, `packaging/AppRun`) и GitHub Actions (`.github/workflows/ci.yml`, `.github/workflows/release-appimage.yml`) уже переведены на чистую нативную сборку Rust без Python внутри.
- **Варианты:**
  - **Вариант A (рекомендуется после финальной ручной проверки UI):** выполнить `git rm -r backend/ tests/*.py requirements.txt packaging/windows_launcher/` и обновить `README.md` под Rust-сборку перед слиянием `rust-rewrite` → `main`.
  - **Вариант B:** временно оставить `backend/` в ветке (или в отдельном теге `v3.1.0-python-legacy`) как эталон для golden-тестов.

---

## 2. Реализация системного трея: `ksni` на Linux + `tray-icon`/`muda` на Windows

- **Контекст:** В исходном плане упоминались `tray-icon + muda`. На Linux `tray-icon` требует динамической линковки с `libgtk-3` и `libayatana-appindicator3` (что ломает переносимость AppImage между дистрибутивами и усложняет сборку). При этом в оригинальном `backend/tray.py` для Linux использовался чистый D-Bus StatusNotifierItem (`dbus-next`) именно ради отсутствия зависимости от GTK в AppImage.
- **Что выбрано по умолчанию:**
  - На **Linux**: чистый Rust-крейт `ksni = "0.3"` (StatusNotifierItem + DBusMenu поверх `zbus`, **0 зависимостей от GTK/AppIndicator/libdbus**, работает на XFCE, KDE Plasma, GNOME AppIndicator, Waybar/Hyprland/Sway, X11 и Wayland, а также внутри AppImage).
  - На **Windows**: нативные `tray-icon = "0.21"` + `muda = "0.17"` (Win32 `Shell_NotifyIconW` + нативное контекстное меню, 0 внешних DLL).
- **Варианты:**
  - **Вариант A (текущий, рекомендуется):** оставить платформенное разделение `ksni` (Linux) + `tray-icon`/`muda` (Windows).
  - **Вариант B:** перевести Linux тоже на `tray-icon + muda` (потребует тащить или требовать `libgtk-3` + `libayatana-appindicator3` в AppImage).

---

## 3. Windows `#![windows_subsystem = "windows"]` и CLI-вывод подкоманд

- **Контекст:** В release-сборке для Windows включён `#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]`, чтобы двойной клик по `LAZERIQ.exe` не открывал чёрное окно консоли (полностью заменяя C#-обёртку `LazerIQLauncher.exe`).
- **Нюанс:** Под Windows GUI-бинарники не печатают `stdout` в родительскую консоль, если запустить `LAZERIQ.exe sync` из `cmd.exe`/`PowerShell` (при этом сама команда выполняется корректно).
- **Варианты:**
  - **Вариант A (текущий):** оставить `windows_subsystem = "windows"` — чистый GUI/tray-запуск без консоли; при запуске из `cargo run` (debug) консоль есть.
  - **Вариант B:** при желании можно добавить `AttachConsole(ATTACH_PARENT_PROCESS)` в `main()` на Windows, чтобы подкоманды `lazeriq.exe sync/analyze/all` и `--help` всё равно печатали вывод в консоль при запуске из терминала, не открывая окно при двойном клике.

---

## 4. Проверка Windows-сборки и AppImage в GitHub Actions

- **Что проверено локально на Linux:**
  - Полный `cargo test` (все этапы 1–7), `cargo build --release`, live smoke-тест нативного release-бинарника на реальной локальной БД (включая `/ws/live` и все вкладки API).
- **Что НЕ проверялось локально (требует Windows / CI runner):**
  - Компиляция ветки `#[cfg(target_os = "windows")]` (`tray-icon`, `muda`, `winresource`, `build_windows.ps1`, Inno Setup `lazeriq.iss`) и сборка полного `.AppImage` через `appimagetool`.
  - В `.github/workflows/ci.yml` уже добавлена ветка `rust-rewrite` в триггер `push`, так что после пуша GitHub Actions автоматически проверит и `ubuntu-24.04`, и `windows-latest` (если Actions включены в репозитории).
- **Вопрос:** Хотите ли вы проверить прогон CI на `rust-rewrite` и при необходимости подправить возможную мелочь в Windows-ветке `tray.rs` до релиза `v4.0.0`?
