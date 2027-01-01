/* SCHAN32, SCHAN64: SChannel (SECUR32) and the checks of servers'
 * certificates (CRYPT32), against the servers of tlsserver.py on the host:
 *
 *     SCHAN32 [address, 10.0.2.2 [ADD]]
 *
 * The test's authority is put in the user's ROOT store for the test; ADD
 * only puts it there, for tests of other programs. */
#define WIN32_LEAN_AND_MEAN
#define SECURITY_WIN32
#define SCHANNEL_USE_BLACKLISTS
#include <winsock2.h>
#include <windows.h>
#include <subauth.h>
#include <wincrypt.h>
#include <sspi.h>
#include <schannel.h>
#include <stdio.h>
#include <string.h>

static int fails, checks;
#define CHECK(c, ...) do { checks++; if (!(c)) { fails++; printf("FAIL line %d: ", __LINE__); printf(__VA_ARGS__); printf("\n"); } } while (0)

static const char *host = "10.0.2.2";
static SecurityFunctionTableA *f;

static SOCKET dial(int port)
{
    struct sockaddr_in a = { 0 };
    SOCKET s = socket(AF_INET, SOCK_STREAM, 0);
    DWORD t = 20000;
    a.sin_family = AF_INET;
    a.sin_port = htons((u_short)port);
    a.sin_addr.s_addr = inet_addr(host);
    setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, (char *)&t, sizeof t);
    if (connect(s, (struct sockaddr *)&a, sizeof a) != 0) {
        closesocket(s);
        return INVALID_SOCKET;
    }
    return s;
}

/* A file from the http server. */
static int get(const char *path, BYTE *buf, int room)
{
    char q[200];
    int n = 0, r;
    BYTE *p;
    SOCKET s = dial(14480);
    if (s == INVALID_SOCKET)
        return -1;
    sprintf(q, "GET %s HTTP/1.0\r\n\r\n", path);
    send(s, q, (int)strlen(q), 0);
    while ((r = recv(s, (char *)buf + n, room - n, 0)) > 0)
        n += r;
    closesocket(s);
    for (p = buf; p < buf + n - 3; p++)
        if (memcmp(p, "\r\n\r\n", 4) == 0) {
            n -= (int)(p + 4 - buf);
            memmove(buf, p + 4, n);
            return n;
        }
    return -1;
}

typedef struct {
    SOCKET s;
    CredHandle cred;
    CtxtHandle ctx;
    BYTE in[40000];
    DWORD have;
    SecPkgContext_StreamSizes sizes;
    int ended;
} Conn;

#define REQ (ISC_REQ_SEQUENCE_DETECT | ISC_REQ_REPLAY_DETECT | ISC_REQ_CONFIDENTIALITY | ISC_REQ_STREAM | ISC_REQ_ALLOCATE_MEMORY)

/* One step; what it wants sent is sent. */
static SECURITY_STATUS step(Conn *c, const char *name, int first, int piece)
{
    static const BYTE alpn[] = { 15, 0, 0, 0, 2, 0, 0, 0, 9, 0, 8, 'h', 't', 't', 'p', '/', '1', '.', '1' };
    SecBuffer in[2], out[1];
    SecBufferDesc di = { SECBUFFER_VERSION, 2, in }, dout = { SECBUFFER_VERSION, 1, out };
    DWORD attr = 0;
    TimeStamp t;
    SECURITY_STATUS r;
    memset(in, 0, sizeof in);
    memset(out, 0, sizeof out);
    out[0].BufferType = SECBUFFER_TOKEN;
    if (first) {
        in[0].BufferType = SECBUFFER_APPLICATION_PROTOCOLS;
        in[0].pvBuffer = (void *)alpn;
        in[0].cbBuffer = sizeof alpn;
        di.cBuffers = 1;
    } else {
        in[0].BufferType = SECBUFFER_TOKEN;
        in[0].pvBuffer = c->in;
        in[0].cbBuffer = c->have;
    }
    (void)piece;
    r = f->InitializeSecurityContextA(&c->cred, first ? NULL : &c->ctx, (SEC_CHAR *)name, REQ, 0, 0, &di, 0, &c->ctx, &dout, &attr, &t);
    if (out[0].cbBuffer) {
        send(c->s, out[0].pvBuffer, out[0].cbBuffer, 0);
        f->FreeContextBuffer(out[0].pvBuffer);
    }
    if (!first && r != SEC_E_INCOMPLETE_MESSAGE) {
        DWORD rest = in[1].BufferType == SECBUFFER_EXTRA ? in[1].cbBuffer : 0;
        memmove(c->in, c->in + c->have - rest, rest);
        c->have = rest;
    }
    if (!first && r == SEC_E_INCOMPLETE_MESSAGE)
        CHECK(in[1].BufferType == SECBUFFER_MISSING && in[1].cbBuffer > 0, "missing: type %lu, %lu", in[1].BufferType, in[1].cbBuffer);
    return r;
}

