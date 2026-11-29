// ARM64X 转发器的加载探针：按指定加载方式 LoadLibraryEx 转发器，再调 DllGetClassObject。
//
// 转发导出由加载器按「标准 DLL 搜索路径」解析实现 DLL，宿主不在转发器目录时：
//   plain  纯 LoadLibrary          → 转发解析失败（GetProcAddress 返回 NULL，err 127）
//   alt    LOAD_WITH_ALTERED_SEARCH_PATH（COM / regsvr32 的加载方式）  → 成功
//   dir    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | SEARCH_SYSTEM32            → 成功
// 见 docs/design/windows-arm64.md「转发器的 DLL 搜索路径」。
//
// 用法：probe.exe <plain|alt|dir> <转发器完整路径>，要放在转发器目录之外跑。
// 分别用 x64 与 ARM64 编译跑一遍（clang --target=<arch>-pc-windows-msvc，静态链 CRT）。
// CLSID 写死 dev 变体（{99C2DEB0-…}），只拿它测 dev 包。
#include <windows.h>
#include <stdio.h>
typedef HRESULT (WINAPI *PGCO)(const GUID*, const GUID*, void**);
int wmain(int argc, wchar_t** argv) {
    if (argc < 3) return 2;
    DWORD fl = 0;
    if (!wcscmp(argv[1], L"alt")) fl = LOAD_WITH_ALTERED_SEARCH_PATH;
    else if (!wcscmp(argv[1], L"dir")) fl = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32;
    USHORT p = 0, n = 0;
    BOOL (WINAPI *f2)(HANDLE, USHORT*, USHORT*) = (void*)GetProcAddress(GetModuleHandleW(L"kernel32"), "IsWow64Process2");
    if (f2) f2(GetCurrentProcess(), &p, &n);
    printf("ptr=%d native=0x%x mode=%ls ", (int)(sizeof(void*)*8), n, argv[1]);
    HMODULE h = LoadLibraryExW(argv[2], 0, fl);
    if (!h) { printf("LoadLibrary FAIL err=%lu\n", GetLastError()); return 1; }
    PGCO g = (PGCO)GetProcAddress(h, "DllGetClassObject");
    if (!g) { printf("LoadLibrary ok, GetProcAddress NULL err=%lu\n", GetLastError()); return 1; }
    GUID clsid = {0x99c2deb0,0x5c57,0x45a2,{0x9c,0x63,0xfb,0x54,0xb3,0x4f,0xd9,0x0a}};
    GUID iidcf = {0x00000001,0,0,{0xC0,0,0,0,0,0,0,0x46}};
    void* o = 0; HRESULT hr = g(&clsid, &iidcf, &o);
    printf("DllGetClassObject hr=0x%08lx obj=%s\n", (unsigned long)hr, o ? "yes" : "null");
    return 0;
}
