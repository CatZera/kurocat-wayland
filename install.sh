#!/usr/bin/env bash
set -euo pipefail

readonly REPO="CatZera/kurocat-wayland"
readonly BIN_NAME="kurocat-wayland"
readonly DESKTOP_NAME="org.kurocat.wayland.desktop"
readonly ICON_NAME="org.kurocat.wayland.svg"

TMP_DIR=""

cleanup() {
  if [[ -n "${TMP_DIR}" && -d "${TMP_DIR}" ]]; then
    rm -rf "${TMP_DIR}"
  fi
}

die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

usage() {
  cat <<EOF
Install or uninstall ${BIN_NAME} from GitHub Releases (${REPO}).

Usage:
  install.sh [options]

Options:
  --version <tag>   Install a specific release tag (e.g. v0.3.0 or 0.3.0).
                    Defaults to the latest GitHub release.
  --prefix <dir>    Install prefix (default: \$HOME/.local).
  --system          Install system-wide to /usr/local (uses sudo if needed).
  --uninstall       Remove installed files from the selected prefix.
  -h, --help        Show this help message and exit.
EOF
}

require_cmd() {
  local cmd
  for cmd in "$@"; do
    command -v "${cmd}" >/dev/null 2>&1 || die "required command not found: ${cmd}"
  done
}

run_priv() {
  local use_sudo="$1"
  shift
  if [[ "${use_sudo}" -eq 1 ]]; then
    require_cmd sudo
    sudo "$@"
  else
    "$@"
  fi
}

normalize_tag() {
  local raw="$1"
  [[ -n "${raw}" ]] || die "release version cannot be empty"
  if [[ "${raw}" != v* ]]; then
    raw="v${raw}"
  fi
  if [[ ! "${raw}" =~ ^v[0-9A-Za-z._-]+$ ]]; then
    die "invalid release tag '${raw}' (expected pattern: v<version>)"
  fi
  printf '%s\n' "${raw}"
}

resolve_latest_tag() {
  local api_url="https://api.github.com/repos/${REPO}/releases/latest"
  local response tag

  if ! response="$(curl -fsSL -H "Accept: application/vnd.github+json" "${api_url}")"; then
    die "failed to query latest release from ${api_url}; retry with --version v0.3.0"
  fi

  tag="$(printf '%s\n' "${response}" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | sed -n '1p')"
  if [[ -z "${tag}" ]]; then
    die "could not determine latest release tag from GitHub API; retry with --version v0.3.0"
  fi

  normalize_tag "${tag}"
}

needs_sudo() {
  local prefix="$1"
  local system_install="$2"

  if [[ "${EUID}" -eq 0 ]]; then
    printf '0\n'
    return
  fi

  if [[ "${system_install}" -eq 1 ]]; then
    printf '1\n'
    return
  fi

  if [[ -e "${prefix}" && ! -w "${prefix}" ]]; then
    printf '1\n'
    return
  fi

  if [[ ! -e "${prefix}" ]]; then
    local parent_dir
    parent_dir="$(dirname "${prefix}")"
    if [[ -e "${parent_dir}" && ! -w "${parent_dir}" ]]; then
      printf '1\n'
      return
    fi
  fi

  printf '0\n'
}

refresh_caches() {
  local prefix="$1"
  local use_sudo="$2"

  if command -v update-desktop-database >/dev/null 2>&1 && [[ -d "${prefix}/share/applications" ]]; then
    run_priv "${use_sudo}" update-desktop-database "${prefix}/share/applications" >/dev/null 2>&1 || true
  fi

  if command -v gtk-update-icon-cache >/dev/null 2>&1 && [[ -d "${prefix}/share/icons/hicolor" ]]; then
    run_priv "${use_sudo}" gtk-update-icon-cache -q -t -f "${prefix}/share/icons/hicolor" >/dev/null 2>&1 || true
  fi
}

has_readable_evdev() {
  local dev
  for dev in /dev/input/event*; do
    if [[ -r "${dev}" ]]; then
      return 0
    fi
  done
  return 1
}

has_libegl() {
  if command -v ldconfig >/dev/null 2>&1 && ldconfig -p 2>/dev/null | grep -q 'libEGL\.so\.1'; then
    return 0
  fi

  local path
  for path in \
    /usr/lib/libEGL.so.1 \
    /usr/lib64/libEGL.so.1 \
    /usr/lib/x86_64-linux-gnu/libEGL.so.1 \
    /lib/x86_64-linux-gnu/libEGL.so.1; do
    if [[ -e "${path}" ]]; then
      return 0
    fi
  done

  return 1
}

do_uninstall() {
  local prefix="$1"
  local use_sudo="$2"

  run_priv "${use_sudo}" rm -f \
    "${prefix}/bin/${BIN_NAME}" \
    "${prefix}/share/applications/${DESKTOP_NAME}" \
    "${prefix}/share/icons/hicolor/scalable/apps/${ICON_NAME}" \
    "${prefix}/share/licenses/${BIN_NAME}/LICENSE"

  run_priv "${use_sudo}" rmdir "${prefix}/share/licenses/${BIN_NAME}" 2>/dev/null || true
  refresh_caches "${prefix}" "${use_sudo}"

  printf 'Uninstalled %s from %s\n' "${BIN_NAME}" "${prefix}"
}