/* Connects; piece: so many bytes at a time. */
static SECURITY_STATUS start(Conn *c, int port, const char *name, DWORD flags, DWORD off, int piece)
{
    SCH_CREDENTIALS sc;
    TLS_PARAMETERS tp;
    TimeStamp t;
    SECURITY_STATUS r;
    memset(c, 0, sizeof *c);
    memset(&sc, 0, sizeof sc);
    memset(&tp, 0, sizeof tp);
    sc.dwVersion = SCH_CREDENTIALS_VERSION;
    sc.dwFlags = flags | SCH_CRED_NO_DEFAULT_CREDS;
    tp.grbitDisabledProtocols = off;
    sc.cTlsParameters = 1;
    sc.pTlsParameters = &tp;
    r = f->AcquireCredentialsHandleA(NULL, UNISP_NAME_A, SECPKG_CRED_OUTBOUND, NULL, &sc, NULL, NULL, &c->cred, &t);
    if (r != SEC_E_OK)
        return r;
    c->s = dial(port);
    if (c->s == INVALID_SOCKET)
        return -1;
    r = step(c, name, 1, piece);
    while (r == SEC_I_CONTINUE_NEEDED || r == SEC_E_INCOMPLETE_MESSAGE) {
        if (c->have == 0 || r == SEC_E_INCOMPLETE_MESSAGE) {
            int want = sizeof c->in - c->have, n;
            if (piece && want > piece)
                want = piece;
            n = recv(c->s, (char *)c->in + c->have, want, 0);
            if (n <= 0)
                return -2;
            c->have += n;
        }
        r = step(c, name, 0, piece);
    }
    if (r == SEC_E_OK)
        r = f->QueryContextAttributesA(&c->ctx, SECPKG_ATTR_STREAM_SIZES, &c->sizes);
    return r;
}

static void stop(Conn *c)
{
    f->DeleteSecurityContext(&c->ctx);
    f->FreeCredentialsHandle(&c->cred);
    if (c->s != INVALID_SOCKET)
        closesocket(c->s);
}

static SECURITY_STATUS put(Conn *c, const void *d, DWORD n)
{
    static BYTE b[20000];
    SecBuffer v[4];
    SecBufferDesc m = { SECBUFFER_VERSION, 4, v };
    SECURITY_STATUS r;
    memset(v, 0, sizeof v);
    v[0].BufferType = SECBUFFER_STREAM_HEADER;
    v[0].pvBuffer = b;
    v[0].cbBuffer = c->sizes.cbHeader;
    v[1].BufferType = SECBUFFER_DATA;
    v[1].pvBuffer = b + c->sizes.cbHeader;
    v[1].cbBuffer = n;
    memcpy(v[1].pvBuffer, d, n);
    v[2].BufferType = SECBUFFER_STREAM_TRAILER;
    v[2].pvBuffer = b + c->sizes.cbHeader + n;
    v[2].cbBuffer = c->sizes.cbTrailer;
    r = f->EncryptMessage(&c->ctx, 0, &m, 0);
    if (r == SEC_E_OK)
        send(c->s, (char *)b, v[0].cbBuffer + v[1].cbBuffer + v[2].cbBuffer, 0);
    return r;
}

