#!/bin/sh
# End-to-end test of the operator: a kind cluster with Traefik's Middleware CRD, the operator running
# outside the cluster against it, and a stand-in for Cloudflare's range API.
# Usage: tests/e2e/operator/run.sh <operator binary>
# Needs: kind, kubectl, docker, python3 (or $PYTHON).
set -eu

operator=$1
KIND=${KIND:-kind}
PYTHON=${PYTHON:-python3}
TRAEFIK_CRD=${TRAEFIK_CRD:-https://raw.githubusercontent.com/traefik/traefik/v3.7.14/docs/content/reference/dynamic-configuration/traefik.io_middlewares.yaml}
CLUSTER=traefik-real-ip-e2e
MOCK_PORT=${MOCK_PORT:-18181}
METRICS=127.0.0.1:${METRICS_PORT:-19090}

root=$(cd "$(dirname "$0")/../../.." && pwd)
work=$(mktemp -d)
export KUBECONFIG="$work/kubeconfig"
mock_pid=
op_pid=

cleanup() {
  [ -n "$op_pid" ] && kill "$op_pid" 2>/dev/null || true
  [ -n "$mock_pid" ] && kill "$mock_pid" 2>/dev/null || true
  "$KIND" delete cluster --name "$CLUSTER" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT INT TERM

failures=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; failures=$((failures + 1)); }

# wait_for DESCRIPTION SECONDS COMMAND...: retries COMMAND until it succeeds.
wait_for() {
  desc=$1; secs=$2; shift 2
  i=0
  while [ "$i" -lt "$((secs * 2))" ]; do
    if "$@" >/dev/null 2>&1; then ok "$desc"; return 0; fi
    i=$((i + 1)); sleep 0.5
  done
  bad "$desc"; return 0
}

jp() { kubectl -n edge get "$1" "$2" -o "jsonpath=$3" 2>/dev/null; }
equals() { [ "$(jp "$1" "$2" "$3")" = "$4" ]; }
count_trusted() { jp middleware.traefik.io "$1" "{.spec.plugin.real-ip.trustedProxies}" | tr ',' '\n' | grep -c / ; }
has_count() { [ "$(count_trusted "$1")" = "$2" ]; }
mock() { curl -fsS -X POST --data "$1" "http://127.0.0.1:$MOCK_PORT/_set" >/dev/null; }
start_operator() {
  POD_NAME=e2e RUST_LOG=info,traefik_real_ip_operator=debug "$operator" --lease-namespace default --refresh 2s --resync 5s \
    --source-url "http://127.0.0.1:$MOCK_PORT/client/v4/ips" --listen "$METRICS" >>"$work/operator.log" 2>&1 &
  op_pid=$!
}

$PYTHON "$root/tests/e2e/operator/mock_cloudflare.py" "$MOCK_PORT" &
mock_pid=$!

"$KIND" create cluster --name "$CLUSTER" --kubeconfig "$KUBECONFIG" --wait 120s >/dev/null 2>&1
curl -fsS --max-time 30 "$TRAEFIK_CRD" -o "$work/traefik-middleware-crd.yaml"
kubectl apply --server-side -f "$work/traefik-middleware-crd.yaml" -f "$root/deploy/crd.json" >/dev/null
kubectl wait --for=condition=Established crd/middlewares.traefik.io crd/realipmiddlewares.traefik-real-ip.darki73.github.io --timeout=60s >/dev/null
kubectl create namespace edge >/dev/null

start_operator
wait_for "operator ready" 60 sh -c "curl -fsS http://$METRICS/readyz | grep -qx ok"

# A: Cloudflare + own network.
kubectl apply -f - >/dev/null <<YAML
apiVersion: traefik-real-ip.darki73.github.io/v1alpha1
kind: RealIpMiddleware
metadata: {name: client-ip, namespace: edge}
spec:
  trustedProxies:
    cloudflare: {}
    networks: [10.0.0.0/8]
  forwardedFor: false
YAML
wait_for "A: Middleware created with 4+2 Cloudflare ranges and 1 network" 30 has_count client-ip 7
wait_for "A: Ready=True, reason Applied" 30 equals realipmiddleware client-ip '{.status.conditions[0].reason}' Applied
wait_for "A: owned by the resource" 10 equals middleware.traefik.io client-ip '{.metadata.ownerReferences[0].kind}' RealIpMiddleware
wait_for "A: options passed through (forwardedFor false)" 10 equals middleware.traefik.io client-ip '{.spec.plugin.real-ip.forwardedFor}' false
wait_for "A: status lists the Cloudflare ranges" 10 sh -c "[ \"\$(kubectl -n edge get realipmiddleware client-ip -o jsonpath='{.status.cloudflare.ranges}' | tr ',' '\n' | grep -c /)\" = 6 ]"

# B: Cloudflare adds a range.
mock '{"ipv4":["173.245.48.0/20","103.21.244.0/22","103.22.200.0/22","104.16.0.0/13","131.0.72.0/22"]}'
wait_for "B: new Cloudflare range applied without anyone touching the resource" 30 has_count client-ip 8
wait_for "B: an Applied event names the change" 20 sh -c "kubectl -n edge get events.events.k8s.io -o jsonpath='{range .items[*]}{.reason}: {.note}{\"\\n\"}{end}' | grep -q '^Applied: .*added 131.0.72.0/22'"

# C: Cloudflare suddenly publishes much less: refused, Middleware unchanged.
mock '{"ipv4":["173.245.48.0/20"],"ipv6":["2400:cb00::/32"]}'
wait_for "C: large removal refused (Ready=False, ChangeRefused)" 30 equals realipmiddleware client-ip '{.status.conditions[0].reason}' ChangeRefused
wait_for "C: Middleware keeps the previous ranges" 5 has_count client-ip 8
wait_for "C: refusal counted in metrics" 10 sh -c "curl -fsS http://$METRICS/metrics | grep -q 'middleware_refused_total{resource=\"edge/client-ip\"} 1'"

# D: back to the full list, then the source fails: nothing changes.
mock '{"ipv4":["173.245.48.0/20","103.21.244.0/22","103.22.200.0/22","104.16.0.0/13","131.0.72.0/22"],"ipv6":["2400:cb00::/32","2606:4700::/32"]}'
wait_for "D: recovers once the source is sane again" 30 equals realipmiddleware client-ip '{.status.conditions[0].reason}' Applied
mock '{"status":500}'
wait_for "D: source failures are counted" 20 sh -c "curl -fsS http://$METRICS/metrics | grep -Eq 'cloudflare_fetch_failures_total [1-9]'"
wait_for "D: Middleware unchanged while the source fails" 5 has_count client-ip 8

# E: a manual edit of the Middleware is reverted.
kubectl -n edge patch middleware.traefik.io client-ip --type merge -p '{"spec":{"plugin":{"real-ip":{"trustedProxies":["1.2.3.4/32"]}}}}' >/dev/null
wait_for "E: manual edit reverted" 30 has_count client-ip 8

# F: restart while the source is down: the ranges from the status are used.
kill "$op_pid"; wait "$op_pid" 2>/dev/null || true
start_operator
wait_for "F: after restart without source: Ready=True, reason SourceUnavailable" 60 equals realipmiddleware client-ip '{.status.conditions[0].reason}' SourceUnavailable
wait_for "F: Middleware still has all ranges" 5 has_count client-ip 8
mock '{"status":200}'
wait_for "F: back to Applied when the source answers" 30 equals realipmiddleware client-ip '{.status.conditions[0].reason}' Applied

# G: a Middleware not made by the operator is never overwritten.
kubectl apply -f - >/dev/null <<YAML
apiVersion: traefik.io/v1alpha1
kind: Middleware
metadata: {name: taken, namespace: edge}
spec: {headers: {customRequestHeaders: {X-Test: "1"}}}
---
apiVersion: traefik-real-ip.darki73.github.io/v1alpha1
kind: RealIpMiddleware
metadata: {name: taken, namespace: edge}
spec: {trustedProxies: {networks: [10.0.0.0/8]}}
YAML
wait_for "G: foreign Middleware reported as Conflict" 30 equals realipmiddleware taken '{.status.conditions[0].reason}' Conflict
wait_for "G: foreign Middleware untouched" 5 equals middleware.traefik.io taken '{.spec.headers.customRequestHeaders.X-Test}' 1

# H: invalid specs.
kubectl apply -f - >/dev/null <<YAML
apiVersion: traefik-real-ip.darki73.github.io/v1alpha1
kind: RealIpMiddleware
metadata: {name: bad-network, namespace: edge}
spec: {trustedProxies: {networks: [10.0.0.1/8]}}
---
apiVersion: traefik-real-ip.darki73.github.io/v1alpha1
kind: RealIpMiddleware
metadata: {name: bad-headers, namespace: edge}
spec: {trustedProxies: {networks: [10.0.0.0/8]}, clientIpHeader: X-Real-Ip}
YAML
wait_for "H: bad network reported as InvalidSpec" 30 equals realipmiddleware bad-network '{.status.conditions[0].reason}' InvalidSpec
wait_for "H: header clash (plugin would refuse) reported as InvalidSpec" 30 equals realipmiddleware bad-headers '{.status.conditions[0].reason}' InvalidSpec
if kubectl -n edge get middleware.traefik.io bad-network bad-headers >/dev/null 2>&1; then bad "H: no Middleware for invalid specs"; else ok "H: no Middleware for invalid specs"; fi
if printf 'apiVersion: traefik-real-ip.darki73.github.io/v1alpha1\nkind: RealIpMiddleware\nmetadata: {name: empty, namespace: edge}\nspec: {trustedProxies: {}}\n' | kubectl apply -f - >/dev/null 2>&1; then
  bad "H: API server rejects a resource that trusts nothing"
else
  ok "H: API server rejects a resource that trusts nothing"
fi

# I: deleting the resource removes its Middleware.
kubectl -n edge delete realipmiddleware client-ip >/dev/null
wait_for "I: Middleware garbage-collected with its resource" 60 sh -c "! kubectl -n edge get middleware.traefik.io client-ip"

if [ "$failures" -ne 0 ]; then
  echo "--- events"; kubectl -n edge get events.events.k8s.io -o jsonpath='{range .items[*]}{.reason}: {.note}{"\n"}{end}' 2>&1 | tail -20
  echo "--- operator log (warnings, event errors)"; grep -E '"level":"(WARN|ERROR)"|event not published' "$work/operator.log" | tail -20
  echo "$failures failure(s)"; exit 1
fi
echo "all passed"
