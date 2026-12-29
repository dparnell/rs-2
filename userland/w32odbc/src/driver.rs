//! A driver: its DLL, the functions it has, and calls of them.

use alloc::boxed::Box;
use core::cell::Cell;

use crate::conv::Enc;
use crate::util::*;
use crate::*;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LoadLibraryW"]
    fn LoadLibraryW(name: *const u16) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
    #[link_name = "W32KERN.FreeLibrary"]
    fn FreeLibrary(h: usize) -> i32;
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
}

// The functions, by ODBC32.DLL's ordinals.
pub const ALLOC_CONNECT: usize = 1;
pub const ALLOC_ENV: usize = 2;
pub const ALLOC_STMT: usize = 3;
pub const BIND_COL: usize = 4;
pub const CANCEL: usize = 5;
pub const COL_ATTRIBUTES: usize = 6;
pub const CONNECT: usize = 7;
pub const DESCRIBE_COL: usize = 8;
pub const DISCONNECT: usize = 9;
pub const ERROR_: usize = 10;
pub const EXEC_DIRECT: usize = 11;
pub const EXECUTE: usize = 12;
pub const FETCH: usize = 13;
pub const FREE_CONNECT: usize = 14;
pub const FREE_ENV: usize = 15;
pub const FREE_STMT: usize = 16;
pub const GET_CURSOR_NAME: usize = 17;
pub const NUM_RESULT_COLS: usize = 18;
pub const PREPARE: usize = 19;
pub const ROW_COUNT: usize = 20;
pub const SET_CURSOR_NAME: usize = 21;
pub const SET_PARAM: usize = 22;
pub const TRANSACT: usize = 23;
pub const ALLOC_HANDLE: usize = 24;
pub const BIND_PARAM: usize = 25;
pub const CLOSE_CURSOR: usize = 26;
pub const COL_ATTRIBUTE: usize = 27;
pub const COPY_DESC: usize = 28;
pub const END_TRAN: usize = 29;
pub const FETCH_SCROLL: usize = 30;
pub const FREE_HANDLE: usize = 31;
pub const GET_CONNECT_ATTR: usize = 32;
pub const GET_DESC_FIELD: usize = 33;
pub const GET_DESC_REC: usize = 34;
pub const GET_DIAG_FIELD: usize = 35;
pub const GET_DIAG_REC: usize = 36;
pub const GET_ENV_ATTR: usize = 37;
pub const GET_STMT_ATTR: usize = 38;
pub const SET_CONNECT_ATTR: usize = 39;
pub const COLUMNS: usize = 40;
pub const DRIVER_CONNECT: usize = 41;
pub const GET_CONNECT_OPTION: usize = 42;
pub const GET_DATA: usize = 43;
pub const GET_FUNCTIONS: usize = 44;
pub const GET_INFO: usize = 45;
pub const GET_STMT_OPTION: usize = 46;
pub const GET_TYPE_INFO: usize = 47;
pub const PARAM_DATA: usize = 48;
pub const PUT_DATA: usize = 49;
pub const SET_CONNECT_OPTION: usize = 50;
pub const SET_STMT_OPTION: usize = 51;
pub const SPECIAL_COLUMNS: usize = 52;
pub const STATISTICS: usize = 53;
pub const TABLES: usize = 54;
pub const BROWSE_CONNECT: usize = 55;
pub const COLUMN_PRIVILEGES: usize = 56;
pub const DATA_SOURCES: usize = 57;
pub const DESCRIBE_PARAM: usize = 58;
pub const EXTENDED_FETCH: usize = 59;
pub const FOREIGN_KEYS: usize = 60;
pub const MORE_RESULTS: usize = 61;
pub const NATIVE_SQL: usize = 62;
pub const NUM_PARAMS: usize = 63;
pub const PARAM_OPTIONS: usize = 64;
pub const PRIMARY_KEYS: usize = 65;
pub const PROCEDURE_COLUMNS: usize = 66;
pub const PROCEDURES: usize = 67;
pub const SET_POS: usize = 68;
pub const SET_SCROLL_OPTIONS: usize = 69;
pub const TABLE_PRIVILEGES: usize = 70;
pub const DRIVERS: usize = 71;
pub const BIND_PARAMETER: usize = 72;
pub const SET_DESC_FIELD: usize = 73;
pub const SET_DESC_REC: usize = 74;
pub const SET_ENV_ATTR: usize = 75;
pub const SET_STMT_ATTR: usize = 76;
pub const ALLOC_HANDLE_STD: usize = 77;
pub const BULK_OPERATIONS: usize = 78;