/* n bytes, or what there is until the end. */
static DWORD take(Conn *c, BYTE *d, DWORD n, SECURITY_STATUS *last)
{
    DWORD got = 0;
    SECURITY_STATUS r = c->have ? SEC_E_OK : SEC_E_INCOMPLETE_MESSAGE;
    while (got < n && !c->ended) {
        SecBuffer v[4];
        SecBufferDesc m = { SECBUFFER_VERSION, 4, v };
        int i;
        if (r == SEC_E_INCOMPLETE_MESSAGE || c->have == 0) {
            int k = recv(c->s, (char *)c->in + c->have, sizeof c->in - c->have, 0);
            if (k <= 0)
                break;
            c->have += k;
        }
        memset(v, 0, sizeof v);
        v[0].BufferType = SECBUFFER_DATA;
        v[0].pvBuffer = c->in;
        v[0].cbBuffer = c->have;
        r = f->DecryptMessage(&c->ctx, &m, 0, NULL);
        if (r == SEC_E_INCOMPLETE_MESSAGE)
            continue;
        if (r != SEC_E_OK && r != SEC_I_CONTEXT_EXPIRED)
            break;
        for (i = 0; i < 4; i++)
            if (v[i].BufferType == SECBUFFER_DATA) {
                memcpy(d + got, v[i].pvBuffer, v[i].cbBuffer);
                got += v[i].cbBuffer;
            }
        for (i = 0; i < 4 && v[i].BufferType != SECBUFFER_EXTRA; i++)
            ;
        if (i < 4)
            memmove(c->in, v[i].pvBuffer, v[i].cbBuffer);
        c->have = i < 4 ? v[i].cbBuffer : 0;
        c->ended = r == SEC_I_CONTEXT_EXPIRED;
    }
    *last = r;
    return got;
}

static void packages(void)
{
    PSecPkgInfoA a;
    PSecPkgInfoW w;
    ULONG n = 0, i;
    int found = 0;
    SCHANNEL_CRED sc;
    CredHandle c;
    TimeStamp t;
    CHECK(f->dwVersion >= 1, "version %lu", f->dwVersion);
    CHECK(f->EnumerateSecurityPackagesA(&n, &a) == SEC_E_OK, "enumerate");
    for (i = 0; i < n; i++)
        found |= strcmp(a[i].Name, UNISP_NAME_A) == 0 && a[i].cbMaxToken >= 16384;
    CHECK(found, "no " UNISP_NAME_A);
    f->FreeContextBuffer(a);
    CHECK(QuerySecurityPackageInfoW((SEC_WCHAR *)UNISP_NAME_W, &w) == SEC_E_OK && lstrcmpW(w->Name, UNISP_NAME_W) == 0, "info");
    FreeContextBuffer(w);
    CHECK(QuerySecurityPackageInfoA("Kerberos", &a) == SEC_E_SECPKG_NOT_FOUND, "Kerberos");
    memset(&sc, 0, sizeof sc);
    sc.dwVersion = SCHANNEL_CRED_VERSION;
    CHECK(AcquireCredentialsHandleW(NULL, (SEC_WCHAR *)UNISP_NAME_W, SECPKG_CRED_OUTBOUND, NULL, &sc, NULL, NULL, &c, &t) == SEC_E_OK, "SCHANNEL_CRED");
    CHECK(FreeCredentialsHandle(&c) == SEC_E_OK, "free");
    CHECK(FreeCredentialsHandle(&c) == SEC_E_INVALID_HANDLE, "free twice");
    sc.grbitEnabledProtocols = SP_PROT_TLS1_0_CLIENT;
    CHECK(AcquireCredentialsHandleA(NULL, UNISP_NAME_A, SECPKG_CRED_OUTBOUND, NULL, &sc, NULL, NULL, &c, &t) != SEC_E_OK, "TLS 1.0");
}

/* Whether the server's certificate passes CRYPT32, as programs that check
 * it themselves ask. */
