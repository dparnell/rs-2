/* sig32.c: CRYPT32 and WINTRUST. Without arguments, checks of
 * CryptProtectData, the stores, base 64 and names; with files, what
 * WinVerifyTrust and the chain say of each one's signature. */
#include <windows.h>
#include <wincrypt.h>
#include <wintrust.h>
#include <softpub.h>
#include <stdio.h>

static int checks, fails;
static void ok(const char *what, int good)
{
    checks++;
    if (!good) {
        fails++;
        printf("FAIL %s (error %08lX)\n", what, GetLastError());
    }
}

static void file(const char *name)
{
    WCHAR w[MAX_PATH];
    MultiByteToWideChar(CP_ACP, 0, name, -1, w, MAX_PATH);
    WINTRUST_FILE_INFO f = { sizeof f, w };
    WINTRUST_DATA d = { sizeof d };
    d.dwUIChoice = WTD_UI_NONE;
    d.dwUnionChoice = WTD_CHOICE_FILE;
    d.pFile = &f;
    GUID a = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    LONG r = WinVerifyTrust(NULL, &a, &d);
    printf("%s: %08lX\n", name, r);
    d.dwStateAction = WTD_STATEACTION_VERIFY;
    WinVerifyTrust(NULL, &a, &d);
    CRYPT_PROVIDER_DATA *pd = WTHelperProvDataFromStateData(d.hWVTStateData);
    CRYPT_PROVIDER_SGNR *sg = pd ? WTHelperGetProvSignerFromChain(pd, 0, FALSE, 0) : NULL;
    if (sg) {
        CERT_SIMPLE_CHAIN *sc = sg->pChainContext->rgpChain[0];
        CRYPT_PROVIDER_CERT *leaf = WTHelperGetProvCertFromChain(sg, 0), *top = WTHelperGetProvCertFromChain(sg, sg->csCertChain - 1);
        char o[80] = "";
        CertGetNameStringA(top->pCert, CERT_NAME_ATTR_TYPE, 0, szOID_COMMON_NAME, o, sizeof o);
        printf("  state: %lu certificates, %s; top %s%s\n", sg->csCertChain, pd->csSigners == 1 && pd->pasSigners == sg && sc->cElement == sg->csCertChain && leaf->pCert == sc->rgpElement[0]->pCertContext && top->fTrustedRoot && !strcmp(sg->psSigner->HashAlgorithm.pszObjId, szOID_NIST_sha256) ? "good" : "BAD", o, WTHelperGetProvCertFromChain(sg, sg->csCertChain) ? " BAD" : "");
    }
    d.dwStateAction = WTD_STATEACTION_CLOSE;
    WinVerifyTrust(NULL, &a, &d);
    d.dwStateAction = WTD_STATEACTION_IGNORE;
    d.fdwRevocationChecks = WTD_REVOKE_WHOLECHAIN;
    static const DWORD how[] = { WTD_CACHE_ONLY_URL_RETRIEVAL, 0, WTD_CACHE_ONLY_URL_RETRIEVAL };
    for (int i = 0; i < 3; i++) {
        d.dwProvFlags = WTD_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT | how[i];
        DWORD t0 = GetTickCount();
        r = WinVerifyTrust(NULL, &a, &d);
        printf("  withdrawn? %s: %08lX, %lu ms\n", how[i] ? "kept lists" : "network", r, GetTickCount() - t0);
    }
    HCERTSTORE s = NULL;
    HCRYPTMSG m = NULL;
    if (!CryptQueryObject(CERT_QUERY_OBJECT_FILE, w, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED, CERT_QUERY_FORMAT_FLAG_ALL, 0, NULL, NULL, NULL, &s, &m, NULL)) {
        printf("  no signature (%08lX)\n", GetLastError());
        return;
    }
    PCCERT_CONTEXT c = NULL;
    if (CryptMsgGetAndVerifySigner(m, 0, NULL, 0, &c, NULL)) {
        FILETIME t = { 0 };
        DWORD n = 0;
        CryptMsgGetParam(m, CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, NULL, &n);
        CRYPT_ATTRIBUTES *u = malloc(n);
        if (n && CryptMsgGetParam(m, CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, u, &n))
            for (DWORD i = 0; i < u->cAttr; i++)
                if (!strcmp(u->rgAttr[i].pszObjId, szOID_RSA_counterSign)) {
                    CMSG_SIGNER_INFO *si;
                    if (!CryptDecodeObjectEx(X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, PKCS7_SIGNER_INFO, u->rgAttr[i].rgValue->pbData, u->rgAttr[i].rgValue->cbData, CRYPT_DECODE_ALLOC_FLAG, NULL, &si, &n))
                        break;
                    for (DWORD k = 0; k < si->AuthAttrs.cAttr; k++)
                        if (!strcmp(si->AuthAttrs.rgAttr[k].pszObjId, szOID_RSA_signingTime)) {
                            n = sizeof t;
                            CryptDecodeObject(X509_ASN_ENCODING, szOID_RSA_signingTime, si->AuthAttrs.rgAttr[k].rgValue->pbData, si->AuthAttrs.rgAttr[k].rgValue->cbData, 0, &t, &n);
                        }
                }
        SYSTEMTIME st;
        FileTimeToSystemTime(&t, &st);
        printf("  signed %04d-%02d-%02d\n", st.wYear, st.wMonth, st.wDay);
        CERT_CHAIN_PARA p = { sizeof p };
        PCCERT_CHAIN_CONTEXT ch;
        if (CertGetCertificateChain(NULL, c, t.dwHighDateTime ? &t : NULL, s, &p, 0, NULL, &ch)) {
            PCERT_SIMPLE_CHAIN sc = ch->rgpChain[0];
            for (DWORD i = 0; i < sc->cElement; i++) {
                char nm[128];
                CertGetNameStringA(sc->rgpElement[i]->pCertContext, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, NULL, nm, sizeof nm);
                printf("  %s\n", nm);
            }
            CERT_CHAIN_POLICY_PARA pp = { sizeof pp };
            CERT_CHAIN_POLICY_STATUS ps = { sizeof ps };
            CertVerifyCertificateChainPolicy(CERT_CHAIN_POLICY_MICROSOFT_ROOT, ch, &pp, &ps);
            printf("  chain %08lX, Microsoft's root: %08lX\n", ch->TrustStatus.dwErrorStatus, ps.dwError);
            CertFreeCertificateChain(ch);
        }
        CertFreeCertificateContext(c);
    }
    CryptMsgClose(m);
    CertCloseStore(s, 0);
}

