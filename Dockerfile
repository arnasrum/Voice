FROM rust:1.96-bookworm AS build
ARG VOICE_BUILD_SHA
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
RUN cargo build --locked --release -p voice-server

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/voice-server /usr/local/bin/voice-server
USER 65534:65534
ENTRYPOINT ["voice-server"]
CMD ["serve"]