static void chain(Conn *c, const char *name, PCCERT_CONTEXT ca)
{
    PCCERT_CONTEXT p = NULL;
    PCCERT_CHAIN_CONTEXT ch;
    CERT_CHAIN_PARA para;
    CERT_CHAIN_POLICY_PARA pp;
    CERT_CHAIN_POLICY_STATUS st;
    SSL_EXTRA_CERT_CHAIN_POLICY_PARA ssl;
    CERT_CHAIN_ENGINE_CONFIG ec;
    HCERTCHAINENGINE e;
    HCERTSTORE only;
    WCHAR w[64];
    char names[200];
    DWORD n, i;
    LPSTR usage[] = { szOID_PKIX_KP_SERVER_AUTH };
    PCERT_EXTENSION x;
    CERT_ALT_NAME_INFO *alt;
    CHECK(f->QueryContextAttributesA(&c->ctx, SECPKG_ATTR_REMOTE_CERT_CONTEXT, &p) == SEC_E_OK && p, "remote certificate");
    if (!p)
        return;
    memset(&para, 0, sizeof para);
    para.cbSize = sizeof para;
    para.RequestedUsage.Usage.cUsageIdentifier = 1;
    para.RequestedUsage.Usage.rgpszUsageIdentifier = usage;
    CHECK(CertGetCertificateChain(NULL, p, NULL, p->hCertStore, &para, CERT_CHAIN_REVOCATION_CHECK_CHAIN, NULL, &ch), "chain");
    CHECK(ch->TrustStatus.dwErrorStatus == 0, "chain: %lx", ch->TrustStatus.dwErrorStatus);
    for (i = 0; i < 2; i++) {
        memset(&pp, 0, sizeof pp);
        memset(&ssl, 0, sizeof ssl);
        memset(&st, 0, sizeof st);
        pp.cbSize = sizeof pp;
        st.cbSize = sizeof st;
        ssl.cbSize = sizeof ssl;
        ssl.dwAuthType = AUTHTYPE_SERVER;
        MultiByteToWideChar(CP_ACP, 0, i ? "other.example" : name, -1, w, 64);
        ssl.pwszServerName = w;
        pp.pvExtraPolicyPara = &ssl;
        CHECK(CertVerifyCertificateChainPolicy(CERT_CHAIN_POLICY_SSL, ch, &pp, &st), "policy");
        CHECK(st.dwError == (i ? (DWORD)CERT_E_CN_NO_MATCH : 0), "policy %lu: %lx", i, st.dwError);
    }
    CertFreeCertificateChain(ch);

    /* An engine with one root only, as curl's with a file of its own. */
    memset(&ec, 0, sizeof ec);
    ec.cbSize = sizeof ec;
    only = CertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, CERT_STORE_CREATE_NEW_FLAG, NULL);
    ec.hExclusiveRoot = only;
    memset(&para, 0, sizeof para);
    para.cbSize = sizeof para;
    for (i = 0; i < 2; i++) {
        if (i)
            CertAddCertificateContextToStore(only, ca, CERT_STORE_ADD_ALWAYS, NULL);
        CHECK(CertCreateCertificateChainEngine(&ec, &e), "engine");
        CHECK(CertGetCertificateChain(e, p, NULL, p->hCertStore, &para, 0, NULL, &ch), "chain");
        CHECK((ch->TrustStatus.dwErrorStatus == 0) == (i == 1), "only %lu: %lx", i, ch->TrustStatus.dwErrorStatus);
        CertFreeCertificateChain(ch);
        CertFreeCertificateChainEngine(e);
    }
    CertCloseStore(only, 0);

    n = CertGetNameStringA(p, CERT_NAME_DNS_TYPE, CERT_NAME_DISABLE_IE4_UTF8_FLAG | CERT_NAME_SEARCH_ALL_NAMES_FLAG, NULL, names, sizeof names);
    CHECK(n == sizeof "test.example\0*.wild.example\0" && memcmp(names, "test.example\0*.wild.example\0", n) == 0, "names: %lu", n);
    x = CertFindExtension(szOID_SUBJECT_ALT_NAME2, p->pCertInfo->cExtension, p->pCertInfo->rgExtension);
    CHECK(x && CryptDecodeObjectEx(X509_ASN_ENCODING, szOID_SUBJECT_ALT_NAME2, x->Value.pbData, x->Value.cbData, CRYPT_DECODE_ALLOC_FLAG | CRYPT_DECODE_NOCOPY_FLAG, NULL, &alt, &n), "alternative names");
    if (x) {
        CHECK(alt->cAltEntry == 3 && alt->rgAltEntry[0].dwAltNameChoice == CERT_ALT_NAME_DNS_NAME && lstrcmpW(alt->rgAltEntry[0].pwszDNSName, L"test.example") == 0, "first name");
        CHECK(alt->rgAltEntry[2].dwAltNameChoice == CERT_ALT_NAME_IP_ADDRESS && alt->rgAltEntry[2].IPAddress.cbData == 4 && *(DWORD *)alt->rgAltEntry[2].IPAddress.pbData == inet_addr(host), "address");
        LocalFree(alt);
    }
    CertFreeCertificateContext(p);
}

static BYTE data[100000], back[100000];

