#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
chart="$root/deploy/helm/kauth"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

cat >"$work/values.yaml" <<'YAML'
publicUrl: https://auth.example.com
image:
  repository: registry.example.invalid/kauth
  digest: sha256:0000000000000000000000000000000000000000000000000000000000000000
ingress:
  className: example-class
  tls:
    secretName: example-tls
networkPolicy:
  ingressControllerNamespace: example-ns
  ingressControllerPodLabels:
    app.kubernetes.io/name: example-ingress
YAML

own=(--set database.existingSecret=own-postgres --set redis.existingSecret=own-redis --set initialAdmin.username=)

fail() { echo "FAIL: $*" >&2; exit 1; }
need() { grep -Eq -- "$2" "$work/out.yaml" || fail "$1"; }
deny() { ! grep -Eq -- "$2" "$work/out.yaml" || fail "$1"; }

helm lint "$chart" -f "$work/values.yaml" >/dev/null || fail "helm lint"

if helm template kauth "$chart" >"$work/defaults.out" 2>&1; then
  fail "defaults rendered without schema failure"
fi
grep -q "values don't meet the specifications" "$work/defaults.out" || fail "defaults failed for a non-schema reason"

for bad in 'publicUrl=http://auth.example.com' 'publicUrl=https://auth.example.com/x' \
  'publicUrl=https://auth.example.com:8443' \
  'publicUrl=https://Auth.example.com' 'image.digest=sha256:abc' 'image.digest=latest' \
  'logLevel=trace' 'signingKey.existingSecret=' 'database.bundled.image=postgres:18' \
  'initialAdmin.username=No Spaces' 'redis.bundled.image=redis:7' 'database.bundled.storage=1'; do
  if helm template kauth "$chart" -f "$work/values.yaml" --set "$bad" >/dev/null 2>&1; then
    fail "schema accepted $bad"
  fi
done

helm template kauth "$chart" -f "$work/values.yaml" "${own[@]}" >"$work/out.yaml" || fail "helm template"
helm template kauth "$chart" -f "$work/values.yaml" "${own[@]}" \
  --set dependencyTls.caConfigMap.name=example-ca >"$work/out-ca.yaml" || fail "helm template with CA"

deny "Secret rendered" '^kind: (Secret|ConfigMap|Job|Namespace|Role|RoleBinding|ClusterRole|ClusterRoleBinding)$'
deny "hook annotation" 'helm.sh/hook'
deny "NodePort or LoadBalancer" '(NodePort|LoadBalancer)'
deny "postgres or redis DSN" '(postgres(ql)?|rediss?)://'
deny "noTLSVerify" 'noTLSVerify'
deny "canary value" '[Cc][Aa][Nn][Aa][Rr][Yy]'
need "digest image" 'image: "[^"@ ]+@sha256:[a-f0-9]{64}"'
helm template kauth "$chart" -f "$work/values.yaml" --set image.digest= >"$work/tag.yaml" || fail "helm template without digest"
version="$(sed -n 's/^appVersion: "\(.*\)"$/\1/p' "$chart/Chart.yaml")"
grep -qF "image: \"registry.example.invalid/kauth:$version\"" "$work/tag.yaml" || fail "appVersion tag without digest"
helm template kauth "$chart" -f "$work/values.yaml" --set ingress.enabled=false --set ingress.className= \
  --set ingress.tls.secretName= >"$work/no-ingress.yaml" || fail "helm template without ingress"
! grep -q '^kind: Ingress$' "$work/no-ingress.yaml" || fail "Ingress rendered when disabled"
if helm template kauth "$chart" -f "$work/values.yaml" --set ingress.className= >/dev/null 2>&1; then
  fail "schema accepted an enabled ingress without class"
fi
need "replicas 1" '^  replicas: 1$'
need "Recreate" '^    type: Recreate$'
need "runAsNonRoot" '^        runAsNonRoot: true$'
need "runAsUser" '^        runAsUser: 65532$'
need "runAsGroup" '^        runAsGroup: 65532$'
need "fsGroup" '^        fsGroup: 65532$'
need "seccomp RuntimeDefault" '^          type: RuntimeDefault$'
need "readOnlyRootFilesystem" '^            readOnlyRootFilesystem: true$'
need "allowPrivilegeEscalation false" '^            allowPrivilegeEscalation: false$'
need "capabilities drop ALL" 'drop: \["ALL"\]'
need "pod token automount off" '^      automountServiceAccountToken: false$'
need "service links off" '^      enableServiceLinks: false$'
need "grace period" '^      terminationGracePeriodSeconds: 30$'
need "checksum/config" 'checksum/config: [a-f0-9]{64}'
need "liveness probe" 'path: /healthz/live'
need "readiness probe" 'path: /healthz/ready'
[ "$(grep -c 'defaultMode: 0440' "$work/out.yaml")" -eq 3 ] || fail "secret mode 0440"
[ "$(grep -c 'optional: false' "$work/out.yaml")" -eq 3 ] || fail "secret not optional"
need "signing key env name" '^            - name: KAUTH_SIGNING_KEY_FILE$'
need "signing key env" '^              value: /var/run/secrets/kauth/signing/key$'
need "signing key item path" '^                path: key$'
need "signing key mount" 'mountPath: /var/run/secrets/kauth/signing$'
need "signing key secret" 'secretName: "kauth-signing-key"'
deny "private key rendered" 'PRIVATE KEY'
need "service ClusterIP" '^  type: ClusterIP$'
need "service port 80" '^      port: 80$'
need "ingress class" 'ingressClassName: "example-class"'
need "ingress host" 'host: "auth.example.com"'
need "ingress tls secret" 'secretName: "example-tls"'
need "networkpolicy Ingress only" '^    - Ingress$'
need "networkpolicy ns selector" 'kubernetes.io/metadata.name: "example-ns"'
need "networkpolicy 8080" '^        - port: 8080$'
need "networkpolicy 8081" '^        - port: 8081$'
deny "egress policy" 'Egress'
need "redis url env" 'KAUTH_REDIS_URL_FILE'
deny "CA env present by default" 'KAUTH_(DATABASE|REDIS)_CA_FILE'
need "own database secret" 'secretName: "own-postgres"'
need "own redis secret" 'secretName: "own-redis"'

