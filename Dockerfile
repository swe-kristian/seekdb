FROM rust:1.83-slim AS build
WORKDIR /src
COPY . .
RUN cargo build --release --bin seekdb

FROM debian:bookworm-slim
COPY --from=build /src/target/release/seekdb /usr/local/bin/seekdb
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/seekdb", "serve"]