static void talk(const char *what, int port, DWORD off, DWORD version, int piece, PCCERT_CONTEXT ca)
{
    static Conn c;
    static const DWORD lengths[] = { 5, 1, 16384, 60000 };
    SecPkgContext_ApplicationProtocol ap;
    SecPkgContext_ConnectionInfo ci;
    SecBuffer v[1];
    SecBufferDesc m = { SECBUFFER_VERSION, 1, v };
    DWORD sd = SCHANNEL_SHUTDOWN, i, j;
    SECURITY_STATUS r = start(&c, port, "test.example", 0, off, piece);
    CHECK(r == SEC_E_OK, "%s: %lx", what, r);
    if (r == SEC_E_OK) {
        CHECK(c.sizes.cbMaximumMessage == 16384 && c.sizes.cBuffers == 4, "sizes");
        memset(&ap, 0, sizeof ap);
        CHECK(f->QueryContextAttributesA(&c.ctx, SECPKG_ATTR_APPLICATION_PROTOCOL, &ap) == SEC_E_OK && ap.ProtoNegoStatus == SecApplicationProtocolNegotiationStatus_Success && ap.ProtocolIdSize == 8 && memcmp(ap.ProtocolId, "http/1.1", 8) == 0, "ALPN");
        CHECK(f->QueryContextAttributesA(&c.ctx, SECPKG_ATTR_CONNECTION_INFO, &ci) == SEC_E_OK && ci.dwProtocol == version && ci.dwCipherStrength >= 128, "%s: protocol %lx", what, ci.dwProtocol);
        for (i = 0; i < 4; i++) {
            for (j = 0; j < lengths[i]; j += 16384) {
                DWORD k = lengths[i] - j < 16384 ? lengths[i] - j : 16384;
                CHECK(put(&c, data + j, k) == SEC_E_OK, "encrypt");
            }
            memset(back, 0, sizeof back);
            j = take(&c, back, lengths[i], &r);
            CHECK(j == lengths[i] && memcmp(back, data, j) == 0, "%s: %lu of %lu came back, %lx", what, j, lengths[i], r);
        }
        if (ca)
            chain(&c, "test.example", ca);
        /* The server ends it, then this. */
        put(&c, "bye\n", 4);
        take(&c, back, 1, &r);
        CHECK(r == SEC_I_CONTEXT_EXPIRED, "%s: end: %lx", what, r);
        v[0].BufferType = SECBUFFER_TOKEN;
        v[0].pvBuffer = &sd;
        v[0].cbBuffer = sizeof sd;
        CHECK(f->ApplyControlToken(&c.ctx, &m) == SEC_E_OK, "shutdown");
        v[0].cbBuffer = 0;
        v[0].pvBuffer = NULL;
        {
            DWORD attr;
            r = f->InitializeSecurityContextA(&c.cred, &c.ctx, NULL, REQ, 0, 0, NULL, 0, &c.ctx, &m, &attr, NULL);
            CHECK(r == SEC_E_OK && v[0].cbBuffer > 5 && *(BYTE *)v[0].pvBuffer == (version == SP_PROT_TLS1_3_CLIENT ? 23 : 21), "close: %lx, %lu", r, v[0].cbBuffer);
            if (v[0].cbBuffer)
                f->FreeContextBuffer(v[0].pvBuffer);
        }
    }
    stop(&c);
}

static void refuse(const char *what, int port, const char *name, DWORD flags, SECURITY_STATUS want)
{
    static Conn c;
    DWORD off;
    for (off = 0; off <= SP_PROT_TLS1_3_CLIENT; off += SP_PROT_TLS1_3_CLIENT) {
        SECURITY_STATUS r = start(&c, port, name, flags, off, 0);
        CHECK(r == want, "%s: %lx, not %lx", what, r, want);
        if (r != SEC_E_OK)
            CHECK(put(&c, "x", 1) != SEC_E_OK, "%s: sends all the same", what);
        stop(&c);
    }
}