pub const COUNT: usize = 79;

/// Each function: its name without "SQL", its SQL_API_ number.
pub static FUNCS: [(&str, u16); COUNT] = [
    ("", 0),
    ("AllocConnect", 1),
    ("AllocEnv", 2),
    ("AllocStmt", 3),
    ("BindCol", 4),
    ("Cancel", 5),
    ("ColAttributes", 6),
    ("Connect", 7),
    ("DescribeCol", 8),
    ("Disconnect", 9),
    ("Error", 10),
    ("ExecDirect", 11),
    ("Execute", 12),
    ("Fetch", 13),
    ("FreeConnect", 14),
    ("FreeEnv", 15),
    ("FreeStmt", 16),
    ("GetCursorName", 17),
    ("NumResultCols", 18),
    ("Prepare", 19),
    ("RowCount", 20),
    ("SetCursorName", 21),
    ("SetParam", 22),
    ("Transact", 23),
    ("AllocHandle", 1001),
    ("BindParam", 1002),
    ("CloseCursor", 1003),
    ("ColAttribute", 6),
    ("CopyDesc", 1004),
    ("EndTran", 1005),
    ("FetchScroll", 1021),
    ("FreeHandle", 1006),
    ("GetConnectAttr", 1007),
    ("GetDescField", 1008),
    ("GetDescRec", 1009),
    ("GetDiagField", 1010),
    ("GetDiagRec", 1011),
    ("GetEnvAttr", 1012),
    ("GetStmtAttr", 1014),
    ("SetConnectAttr", 1016),
    ("Columns", 40),
    ("DriverConnect", 41),
    ("GetConnectOption", 42),
    ("GetData", 43),
    ("GetFunctions", 44),
    ("GetInfo", 45),
    ("GetStmtOption", 46),
    ("GetTypeInfo", 47),
    ("ParamData", 48),
    ("PutData", 49),
    ("SetConnectOption", 50),
    ("SetStmtOption", 51),
    ("SpecialColumns", 52),
    ("Statistics", 53),
    ("Tables", 54),
    ("BrowseConnect", 55),
    ("ColumnPrivileges", 56),
    ("DataSources", 57),
    ("DescribeParam", 58),
    ("ExtendedFetch", 59),
    ("ForeignKeys", 60),
    ("MoreResults", 61),
    ("NativeSql", 62),
    ("NumParams", 63),
    ("ParamOptions", 64),
    ("PrimaryKeys", 65),
    ("ProcedureColumns", 66),
    ("Procedures", 67),
    ("SetPos", 68),
    ("SetScrollOptions", 69),
    ("TablePrivileges", 70),
    ("Drivers", 71),
    ("BindParameter", 72),
    ("SetDescField", 1017),
    ("SetDescRec", 1018),
    ("SetEnvAttr", 1019),
    ("SetStmtAttr", 1020),
    ("AllocHandleStd", 73),
    ("BulkOperations", 24),
];

pub struct Driver {
    /// The DLL as the registry names it.
    pub path: W,
    pub lib: usize,
    /// It has SQLAllocHandle: an ODBC 3 driver.
    pub v3: bool,
    /// It has SQLConnectW or SQLDriverConnectW: strings are UTF-16.
    pub unicode: bool,
    /// NAME (or NAMEA), and NAMEW.
    a: [usize; COUNT],
    w: [usize; COUNT],
    /// The driver's environment.
    pub env: Cell<usize>,
}

