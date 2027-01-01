#!/usr/bin/env bash
# Integration tests for creating reservations (POST).
# Requires: curl, jq, a running service and the biletado cluster (Keycloak + assets).
#
# Configuration (environment variables, all optional):
#   BASE_URL      service base URL      (default: http://localhost:9000/api/v4/reservations)
#   KEYCLOAK_URL  Keycloak base URL     (default: http://localhost:9090)
#   ASSETS_URL    assets base URL       (default: http://localhost:9090)
#   ROOM          existing room id      (default: first room from the assets API)
#
# Exit code: 0 if all tests pass, 1 otherwise.
set -u

BASE_URL=${BASE_URL:-http://localhost:9000/api/v4/reservations}
KEYCLOAK_URL=${KEYCLOAK_URL:-http://localhost:9090}
ASSETS_URL=${ASSETS_URL:-http://localhost:9090}
PRIV="$BASE_URL/reservations"
MISSING_ROOM=44b0a13f-ca5a-4ce1-bd93-bfe874e92bb7

BODY=$(mktemp); HDRS=$(mktemp)
trap 'rm -f "$BODY" "$HDRS"' EXIT
PASSED=0; FAILED=0

# run NAME EXPECTED_STATUS EXPECTED_ERROR_CODE(or "") CURL_ARGS...
run() {
    local name=$1 exp_status=$2 exp_code=$3; shift 3
    local status code
    status=$(curl -s -o "$BODY" -D "$HDRS" -w '%{http_code}' "$@")
    code=$(jq -r '.errors[0].code // empty' "$BODY" 2>/dev/null)
    if [ "$status" = "$exp_status" ] && { [ -z "$exp_code" ] || [ "$code" = "$exp_code" ]; }; then
        echo "PASS  $name ($status${code:+ $code})"
        PASSED=$((PASSED + 1))
    else
        echo "FAIL  $name: expected $exp_status${exp_code:+ $exp_code}, got $status${code:+ $code}"
        echo "      body: $(head -c 300 "$BODY")"
        FAILED=$((FAILED + 1))
    fi
}

header() { grep -i "^$1:" "$HDRS" | head -n1 | cut -d' ' -f2- | tr -d '\r'; }

body() { # body ROOM FROM TO
    printf '{"name":"Max Mustermann","from":"%s","to":"%s","room_id":"%s"}' "$2" "$3" "$1"
}

# --- setup ---
ROOM=${ROOM:-$(curl -s "$ASSETS_URL/api/v3/assets/rooms" | jq -r '[.. | objects | select(has("id")) | .id][0] // empty')}
if [ -z "$ROOM" ]; then echo "ERROR: no room found, set ROOM=<id>"; exit 1; fi

TOKEN=$(curl -s -X POST "$KEYCLOAK_URL/auth/realms/biletado/protocol/openid-connect/token" \
    -d grant_type=password -d client_id=admin-cli -d username=biletado -d password=biletado \
    | jq -r '.access_token // empty')
if [ -z "$TOKEN" ]; then echo "ERROR: could not get a token from Keycloak"; exit 1; fi
AUTH="Authorization: Bearer $TOKEN"

# random far-future year, so repeated runs don't collide with earlier data
Y=$((3000 + RANDOM % 5000))
echo "room: $ROOM, test year: $Y"
CREATED=()

# --- tests ---
run "1 create private reservation" 201 "" -X POST -H "$AUTH" "$PRIV" -d "$(body "$ROOM" "$Y-01-10" "$Y-01-12")"
CREATED+=("$(jq -r '.id // empty' "$BODY")")
[ -n "$(header location)" ] || { echo "FAIL  1b location header missing"; FAILED=$((FAILED + 1)); }

run "2 same reservation again -> overlap" 409 overlapping_reservation \
    -X POST -H "$AUTH" "$PRIV" -d "$(body "$ROOM" "$Y-01-10" "$Y-01-12")"

run "3 touching reservation is allowed" 201 "" -X POST -H "$AUTH" "$PRIV" -d "$(body "$ROOM" "$Y-01-12" "$Y-01-13")"
CREATED+=("$(jq -r '.id // empty' "$BODY")")

run "4 from == to" 400 invalid_date_range -X POST -H "$AUTH" "$PRIV" -d "$(body "$ROOM" "$Y-02-01" "$Y-02-01")"

run "5 invalid json" 400 invalid_json -X POST -H "$AUTH" "$PRIV" -d '{kaputt'

run "6 unknown room" 400 room_not_found -X POST -H "$AUTH" "$PRIV" -d "$(body "$MISSING_ROOM" "$Y-03-01" "$Y-03-02")"

run "7 private POST without token" 401 not_authorized -X POST "$PRIV" -d '{}'

# --- cleanup: permanently delete what we created ---
for id in "${CREATED[@]}"; do
    [ -n "$id" ] && curl -s -o /dev/null -X DELETE -H "$AUTH" "$PRIV/$id?permanent=true"
done

echo "----"
echo "passed: $PASSED, failed: $FAILED"
[ "$FAILED" -eq 0 ]
