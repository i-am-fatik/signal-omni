ARG PLATFORM=linux/amd64
ARG SIGNAL_CLI_VERSION=0.14.10
FROM --platform=$PLATFORM rust:1.98.1-slim-trixie@sha256:4cd829461bd5c4d511c32e269da9cb8929223b666519d8004e35fc8d1d771ab7 AS omni
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY src src
COPY assets/omni-avatar.png assets/
RUN cargo build --release --locked

FROM --platform=$PLATFORM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0 AS signal-cli
ARG SIGNAL_CLI_VERSION
ARG SIGNAL_CLI_SHA256=db9297789c5bbc6131df505d2f37abe43efa0b54200585f5e56b478e1cd93916
ADD --checksum=sha256:${SIGNAL_CLI_SHA256} https://github.com/AsamK/signal-cli/releases/download/v${SIGNAL_CLI_VERSION}/signal-cli-${SIGNAL_CLI_VERSION}-Linux-native.tar.gz /signal-cli.tar.gz
RUN tar -xzf /signal-cli.tar.gz -C /usr/local/bin

FROM --platform=$PLATFORM debian:trixie-slim@sha256:8aa5a7bf5a1955bddbe7d74fcdd0b91ab30e74362a8b73af672b0481b35b44a0
ARG SIGNAL_CLI_VERSION
LABEL org.opencontainers.image.description="OMNI with signal-cli ${SIGNAL_CLI_VERSION} (GPL-3.0) and its libsignal (AGPL-3.0). Their source: https://github.com/AsamK/signal-cli/tree/v${SIGNAL_CLI_VERSION}"
COPY --from=signal-cli /usr/local/bin/signal-cli /usr/local/bin/signal-cli
COPY --from=omni /build/target/release/omni /usr/local/bin/omni
USER 1000:1000
CMD ["omni"]
