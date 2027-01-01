# RustyCrab

Implementation of the **biletado reservations API (v4)** in Rust (Axum, SQLx, PostgreSQL).
Authentication uses JWTs issued by Keycloak; room existence is checked via the biletado assets API.

Container image: `ghcr.io/simonbo06/rustycrab:latest` (public)

## Endpoints

Base path: `/api/v4/reservations`

| Method | Path | Auth |
|---|---|---|
| GET | `/status`, `/health`, `/health/live`, `/health/ready`, `/status/auth` | no / no / no / no / yes |
| GET | `/public-reservations` | no |
| GET | `/public-reservations/:id` | no |
| GET, POST | `/reservations` | JWT |
| GET, PUT, DELETE | `/reservations/:id` | JWT |

- `PUT` creates (201) or replaces (200) a reservation; `deleted_at: null` restores a soft-deleted one.
- `PUT`/`DELETE` honour `If-Match`; a mismatching ETag returns `412`.
- `DELETE` is a soft delete; `?permanent=true` deletes permanently.
- Overlapping reservations for the same room are rejected with `409`.

## Configuration

Configured via environment variables:

| Variable | Meaning | Default |
|---|---|---|
| `PORT` | HTTP port of the service | `9000` |
| `POSTGRES_RESERVATIONS_HOST` | PostgreSQL host | `postgres` |
| `POSTGRES_RESERVATIONS_PORT` | PostgreSQL port | `5432` |
| `POSTGRES_RESERVATIONS_USER` | PostgreSQL user | `postgres` |
| `POSTGRES_RESERVATIONS_PASSWORD` | PostgreSQL password | `postgres` |
| `POSTGRES_RESERVATIONS_DBNAME` | Database name | `reservations_v4` |
| `ASSETS_API_HOST` | Base URL of the assets API (room check) | `http://assets` |
| `KEYCLOAK_HOST` | Keycloak base host or URL used for JWT signing keys | `keycloak` |
| `KEYCLOAK_REALM` | Keycloak realm used for JWT signing keys | `biletado` |
| `LOG_LEVEL` | Tracing filter, for example `info`, `debug`, or `warn` | `info` |

The defaults match the biletado kind cluster, so no variables need to be set there.

## Run in the biletado kind cluster

Prerequisites: kind, kubectl, a running biletado kind cluster (namespace `biletado`).

```bash
kubectl apply -k kustomization
kubectl rollout status deployment reservations -n biletado
```

`kustomization/kustomization.yaml` pulls the official biletado kind overlay and replaces the
reservations image with `ghcr.io/simonbo06/rustycrab:latest`.
The API is then reachable at `http://localhost:9090/api/v4/reservations`.

## Run locally (development)

Prerequisites: Rust toolchain (stable), running biletado kind cluster.

```bash
# terminal 1: make the cluster database reachable
kubectl port-forward services/postgres 5432:5432 -n biletado

# terminal 2: start the service on port 9000
POSTGRES_RESERVATIONS_HOST=localhost cargo run
```

## Build the image

```bash
podman build -t ghcr.io/simonbo06/rustycrab:local-dev -f Containerfile .
```

## Tests

**Unit tests** (validation, ETag, If-Match):

```bash
cargo test
```

**Integration tests** against a running instance (`curl` and `jq` required):

```bash
./scripts/test-create.sh
./scripts/test-write.sh
# against the cluster:
BASE_URL=http://localhost:9090/api/v4/reservations ./scripts/test-create.sh
BASE_URL=http://localhost:9090/api/v4/reservations ./scripts/test-write.sh
```

## CI

GitHub Actions (`.github/workflows/ci.yml`) runs `cargo fmt --check`, `cargo clippy` and `cargo test`,
uploads the reports as the artifact **test-reports**, and pushes the image to GHCR.

## License

MIT, see [LICENSE](LICENSE).