svc="$(awk '/^kind: Service$/{f=1} /^---$/{f=0} f' "$work/out.yaml")"
! grep -q -e '8081' -e 'health' <<<"$svc" || fail "Service exposes health port"
[ "$(grep -c '^kind: ' "$work/out.yaml")" -eq 5 ] || fail "unexpected object count"

for dependency in database redis; do
  grep -q "mountPath: /etc/kauth/$dependency-ca" "$work/out-ca.yaml" || fail "$dependency CA mount missing"
done
[ "$(grep -cE 'KAUTH_(DATABASE|REDIS)_CA_FILE' "$work/out-ca.yaml")" -eq 2 ] || fail "CA env missing with ConfigMap set"
[ "$(grep -c 'name: "example-ca"' "$work/out-ca.yaml")" -eq 2 ] || fail "CA ConfigMap not mounted twice"

sum() { grep -o 'checksum/config: [a-f0-9]*' "$1"; }
helm template kauth "$chart" -f "$work/values.yaml" "${own[@]}" --set logLevel=debug >"$work/out-log.yaml"
[ "$(sum "$work/out.yaml")" != "$(sum "$work/out-log.yaml")" ] || fail "checksum ignores env change"

kinds() { grep '^kind: ' "$1" | sort | uniq -c | awk '{printf "%s%s ", $3, $1}'; }

helm template kauth "$chart" -f "$work/values.yaml" >"$work/bundled.yaml" || fail "helm template bundled"
[ "$(kinds "$work/bundled.yaml")" = "ConfigMap1 Deployment2 Ingress1 NetworkPolicy3 Secret4 Service3 ServiceAccount1 StatefulSet1 " ] ||
  fail "bundled objects: $(kinds "$work/bundled.yaml")"
! grep -Eq '(postgres(ql)?|rediss?)://|PRIVATE KEY|NodePort|LoadBalancer|helm.sh/hook' "$work/bundled.yaml" ||
  fail "bundled output shows a URL or key, or exposes a Service"
[ "$(grep -c 'readOnlyRootFilesystem: true' "$work/bundled.yaml")" -eq 3 ] || fail "bundled read-only root"
[ "$(grep -c 'runAsNonRoot: true' "$work/bundled.yaml")" -eq 3 ] || fail "bundled runAsNonRoot"
[ "$(grep -c 'secretName: kauth-bundled-tls' "$work/bundled.yaml")" -eq 4 ] || fail "bundled certificates"
[ "$(grep -c 'helm.sh/resource-policy: keep' "$work/bundled.yaml")" -eq 1 ] || fail "database Secret not kept"

deny "initial administrator without a username" 'initial-admin'
grep -q 'secretName: kauth-initial-admin' "$work/bundled.yaml" || fail "initial administrator Secret not mounted"
grep -A1 'KAUTH_INITIAL_ADMIN_USERNAME' "$work/bundled.yaml" | grep -q 'value: "admin"' || fail "initial administrator username"
seen=""
for _ in 1 2 3 4 5; do
  code="$(helm template kauth "$chart" -f "$work/values.yaml" -s templates/initial-admin.yaml |
    sed -n 's/^  code: //p' | base64 -d)"
  [[ $code =~ ^[0-9A-HJKMNP-TV-Z]{4}(-[0-9A-HJKMNP-TV-Z]{4}){3}$ ]] || fail "initial code has a wrong shape"
  [[ $seen != *"$code"* ]] || fail "initial code repeats"
  seen="$seen $code"
done

for one in database redis; do
  other=postgres
  [ "$one" = redis ] || other=redis
  mixed="$work/mixed-$one.yaml"
  helm template kauth "$chart" -f "$work/values.yaml" --set "$one.existingSecret=own" \
    --set dependencyTls.caConfigMap.name=example-ca >"$mixed" || fail "helm template own $one"
  grep -q "^  name: kauth-$other$" "$mixed" || fail "own $one: kauth-$other missing"
  [ "$(grep -cE '^kind: (StatefulSet|Deployment)$' "$mixed")" -eq 2 ] || fail "own $one still runs a bundled one"
  [ "$(grep -c 'name: "example-ca"' "$mixed")" -eq 1 ] || fail "own $one: private CA used for the wrong server"
done

if command -v kubeconform >/dev/null 2>&1; then
  kubeconform -strict -summary "$work/out.yaml" "$work/bundled.yaml" || fail "kubeconform"
else
  echo "skip: kubeconform not installed"
fi

echo "chart checks passed"
