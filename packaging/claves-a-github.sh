#!/bin/sh
# Guarda las credenciales de Telegram como secretos del repositorio, sin mostrarlas.
set -eu
cd "$(dirname "$0")/.."
for clave in api_id api_hash; do
    valor=$(sed -n "s/^ *$clave *= *[\"']\{0,1\}\([0-9A-Za-z]*\).*/\1/p" credenciales.toml)
    [ -n "$valor" ] || { echo "falta $clave en credenciales.toml" >&2; exit 1; }
    printf %s "$valor" | gh secret set "TDL_$(echo "$clave" | tr a-z A-Z)"
done