main() {
  local version=""
  local default_prefix="${HOME}/.local"
  local prefix="${default_prefix}"
  local system_install=0
  local uninstall=0

  while [[ $# -gt 0 ]]; do
    case "$1" in
      --version)
        [[ $# -ge 2 ]] || die "missing value for --version"
        version="$2"
        shift 2
        ;;
      --version=*)
        version="${1#*=}"
        [[ -n "${version}" ]] || die "missing value for --version"
        shift
        ;;
      --prefix)
        [[ $# -ge 2 ]] || die "missing value for --prefix"
        prefix="$2"
        [[ -n "${prefix}" ]] || die "prefix cannot be empty"
        system_install=0
        shift 2
        ;;
      --prefix=*)
        prefix="${1#*=}"
        [[ -n "${prefix}" ]] || die "prefix cannot be empty"
        system_install=0
        shift
        ;;
      --system)
        prefix="/usr/local"
        system_install=1
        shift
        ;;
      --uninstall)
        uninstall=1
        shift
        ;;
      -h|--help)
        usage
        exit 0
        ;;
      *)
        die "unknown argument: $1 (try --help)"
        ;;
    esac
  done

  prefix="${prefix%/}"
  if [[ -z "${prefix}" ]]; then
    prefix="/"
  fi

  local use_sudo
  use_sudo="$(needs_sudo "${prefix}" "${system_install}")"

  if [[ "${uninstall}" -eq 1 ]]; then
    do_uninstall "${prefix}" "${use_sudo}"
    exit 0
  fi

  local os arch
  os="$(uname -s)"
  if [[ "${os}" != "Linux" ]]; then
    die "unsupported OS '${os}': ${BIN_NAME} prebuilt releases support Linux only"
  fi

  arch="$(uname -m)"
  if [[ "${arch}" != "x86_64" ]]; then
    die "prebuilt binaries are currently available for x86_64 only (detected '${arch}'). Build from source with 'cargo build --release --locked --bin ${BIN_NAME}' or see packaging/arch/PKGBUILD in https://github.com/${REPO}"
  fi

  require_cmd curl tar sha256sum install mktemp

  local tag
  if [[ -n "${version}" ]]; then
    tag="$(normalize_tag "${version}")"
  else
    tag="$(resolve_latest_tag)"
  fi

  local archive="${BIN_NAME}-${tag}-x86_64-linux.tar.gz"
  local base_url="https://github.com/${REPO}/releases/download/${tag}"

  trap cleanup EXIT
  TMP_DIR="$(mktemp -d)"

  printf 'Downloading %s (%s)...\n' "${BIN_NAME}" "${tag}"
  curl -fsSL -o "${TMP_DIR}/${archive}" "${base_url}/${archive}" \
    || die "failed to download ${base_url}/${archive}"
  curl -fsSL -o "${TMP_DIR}/SHA256SUMS" "${base_url}/SHA256SUMS" \
    || die "failed to download ${base_url}/SHA256SUMS"

  printf 'Verifying SHA-256 checksum...\n'
  (cd "${TMP_DIR}" && sha256sum -c SHA256SUMS) \
    || die "SHA-256 verification failed for ${archive}"

  tar -xzf "${TMP_DIR}/${archive}" -C "${TMP_DIR}" \
    || die "failed to extract ${archive}"

  printf 'Installing to %s...\n' "${prefix}"
  run_priv "${use_sudo}" install -Dm755 \
    "${TMP_DIR}/bin/${BIN_NAME}" \
    "${prefix}/bin/${BIN_NAME}"
  run_priv "${use_sudo}" install -Dm644 \
    "${TMP_DIR}/share/applications/${DESKTOP_NAME}" \
    "${prefix}/share/applications/${DESKTOP_NAME}"
  run_priv "${use_sudo}" install -Dm644 \
    "${TMP_DIR}/share/icons/hicolor/scalable/apps/${ICON_NAME}" \
    "${prefix}/share/icons/hicolor/scalable/apps/${ICON_NAME}"
  run_priv "${use_sudo}" install -Dm644 \
    "${TMP_DIR}/share/licenses/${BIN_NAME}/LICENSE" \
    "${prefix}/share/licenses/${BIN_NAME}/LICENSE"

  refresh_caches "${prefix}" "${use_sudo}"

  printf '\nInstalled %s %s to %s/bin/%s\n' "${BIN_NAME}" "${tag}" "${prefix}" "${BIN_NAME}"

  if [[ ":${PATH}:" != *":${prefix}/bin:"* ]]; then
    printf '\nNote: %s/bin is not in your PATH. Add it to your shell config or run:\n  %s/bin/%s\n' \
      "${prefix}" "${prefix}" "${BIN_NAME}"
  fi

  if ! (id -nG 2>/dev/null | tr ' ' '\n' | grep -qx 'input') && ! has_readable_evdev; then
    printf '\nOptional (global key/pointer reactions via evdev):\n  sudo usermod -aG input "%s"  # then log out and back in\n' \
      "${USER:-$(id -un)}"
  fi

  if ! has_libegl; then
    printf '\nNote: libEGL.so.1 not found; 3D mode needs optional mesa + libglvnd (2D works out of the box).\n'
  fi

  local uninstall_cmd
  if [[ "${system_install}" -eq 1 ]]; then
    uninstall_cmd="curl -fsSL https://raw.githubusercontent.com/${REPO}/wayland/install.sh | bash -s -- --system --uninstall"
  elif [[ "${prefix}" != "${default_prefix}" ]]; then
    uninstall_cmd="./install.sh --prefix \"${prefix}\" --uninstall"
  else
    uninstall_cmd="curl -fsSL https://raw.githubusercontent.com/${REPO}/wayland/install.sh | bash -s -- --uninstall"
  fi

  printf '\nLaunch:\n  %s\n  %s --panel\n' "${BIN_NAME}" "${BIN_NAME}"
  printf '\nUninstall:\n  %s\n' "${uninstall_cmd}"
}

main "$@"
