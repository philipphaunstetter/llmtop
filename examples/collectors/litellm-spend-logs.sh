#!/bin/sh
# Example read-only collector: LiteLLM spend logs in Postgres -> NDJSON.
#
# Emits one NDJSON line per completed request on stdout; llmtop consumes the
# portable record contract (time, model, input, output, duration_ms, status,
# app, caller). Only metadata is read: this query never selects api_key,
# messages or response bodies.
#
# Point a [[gateways]] section at this script, e.g.:
#   [[gateways]]
#   name = "litellm"
#   engine = "other"
#   command = "examples/collectors/litellm-spend-logs.sh"
#
# Adjust the container/user/database below or via the environment.
set -eu
CONTAINER=${LITELLM_DB_CONTAINER:?set LITELLM_DB_CONTAINER to the Postgres container name}
DB_USER=${LITELLM_DB_USER:-litellm}
DB_NAME=${LITELLM_DB_NAME:-litellm}
LIMIT=${LLMTOP_COLLECT_LIMIT:-100}

docker exec -i "$CONTAINER" psql -U "$DB_USER" -d "$DB_NAME" -tA -F "$(printf '\t')" -c "
SELECT to_char(\"startTime\" AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"'),
       COALESCE(\"model\", ''),
       COALESCE(\"prompt_tokens\", 0),
       COALESCE(\"completion_tokens\", 0),
       COALESCE(\"request_duration_ms\", 0),
       COALESCE(\"status\", ''),
       COALESCE(\"requester_ip_address\", ''),
       COALESCE(\"request_tags\"::text, '')
FROM \"LiteLLM_SpendLogs\"
WHERE \"startTime\" > NOW() - INTERVAL '24 hours'
ORDER BY \"startTime\" DESC
LIMIT $LIMIT
" | awk -F '\t' '
function esc(s) { gsub(/["\\]/, "\\\\&", s); return s }
{
  app = ""
  if (match($8, /"app:[^"]*"/)) app = substr($8, RSTART + 6, RLENGTH - 7)
  printf "{\"time\":\"%s\",\"model\":\"%s\",\"input\":%d,\"output\":%d,\"duration_ms\":%d,\"status\":\"%s\",\"app\":\"%s\"",
    esc($1), esc($2), $3, $4, $5, esc($6), esc(app)
  if ($7 ~ /^[0-9a-fA-F.:]+$/ && ($7 ~ /\./ || $7 ~ /:/)) printf ",\"caller\":\"%s\"", esc($7)
  print "}"
}'