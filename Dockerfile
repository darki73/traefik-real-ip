# The operator image.
FROM rust:1.95-alpine AS build
RUN apk add --no-cache musl-dev cmake make perl
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY plugin plugin
COPY operator operator
RUN cargo build --release --locked -p traefik-real-ip-operator \
 && cp target/release/traefik-real-ip-operator /traefik-real-ip-operator

FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=build /traefik-real-ip-operator /traefik-real-ip-operator
USER 65532:65532
EXPOSE 9090
ENTRYPOINT ["/traefik-real-ip-operator"]
