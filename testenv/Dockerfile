# The machines the tests need, one stage per suite: `docker build --target <suite> testenv`.
# A suite's tests share one container (testenv/run.sh), so a container is not started for each test.
# Nothing here builds Rust: the test binaries are built outside and mounted.
ARG BASE=ubuntu:24.04
FROM ${BASE} AS base
ENV DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8
COPY versions.env lib.sh /opt/testenv/
COPY install/base.sh /opt/testenv/install/
RUN /opt/testenv/install/base.sh

FROM base AS python
COPY install/python.sh /opt/testenv/install/
RUN /opt/testenv/install/python.sh

FROM base AS web
COPY install/web.sh /opt/testenv/install/
RUN /opt/testenv/install/web.sh

FROM base AS jvm
COPY install/jvm.sh /opt/testenv/install/
RUN /opt/testenv/install/jvm.sh

FROM base AS native
COPY install/native.sh /opt/testenv/install/
RUN /opt/testenv/install/native.sh

FROM base AS misc
COPY install/misc.sh /opt/testenv/install/
RUN /opt/testenv/install/misc.sh

FROM base AS services
COPY install/services.sh /opt/testenv/install/
RUN /opt/testenv/install/services.sh
