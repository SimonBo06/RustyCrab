#!/usr/bin/env bash
# Integration tests for replace / delete / restore / ETag (PUT, DELETE).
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
PUB="$BASE_URL/public-reservations"
PRIV="$BASE_URL/reservations"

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

# --- setup ---
ROOM=${ROOM:-$(curl -s "$ASSETS_URL/api/v3/assets/rooms" | jq -r '[.. | objects | select(has("id")) | .id][0] // empty')}
if [ -z "$ROOM" ]; then echo "ERROR: no room found, set ROOM=<id>"; exit 1; fi

TOKEN=$(curl -s -X POST "$KEYCLOAK_URL/auth/realms/biletado/protocol/openid-connect/token" \
    -d grant_type=password -d client_id=admin-cli -d username=biletado -d password=biletado \
    | jq -r '.access_token // empty')
if [ -z "$TOKEN" ]; then echo "ERROR: could not get a token from Keycloak"; exit 1; fi
AUTH="Authorization: Bearer $TOKEN"

ID=$(cat /proc/sys/kernel/random/uuid)
Y=$((3000 + RANDOM % 5000))
B=$(printf '{"name":"Erika Mustermann","from":"%s-03-01","to":"%s-03-03","room_id":"%s"}' "$Y" "$Y" "$ROOM")
B_RESTORE=$(printf '{"name":"Erika Mustermann","from":"%s-03-01","to":"%s-03-03","room_id":"%s","deleted_at":null}' "$Y" "$Y" "$ROOM")
echo "room: $ROOM, reservation id: $ID, test year: $Y"

# --- tests ---
run "1 PUT unknown id -> create" 201 "" -X PUT -H "$AUTH" "$PRIV/$ID" -d "$B"
ETAG=$(header etag)
[ -n "$ETAG" ] || { echo "FAIL  1b etag header missing"; FAILED=$((FAILED + 1)); }

run "2 PUT with wrong If-Match" 412 etag_mismatch -X PUT -H "$AUTH" -H 'If-Match: "wrong"' "$PRIV/$ID" -d "$B"

run "3 PUT with correct If-Match -> replace" 200 "" -X PUT -H "$AUTH" -H "If-Match: $ETAG" "$PRIV/$ID" -d "$B"
[ -n "$(header etag)" ] || { echo "FAIL  3b etag header missing"; FAILED=$((FAILED + 1)); }

run "4 DELETE (soft)" 204 "" -X DELETE -H "$AUTH" "$PRIV/$ID"

run "5 deleted reservation is hidden publicly" 404 "" "$PUB/$ID"

run "6 PUT deleted without restore" 409 deleted_reservation -X PUT -H "$AUTH" "$PRIV/$ID" -d "$B"

run "7 PUT with deleted_at null -> restore" 200 "" -X PUT -H "$AUTH" "$PRIV/$ID" -d "$B_RESTORE"

run "8a DELETE permanent" 204 "" -X DELETE -H "$AUTH" "$PRIV/$ID?permanent=true"
run "8b GET after permanent delete" 404 "" -H "$AUTH" "$PRIV/$ID"

echo "----"
echo "passed: $PASSED, failed: $FAILED"
[ "$FAILED" -eq 0 ]
