# Kotlin libraries

What IntelliJ IDEA's colours of a Kotlin call depend on, for the libraries whose calls the editor colours without a
language server (`src/kotlin_dsl`): the DSL marker, `suspend`, and whether the function is an extension. Only names
are kept. All the libraries are under the Apache License 2.0.

`collect.py` writes the tables from the sources, here Ktor 3.6.3, 3.3.1 and 2.3.13 and the main branches of the others on
2027-01-01:

```bash
mkdir libs && cd libs
git clone --depth 1 --branch 3.6.3 https://github.com/ktorio/ktor ktor3.3.2
git clone --depth 1 --branch 3.3.1 https://github.com/ktorio/ktor ktor3
git clone --depth 1 --branch 2.3.13 https://github.com/ktorio/ktor ktor2
git clone --depth 1 https://github.com/InsertKoinIO/koin
git clone --depth 1 https://github.com/Kotlin/kotlinx.coroutines
git clone --depth 1 https://github.com/Kotlin/kotlinx.html
git clone --depth 1 https://github.com/Kotlin/kotlinx-rpc
python3 ../collect.py .
```

The style of a marker is that of IDEA's `DslStyleUtils`: the hash of its full name decides between four.

Ktor marks its routing functions with `KtorDsl` up to 3.3.1. Since 3.3.2 neither they nor `Route` have it (KTOR-8809), so
IDEA shows `get` and `route` as extension functions there.
