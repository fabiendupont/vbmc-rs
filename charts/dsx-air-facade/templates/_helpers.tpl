{{- define "dsx-air-facade.namespace" -}}
{{ .Values.namespace }}
{{- end -}}

{{- define "dsx-air-facade.fullname" -}}
{{- if contains .Chart.Name .Release.Name -}}
{{- .Release.Name | trunc 63 | trimSuffix "-" -}}
{{- else -}}
{{- printf "%s-%s" .Release.Name .Chart.Name | trunc 63 | trimSuffix "-" -}}
{{- end -}}
{{- end -}}

{{- define "dsx-air-facade.labels" -}}
app.kubernetes.io/name: dsx-air-facade
app.kubernetes.io/instance: {{ .Release.Name }}
app.kubernetes.io/managed-by: {{ .Release.Service }}
{{- end -}}

{{- define "dsx-air-facade.bmcImage" -}}
{{ .Values.image.registry }}/{{ .Values.bmc.image.repository }}:{{ .Values.bmc.image.tag }}
{{- end -}}

{{- define "dsx-air-facade.adapterImage" -}}
{{ .Values.image.registry }}/{{ .Values.adapter.image.repository }}:{{ .Values.adapter.image.tag }}
{{- end -}}
