#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
SPEC_FILE="${SCRIPT_DIR}/koe.spec"

if [[ ! -f "${SPEC_FILE}" ]]; then
    echo "Error: RPM spec not found at ${SPEC_FILE}" >&2
    exit 1
fi

for cmd in rpmbuild tar cargo rustc magick; do
    if ! command -v "${cmd}" >/dev/null 2>&1; then
        echo "Error: required tool '${cmd}' is not installed." >&2
        echo "On Fedora 44-45, install build dependencies with:" >&2
        echo "  sudo dnf install -y rpm-build cargo rust gtk4-devel libadwaita-devel ImageMagick" >&2
        exit 1
    fi
done

NAME="$(awk '/^Name:/ {print $2; exit}' "${SPEC_FILE}")"
VERSION="$(awk '/^Version:/ {print $2; exit}' "${SPEC_FILE}")"

if [[ -z "${NAME}" || -z "${VERSION}" ]]; then
    echo "Error: failed to parse Name/Version from ${SPEC_FILE}" >&2
    exit 1
fi

TOPDIR="${RPMBUILD_TOPDIR:-${REPO_ROOT}/build/rpmbuild}"
TARBALL="${TOPDIR}/SOURCES/${NAME}-${VERSION}.tar.gz"

mkdir -p \
    "${TOPDIR}/BUILD" \
    "${TOPDIR}/BUILDROOT" \
    "${TOPDIR}/RPMS" \
    "${TOPDIR}/SOURCES" \
    "${TOPDIR}/SPECS" \
    "${TOPDIR}/SRPMS"

STAGE_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "${STAGE_DIR}"
}
trap cleanup EXIT

STAGE_SRC="${STAGE_DIR}/${NAME}-${VERSION}"
mkdir -p "${STAGE_SRC}"

echo "==> Packaging source tarball: ${TARBALL}"
tar -C "${REPO_ROOT}" \
    --exclude='rust/target' \
    --exclude='.git' \
    -cf - \
    rust \
    packaging \
    LICENSE \
    licenses \
    README.md \
    README.en.md \
    CHANGELOG.md \
    config.toml.example | tar -C "${STAGE_SRC}" -xf -

tar -C "${STAGE_DIR}" -czf "${TARBALL}" "${NAME}-${VERSION}"

cp "${SPEC_FILE}" "${TOPDIR}/SPECS/${NAME}.spec"

echo "==> Building RPM with rpmbuild (topdir: ${TOPDIR})"
rpmbuild --define "_topdir ${TOPDIR}" -bb "${TOPDIR}/SPECS/${NAME}.spec"

echo "==> Built RPM package(s):"
find "${TOPDIR}/RPMS" -type f -name '*.rpm' -print
