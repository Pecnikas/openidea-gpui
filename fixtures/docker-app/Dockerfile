# syntax=docker/dockerfile:1

# Version of the base image
ARG ALPINE=3.20

# Fills the page in
FROM alpine:${ALPINE} AS build
ARG TITLE="Hello"
WORKDIR /src
COPY site/ ./
RUN sed -i "s/@title@/${TITLE}/" index.html
LABEL built-for=$TARGETARCH

FROM nginxinc/nginx-unprivileged:1.27-alpine
COPY --from=build /src /usr/share/nginx/html
COPY nginx.conf /etc/nginx/conf.d/default.conf
EXPOSE 8080
HEALTHCHECK --interval=10s CMD wget -q -O /dev/null localhost:8080
CMD ["nginx", "-g", "daemon off;"]
