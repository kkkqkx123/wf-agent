#!/usr/bin/env bash
# Install optional runtime components into the component store.
#
# Components are the external executables the runtime supervises or invokes
# (the code-context server and the ssh-wrapper CLI). Releases are public
# assets on the project release page: no credentials, no package manager.
#
# Layout contract, shared with the runtime resolver:
#   <root>/<component>/current.json            {"version":"X"}
#   <root>/<component>/<version>/bin/<exe>
#   <root>/<component>/<version>/install.json  id/version/target/binary/sha256
#
# Asset naming, mirrored from GitHub releases:
#   <component>-<version>-<os>-<arch>.tar.gz
#   <component>-<version>-<os>-<arch>.tar.gz.sha256
#
# Usage:
#   fetch-components.sh --component code-context --version 0.1.0 [--root DIR]
#   fetch-components.sh --component all --from-dir ./dist/components
#   fetch-components.sh --list [--root DIR]
#   fetch-components.sh --component code-context --gc [--root DIR]
#
# Checksums are strict: a missing .sha256 fails unless
# --allow-missing-checksum is given. Offline installs (--from-dir) verify a
# sibling .sha256 when one exists and warn otherwise.

set -euo pipefail

COMPONENT=""
VERSION=""
ROOT="${WF_COMPONENTS_ROOT:-/var/lib/wf/components}"
BASE_URL="${WF_COMPONENT_BASE_URL:-https://github.com}"
FROM_DIR=""
EXPLICIT_SHA=""
ALLOW_MISSING_CHECKSUM=0
DRY_RUN=0
ACTION="install"

usage() {
    cat >&2 <<'EOF'
usage: fetch-components.sh [options]
  --component ID|all    code-context | ssh-wrapper | all
  --version VERSION     release version to install (default: latest installed pointer)
  --root DIR            component store root (default: $WF_COMPONENTS_ROOT or /var/lib/wf/components)
  --base-url URL        release host mirroring the GitHub layout (default: $WF_COMPONENT_BASE_URL or https://github.com)
  --from-dir DIR        install from local artifacts instead of downloading
  --sha256 HEX          checksum of the release asset when no .sha256 is published
  --allow-missing-checksum  proceed without a published checksum
  --list                print installed components and versions
  --uninstall           remove one version (never the current one)
  --gc                  keep the current and the previous version, remove older ones
  --dry-run             print the plan without touching the store
EOF
    exit 2
}

log() { printf '%s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
die() { printf 'error: %s\n' "$*" >&2; exit 1; }

while [[ $# -gt 0 ]]; do
    case "$1" in
        --component) COMPONENT="${2:-}"; shift 2 ;;
        --version) VERSION="${2:-}"; shift 2 ;;
        --root) ROOT="${2:-}"; shift 2 ;;
        --base-url) BASE_URL="${2:-}"; shift 2 ;;
        --from-dir) FROM_DIR="${2:-}"; shift 2 ;;
        --sha256) EXPLICIT_SHA="${2:-}"; shift 2 ;;
        --allow-missing-checksum) ALLOW_MISSING_CHECKSUM=1; shift ;;
        --list) ACTION="list"; shift ;;
        --uninstall) ACTION="uninstall"; shift ;;
        --gc) ACTION="gc"; shift ;;
        --dry-run) DRY_RUN=1; shift ;;
        -h|--help) usage ;;
        *) usage ;;
    esac
done

ROOT="${ROOT%/}"
[[ -n "$ROOT" ]] || die "--root must not be empty"
BASE_URL="${BASE_URL%/}"
[[ -n "$BASE_URL" ]] || die "--base-url must not be empty"
if [[ -n "$EXPLICIT_SHA" ]] && [[ ! "$EXPLICIT_SHA" =~ ^[0-9a-fA-F]{64}$ ]]; then
    die "--sha256 must be a 64-character hex digest"
fi

component_repo() {
    case "$1" in
        code-context) printf '%s\n' "kkkqkx123/code-context-engine" ;;
        ssh-wrapper) printf '%s\n' "kkkqkx123/ssh-wrapper" ;;
        *) return 1 ;;
    esac
}

component_binary() {
    case "$1" in
        code-context) printf '%s\n' "cce" ;;
        ssh-wrapper) printf '%s\n' "ssh-wrapper" ;;
        *) return 1 ;;
    esac
}

known_components() { printf '%s\n' "code-context ssh-wrapper"; }

host_target() {
    local os arch
    os="$(uname -s | tr '[:upper:]' '[:lower:]')"
    arch="$(uname -m)"
    case "$arch" in
        x86_64|amd64) arch="x86_64" ;;
        aarch64|arm64) arch="aarch64" ;;
        *) die "unsupported architecture: $arch" ;;
    esac
    printf '%s-%s\n' "$os" "$arch"
}

artifact_name() {
    local id="$1" version="$2"
    printf '%s-%s-%s.tar.gz\n' "$id" "$version" "$(host_target)"
}