int main(int argc, char **argv)
{
    WSADATA wd;
    static BYTE cer[4000];
    PCCERT_CONTEXT ca, in = NULL;
    HCERTSTORE root;
    DWORD i;
    int n;
    const DWORD whole = SCH_CRED_REVOCATION_CHECK_CHAIN;
    if (argc > 1)
        host = argv[1];
    for (i = 0; i < sizeof data; i++)
        data[i] = (BYTE)(i * 7 >> 2);
    WSAStartup(0x202, &wd);
    f = InitSecurityInterfaceA();
    packages();
    n = get("/ca.cer", cer, sizeof cer);
    ca = n > 0 ? CertCreateCertificateContext(X509_ASN_ENCODING, cer, n) : NULL;
    if (!ca) {
        printf("SCHAN: no server at %s (tlsserver.py): 1 failures\n", host);
        return 1;
    }
    if (argc > 2) {
        root = CertOpenSystemStoreA(0, "ROOT");
        printf("added: %d\n", CertAddCertificateContextToStore(root, ca, CERT_STORE_ADD_ALWAYS, NULL));
        return 0;
    }
    /* Nobody knows the authority yet. */
    refuse("authority not known", 14430, "test.example", 0, SEC_E_UNTRUSTED_ROOT);
    root = CertOpenSystemStoreA(0, "ROOT");
    CHECK(CertAddCertificateContextToStore(root, ca, CERT_STORE_ADD_ALWAYS, &in), "add: %lx", GetLastError());

    talk("TLS 1.3", 14430, 0, SP_PROT_TLS1_3_CLIENT, 0, ca);
    talk("TLS 1.2", 14430, SP_PROT_TLS1_3_CLIENT, SP_PROT_TLS1_2_CLIENT, 0, NULL);
    talk("RSA", 14431, 0, SP_PROT_TLS1_2_CLIENT, 0, NULL);
    talk("P-384", 14432, 0, SP_PROT_TLS1_3_CLIENT, 0, NULL);
    talk("TLS 1.3 in pieces", 14430, 0, SP_PROT_TLS1_3_CLIENT, 7, NULL);
    talk("TLS 1.2 in pieces", 14431, 0, SP_PROT_TLS1_2_CLIENT, 7, NULL);

    refuse("good", 14430, "test.example", 0, SEC_E_OK);
    refuse("good for *", 14430, "a.wild.example", 0, SEC_E_OK);
    refuse("good for an address", 14430, host, 0, SEC_E_OK);
    refuse("wrong name", 14430, "other.example", 0, SEC_E_WRONG_PRINCIPAL);
    refuse("wrong name for *", 14430, "a.b.wild.example", 0, SEC_E_WRONG_PRINCIPAL);
    refuse("wrong address", 14430, "10.9.9.9", 0, SEC_E_WRONG_PRINCIPAL);
    refuse("wrong name not looked at", 14430, "other.example", SCH_CRED_NO_SERVERNAME_CHECK, SEC_E_OK);
    refuse("stranger", 14433, "test.example", 0, SEC_E_UNTRUSTED_ROOT);
    refuse("stranger, name not looked at", 14433, "test.example", SCH_CRED_NO_SERVERNAME_CHECK, SEC_E_UNTRUSTED_ROOT);
    refuse("stranger, checked by the program", 14433, "test.example", SCH_CRED_MANUAL_CRED_VALIDATION, SEC_E_OK);
    refuse("out of date", 14434, "test.example", 0, SEC_E_CERT_EXPIRED);
    refuse("withdrawn, not asked", 14435, "test.example", 0, SEC_E_OK);
    refuse("not withdrawn", 14430, "test.example", whole, SEC_E_OK);
    refuse("withdrawn", 14435, "test.example", whole, CRYPT_E_REVOKED);
    refuse("withdrawn (end)", 14435, "test.example", SCH_CRED_REVOCATION_CHECK_END_CERT, CRYPT_E_REVOKED);
    refuse("withdrawn, by OCSP", 14436, "test.example", whole, CRYPT_E_REVOKED);
    refuse("no list", 14437, "test.example", whole, CRYPT_E_NO_REVOCATION_CHECK);
    refuse("no list, ignored", 14437, "test.example", whole | SCH_CRED_IGNORE_NO_REVOCATION_CHECK, SEC_E_OK);
    refuse("list not there", 14438, "test.example", whole, CRYPT_E_REVOCATION_OFFLINE);
    refuse("list not there, ignored", 14438, "test.example", whole | SCH_CRED_IGNORE_REVOCATION_OFFLINE, SEC_E_OK);

    if (in)
        CHECK(CertDeleteCertificateFromStore(in), "delete");
    CertCloseStore(root, 0);
    refuse("authority not known any more", 14430, "test.example", 0, SEC_E_UNTRUSTED_ROOT);
    printf("SCHAN%d: %d checks, %d failures\n", (int)sizeof(void *) * 8, checks, fails);
    return fails != 0;
}
