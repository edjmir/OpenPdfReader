#!/usr/bin/env python3
"""Generates what the test that nothing connects to the Internet needs:

- signed_online.pdf  signed with a certificate that says where to ask whether it
                     was revoked (OCSP and CRL) and where its issuer is
- trusting-home/     a home folder with a certificate store, laid out like the
                     one of Firefox, that trusts that issuer: nobody asks about
                     a certificate that is not trusted anyway

All the addresses are of this computer, port 47811, where the test listens.
Needs `openssl`, `qpdf` and the library of NSS. The files are checked in, so the
tests need only the last one. The private keys are thrown away.
"""

import ctypes
import os
import shutil
import tempfile

from generate_signed import HERE, run, sign

SERVER = "http://127.0.0.1:47811"


class Trust(ctypes.Structure):
    _fields_ = [("ssl", ctypes.c_uint), ("email", ctypes.c_uint), ("object", ctypes.c_uint)]


def trusting_store(folder: str, issuer: bytes) -> None:
    nss = ctypes.CDLL("libnss3.so")
    pointer = ctypes.c_void_p
    decode = ctypes.CDLL("libsmime3.so").CERT_DecodeCertFromPackage
    decode.restype = pointer
    for name in ("PK11_GetInternalKeySlot", "CERT_GetDefaultCertDB"):
        getattr(nss, name).restype = pointer

    def done(status: int) -> None:
        if status != 0:
            raise RuntimeError(f"NSS error {ctypes.CDLL('libnspr4.so').PR_GetError()}")

    done(nss.NSS_InitReadWrite(f"sql:{folder}".encode()))
    slot = pointer(nss.PK11_GetInternalKeySlot())
    done(nss.PK11_InitPin(slot, None, None))
    certificate = pointer(decode(issuer, len(issuer)))
    done(nss.PK11_ImportCert(slot, certificate, ctypes.c_ulong(0), b"test issuer", 0))
    authority = 8 | 16  # CERTDB_VALID_CA | CERTDB_TRUSTED_CA
    trust = Trust(authority, authority, authority)
    done(nss.CERT_ChangeCertTrust(pointer(nss.CERT_GetDefaultCertDB()), certificate, ctypes.byref(trust)))


def main() -> None:
    with tempfile.TemporaryDirectory() as folder:
        at = lambda name: os.path.join(folder, name)
        run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", at("ca.key"),
            "-out", at("ca.pem"), "-subj", "/CN=OpenPdfReader Test Issuer", "-days", "36500",
            "-addext", "keyUsage=critical,keyCertSign,cRLSign")
        run("openssl", "req", "-newkey", "rsa:2048", "-nodes", "-keyout", at("key.pem"),
            "-out", at("request.pem"), "-subj", "/CN=OpenPdfReader Online Signer")
        with open(at("extensions"), "w", encoding="ascii") as file:
            file.write("basicConstraints=CA:FALSE\nkeyUsage=digitalSignature,nonRepudiation\n"
                       "extendedKeyUsage=emailProtection\n"
                       f"authorityInfoAccess=OCSP;URI:{SERVER}/ocsp,caIssuers;URI:{SERVER}/issuer\n"
                       f"crlDistributionPoints=URI:{SERVER}/crl\n")
        run("openssl", "x509", "-req", "-in", at("request.pem"), "-CA", at("ca.pem"), "-CAkey",
            at("ca.key"), "-out", at("cert.pem"), "-days", "36500", "-extfile", at("extensions"))
        with open(os.path.join(HERE, "text.pdf"), "rb") as file:
            signed = sign(file.read(), "", identity=(at("key.pem"), at("cert.pem")))
        with open(os.path.join(HERE, "signed_online.pdf"), "wb") as file:
            file.write(signed)
        with open(at("ca.pem"), "rb") as file:
            issuer = file.read()
    home = os.path.join(HERE, "trusting-home")
    shutil.rmtree(home, ignore_errors=True)
    store = os.path.join(home, ".mozilla", "firefox", "test.default")
    os.makedirs(store)
    trusting_store(store, issuer)
    # Not needed to read it, and it names the folder it was made in.
    os.remove(os.path.join(store, "pkcs11.txt"))


if __name__ == "__main__":
    main()
