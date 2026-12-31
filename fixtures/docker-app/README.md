# Docker

A page served by nginx, built in two stages, for the Dockerfile, Compose, ignore file and CODEOWNERS support.

- `Dockerfile`, `compose.yaml`, `.dockerignore`, `CODEOWNERS`: no problems, except the intentional warning in
  `Dockerfile` (`TARGETARCH` without its `ARG`).
- `broken/`: a mistake on almost every line.
