#!/bin/sh
# End-to-end test: the built plugin in a real Traefik, in front of traefik/whoami.
# Usage: tests/e2e/plugin/run.sh <path to plugin.wasm>
set -eu

TRAEFIK_IMAGE=${TRAEFIK_IMAGE:-traefik:v3.7.14}
WHOAMI_IMAGE=${WHOAMI_IMAGE:-traefik/whoami:v1.11.0}
PORT=${PORT:-18080}
NAME=traefik-real-ip-e2e

wasm=$1
root=$(cd "$(dirname "$0")/../../.." && pwd)
work=$(mktemp -d)
plugin_dir=$work/plugins-local/src/github.com/darki73/traefik-real-ip
mkdir -p "$plugin_dir"
cp "$wasm" "$plugin_dir/plugin.wasm"
cp "$root/.traefik.yml" "$plugin_dir/.traefik.yml"
cp "$root/tests/e2e/plugin/dynamic.yml" "$work/dynamic.yml"

# Docker on Windows needs a native path for bind mounts.
host_path() { (cd "$1" && pwd -W 2>/dev/null) || (cd "$1" && pwd); }

cleanup() {
  docker rm -f "$NAME-traefik" "$NAME-whoami" >/dev/null 2>&1 || true
  docker network rm "$NAME" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT INT TERM

docker network create "$NAME" >/dev/null
docker run -d --name "$NAME-whoami" --network "$NAME" --network-alias whoami "$WHOAMI_IMAGE" >/dev/null
# MSYS_NO_PATHCONV keeps Git Bash on Windows from rewriting container paths.
MSYS_NO_PATHCONV=1 docker run -d --name "$NAME-traefik" --network "$NAME" -p "127.0.0.1:$PORT:8080" \
  -v "$(host_path "$work/plugins-local"):/plugins-local:ro" \
  -v "$(host_path "$work"):/etc/traefik-dynamic:ro" \
  "$TRAEFIK_IMAGE" \
  --log.level=DEBUG \
  --global.checkNewVersion=false \
  --global.sendAnonymousUsage=false \
  --entryPoints.web.address=:8080 \
  --providers.file.filename=/etc/traefik-dynamic/dynamic.yml \
  --experimental.localPlugins.real-ip.moduleName=github.com/darki73/traefik-real-ip >/dev/null

base=http://127.0.0.1:$PORT
i=0
until curl -fsS -o /dev/null "$base/trusting" 2>/dev/null; do
  i=$((i + 1))
  if [ "$i" -ge 60 ]; then docker logs "$NAME-traefik" 2>&1 | tail -40; echo "FAIL: Traefik did not serve within 30 s"; exit 1; fi
  sleep 0.5
done

failures=0
check() { # description, path, expected line (grep -x), curl args...
  desc=$1; path=$2; want=$3; shift 3
  body=$(curl -sS --max-time 5 "$@" "$base$path" | tr -d '\r')
  if printf '%s\n' "$body" | grep -qx -- "$want"; then
    echo "ok   $desc"
  else
    echo "FAIL $desc: expected line '$want'"; printf '%s\n' "$body" | sed 's/^/     | /'
    failures=$((failures + 1))
  fi
}
check_absent() { # description, path, header prefix, curl args...
  desc=$1; path=$2; prefix=$3; shift 3
  body=$(curl -sS --max-time 5 "$@" "$base$path" | tr -d '\r')
  if printf '%s\n' "$body" | grep -qi -- "^$prefix"; then
    echo "FAIL $desc: '$prefix' present"; printf '%s\n' "$body" | sed 's/^/     | /'
    failures=$((failures + 1))
  else
    echo "ok   $desc"
  fi
}

check "trusted peer: X-Real-Ip is the client from CF-Connecting-IP" /trusting \
  "X-Real-Ip: 198.51.100.7" -H "CF-Connecting-IP: 198.51.100.7"
check "trusted peer: IPv6 client" /trusting \
  "X-Real-Ip: 2001:db8::7" -H "CF-Connecting-IP: 2001:db8::7"
check "trusted peer: CF-Connecting-IP is passed on" /trusting \
  "Cf-Connecting-Ip: 198.51.100.7" -H "CF-Connecting-IP: 198.51.100.7"
check "trusted peer: a list in CF-Connecting-IP is not believed" /trusting \
  "X-Real-Ip: $(docker network inspect "$NAME" -f '{{(index .IPAM.Config 0).Gateway}}')" -H "CF-Connecting-IP: 1.2.3.4, 5.6.7.8"
gateway=$(docker network inspect "$NAME" -f '{{(index .IPAM.Config 0).Gateway}}')
check "trusted peer: X-Forwarded-For is the client, then the proxy" /trusting \
  "X-Forwarded-For: 198.51.100.7, $gateway" -H "CF-Connecting-IP: 198.51.100.7" -H "X-Forwarded-For: 9.9.9.9"
# The entrypoint trusts no proxy, so Traefik drops the client's X-Forwarded-For.
check "trusted peer, forwardedFor off: X-Forwarded-For untouched by the plugin" /keepxff \
  "X-Forwarded-For: $gateway" -H "CF-Connecting-IP: 198.51.100.7" -H "X-Forwarded-For: 9.9.9.9"
check_absent "untrusted peer: injected CF-Connecting-IP is removed" /untrusting \
  "Cf-Connecting-Ip:" -H "CF-Connecting-IP: 6.6.6.6"
check_absent "untrusted peer: X-Real-Ip is not the injected value" /untrusting \
  "X-Real-Ip: 6.6.6.6" -H "CF-Connecting-IP: 6.6.6.6" -H "X-Real-Ip: 6.6.6.6"

status=$(curl -sS -o /dev/null -w '%{http_code}' --max-time 5 "$base/broken")
# Traefik drops a router whose middleware fails to build, so the request never
# reaches the backend.
if [ "$status" -ne 200 ]; then echo "ok   broken configuration is not served (HTTP $status)"; else echo "FAIL broken configuration reached the backend"; failures=$((failures + 1)); fi
if docker logs "$NAME-traefik" 2>&1 | grep -q "trustedProxies must list at least one network"; then
  echo "ok   broken configuration is reported in Traefik's log"
else
  echo "FAIL broken configuration not reported"; failures=$((failures + 1))
fi

# Many sequential requests through pooled instances.
n=0; bad=0
while [ "$n" -lt 200 ]; do
  out=$(curl -sS --max-time 5 -H "CF-Connecting-IP: 203.0.113.$((n % 250 + 1))" "$base/trusting" | tr -d '\r' | grep -x "X-Real-Ip: 203.0.113.$((n % 250 + 1))" || true)
  [ -n "$out" ] || bad=$((bad + 1))
  n=$((n + 1))
done
if [ "$bad" -eq 0 ]; then echo "ok   200 sequential requests, each with its own client"; else echo "FAIL $bad of 200 requests had the wrong client"; failures=$((failures + 1)); fi

if [ "$failures" -ne 0 ]; then docker logs "$NAME-traefik" 2>&1 | grep -iv "level=debug" | tail -30; echo "$failures failure(s)"; exit 1; fi
echo "all passed"
