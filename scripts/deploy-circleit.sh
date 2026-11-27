#!/bin/sh
# Redeploy polaris (develop) on vps-circleit behind Traefik. Same flow as pulsar:
# start new build on a temp name, check /api/health, then swap. Old binary kept as polaris.prev.
# Usage (on the VPS): sh ~/polaris/deploy-circleit.sh   (expects ~/polaris/polaris.new + .env)
set -eu
cd ~/polaris
H=${POLARIS_HOST:-9routerG9tgwWVXZhwU7UzvQ.circleit.dev}
PORT=20127
run() { # $1 name, $2 binary file, extra args: traefik labels for the routed container
  name=$1; bin=$2; shift 2
  docker run -d --name "$name" --restart unless-stopped --cpus 1 --memory 384m --env-file .env \
    -e HOST=0.0.0.0 -e PORT=$PORT -e DATA_DIR=/data -e TRUST_PROXY=true \
    -v "$HOME/polaris/$bin:/app/polaris:ro" -v "$HOME/polaris/data:/data" \
    -v /etc/ssl/certs/ca-certificates.crt:/etc/ssl/certs/ca-certificates.crt:ro \
    --network traefik-network --log-opt max-size=10m --log-opt max-file=3 "$@" alpine:latest /app/polaris serve >/dev/null
}
health() { docker run --rm --network traefik-network curlimages/curl:latest -sf -o /dev/null "http://$1:$PORT/api/health"; }

mkdir -p data
chmod +x polaris.new
docker rm -f polaris-next >/dev/null 2>&1 || true
run polaris-next polaris.new
ok=0; for i in $(seq 1 20); do if health polaris-next; then ok=1; break; fi; sleep 1; done
if [ $ok != 1 ]; then echo "new build unhealthy, keeping current"; docker logs polaris-next 2>&1 | tail -5; docker rm -f polaris-next >/dev/null; exit 1; fi
docker rm -f polaris-next >/dev/null

[ -f polaris ] && cp polaris polaris.prev
mv polaris.new polaris
docker rm -f polaris >/dev/null 2>&1 || true
run polaris polaris \
  -l traefik.enable=true -l traefik.docker.network=traefik-network \
  -l "traefik.http.routers.polaris-router.rule=Host(\`$H\`)" -l traefik.http.routers.polaris-router.entryPoints=websecure \
  -l traefik.http.routers.polaris-router.tls=true -l traefik.http.routers.polaris-router.tls.certresolver=leResolver \
  -l traefik.http.routers.polaris-router.service=polaris-service -l traefik.http.services.polaris-service.loadbalancer.server.port=$PORT
for i in $(seq 1 20); do health polaris && break; sleep 1; done
for i in $(seq 1 30); do [ "$(curl -s -o /dev/null -w '%{http_code}' "https://$H/api/health")" = 200 ] && break; sleep 1; done
echo "public /api/health: $(curl -s -o /dev/null -w '%{http_code}' "https://$H/api/health")"
docker ps --filter name=^polaris$ --format "{{.Names}} {{.Status}}"
