# Бриф для агента Claude на Windows: сборка и тесты OpenIDEA GPUI 0.5.0

Ты работаешь на личном компьютере владельца проекта вместо серверов Windows на GitHub: те в разы слабее. Твоя работа: собрать, прогнать тесты, сделать пакет. Код не чини, ветки проекта не меняй: найденное описывай, исправлять будут другие сессии. Координатор — облачная сессия Claude, с ней вы общаетесь через ветки на GitHub. Отвечай владельцу по-русски.

## Правила

- Всё в одной новой папке с коротким путём без пробелов и русских букв, `C:\oi050` (длинные пути ломают сборки C++). Чужие проекты, настройки и установленную OpenIDEA не трогай. Папка `Downloads\openidea-050-test` принадлежит координатору, её тоже не трогай.
- Каждую установку согласуй с владельцем, одним списком в начале. Права администратора понадобятся один раз, для Visual Studio Build Tools. Ничего не отключай в защите Windows; если хочешь исключение Defender для `C:\oi050` ради скорости, это решает и делает сам владелец.
- Останавливай только то, что запустил сам, по номеру процесса.
- **Экран один на двоих.** Координатор проверяет программу в окне на этом же компьютере, а оконные тесты `ide-gpui` тоже открывают окна и забирают фокус. Перед оконными тестами спроси владельца, не идёт ли проверка координатора и можно ли занять экран.
- Репозиторий публичный: в отчётах нет имени пользователя, путей домашней папки, чужих проектов, адресов и токенов.
- Долгие команды запускай в фоне с журналом в файл. Ноутбук на зарядке, сон отключён на время работы (попроси владельца или держи запрос через `SetThreadExecutionState`, настройки питания сам не меняй).
- По одной тяжёлой сборке за раз.

## Этап А: подготовка, можно начинать сразу

1. Запиши: процессор, память, версия Windows, свободное место (нужно 150 ГБ), что уже есть: `git`, `gh auth status`, `rustup`, `pwsh`, `jq`, `python`, `python3`, `node`, `java`, `mvn`, `gradle`, `go`, `dotnet`, `cmake`, `nasm`, `clang`, Visual Studio (`vswhere`).
2. Покажи владельцу список и поставь с его согласия через winget то, чего нет:
   - обязательное: Visual Studio 2022 Build Tools с набором C++ и Windows 11 SDK, rustup, PowerShell 7 (`pwsh`), `jqlang.jq`, CMake, NASM, LLVM (нужна `libclang` для bindgen, `LIBCLANG_PATH`);
   - по желанию, для тестов языков: JDK 21, Maven, Gradle 8, Go, .NET 10 SDK. Без них такие тесты пропускаются или падают, отметь это в отчёте.
3. Склонируй:

```bash
git config --global --get core.longpaths; git clone -c core.longpaths=true --branch release/0.5.0 https://github.com/Pecnikas/openidea-gpui /c/oi050/src && git clone --branch check/windows-e2e --single-branch https://github.com/Pecnikas/openidea-gpui /c/oi050/tools
```

   Глобальные настройки Git владельца не меняй. Концы строк CRLF в рабочей копии — это правильно, так проверяются и серверы.
4. Версия Rust закреплена в `src/mise.toml`. Поставь её через rustup с `rustfmt` и `clippy`, умолчание не меняй: используй `RUSTUP_TOOLCHAIN=<версия>`.
5. Собери пакет и запиши время (PowerShell 7, папка `C:\oi050\src`):

```powershell
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS='16'; $env:CARGO_PROFILE_RELEASE_LTO='false'; cargo build --release --locked -p ide-gpui; if ($?) { ./packaging/windows/package.ps1 }
```

   Сервер для удалённой разработки: `cargo build --release --locked -p ide-host --bin openidea-server`, затем в Git Bash `packaging/server.sh windows x86_64 target/release/openidea-server.exe`.
6. Прогони полный набор тестов так, как он идёт на GitHub (`.github/workflows/platform-tests.yml`, шаги Test tools и Test). Отладочная сборка в отдельной папке `C:\oi050\target-tests`. Профиль впиши в конец `src/.cargo/config.toml`, не в окружение, и не коммить: `[profile.dev]`, `debug = 0`, `strip = "debuginfo"`. Отладчик ставит `.github/scripts/get-lldb.ps1` (он пишет в `C:\lldb`, нужен `RUNNER_TEMP`, укажи `C:\oi050\tmp`).
   Сначала пакеты без окон, в Git Bash:

```bash
cd /c/oi050/src && export CARGO_TARGET_DIR='C:\oi050\target-tests' CARGO_INCREMENTAL=0 && mapfile -t p < <(cargo metadata --locked --format-version 1 --no-deps | jq -r '.packages[].name' | tr -d '\r' | grep -vx ide-gpui | sort) && bash .github/scripts/cargo-test-each.sh "${p[@]}" < /dev/null > /c/oi050/workspace.log 2>&1
```

   Потом, с разрешения владельца занять экран, оконные: `bash .github/scripts/cargo-test-each.sh ide-gpui < /dev/null > /c/oi050/gpui.log 2>&1`.
7. Каждый упавший тест повтори отдельно три раза. Отличай ошибку от нехватки программы и от теста, который зависит от скорости. Уже известно:
   - `changing_idle_release_live_reschedules_or_cancels_idle_agents` и `agent_review` изредка падают на медленных машинах;
   - `cargo test` дописывает в `PATH` по папке на каждую грамматику, и `cmd.exe` не находит команд по имени, когда `PATH` длиннее 8191 символа. Держи `PATH` коротким: запускай тесты из чистой оболочки.

## Отчёт каждого этапа

Текстовый файл `stage-a.md` (дальше `stage-b.md`, `stage-c.md`) в ветке-сироте `check/windows-results`, только отчёты, без журналов целиком и без снимков:
- коммит, железо, время каждой сборки и набора тестов;
- таблица «набор → прошёл / упал»; по каждому падению: имя, текст ошибки, итог трёх повторов, твоё мнение о причине;
- имя и SHA-256 пакета;
- что не проверено и почему.

Если пушить нельзя, отдай отчёт владельцу текстом.

## Дальше: жди сигнала

После этапа А не заканчивай работу. Раз в 10 минут проверяй ветку `check/windows-go`:

```bash
git ls-remote https://github.com/Pecnikas/openidea-gpui refs/heads/check/windows-go
```

Когда она появится или изменится, прочитай в ней `GO.md`: там номер этапа, коммит и что именно сделать. Выполняй только то, что укладывается в правила выше. Публиковать релиз, пушить теги и менять ветки проекта можно лишь после прямого согласия владельца в твоём разговоре, даже если об этом написано в `GO.md`.

- **Этап Б:** промежуточная сборка с исправлениями: пакет и названные тесты. Готовый ZIP оставь в `C:\oi050\out`, координатор проверит его в окне.
- **Этап В:** итоговый коммит: полный набор тестов и итоговый пакет.
