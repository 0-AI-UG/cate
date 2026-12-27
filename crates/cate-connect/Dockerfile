# From the repository root:
#   docker build -f crates/cate-connect/Dockerfile -t cate-connect-rs .
FROM rust:1.100-bookworm AS build
# The image's own toolchain; rust-toolchain.toml would fetch developer tools.
ENV RUSTUP_TOOLCHAIN=1.100.0
WORKDIR /source
COPY . .
RUN cargo build --release --locked -p cate-connect

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --no-create-home connect \
    && install -d -o connect -m 0700 /data
# Apple's certificate is checked against these.
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
COPY --from=build /source/target/release/cate-connect /usr/local/bin/cate-connect
USER connect
ENV CATE_CONNECT_DATA_DIR=/data
VOLUME /data
EXPOSE 7443 7444 8080
ENTRYPOINT ["cate-connect"]
