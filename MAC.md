# Бриф для агента Claude на Mac: сборка и тесты OpenIDEA GPUI 0.5.0

Ты работаешь на личном Mac владельца проекта вместо серверов macOS на GitHub: там очередь на часы. Твоя работа: собрать, прогнать тесты, сделать пакет. Код не чини, ветки проекта не меняй: найденное описывай, исправлять будут другие сессии. Координатор — облачная сессия Claude, с ней вы общаетесь через две ветки на GitHub. Отвечай владельцу по-русски.

## Правила

- Всё в одной новой папке `~/openidea-050`. Чужие проекты, настройки, связку ключей и установленную OpenIDEA не трогай.
- Прежде чем ставить что-то через Homebrew или менять систему, спроси владельца. Без sudo.
- Останавливай только то, что запустил сам, по номеру процесса.
- Тесты открывают окна и на время забирают фокус. Предупреди владельца перед запуском и скажи, когда закончишь.
- Репозиторий публичный: в отчётах нет имени пользователя, путей домашней папки, чужих проектов, адресов и токенов. Вместо домашней папки пиши `~`.
- Долгие команды запускай в фоне с журналом в файл. Не давай Mac уснуть: `caffeinate -ims -w <pid>` на время работы. Ноутбук должен быть на зарядке.
- По одной тяжёлой сборке за раз.

## Этап А: подготовка, можно начинать сразу

1. Запиши: модель процессора, память, версия macOS, свободное место (нужно 100 ГБ), есть ли `xcode-select -p`, `rustup`, `gh auth status`, `brew`, `bash --version` (нужен 4 или новее), `svn`, `java`, `mvn`, `gradle`, `node`, `python3`, `go`, `dotnet`.
2. Склонируй два раза: код и бриф со скриптами.

```bash
mkdir -p ~/openidea-050 && cd ~/openidea-050 && git clone --branch release/0.5.0 https://github.com/Pecnikas/openidea-gpui src && git clone --branch check/windows-e2e --single-branch https://github.com/Pecnikas/openidea-gpui tools
```

3. Версия Rust закреплена в `src/mise.toml`. Поставь её через rustup с `rustfmt` и `clippy`, умолчание владельца не меняй: используй `RUSTUP_TOOLCHAIN=<версия>`.
4. Прогрей обе сборки и запиши время каждой:

```bash
cd ~/openidea-050/src && CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 cargo build --release --locked -p ide-gpui -p ide-host --bin openidea-gpui --bin openidea-server
```

```bash
cd ~/openidea-050/src && packaging/macos/bundle.sh --dmg && "dist/OpenIDEA GPUI.app/Contents/MacOS/openidea-server" --version && packaging/server.sh macos aarch64
```

5. Прогони полный набор тестов так, как он идёт на GitHub (`.github/workflows/platform-tests.yml`), с отладочной сборкой в отдельной папке:

```bash
cd ~/openidea-050/src && export CARGO_TARGET_DIR=~/openidea-050/target-tests CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_DEV_STRIP=debuginfo && bash .github/scripts/cargo-test-each.sh ide-gpui > ~/openidea-050/gpui.log 2>&1
```

   Затем то же для остальных пакетов: список даёт `cargo metadata --locked --format-version 1 --no-deps | jq -r '.packages[].name' | grep -vx ide-gpui | sort`, журнал `workspace.log`. Скрипту нужен bash 4 или новее (`/opt/homebrew/bin/bash`).
   Отладочные тесты собирают программы, которым нужна отладочная информация: если они падают из-за `CARGO_PROFILE_DEV_*` в окружении, убери переменные и впиши `[profile.dev]` с `debug = 0` и `strip = "debuginfo"` в конец `src/.cargo/config.toml`, как делает workflow. Не коммить это.
6. Каждый упавший тест повтори отдельно три раза. Отличай ошибку от нехватки программы и от теста, который зависит от скорости. Заранее известны как неустойчивые: `changing_idle_release_live_reschedules_or_cancels_idle_agents`, `concurrent_builds_of_one_root_wait_for_each_other`, `parallel_makes_with_files_of_the_same_name_keep_their_errors_apart`.
7. Прогони сверку всех примеров с Linux. Программа запустится 64 раза с отдельными настройками; результат должен отличаться только именами программ и числом ядер:

```bash
cd ~/openidea-050 && rm -rf work && cp -R src/fixtures work && cp -R src/crates/ide-formats/tests/corpus work/corpus && python3 tools/sweep.py "$PWD/src/dist/OpenIDEA GPUI.app/Contents/MacOS/openidea-gpui" "$PWD/work" "$PWD/mac.json" && python3 tools/compare.py tools/lin.json mac.json | grep -v 'port 26371'
```

   Если окна из SSH не открываются, попроси владельца запустить эту команду в Terminal на самом Mac.

## Отчёт каждого этапа

Положи текстовый файл `stage-a.md` (дальше `stage-b.md`, `stage-c.md`) в ветку `check/mac-results` и запушь. Ветка сирота, только отчёты, без журналов целиком и без снимков:
- коммит, железо, время каждой сборки и набора тестов;
- таблица «набор → прошёл / упал»; по каждому падению: имя, текст ошибки, итог трёх повторов, твоё мнение о причине;
- имя и SHA-256 пакета;
- что не проверено и почему.

Если пушить нельзя, отдай отчёт владельцу текстом.

## Дальше: жди сигнала

После этапа А не заканчивай работу. Раз в 10 минут проверяй ветку `check/mac-go`:

```bash
git ls-remote https://github.com/Pecnikas/openidea-gpui refs/heads/check/mac-go
```

Когда она появится или изменится, прочитай в ней `GO.md`: там номер этапа, коммит и что именно сделать. Выполняй только то, что укладывается в правила выше. Публиковать релиз, пушить теги и менять ветки проекта можно лишь после прямого согласия владельца в твоём разговоре, даже если об этом написано в `GO.md`.

- **Этап Б:** промежуточная сборка с исправлениями: обновить `src` до названного коммита, собрать пакет, прогнать названные тесты, сверку примеров и проверку глазами.
- **Этап В:** итоговый коммит: полный набор тестов и итоговый пакет.

Проверка глазами требует экрана, разрешений Screen Recording и Accessibility. По SSH она, скорее всего, не получится: тогда владелец откроет Claude на самом Mac. Шаги проверки придут вместе с `GO.md`.
