#!/bin/sh
# Optional read-only LiteLLM/Postgres 16+ adapter. Prefer a database role
# restricted to the listed metadata columns. The container is supplied by the user.
set -eu
CONTAINER=${LITELLM_DB_CONTAINER:?set LITELLM_DB_CONTAINER to the Postgres container name}
DB_USER=${LITELLM_DB_USER:-litellm}
DB_NAME=${LITELLM_DB_NAME:-litellm}
LIMIT=${LLMTOP_COLLECT_LIMIT:-100}

case $LIMIT in
    ''|*[!0-9]*) echo 'LLMTOP_COLLECT_LIMIT must be 1–1000' >&2; exit 2 ;;
esac
if [ "${#LIMIT}" -gt 4 ] || [ "$LIMIT" -lt 1 ] || [ "$LIMIT" -gt 1000 ]; then
    echo 'LLMTOP_COLLECT_LIMIT must be 1–1000' >&2
    exit 2
fi

# LiteLLM stores these timestamps without time-zone information; use this example
# only for deployments that store them in UTC. Never select keys or body fields.
exec docker exec -i "$CONTAINER" psql -X -w -qAt -U "$DB_USER" -d "$DB_NAME" \
    --set=ON_ERROR_STOP=1 --set="row_limit=$LIMIT" <<'SQL'
BEGIN READ ONLY;
SET LOCAL statement_timeout = '4s';
SELECT json_strip_nulls(json_build_object(
    'time', to_char("endTime", 'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'),
    'model', model,
    'input', CASE WHEN prompt_tokens >= 0 THEN prompt_tokens END,
    'output', CASE WHEN completion_tokens >= 0 THEN completion_tokens END,
    'duration_ms', CASE WHEN request_duration_ms >= 0 THEN request_duration_ms END,
    'status', NULLIF(status, ''),
    'caller', CASE WHEN pg_input_is_valid(requester_ip_address, 'inet')
                   THEN host(requester_ip_address::inet) END,
    'app', (SELECT NULLIF(btrim(substr(tag #>> '{}', 5)), '')
            FROM jsonb_array_elements(CASE WHEN jsonb_typeof(request_tags) = 'array'
                                      THEN request_tags ELSE '[]'::jsonb END) AS tags(tag)
            WHERE jsonb_typeof(tag) = 'string' AND tag #>> '{}' LIKE 'app:%'
            LIMIT 1)
))
FROM "LiteLLM_SpendLogs"
WHERE "endTime" >= (CURRENT_TIMESTAMP AT TIME ZONE 'UTC') - INTERVAL '24 hours'
  AND NULLIF(model, '') IS NOT NULL
ORDER BY "endTime" DESC
LIMIT :'row_limit'::integer;
COMMIT;
SQL
