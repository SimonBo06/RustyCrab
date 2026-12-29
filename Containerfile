FROM docker.io/library/rust:1-slim AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release

FROM docker.io/library/debian:bookworm-slim
COPY --from=build /app/target/release/rustycrab /usr/local/bin/rustycrab
USER 10001
EXPOSE 9000
CMD ["rustycrab"]