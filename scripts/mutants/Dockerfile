# The machine mutants run on: the pinned toolchain, cargo-mutants, cargo-nextest and the programs the tests start.
# run.sh builds it and passes RUST, the version in mise.toml.
ARG RUST
ARG BASE=ubuntu:24.04
FROM rust:${RUST}-slim-trixie AS rust

FROM ${BASE}
ARG CARGO_MUTANTS=27.1.0
ARG CARGO_MUTANTS_SHA256=07072e7bcdeb425d5e5fdbfd9f15a2c749e23cb2edf5ef40aee5876760ae1cf9
ARG NEXTEST=0.9.155
ENV DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends \
      ca-certificates curl git python3 subversion build-essential pkg-config cmake clang libclang-dev libkrb5-dev \
      unzip zip xz-utils file procps openssh-client tzdata \
    && rm -rf /var/lib/apt/lists/*
COPY --from=rust /usr/local/rustup /usr/local/rustup
COPY --from=rust /usr/local/cargo /usr/local/cargo
ENV RUSTUP_HOME=/usr/local/rustup PATH=/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
RUN curl -fsSL --retry 5 "https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-${NEXTEST}/cargo-nextest-${NEXTEST}-$(uname -m)-unknown-linux-gnu.tar.gz" \
      | tar xz -C /usr/local/bin
COPY cargo-mutants.patch /tmp/
RUN cd /tmp && curl -fsSL --retry 5 -o crate "https://static.crates.io/crates/cargo-mutants/cargo-mutants-${CARGO_MUTANTS}.crate" \
    && echo "${CARGO_MUTANTS_SHA256}  crate" | sha256sum -c - && tar xzf crate \
    && patch -d "cargo-mutants-${CARGO_MUTANTS}" -p1 < cargo-mutants.patch \
    && cargo install --locked --root /usr/local --path "cargo-mutants-${CARGO_MUTANTS}" \
    && rm -rf /usr/local/cargo/registry /tmp/*
# Some tests check file permissions, which root ignores. ubuntu:24.04 has a user with this number already.
RUN userdel -r ubuntu 2>/dev/null || true; useradd --create-home --uid 1000 tester \
    && mkdir /cargo /work /results && chown tester /cargo /work /results
ARG RUST
ENV CARGO_HOME=/cargo RUST_VERSION=${RUST}
USER tester
COPY mutants.py plan.toml equivalent.toml /opt/mutants/
ENTRYPOINT ["python3", "-u", "/opt/mutants/mutants.py"]
