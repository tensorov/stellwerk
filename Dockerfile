FROM rust:1.99.0-bookworm AS builder

ENV RUSTUP_TOOLCHAIN=1.99.0
ENV CC_x86_64_unknown_linux_musl=musl-gcc

RUN apt-get update \
    && apt-get install -y --no-install-recommends musl-tools ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && rustup target add x86_64-unknown-linux-musl

WORKDIR /src
COPY . .

ARG STELLWERK_GIT_SHA=unknown
ENV STELLWERK_GIT_SHA=${STELLWERK_GIT_SHA}

RUN cargo build --locked --release --target x86_64-unknown-linux-musl \
        -p stellwerk-cli --bin stellwerk \
    && cargo build --locked --release --target x86_64-unknown-linux-musl \
        -p stellwerk-task --bin stellwerk-task

FROM scratch

COPY --from=builder /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=builder /src/target/x86_64-unknown-linux-musl/release/stellwerk /usr/local/bin/stellwerk
COPY --from=builder /src/target/x86_64-unknown-linux-musl/release/stellwerk-task /usr/local/bin/stellwerk-task

ENV SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt

ENTRYPOINT ["/usr/local/bin/stellwerk"]
