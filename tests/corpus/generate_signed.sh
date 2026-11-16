#!/usr/bin/env bash
# Generates tests/corpus/signed.pdf: text.pdf signed with a throwaway
# self-signed certificate, for the digital-signature *validation* tests.
#
# The result is a signature that is cryptographically **valid** (the bytes
# were not altered) but whose certificate is **not trusted** (self-signed,
# unknown issuer) — exactly what a viewer should surface for such a file.
#
# Kept out of generate.py because it needs signing tooling the pure-Python
# corpus generator doesn't: openssl + poppler's `pdfsig` (NSS backend) +
# nss-tools (`certutil`, `pk12util`). On Fedora:
#   sudo dnf install nss-tools
# The produced signed.pdf is checked in, so tests never need this script.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

for tool in openssl certutil pk12util pdfsig; do
    command -v "$tool" >/dev/null || {
        echo "missing '$tool' (nss-tools provides certutil/pk12util)" >&2
        exit 1
    }
done

# 1. A throwaway self-signed certificate and its PKCS#12 bundle.
openssl req -x509 -newkey rsa:2048 -nodes \
    -keyout "$work/key.pem" -out "$work/cert.pem" -days 3650 \
    -subj "/CN=OpenPdfReader Test Signer/O=OpenPdfReader Testing"
openssl pkcs12 -export -inkey "$work/key.pem" -in "$work/cert.pem" \
    -out "$work/signer.p12" -passout pass: -name OpenPdfReaderTest

# 2. An NSS database holding that certificate (pdfsig's NSS backend reads it).
mkdir -p "$work/nssdb"
certutil -N -d "sql:$work/nssdb" --empty-password
pk12util -d "sql:$work/nssdb" -i "$work/signer.p12" -W ""

# 3. Add a document-covering signature to text.pdf.
pdfsig -add-signature -backend NSS -nssdir "sql:$work/nssdb" \
    -nick OpenPdfReaderTest \
    "$here/text.pdf" "$here/signed.pdf"

echo "wrote $here/signed.pdf"
