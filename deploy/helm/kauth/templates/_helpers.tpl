{{- define "kauth.labels" -}}
app.kubernetes.io/name: kauth
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
helm.sh/chart: {{ printf "%s-%s" .Chart.Name .Chart.Version }}
{{- end }}

{{- define "kauth.selectorLabels" -}}
app.kubernetes.io/name: kauth
app.kubernetes.io/instance: {{ .Release.Name }}
{{- end }}

{{- define "kauth.publicHost" -}}
{{- regexReplaceAll "^https://([^/]+)/?$" .Values.publicUrl "${1}" -}}
{{- end }}

{{- define "kauth.env" -}}
- name: KAUTH_PUBLIC_URL
  value: {{ .Values.publicUrl | quote }}
- name: KAUTH_LOG
  value: {{ .Values.logLevel | quote }}
- name: KAUTH_DATABASE_URL_FILE
  value: /var/run/secrets/kauth/postgres/url
- name: KAUTH_REDIS_URL_FILE
  value: /var/run/secrets/kauth/redis/url
- name: KAUTH_SIGNING_KEY_FILE
  value: /var/run/secrets/kauth/signing/key
{{- with .Values.initialAdmin.username }}
- name: KAUTH_INITIAL_ADMIN_USERNAME
  value: {{ . | quote }}
- name: KAUTH_INITIAL_ADMIN_CODE_FILE
  value: /var/run/secrets/kauth/initial-admin/code
{{- end }}
{{- if include "kauth.caSource" (list . .Values.database) }}
- name: KAUTH_DATABASE_CA_FILE
  value: /etc/kauth/database-ca/ca.crt
{{- end }}
{{- if include "kauth.caSource" (list . .Values.redis) }}
- name: KAUTH_REDIS_CA_FILE
  value: /etc/kauth/redis-ca/ca.crt
{{- end }}
{{- end }}

{{- /* Volume source of the CA that signs a dependency; empty when a public CA does. */ -}}
{{- define "kauth.caSource" -}}
{{- $root := index . 0 -}}
{{- $dependency := index . 1 -}}
{{- $ca := $root.Values.dependencyTls.caConfigMap -}}
{{- if not $dependency.existingSecret -}}
secret:
  secretName: kauth-bundled-tls
  defaultMode: 0440
  optional: false
  items:
    - key: ca.crt
      path: ca.crt
{{- else if $ca.name -}}
configMap:
  name: {{ $ca.name | quote }}
  optional: false
  items:
    - key: {{ $ca.key | quote }}
      path: ca.crt
{{- end -}}
{{- end }}

{{- define "kauth.bundledSelectorLabels" -}}
app.kubernetes.io/name: {{ index . 1 }}
app.kubernetes.io/instance: {{ (index . 0).Release.Name }}
{{- end }}

{{- define "kauth.bundledLabels" -}}
{{ include "kauth.bundledSelectorLabels" . }}
app.kubernetes.io/part-of: kauth
app.kubernetes.io/managed-by: {{ (index . 0).Release.Service }}
helm.sh/chart: {{ printf "%s-%s" (index . 0).Chart.Name (index . 0).Chart.Version }}
{{- end }}

{{- /* Only the Kauth Pods of this release reach a bundled dependency. */ -}}
{{- define "kauth.bundledNetworkPolicy" -}}
{{- $root := index . 0 -}}
{{- $name := index . 1 -}}
apiVersion: networking.k8s.io/v1
kind: NetworkPolicy
metadata:
  name: {{ $name }}
  labels:
    {{- include "kauth.bundledLabels" . | nindent 4 }}
spec:
  podSelector:
    matchLabels:
      {{- include "kauth.bundledSelectorLabels" . | nindent 6 }}
  policyTypes:
    - Ingress
  ingress:
    - from:
        - podSelector:
            matchLabels:
              {{- include "kauth.selectorLabels" $root | nindent 14 }}
      ports:
        - port: {{ index . 2 }}
          protocol: TCP
{{- end }}
