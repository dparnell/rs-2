/* MSI32: tests of MSI.DLL (W32MSI): a database made, written, committed
 * and read again (SQL, records, streams, summary information), and with
 * a package (argument 1, optional) a session's properties, conditions,
 * actions and directories.
 *
 *     MSI32 [PACKAGE.MSI]        (MSI64: the same for x64)
 *
 * Prints "msi32 done: N failure(s) in M checks". */
#include <windows.h>
#include <msi.h>
#include <msiquery.h>
#include <stdio.h>
#include <string.h>

static int checks, failures;

static void check(int ok, const char *what)
{
    checks++;
    if (!ok) {
        failures++;
        printf("FAIL: %s\n", what);
    }
}

static void checkr(UINT r, UINT want, const char *what)
{
    char b[300];
    snprintf(b, sizeof b, "%s (got %u, want %u)", what, r, want);
    check(r == want, b);
}

static int run(MSIHANDLE db, const char *sql)
{
    MSIHANDLE v = 0;
    UINT r = MsiDatabaseOpenViewA(db, sql, &v);
    if (r == 0) r = MsiViewExecute(v, 0);
    MsiCloseHandle(v);
    return r;
}

static void database_tests(void)
{
    const char *path = "C:\\MSI32.MSI";
    DeleteFileA(path);
    MSIHANDLE db = 0;
    checkr(MsiOpenDatabaseA(path, MSIDBOPEN_CREATE, &db), 0, "create database");
    checkr(run(db, "CREATE TABLE `Fruit` (`Name` CHAR(32) NOT NULL, `Count` SHORT, `Note` CHAR(0) LOCALIZABLE PRIMARY KEY `Name`)"), 0, "create table");
    checkr(run(db, "CREATE TABLE `Blob` (`Id` CHAR(16) NOT NULL, `Data` OBJECT PRIMARY KEY `Id`)"), 0, "create blob table");
    MSIHANDLE v = 0;
    checkr(MsiDatabaseOpenViewA(db, "INSERT INTO `Fruit` (`Name`, `Count`, `Note`) VALUES (?, ?, ?)", &v), 0, "insert view");
    const char *names[] = { "apple", "banana", "cherry" };
    for (int i = 0; i < 3; i++) {
        MSIHANDLE rec = MsiCreateRecord(3);
        MsiRecordSetStringA(rec, 1, names[i]);
        MsiRecordSetInteger(rec, 2, (i + 1) * 10);
        if (i != 1) MsiRecordSetStringA(rec, 3, "fresh");
        checkr(MsiViewExecute(v, rec), 0, "insert row");
        MsiCloseHandle(rec);
    }
    MsiCloseHandle(v);
    checkr(run(db, "INSERT INTO `Fruit` (`Name`, `Count`) VALUES ('apple', 1)"), ERROR_FUNCTION_FAILED, "duplicate key refused");
    checkr(run(db, "UPDATE `Fruit` SET `Count` = 25 WHERE `Name` = 'banana'"), 0, "update");
    checkr(run(db, "DELETE FROM `Fruit` WHERE `Name` = 'cherry'"), 0, "delete");

    /* A stream from a file. */
    HANDLE f = CreateFileA("C:\\MSI32.BIN", GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD n;
    WriteFile(f, "stream data!", 12, &n, NULL);
    CloseHandle(f);
    checkr(MsiDatabaseOpenViewA(db, "SELECT `Id`, `Data` FROM `Blob`", &v), 0, "blob view");
    MsiViewExecute(v, 0);
    MSIHANDLE rec = MsiCreateRecord(2);
    MsiRecordSetStringA(rec, 1, "one");
    checkr(MsiRecordSetStreamA(rec, 2, "C:\\MSI32.BIN"), 0, "record set stream");
    checkr(MsiViewModify(v, MSIMODIFY_INSERT, rec), 0, "modify insert stream");
    MsiCloseHandle(rec);
    MsiCloseHandle(v);

    MSIHANDLE si = 0;
    checkr(MsiGetSummaryInformationA(db, NULL, 20, &si), 0, "summary information");
    checkr(MsiSummaryInfoSetPropertyA(si, PIDSI_TITLE, VT_LPSTR, 0, NULL, "MSI32 test"), 0, "summary set title");
    checkr(MsiSummaryInfoSetPropertyA(si, PIDSI_PAGECOUNT, VT_I4, 200, NULL, NULL), 0, "summary set page count");
    checkr(MsiSummaryInfoPersist(si), 0, "summary persist");
    MsiCloseHandle(si);
    checkr(MsiDatabaseCommit(db), 0, "commit");
    MsiCloseHandle(db);

    /* Read it back. */
    checkr(MsiOpenDatabaseA(path, MSIDBOPEN_READONLY, &db), 0, "reopen read-only");
    checkr(MsiDatabaseOpenViewA(db, "SELECT `Name`, `Count`, `Note` FROM `Fruit` ORDER BY `Count`", &v), 0, "select view");
    checkr(MsiViewExecute(v, 0), 0, "select execute");
    char buf[64];
    DWORD len;
    int rows = 0;
    while (MsiViewFetch(v, &rec) == 0) {
        rows++;
        len = sizeof buf;
        MsiRecordGetStringA(rec, 1, buf, &len);
        if (rows == 1) {
            check(!strcmp(buf, "apple") && MsiRecordGetInteger(rec, 2) == 10, "row 1 is apple 10");
            len = sizeof buf;
            MsiRecordGetStringA(rec, 3, buf, &len);
            check(!strcmp(buf, "fresh"), "apple's note");
        } else {
            check(!strcmp(buf, "banana") && MsiRecordGetInteger(rec, 2) == 25, "row 2 is banana 25");
            check(MsiRecordIsNull(rec, 3), "banana has no note");
        }
        MsiCloseHandle(rec);
    }
    check(rows == 2, "two rows");
    MSIHANDLE ci = 0;
    checkr(MsiViewGetColumnInfo(v, MSICOLINFO_TYPES, &ci), 0, "column types");
    len = sizeof buf;
    MsiRecordGetStringA(ci, 1, buf, &len);
    check(!strcmp(buf, "s32"), "Name is s32");
    len = sizeof buf;
    MsiRecordGetStringA(ci, 3, buf, &len);
    check(!strcmp(buf, "L0"), "Note is L0");
    MsiCloseHandle(ci);
    MsiCloseHandle(v);

    /* Too small a buffer. */
    checkr(MsiDatabaseOpenViewA(db, "SELECT `Name` FROM `Fruit` WHERE `Name` = 'banana'", &v), 0, "where view");
    MsiViewExecute(v, 0);
    checkr(MsiViewFetch(v, &rec), 0, "fetch banana");
    len = 3;
    checkr(MsiRecordGetStringA(rec, 1, buf, &len), ERROR_MORE_DATA, "small buffer");
    check(len == 6, "length of banana");
    MsiCloseHandle(rec);
    checkr(MsiViewFetch(v, &rec), ERROR_NO_MORE_ITEMS, "no more rows");
    MsiCloseHandle(v);

    checkr(MsiDatabaseOpenViewA(db, "SELECT `Data` FROM `Blob` WHERE `Id` = 'one'", &v), 0, "blob select");
    MsiViewExecute(v, 0);
    checkr(MsiViewFetch(v, &rec), 0, "fetch blob");
    char data[32] = { 0 };
    DWORD dl = sizeof data;
    checkr(MsiRecordReadStream(rec, 1, data, &dl), 0, "read stream");
    check(dl == 12 && !memcmp(data, "stream data!", 12), "stream contents");
    MsiCloseHandle(rec);
    MsiCloseHandle(v);

    MSIHANDLE keys = 0;
    checkr(MsiDatabaseGetPrimaryKeysA(db, "Fruit", &keys), 0, "primary keys");
    check(MsiRecordGetFieldCount(keys) == 1, "one key");
    MsiCloseHandle(keys);
    check(MsiDatabaseIsTablePersistentA(db, "Fruit") == MSICONDITION_TRUE, "table persistent");
    check(MsiDatabaseIsTablePersistentA(db, "Nope") == MSICONDITION_NONE, "no such table");
    checkr(MsiDatabaseOpenViewA(db, "SELEKT nonsense", &v), ERROR_BAD_QUERY_SYNTAX, "bad SQL");

    checkr(MsiGetSummaryInformationA(db, NULL, 0, &si), 0, "summary again");
    UINT ty;
    INT iv;
    FILETIME ft;
    len = sizeof buf;
    checkr(MsiSummaryInfoGetPropertyA(si, PIDSI_TITLE, &ty, &iv, &ft, buf, &len), 0, "summary title");
    check(ty == VT_LPSTR && !strcmp(buf, "MSI32 test"), "title read back");
    MsiSummaryInfoGetPropertyA(si, PIDSI_PAGECOUNT, &ty, &iv, &ft, NULL, NULL);
    check(ty == VT_I4 && iv == 200, "page count read back");
    MsiCloseHandle(si);
    MsiCloseHandle(db);

    /* Formatting without a session. */
    rec = MsiCreateRecord(2);
    MsiRecordSetStringA(rec, 0, "[1] and [2]{ x}[\\[]");
    MsiRecordSetStringA(rec, 1, "one");
    MsiRecordSetInteger(rec, 2, 2);
    len = sizeof buf;
    checkr(MsiFormatRecordA(0, rec, buf, &len), 0, "format record");
    check(!strcmp(buf, "one and 2{ x}["), "formatted text");
    MsiCloseHandle(rec);
    DeleteFileA(path);
    DeleteFileA("C:\\MSI32.BIN");
}

/* A package for x64 (its Template): MSI.DLL of the 64-bit Win32 layer
 * opens it, the 32-bit one refuses it. */
static void platform_tests(void)
{
    const char *path = "C:\\MSI32P.MSI";
    MSIHANDLE db = 0, si = 0, h = 0;
    DeleteFileA(path);
    checkr(MsiOpenDatabaseA(path, MSIDBOPEN_CREATE, &db), 0, "create x64 package");
    checkr(run(db, "CREATE TABLE `Property` (`Property` CHAR(72) NOT NULL, `Value` CHAR(0) NOT NULL PRIMARY KEY `Property`)"), 0, "property table");
    checkr(run(db, "INSERT INTO `Property` (`Property`, `Value`) VALUES ('ProductName', 'MSI32 x64')"), 0, "product name");
    checkr(MsiGetSummaryInformationA(db, NULL, 20, &si), 0, "x64 summary");
    checkr(MsiSummaryInfoSetPropertyA(si, PIDSI_TEMPLATE, VT_LPSTR, 0, NULL, "x64;1033"), 0, "set template");
    checkr(MsiSummaryInfoPersist(si), 0, "x64 summary persist");
    MsiCloseHandle(si);
    checkr(MsiDatabaseCommit(db), 0, "x64 commit");
    MsiCloseHandle(db);
    MsiSetInternalUI(INSTALLUILEVEL_NONE, NULL);
#ifdef _WIN64
    static const char *props[] = { "VersionNT64", "Msix64", "MsiAMD64", "ProgramFiles64Folder", "ProgramFilesFolder",
                                   "CommonFiles64Folder", "CommonFilesFolder", "System64Folder", "SystemFolder" };
    char buf[260], pf64[260] = "", pf[260] = "";
    checkr(MsiOpenPackageA(path, &h), 0, "x64 package opens");
    for (int i = 0; i < (int)(sizeof props / sizeof *props); i++) {
        DWORD len = sizeof buf;
        buf[0] = 0;
        MsiGetPropertyA(h, props[i], buf, &len);
        printf("%s = %s\n", props[i], buf);
        check(buf[0] != 0, props[i]);
        if (i == 3) strcpy(pf64, buf);
        if (i == 4) strcpy(pf, buf);
    }
    check(strcmp(pf64, pf) && strstr(pf, "(x86)"), "the 32-bit programs' folder is another");
    check(MsiEvaluateConditionA(h, "VersionNT64 >= 601") == MSICONDITION_TRUE, "VersionNT64 >= 601");
    MsiCloseHandle(h);
#else
    checkr(MsiOpenPackageA(path, &h), ERROR_INSTALL_PLATFORM_UNSUPPORTED, "x64 package refused");
    checkr(MsiInstallProductA(path, ""), ERROR_INSTALL_PLATFORM_UNSUPPORTED, "x64 package not installed");
#endif
    DeleteFileA(path);
}

static void package_tests(const char *pkg)
{
    MSIHANDLE db = 0;
    checkr(MsiOpenDatabaseA(pkg, MSIDBOPEN_READONLY, &db), 0, "open package database");
    MSIHANDLE v = 0, rec = 0;
    char buf[260];
    DWORD len;
    checkr(MsiDatabaseOpenViewA(db, "SELECT `Value` FROM `Property` WHERE `Property` = 'ProductCode'", &v), 0, "product code view");
    MsiViewExecute(v, 0);
    checkr(MsiViewFetch(v, &rec), 0, "fetch product code");
    len = sizeof buf;
    MsiRecordGetStringA(rec, 1, buf, &len);
    printf("ProductCode %s\n", buf);
    check(buf[0] == '{', "product code is a GUID");
    MsiCloseHandle(rec);
    MsiCloseHandle(v);
    MsiCloseHandle(db);

    MsiSetInternalUI(INSTALLUILEVEL_NONE, NULL);
    MSIHANDLE h = 0;
    checkr(MsiOpenPackageA(pkg, &h), 0, "open package");
    len = sizeof buf;
    checkr(MsiGetPropertyA(h, "ProductName", buf, &len), 0, "ProductName");
    printf("ProductName %s\n", buf);
    check(len > 0, "a product name");
    check(MsiEvaluateConditionA(h, "VersionNT >= 500") == MSICONDITION_TRUE, "VersionNT >= 500");
    check(MsiEvaluateConditionA(h, "NOT Installed") == MSICONDITION_TRUE, "not installed");
    checkr(MsiSetPropertyA(h, "MSI32PROP", "hello"), 0, "set property");
    len = sizeof buf;
    MsiGetPropertyA(h, "MSI32PROP", buf, &len);
    check(!strcmp(buf, "hello"), "property set");
    checkr(MsiDoActionA(h, "CostInitialize"), 0, "CostInitialize");
    checkr(MsiDoActionA(h, "FileCost"), 0, "FileCost");
    checkr(MsiDoActionA(h, "CostFinalize"), 0, "CostFinalize");
    len = sizeof buf;
    checkr(MsiGetTargetPathA(h, "TARGETDIR", buf, &len), 0, "TARGETDIR");
    printf("TARGETDIR %s\n", buf);
    MSIHANDLE adb = MsiGetActiveDatabase(h);
    check(adb != 0, "active database");
    MsiCloseHandle(adb);
    MsiCloseHandle(h);
    check(MsiQueryProductStateA("{00000000-0000-0000-0000-000000000000}") == INSTALLSTATE_UNKNOWN, "unknown product");
}

/* MSI32 PACKAGE /do ACTION [PROPERTY=VALUE...]: run one action of a
 * package (a custom action, with its properties) and print the result. */
static int do_action(int argc, char **argv)
{
    MSIHANDLE h = 0;
    MsiSetInternalUI(INSTALLUILEVEL_NONE, NULL);
    UINT r = MsiOpenPackageA(argv[1], &h);
    if (r) {
        printf("msi32: open %s: %u\n", argv[1], r);
        return 1;
    }
    for (int i = 4; i < argc; i++) {
        char *eq = strchr(argv[i], '=');
        if (!eq) continue;
        *eq = 0;
        MsiSetPropertyA(h, argv[i], eq + 1);
    }
    r = MsiDoActionA(h, argv[3]);
    printf("msi32: action %s: %u\n", argv[3], r);
    MsiCloseHandle(h);
    return r != 0;
}

int main(int argc, char **argv)
{
    if (argc > 3 && !strcmp(argv[2], "/do")) return do_action(argc, argv);
    database_tests();
    platform_tests();
    if (argc > 1) package_tests(argv[1]);
    printf("msi32 done: %d failure(s) in %d checks\n", failures, checks);
    return failures != 0;
}
