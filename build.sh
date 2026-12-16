#!/usr/bin/env bash
# Prüft den Code, baut eine neue Version, pusht und signiert sie in der Registry und ergänzt den
# Changelog in README.md. Auf dem Host wird nur Docker oder Podman benötigt.
#
#   ./build.sh "Was sich geändert hat" ["Weitere Änderung" ...]     0.1.0 -> 0.1.1
#   ./build.sh minor "Neue Funktion"                                0.1.1 -> 0.2.0
#   ./build.sh major "Inkompatible Änderung"                        0.2.0 -> 1.0.0
#
# VERSION und README.md ändern sich erst nach erfolgreichem Push. Nach einem Fehler
# wird dieselbe Versionsnummer also noch einmal verwendet.
#
# Signiert wird mit cosign (läuft als Container) und dem Schlüssel aus ~/.config/cosign/.
# Anlegen: siehe README von immobilien-stack, Abschnitt "Images signieren".
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")"

image=${REGISTRY:-registry.vmtim.uk}/operating-costs

bump=patch
case ${1:-} in
    patch | minor | major) bump=$1; shift ;;
esac
if [[ $# -eq 0 || -z $1 ]]; then
    echo "Bitte die Änderung angeben: ./build.sh [patch|minor|major] \"Was sich geändert hat\"" >&2
    exit 1
fi
grep -qx '## Changelog' README.md || { echo "README.md hat keinen Abschnitt '## Changelog'." >&2; exit 1; }

IFS=. read -r major minor patch <VERSION
case $bump in
    major) version=$((major + 1)).0.0 ;;
    minor) version=$major.$((minor + 1)).0 ;;
    patch) version=$major.$minor.$((patch + 1)) ;;
esac

engine=${ENGINE:-}
if [[ -z $engine ]]; then
    for candidate in docker podman; do
        if command -v "$candidate" >/dev/null; then
            engine=$candidate
            break
        fi
    done
fi
[[ -n $engine ]] || { echo "Weder docker noch podman gefunden." >&2; exit 1; }

cosign_image=ghcr.io/sigstore/cosign/cosign:v2.6.6
cosign_dir=${COSIGN_DIR:-$HOME/.config/cosign}
if [[ ! -f $cosign_dir/cosign.key ]]; then
    echo "Kein Signaturschlüssel $cosign_dir/cosign.key. Anlegen: README von immobilien-stack, Abschnitt \"Images signieren\"." >&2
    exit 1
fi
if [[ -z ${COSIGN_PASSWORD+set} ]]; then
    if [[ -f $cosign_dir/cosign.password ]]; then
        COSIGN_PASSWORD=$(<"$cosign_dir/cosign.password")
    else
        read -rsp "Passwort für $cosign_dir/cosign.key: " COSIGN_PASSWORD
        echo
    fi
fi
export COSIGN_PASSWORD
# Login-Daten der Registry für cosign
if [[ $engine == podman ]]; then
    auth_file=${REGISTRY_AUTH_FILE:-${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/containers/auth.json}
    [[ -f $auth_file ]] || auth_file=$HOME/.config/containers/auth.json
else
    auth_file=${DOCKER_CONFIG:-$HOME/.docker}/config.json
fi

# Ältere Docker-Versionen brauchen das für die Cache-Mounts im Dockerfile.
export DOCKER_BUILDKIT=1

echo "==> Format, Lints und Tests ($engine)"
"$engine" build --target check -t localhost/operating-costs:check .

# Commit des Quellcodes; "-dirty", wenn es nicht committete Änderungen gibt.
revision=$(git rev-parse HEAD 2>/dev/null || echo unbekannt)
[[ -z $(git status --porcelain 2>/dev/null) ]] || revision+=-dirty

echo "==> Image $image:$version"
"$engine" build --target runtime \
    --label "org.opencontainers.image.version=$version" \
    --label "org.opencontainers.image.revision=$revision" \
    --label "org.opencontainers.image.created=$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
    -t "$image:$version" -t "$image:latest" .

echo "==> Push"
digest_file=$(mktemp)
trap 'rm -f "$digest_file"' EXIT
for tag in "$version" latest; do
    push=("$engine" push)
    [[ $engine == podman ]] && push+=(--digestfile "$digest_file")
    "${push[@]}" "$image:$tag" || {
        echo "Push fehlgeschlagen. Angemeldet? $engine login ${image%%/*}" >&2
        exit 1
    }
done
if [[ $engine == podman ]]; then
    digest=$(<"$digest_file")
else
    digest=$("$engine" image inspect --format '{{range .RepoDigests}}{{println .}}{{end}}' "$image:$version" |
        sed -n "s|^$image@||p" | head -n 1)
fi
[[ $digest == sha256:* ]] || { echo "Digest von $image:$version nicht gefunden." >&2; exit 1; }

# Die Signatur hängt als OCI-Referrer am Image (kein zusätzlicher Tag). --tlog-upload=false:
# nichts ins öffentliche Transparenz-Log von Sigstore schreiben, die Images sind privat.
echo "==> Signieren $image@$digest"
"$engine" run --rm --user 0:0 \
    -e COSIGN_PASSWORD -e COSIGN_EXPERIMENTAL=1 -e DOCKER_CONFIG=/auth \
    -v "$cosign_dir/cosign.key:/cosign.key:ro" -v "$auth_file:/auth/config.json:ro" \
    "$cosign_image" sign --yes --key /cosign.key --tlog-upload=false \
    --registry-referrers-mode=oci-1-1 "$image@$digest"

entry="### $version ($(date +%Y-%m-%d))"$'\n'
for change in "$@"; do
    entry+=$'\n'"- $change"
done
new_readme=$(ENTRY=$entry awk '{ print } $0 == "## Changelog" { print "\n" ENVIRON["ENTRY"] }' README.md)
printf '%s\n' "$new_readme" >README.md
echo "$version" >VERSION

size=$("$engine" image inspect --format '{{.Size}}' "$image:$version")
echo "==> Fertig: $image:$version ($((size / 1024 / 1024)) MB), auch als :latest, signiert"
