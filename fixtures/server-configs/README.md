# Server and application configuration

Files for the languages read by `crates/ide-language/src/conf`. Lines marked `problem:` have an intentional mistake.

- `hocon/`: a service's `application.conf` with a part of it included, variants for two environments and defaults.
- `nginx/`: a site as nginx's packages lay it out, with an intentionally broken file next to it.
- `systemd/`: a service with a drop-in, a timer, and `broken.service` with mistakes.
- `plain/`: `.conf` files of other programs, which stay INI.
