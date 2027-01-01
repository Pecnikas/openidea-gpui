# Этап А: сборка и тесты на личном Mac

- Коммит: `8b448a395a470a461239fc66aebd094fccdc9ced` (`release/0.5.0` на момент клонирования; ветка с тех пор ушла вперёд). Скрипты: `check/windows-e2e` `b61c1a80`.
- Железо: Apple M3 Pro, 11 ядер, 18 ГБ, macOS 27.3.1 (26C91), питание от сети, свободно 404 ГБ.
- Rust 1.100.0, bash 5.2.37.

## Итог

1. Сборка и пакеты готовы, подпись ad-hoc проходит проверку.
2. **Две вероятные ошибки приложения**: пустые точки запуска JVM сразу после открытия проекта и Cmd+R после остановки отладки (ниже).
3. **До публикации:** в обоих исполняемых файлах есть абсолютные пути сборки вместе с именем пользователя этого Mac (около 5800 строк в `openidea-gpui` и 4800 в `openidea-server`). Пакет никуда не отправлялся. Итоговый пакет стоит собирать с `--remap-path-prefix` (или `trim-paths`) либо на сервере GitHub.

## Время

| Шаг | Время |
|---|---|
| release-сборка (`CODEGEN_UNITS=16`) | 1102 с |
| `bundle.sh --dmg` | 26 с |
| `server.sh macos aarch64` | 17 с |
| тесты 48 пакетов без `ide-gpui` | 6152 с |
| тесты `ide-gpui` без `linux-test-skips.txt` | 7449 с |
| тесты из `linux-test-skips.txt` (как в `ci.yml`) | 783 с |
| сверка 64 примеров | 16–17 с |

Первые два набора тестов шли одновременно, с общей блокировкой сборки, поэтому их время завышено.

## Пакеты

| Файл | SHA-256 |
|---|---|
| `OpenIDEA-GPUI-0.5.0-macos-arm64.dmg` | `af8273ada551ec5c7cd5110adb6c44217e3a663c38c188f82783bda07ff3d701` |
| `openidea-server-macos-aarch64.gz` | `d7b4404f98d7b04449184497d65d3d487be38fa2b85f1ce39241b915518cabbd` |

`openidea-server --version`: `0.1.56 build #dev (protocol 6)`. Минимальная система 11.0, посторонних библиотек нет.

## Тесты, первый прогон

| Набор | Прошло | Упало | Помечено `ignored` |
|---|---|---|---|
| 48 пакетов без `ide-gpui` | 13486 | 12 | 412 |
| `ide-gpui` | 4691 | 7 | 165 |
| исключения Linux (отладчик, Gradle JDK, Swift) | 15 | 2 | 0 |

### Падения и повторы

| Тест | Ошибка | Повторы | Мнение |
|---|---|---|---|
| `ide-gpui:debug cmd_r_in_the_debug_window_reruns_a_session_that_has_ended` | `timed out waiting for the session again; over the window: ["prompt"]` | **0 из 3** | **вероятная ошибка приложения**, см. ниже |
| `ide-svn`: `urls_with_spaces_at_signs_and_non_ascii`, `info_of_a_checkout_and_of_a_folder_just_added`, `m1_file_names_round_trip`, `m5_changelist_rules`, `many_chosen_files_read_like_each_one_alone`, `a_locale_that_is_not_utf8`, `a_commit_of_more_paths_than_fit_a_command_line_uses_a_targets_file`, `copies_replacements_and_odd_names` | `E000022 … unable to convert to/from UTF-8`, у первого не сработал `svnadmin create` | 3 из 3 каждый | инструмент: svn из conda не преобразует UTF-8 и без приложения. После пересборки `apr-util` весь `ide-svn` прошёл: 251 тест |
| `ide-svn:process server_certificate_prompts` | запросов о сертификате нет (`[]`) | 3 из 3 | инструмент: системный LibreSSL 3.3.6, с ним svn получает отказ в соединении. С OpenSSL 3.6.5 проходит |
| `ide-gpui:debug`: `a_rerun_runs_the_before_launch_steps_again`, `attach_to_process_lists_filters_and_stops_…`, `pause_stops_a_running_program` | `cannot get permission to debug processes`, у третьего `never paused` | 3 из 3 каждый | настройка Mac: был выключен режим разработчика |
| `ide-workspace unity::pipeline::tests::reports_a_disconnect_while_polling_tests_and_recovers_for_the_next_run` | `Invalid or oversized Unity Pipeline response` вместо `disconnected before the tests finished` | 3 из 3 | неустойчивый: текст ошибки зависит от момента обрыва |
| `ide-gpui:lens rust_analyzer_lenses_show_run_debug_and_implementations_…` | `textDocument/implementation timed out` | 3 из 3 | скорость: первый прогон шёл под нагрузкой |
| `ide-gpui:logcat an_exit_on_a_signal_stops_adb_logcat` | `assertion failed: alive(pid)` | 3 из 3 | неустойчивый, причина не установлена |
| `ide-gpui:swift debugging_a_product_and_tests_stops_at_their_breakpoints` | `timed out waiting for the stop` (600 с) | **0 из 3**, с полным Xcode 27.3 | причина не установлена, см. ниже |
| `ide-host:swift_e2e build_project_reports_swiftc_errors_at_their_line` | `unable to resolve module dependency: 'XCTest'` | без Xcode 0 из 3, с Xcode 3 из 3 | были только Command Line Tools, в них нет XCTest |
| `ide-host:swift_e2e expand_macro_shows_the_expansion` | `no Expand Macro action`, `codeAction timed out` | без Xcode 0 из 3, с Xcode 3 из 3 | то же |
| `ide-gpui:swift gutter_test_runs_fill_the_tree_and_rerun_failed_runs_only_the_failure` | `timed out waiting for the results` | с Xcode 3 из 3 | то же |
| `ide-gpui:settings_pages choosing_xcode_restarts_sourcekit_and_sets_the_project_developer_dir` | `timed out waiting for sourcekit-lsp reopened the document` | с системным `python3` 0 из 3, с настоящим интерпретатором 3 из 3 | тест: `/usr/bin/python3` ищет себя через `DEVELOPER_DIR`, а тест подставляет несуществующий Xcode, и поддельный сервер не запускается |

