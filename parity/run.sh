#!/usr/bin/env bash
# Parity: diff entre el server viejo (:49160) y el nuevo (:49260), normalizando
# campos volátiles (changed, timestamps) y comparando la estructura.
#
# Uso:
#   OLD_URL=http://dhost:49160 NEW_URL=http://localhost:49260 \
#   OLD_USER=... OLD_PASS=... NEW_USER=admin NEW_PASS=admin \
#   ./parity/run.sh
#
# Compara estructura (status HTTP + campos clave normalizados), no bytes:
# los ids difieren por diseño (hash viejo vs path nuevo) y el XML del viejo
# trae namespaces que el nuevo no emite. El script muestra el diff y suma
# una cuenta de disparidades para decidir el cutover.
set -u

OLD_URL="${OLD_URL:-http://localhost:49160}"
NEW_URL="${NEW_URL:-http://localhost:49260}"
OLD_USER="${OLD_USER:-admin}"
OLD_PASS="${OLD_PASS:-admin}"
OLD_V="${OLD_V:-1.15.0}"
NEW_USER="${NEW_USER:-admin}"
NEW_PASS="${NEW_PASS:-admin}"
NEW_V="${NEW_V:-1.16.1}"

mismatches=0

# Normaliza un cuerpo XML para comparar estructura:
# - quita ids (hash viejo vs path nuevo: distintos por diseño)
# - quita atributos opacos que nunca matchean (artistId, coverArt, created)
# - quita namespaces y espacios sobrantes
normalize() {
    sed -zE -e 's/>[[:space:]]*</></g' \
    | sed -E \
        -e 's/ artistId="[^"]*"//g' \
        -e 's/ coverArt="[^"]*"//g' \
        -e 's/ created="[^"]*"//g' \
        -e 's/ id="[^"]*"//g' \
        -e 's/ id=[^ >]*//g' \
        -e 's/>[[:space:]]*</></g' \
        -e 's/ xmlns="[^"]*"//g' \
        -e 's/ version="[^"]*"//g' \
        -e 's/<([A-Za-z0-9_]+)[^>]*><\/\1>/<\1\/>/g' \
        -e 's/[[:space:]]+$//'
}

check() {
    local name="$1" old_path="$2" new_path="$3"
    local old new
    old=$(curl -sS --max-time 10 "$OLD_URL$old_path" 2>&1)
    new=$(curl -sS --max-time 10 "$NEW_URL$new_path" 2>&1)
    local old_n new_n
    old_n=$(printf '%s' "$old" | normalize)
    new_n=$(printf '%s' "$new" | normalize)
    if [ "$old_n" = "$new_n" ]; then
        echo "OK    $name"
    else
        mismatches=$((mismatches + 1))
        echo "DIFF  $name"
        diff <(printf '%s\n' "$old_n") <(printf '%s\n' "$new_n") | head -40
    fi
}

echo "== $OLD_URL vs $NEW_URL =="

# Endpoints sin datos de usuario (ids estables o vacíos).
check "ping" \
    "/rest/ping?u=$OLD_USER&p=$OLD_PASS&v=$OLD_V&c=parity" \
    "/rest/ping?u=$NEW_USER&p=$NEW_PASS&v=$NEW_V&c=parity"
# El viejo también tiene una carpeta "podcasts" (vacía) que el nuevo no
# monta: el DIFF de getMusicFolders es esperable (3 vs 4 carpetas).
check "getMusicFolders" \
    "/rest/getMusicFolders?u=$OLD_USER&p=$OLD_PASS&v=$OLD_V&c=parity" \
    "/rest/getMusicFolders?u=$NEW_USER&p=$NEW_PASS&v=$NEW_V&c=parity"

# Endpoints que dependen del contenido de la biblioteca: el viejo y el nuevo
# escanean las mismas carpetas, entonces los títulos deben coincidir; los ids
# no. type=random del viejo es Lucene random (no determinista): se compara
# con alphabeticalByName.
check "getAlbumList2" \
    "/rest/getAlbumList2?u=$OLD_USER&p=$OLD_PASS&v=$OLD_V&c=parity&type=alphabeticalByName&size=5" \
    "/rest/getAlbumList2?u=$NEW_USER&p=$NEW_PASS&v=1.16.1&c=parity&type=alphabeticalByName&size=5"
check "getIndexes" \
    "/rest/getIndexes?u=$OLD_USER&p=$OLD_PASS&v=$OLD_V&c=parity" \
    "/rest/getIndexes?u=$NEW_USER&p=$NEW_PASS&v=$NEW_V&c=parity"
check "getGenres" \
    "/rest/getGenres?u=$OLD_USER&p=$OLD_PASS&v=$OLD_V&c=parity" \
    "/rest/getGenres?u=$NEW_USER&p=$NEW_PASS&v=$NEW_V&c=parity"
check "search" \
    "/rest/search?u=$OLD_USER&p=$OLD_PASS&v=$OLD_V&c=parity&query=a&artistCount=3&songCount=3" \
    "/rest/search?u=$NEW_USER&p=$NEW_PASS&v=$NEW_V&c=parity&query=a&artistCount=3&songCount=3"
check "getPlaylists" \
    "/rest/getPlaylists?u=$OLD_USER&p=$OLD_PASS&v=$OLD_V&c=parity" \
    "/rest/getPlaylists?u=$NEW_USER&p=$NEW_PASS&v=$NEW_V&c=parity"
check "getScanStatus" \
    "/rest/getScanStatus?u=$OLD_USER&p=$OLD_PASS&v=$OLD_V&c=parity" \
    "/rest/getScanStatus?u=$NEW_USER&p=$NEW_PASS&v=$NEW_V&c=parity"

echo
if [ "$mismatches" -eq 0 ]; then
    echo "PARIDAD OK (0 diffs)"
    exit 0
else
    echo "PARIDAD INCOMPLETA: $mismatches diffs (revisar arriba; algunos pueden ser esperados)"
    exit 1
fi