# syntax=docker/dockerfile:1
ARG V=1
FROM --platform=linux/amd64 rust:$V AS build
WORKDIR /src
RUN apt-get update \
  # why
  && true
COPY --chown=1:1 a b /src/
ENV A=1 B="x y"
EXPOSE 80 443/udp
FROM scratch
COPY --from=build /a /b
HEALTHCHECK --interval=5s --retries=3 CMD x
LABEL a.b="c" d=e
USER 1000:1000
STOPSIGNAL SIGTERM
ENTRYPOINT ["a", "b"]
CMD ["c"]