Первый прогон шёл с Command Line Tools. Потом поставлен Xcode 27.3 (через `DEVELOPER_DIR`, `xcode-select` не менялся), и наборы, которым он нужен, прогнаны ещё раз целиком с `OPENIDEA_TEST_NO_SKIP=1`:

| Набор | Прошло | Упало | Причина падений |
|---|---|---|---|
| `ide-host`: `swift_e2e`, `xcode_setup` | 4 | 0 | |
| `ide-gpui:swift` | 6 | 3 | отладка (выше); два теста требуют `swiftlint`, его нет |
| `ide-gpui:settings_pages` | 28 | 1 | `python3` (выше), после исправления проходит |
| `ide-gpui:xcode_mac_e2e` | 0 | 3 | нет системных компонентов Xcode: `CoreSimulator.framework` ставит `xcodebuild -runFirstLaunch`, нужен пароль администратора |
| `ide-scaffold:scaffold_smoke`, `ide-run:process` | 42 | 0 | |

В первом прогоне три теста `xcode_mac_e2e` значились пройденными за 0,01 с: без Xcode они молча пропускают себя.

**Отладка Swift.** Во время ожидания у теста нет дочерних процессов: ни `swift build`, ни `lldb-dap`. Какой из трёх запусков в тесте завис, не выяснялось. На GitHub (macOS 15) задание с этим тестом на том же коммите зелёное. `the_swift_throw_breakpoint_stops_where_an_error_is_thrown` здесь проходит.

## Вероятные ошибки приложения

**1. `get_run_configurations` с `filePath` молча отдаёт пустой список для Java и Kotlin сразу после открытия проекта.**
Точки запуска JVM находит только окно (`window_run_points`), а MCP отвечает раньше, чем окно открыло проект. Опыт на `kotlin-gradle`, `App.kt`, 24 запуска: сразу после `get_workspace_roots` список пуст в 23, через 3 с верен во всех 24. В журнале при этом `no project is open in this window`. Агент примет пустой ответ за «запускать нечего»; ожидалось бы ожидание окна или ошибка.

**2. Cmd+R в окне отладки сразу после остановки открывает запрос вместо перезапуска.**
Тест падает всегда (4 из 4), а на GitHub на том же коммите задание macOS зелёное. По коду: сессия уже не `is_live`, её pid больше нет в `debuggee_pids()`, но процесс ещё жив, поэтому `check_running` находит его и вызывает `ask_stop_running`. Это вывод из кода и текста ошибки, текст самого запроса не снимался.

**Мелочь.** При каждом завершении по SIGTERM в журнале три строки `ERROR … window not found` (отрисовка, состояние питания, следующий кадр). На Linux их нет.

## Сверка 64 примеров с Linux

Все проекты открылись, исключений и падений нет.

- `sweep.py` с обычным `TMPDIR` macOS даёт 1288 ложных расхождений: путь доверия записан через `/var`, а приложение видит `/private/var`, и проекты открываются в Restricted Mode. Нужен `TMPDIR` без ссылки; скрипт стоит поправить (`Path(...).resolve()`).
- С таким `TMPDIR` ожидаемые расхождения: `cpp-cmake` (`-j 11` вместо `-j 4`), `gpui-app` (`--macos` вместо `--linux`), `ruby-app` (путь к `bundle`).
- Остальное — ошибка 1 выше: в трёх прогонах на свободном Mac 11, 7 и 5 расхождений, каждый раз в других проектах (`kotlin-gradle`, `ktor-app`, `kotlin-koin`, `maven-workspace`).

## Отличия от брифа

- Тесты шли в отдельном клоне без `CARGO_TARGET_DIR`, с `[profile.dev]` в `.cargo/config.toml`, как в workflow: иначе переменную наследуют программы, которые собирают сами тесты.
- Чистое окружение с `CI=true` и своей домашней папкой. Java её не учитывает: Gradle и Maven пишут в настоящую.
- Инструменты лежат в папке проекта, без Homebrew: Temurin 21, Maven 3.9.16, Gradle 8.14.3, Node 26.15.1, Go 1.27.5, .NET SDK 10.0.405 с утилитами из workflow, Subversion 1.15.0, OpenSSL 3.6.5, Python 3.9.6 системный.
- После тестов остались процессы: два `mvnw` с `suspend=y`, `fake_ls.py`, цикл `sh` и демон Gradle.

## Не проверено

- Тесты с пометкой `ignored` (577), в том числе настоящая связка ключей.
- Сколько тестов пропустили себя из-за отсутствия программы: в журнале `cargo test` это не видно. Нет `gopls`, `dlv`, Docker, Android SDK, `uv`, PHP, `swiftlint`.
- `xcode_mac_e2e` (3 теста): нужны системные компоненты Xcode.
- Проверка глазами, подпись Developer ID и нотаризация, x86_64.
- Коммиты `release/0.5.0` после `8b448a39`.