artifact_url() {
    local id="$1" version="$2" repo
    repo="$(component_repo "$id")" || die "unknown component: $id"
    printf '%s/%s/releases/download/v%s/%s\n' "$BASE_URL" "$repo" "$version" "$(artifact_name "$id" "$version")"
}

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        die "no sha256 tool found (need sha256sum or shasum)"
    fi
}

json_escape() {
    printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g'
}

acquire_lock() {
    mkdir -p "$ROOT"
    if [[ -f "$ROOT/.lock" ]] && find "$ROOT/.lock" -mmin +30 -print -quit | grep -q .; then
        warn "removing a stale component lock at $ROOT/.lock"
        rm -f "$ROOT/.lock"
    fi
    if ! ( set -o noclobber; printf '%s\n' "$$" > "$ROOT/.lock" ) 2>/dev/null; then
        die "another component install holds $ROOT/.lock"
    fi
    trap 'rm -f "$ROOT/.lock"' EXIT
}

current_version() {
    local id="$1" pointer="$ROOT/$1/current.json"
    [[ -f "$pointer" ]] || return 0
    sed -n 's/.*"version"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$pointer" | head -n 1
}

installed_versions() {
    local id="$1" path
    [[ -d "$ROOT/$id" ]] || return 0
    for path in "$ROOT/$id"/*/; do
        [[ -d "$path" ]] || continue
        basename "$path"
    done | grep -v '^\.' | sort -V
}

write_pointer() {
    local id="$1" version="$2" dir="$ROOT/$1"
    local tmp="$dir/current.json.$$.tmp"
    printf '{\n  "version": "%s"\n}\n' "$(json_escape "$version")" > "$tmp"
    mv -f "$tmp" "$dir/current.json"
}

# Move or copy the executable to bin/<name> so the runtime finds one shape.
normalize_binary() {
    local dir="$1" name="$2"
    if [[ -f "$dir/bin/$name" ]]; then
        chmod 0755 "$dir/bin/$name"
        printf '%s\n' "bin/$name"
        return 0
    fi
    mapfile -t found < <(find "$dir" -maxdepth 4 -type f -name "$name" 2>/dev/null)
    case "${#found[@]}" in
        0) die "archive carries no executable named '$name'" ;;
        1) ;;
        *) die "archive carries ${#found[@]} executables named '$name'; refusing an ambiguous install" ;;
    esac
    mkdir -p "$dir/bin"
    mv -f "${found[0]}" "$dir/bin/$name"
    chmod 0755 "$dir/bin/$name"
    printf '%s\n' "bin/$name"
}

fetch_artifact() {
    local id="$1" version="$2" dest="$3" url
    url="$(artifact_url "$id" "$version")"
    if [[ -n "$FROM_DIR" ]]; then
        local source="$FROM_DIR/$(artifact_name "$id" "$version")"
        [[ -f "$source" ]] || die "artifact not found: $source"
        cp -f "$source" "$dest"
        return 0
    fi
    case "$BASE_URL" in
        file://*)
            local source="${url#file://}"
            [[ -f "$source" ]] || die "artifact not found: $source"
            cp -f "$source" "$dest"
            ;;
        *)
            curl -fL --retry 5 --retry-delay 3 --retry-all-errors \
                --connect-timeout 30 --max-time 600 \
                -o "$dest" "$url" || die "download failed: $url"
            ;;
    esac
}

verify_artifact() {
    local id="$1" version="$2" artifact="$3" expected=""
    if [[ -n "$EXPLICIT_SHA" ]]; then
        expected="$EXPLICIT_SHA"
    else
        local checksum_file=""
        if [[ -n "$FROM_DIR" ]]; then
            checksum_file="$FROM_DIR/$(artifact_name "$id" "$version").sha256"
            [[ -f "$checksum_file" ]] || checksum_file=""
        else
            local url
            url="$(artifact_url "$id" "$version").sha256"
            if [[ "$BASE_URL" == file://* ]]; then
                checksum_file="${url#file://}"
                [[ -f "$checksum_file" ]] || checksum_file=""
            else
                local tmp="$artifact.sha256"
                if curl -fsSL --retry 5 --retry-delay 3 --retry-all-errors \
                    --connect-timeout 30 --max-time 120 -o "$tmp" "$url" 2>/dev/null; then
                    checksum_file="$tmp"
                fi
            fi
        fi
        if [[ -n "$checksum_file" ]]; then
            expected="$(awk 'NR==1{print $1}' "$checksum_file")"
        fi
    fi
    if [[ -z "$expected" ]]; then
        if [[ "$ALLOW_MISSING_CHECKSUM" == "1" ]]; then
            warn "no published checksum for $id $version; continuing because --allow-missing-checksum was given"
            return 0
        fi
        die "no published checksum for $id $version; pass --sha256 or --allow-missing-checksum"
    fi
    local actual
    actual="$(sha256_of "$artifact")"
    if [[ "$actual" != "$expected" ]]; then
        die "checksum mismatch for $id $version (expected $expected, got $actual)"
    fi
}

install_one() {
    local id="$1" version="$2"
    component_repo "$id" >/dev/null || die "unknown component: $id"
    local binary
    binary="$(component_binary "$id")"
    local version_dir="$ROOT/$id/$version"

    if [[ -d "$version_dir" ]]; then
        [[ -f "$version_dir/install.json" ]] || die "$version_dir exists without install.json; remove it and retry"
        log "$id $version is already installed at $version_dir"
        if [[ "$DRY_RUN" == "0" ]]; then
            write_pointer "$id" "$version"
            log "Pointed $id at $version"
        fi
        return 0
    fi
    if [[ "$DRY_RUN" == "1" ]]; then
        log "would install $id $version into $version_dir"
        return 0
    fi

    acquire_lock
    local staging="$ROOT/$id/.staging-$$-$RANDOM"
    mkdir -p "$staging"
    # Interpolate now: the cleanup trap outlives this function's scope.
    trap "rm -rf '$staging'; rm -f '$ROOT/.lock'" EXIT
    local artifact="$staging/$(artifact_name "$id" "$version")"
    fetch_artifact "$id" "$version" "$artifact"
    verify_artifact "$id" "$version" "$artifact"

    local unpack="$staging/unpack"
    mkdir -p "$unpack"
    tar -xzf "$artifact" -C "$unpack" --no-same-owner --no-same-permissions
    rm -f "$artifact"
    local relative
    relative="$(normalize_binary "$unpack" "$binary")"

    local digest target source_url
    digest="$(sha256_of "$unpack/$relative")"
    target="$(host_target)"
    if [[ -n "$FROM_DIR" ]]; then
        source_url=""
    else
        source_url="$(artifact_url "$id" "$version")"
    fi
    {
        printf '{\n'
        printf '  "id": "%s",\n' "$(json_escape "$id")"
        printf '  "version": "%s",\n' "$(json_escape "$version")"
        printf '  "target": "%s",\n' "$(json_escape "$target")"
        printf '  "binary": "%s",\n' "$(json_escape "$relative")"
        printf '  "sha256": "%s",\n' "$digest"
        if [[ -n "$source_url" ]]; then
            printf '  "source_url": "%s",\n' "$(json_escape "$source_url")"
        fi
        printf '  "installed_at": %s\n' "$(date +%s)"
        printf '}\n'
    } > "$unpack/install.json"

    mkdir -p "$ROOT/$id"
    # The staging tree is complete before it becomes visible under its
    # version name, so a resolver never observes a half-installed version.
    mv "$unpack" "$version_dir" || die "could not move $id $version into place"
    rm -rf "$staging"
    write_pointer "$id" "$version"
    log "Installed $id $version at $version_dir"
    log "Pointed $id at $version"
}

uninstall_one() {
    local id="$1" version="$2"
    [[ -n "$version" ]] || die "--uninstall needs --version"
    local current
    current="$(current_version "$id")"
    if [[ "$current" == "$version" ]]; then
        die "$id $version is current; install or point another version first"
    fi
    local dir="$ROOT/$id/$version"
    if [[ ! -d "$dir" ]]; then
        log "$id $version is not installed"
        return 0
    fi
    if [[ "$DRY_RUN" == "1" ]]; then
        log "would remove $dir"
        return 0
    fi
    acquire_lock
    rm -rf "$dir"
    log "Removed $id $version"
}

gc_one() {
    local id="$1" current previous version
    current="$(current_version "$id")"
    mapfile -t versions < <(installed_versions "$id")
    if [[ "${#versions[@]}" -eq 0 ]]; then
        return 0
    fi
    previous=""
    if [[ -n "$current" ]]; then
        for version in "${versions[@]}"; do
            if [[ "$version" != "$current" ]] && [[ "$(printf '%s\n%s\n' "$version" "$current" | sort -V | head -n 1)" == "$version" ]]; then
                previous="$version"
            fi
        done
    else
        previous="${versions[${#versions[@]}-1]}"
    fi
    for version in "${versions[@]}"; do
        [[ "$version" == "$current" || "$version" == "$previous" ]] && continue
        uninstall_one "$id" "$version"
    done
}

list_components() {
    [[ -d "$ROOT" ]] || { log "component store is empty: $ROOT"; return 0; }
    local id current
    for id in $(known_components); do
        [[ -d "$ROOT/$id" ]] || continue
        current="$(current_version "$id")"
        printf '%s\n' "$id"
        printf '  current: %s\n' "${current:-none}"
        printf '  versions: %s\n' "$(installed_versions "$id" | tr '\n' ' ')"
    done
}

targets() {
    if [[ "$COMPONENT" == "all" ]]; then
        known_components
    elif [[ -n "$COMPONENT" ]]; then
        printf '%s\n' "$COMPONENT"
    else
        die "--component is required (code-context | ssh-wrapper | all)"
    fi
}

case "$ACTION" in
    list)
        list_components
        ;;
    install)
        [[ -n "$VERSION" ]] || die "--version is required for an install"
        for id in $(targets); do
            install_one "$id" "$VERSION"
        done
        ;;
    uninstall)
        for id in $(targets); do
            uninstall_one "$id" "$VERSION"
        done
        ;;
    gc)
        for id in $(targets); do
            gc_one "$id"
        done
        ;;
esac