int main(int argc, char **argv)
{
    if (argc > 1) {
        for (int i = 1; i < argc; i++)
            file(argv[i]);
        return 0;
    }
    DATA_BLOB in = { 12, (BYTE *)"Hello there" }, ent = { 3, (BYTE *)"abc" }, out, back;
    LPWSTR descr = NULL;
    ok("CryptProtectData", CryptProtectData(&in, L"a test", &ent, NULL, NULL, 0, &out));
    ok("it is not readable", out.cbData > 12 && !strstr((char *)out.pbData + 56, "Hello"));
    ok("CryptUnprotectData", CryptUnprotectData(&out, &descr, &ent, NULL, NULL, 0, &back) && back.cbData == 12 && !strcmp((char *)back.pbData, "Hello there") && !wcscmp(descr, L"a test"));
    ok("other entropy fails", !CryptUnprotectData(&out, NULL, NULL, NULL, NULL, 0, &back));
    out.pbData[out.cbData - 1] ^= 1;
    ok("changed data fails", !CryptUnprotectData(&out, NULL, &ent, NULL, NULL, 0, &back));

    char t[200];
    DWORD n = sizeof t;
    ok("CryptBinaryToString", CryptBinaryToStringA((BYTE *)"any carnal pleas", 16, CRYPT_STRING_BASE64, t, &n) && !strcmp(t, "YW55IGNhcm5hbCBwbGVhcw==\r\n") && n == 26);
    BYTE b[100];
    n = sizeof b;
    ok("CryptStringToBinary", CryptStringToBinaryA(t, 0, CRYPT_STRING_ANY, b, &n, NULL, NULL) && n == 16 && !memcmp(b, "any carnal pleas", 16));

    HCERTSTORE root = CertOpenSystemStoreA(0, "ROOT"), mem = CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, 0, NULL);
    PCCERT_CONTEXT c = CertFindCertificateInStore(root, X509_ASN_ENCODING, 0, CERT_FIND_SUBJECT_STR_A, "Root Authority", NULL);
    ok("a root", c != NULL);
    if (c) {
        n = sizeof t;
        ok("its name", CertNameToStrA(X509_ASN_ENCODING, &c->pCertInfo->Subject, CERT_X500_NAME_STR, t, sizeof t) && strstr(t, "CN=Microsoft Root Authority"));
        n = sizeof b;
        static const BYTE sha[] = { 0xa4, 0x34, 0x89, 0x15 };
        ok("its hash", CertGetCertificateContextProperty(c, CERT_SHA1_HASH_PROP_ID, b, &n) && n == 20 && !memcmp(b, sha, 4));
        ok("signs itself", CryptVerifyCertificateSignature(0, X509_ASN_ENCODING, c->pbCertEncoded, c->cbCertEncoded, &c->pCertInfo->SubjectPublicKeyInfo));
        ok("add", CertAddCertificateContextToStore(mem, c, CERT_STORE_ADD_NEW, NULL));
        ok("add again", !CertAddCertificateContextToStore(mem, c, CERT_STORE_ADD_NEW, NULL) && GetLastError() == (DWORD)CRYPT_E_EXISTS);
        PCCERT_CONTEXT e = CertEnumCertificatesInStore(mem, NULL);
        ok("enumerate", e && !CertEnumCertificatesInStore(mem, e));
        HCRYPTPROV p;
        HCRYPTKEY k;
        ok("provider", CryptAcquireContextA(&p, NULL, NULL, PROV_RSA_FULL, CRYPT_VERIFYCONTEXT));
        ok("its key", CryptImportPublicKeyInfo(p, X509_ASN_ENCODING, &c->pCertInfo->SubjectPublicKeyInfo, &k));
        DWORD bits = 0;
        n = 4;
        ok("2048 bits", CryptGetKeyParam(k, KP_KEYLEN, (BYTE *)&bits, &n, 0) && bits == 2048);
        CERT_NAME_INFO *ni = NULL;
        n = 0;
        ok("its name's parts", CryptDecodeObjectEx(X509_ASN_ENCODING, X509_NAME, c->pCertInfo->Subject.pbData, c->pCertInfo->Subject.cbData, CRYPT_DECODE_ALLOC_FLAG, NULL, &ni, &n)
            && ni->cRDN && ni->rgRDN[0].cRDNAttr == 1 && !strncmp(ni->rgRDN[0].rgRDNAttr[0].pszObjId, "2.5.4.", 6) && ni->rgRDN[0].rgRDNAttr[0].Value.cbData);
        ok("its dates", CertVerifyTimeValidity(&c->pCertInfo->NotBefore, c->pCertInfo) == 0);
        CERT_CHAIN_PARA cp = { sizeof cp };
        LPSTR use = szOID_PKIX_KP_CODE_SIGNING;
        cp.RequestedUsage.Usage.cUsageIdentifier = 1;
        cp.RequestedUsage.Usage.rgpszUsageIdentifier = &use;
        PCCERT_CHAIN_CONTEXT ch = NULL;
        ok("a chain", CertGetCertificateChain(NULL, c, &c->pCertInfo->NotBefore, mem, &cp, 0, NULL, &ch) && ch->cbSize == sizeof *ch && ch->cChain == 1);
        if (ch) {
            PCERT_SIMPLE_CHAIN sc = ch->rgpChain[0];
            ok("of itself", sc->cbSize == sizeof *sc && sc->cElement == 1 && sc->rgpElement[0]->cbSize == sizeof(CERT_CHAIN_ELEMENT) && sc->rgpElement[0]->pCertContext->cbCertEncoded == c->cbCertEncoded);
            CertFreeCertificateChain(ch);
        }
        CertFreeCertificateContext(c);
    }
    CertCloseStore(mem, 0);
    CertCloseStore(root, 0);
    WCHAR me[MAX_PATH];
    GetModuleFileNameW(NULL, me, MAX_PATH);
    WINTRUST_FILE_INFO f = { sizeof f, me };
    WINTRUST_DATA d = { sizeof d };
    d.dwUIChoice = WTD_UI_NONE;
    d.dwUnionChoice = WTD_CHOICE_FILE;
    d.pFile = &f;
    GUID g = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    ok("no signature", WinVerifyTrust(NULL, &g, &d) == (LONG)TRUST_E_NOSIGNATURE);
    d.dwStateAction = WTD_STATEACTION_VERIFY;
    ok("no signature's state", WinVerifyTrust(NULL, &g, &d) == (LONG)TRUST_E_NOSIGNATURE && d.hWVTStateData && WTHelperProvDataFromStateData(d.hWVTStateData) && !WTHelperGetProvSignerFromChain(WTHelperProvDataFromStateData(d.hWVTStateData), 0, FALSE, 0));
    d.dwStateAction = WTD_STATEACTION_CLOSE;
    ok("closed", WinVerifyTrust(NULL, &g, &d) == 0 && !d.hWVTStateData);
    printf("SIG32: %d checks, %d failed\n", checks, fails);
    return fails != 0;
}
