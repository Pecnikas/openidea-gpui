# sqlx-mysql (vendored copy)

Source of `sqlx-mysql` 0.9.1 from crates.io, the MySQL and MariaDB driver of `ide-db`. `Cargo.lock` was left out.
The other `sqlx` crates come from crates.io. Source patches are marked `OpenIDEA:` and listed in `vendor/README.md`.
Wired in with `[patch.crates-io]` in the root `Cargo.toml`.

Remove this copy once a published `sqlx-mysql` has `MySqlConnectOptions::deprecate_eof`.
