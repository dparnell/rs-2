/* A Lua module in C:
     clang -O2 -shared -I RS2DEV\lua\include os2info.c RS2DEV\lua\lib\LUA55.DLL -o OS2INFO.DLL */
#define INCL_DOSMISC
#include <os2.h>
#include "lua.h"
#include "lauxlib.h"

static int version(lua_State *L) {
    ULONG v[QSV_VERSION_MINOR] = {0};
    APIRET rc = DosQuerySysInfo(1, QSV_VERSION_MINOR, v, sizeof v);
    if (rc != 0)
        return luaL_error(L, "DosQuerySysInfo: %d", (int)rc);
    lua_pushinteger(L, v[QSV_VERSION_MAJOR - 1]);
    lua_pushinteger(L, v[QSV_VERSION_MINOR - 1]);
    char drive[3] = {(char)('A' - 1 + v[QSV_BOOT_DRIVE - 1]), ':', 0};
    lua_pushstring(L, drive);
    return 3;
}

static const luaL_Reg functions[] = {{"version", version}, {NULL, NULL}};

__attribute__((visibility("default"))) int luaopen_os2info(lua_State *L) {
    luaL_newlib(L, functions);
    return 1;
}