// Calls of the driver: stdcall, the stack aligned, and ESP put back
// whatever the driver pops.
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl odbc_call",
    "odbc_call:",
    "push ebp",
    "mov ebp, esp",
    "push ebx",
    "push esi",
    "push edi",
    "mov ecx, [ebp+16]",
    "mov esi, [ebp+12]",
    "lea eax, [ecx*4]",
    "sub esp, eax",
    "and esp, -16",
    "mov edi, esp",
    "cld",
    "rep movsd",
    "call dword ptr [ebp+8]",
    "lea esp, [ebp-12]",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
);

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn odbc_call(f: usize, args: *const usize, n: usize) -> usize;
}

#[cfg(target_arch = "x86_64")]
use crate::util::rs2_odbc_call64 as odbc_call;

/// Trace a call's result.
pub fn told(what: &str, r: Ret) -> Ret {
    if tracing() {
        log(format_args!("odbc32: {what} = {r}"));
    }
    r
}

impl Driver {
    /// Load the DLL at `path`; the error's number if it does not load.
    pub fn load(path: &[u16]) -> Result<&'static Driver, u32> {
        let lib = unsafe { LoadLibraryW(z(&expand(path)).as_ptr()) };
        if lib == 0 {
            return Err(unsafe { GetLastError() });
        }
        let proc = |n: &str, s: &str| unsafe { GetProcAddress(lib, alloc::format!("SQL{n}{s}\0").as_ptr()) };
        let (mut a, mut w) = ([0; COUNT], [0; COUNT]);
        for (i, (n, _)) in FUNCS.iter().enumerate().skip(1) {
            a[i] = proc(n, "");
            if a[i] == 0 {
                a[i] = proc(n, "A");
            }
            w[i] = proc(n, "W");
        }
        let d = Driver {
            path: path.to_vec(),
            lib,
            v3: a[ALLOC_HANDLE] != 0,
            unicode: w[CONNECT] != 0 || w[DRIVER_CONNECT] != 0,
            a,
            w,
            env: Cell::new(0),
        };
        if tracing() {
            log(format_args!("odbc32: driver {}: ODBC {}, {}", show(path), if d.v3 { 3 } else { 2 }, if d.unicode { "Unicode" } else { "ANSI" }));
        }
        Ok(Box::leak(Box::new(d)))
    }

    /// Free the driver's environment and the DLL. (The few bytes of the
    /// Driver stay: a connection may still name it.)
    pub fn release(&self) {
        let h = self.env.replace(0);
        if h != 0 {
            if self.v3 {
                self.call(FREE_HANDLE, &[H_ENV, h]);
            } else {
                self.call(FREE_ENV, &[h]);
            }
        }
        unsafe { FreeLibrary(self.lib) };
    }

    pub fn has(&self, f: usize) -> bool {
        self.a[f] != 0 || self.w[f] != 0
    }

    /// The character set function `f` takes: the driver's, when it has
    /// that form of it.
    pub fn enc(&self, f: usize) -> Enc {
        if self.w[f] != 0 && (self.unicode || self.a[f] == 0) { Enc::W } else { Enc::A }
    }

    /// Call function `f`, in the form [`Driver::enc`] says; SQL_ERROR if
    /// it has none (callers ask [`Driver::has`] first when it may).
    pub fn call(&self, f: usize, args: &[usize]) -> Ret {
        let p = if self.enc(f) == Enc::W { self.w[f] } else { self.a[f] };
        if p == 0 {
            return ERROR;
        }
        let r = unsafe { odbc_call(p, args.as_ptr(), args.len()) } as i16 as Ret;
        if tracing() {
            log(format_args!("odbc32:   driver SQL{}{:x?} = {r}", FUNCS[f].0, args));
        }
        r
    }
}
