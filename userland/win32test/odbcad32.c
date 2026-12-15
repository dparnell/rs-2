/* ODBCAD32: the ODBC data source administrator: ODBCCP32's dialog. */
#include <windows.h>
#include <odbcinst.h>

int WINAPI WinMain(HINSTANCE h, HINSTANCE p, LPSTR cmd, int show)
{
    return !SQLManageDataSources(GetDesktopWindow());
}
